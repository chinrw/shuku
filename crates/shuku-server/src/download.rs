use crate::{App, Error, Result, ValidPath, api::require_archive};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{
    io::SeekFrom,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tower_http::services::fs::AsyncReadBody;

const STREAM_BUFFER_BYTES: usize = 64 * 1024;

/// 下载原始归档文件：在副本校验阶段即打开并锁定单一 FD，同句柄取元数据、签发强 ETag 并流式传输。
pub(crate) async fn file(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    request: Request,
) -> Result<Response> {
    let (opened, quick_hash) = app
        .blocking(move |app| {
            let reader = app.reader()?;
            let book = require_archive(&reader, id)?;
            let opened = app.open_download_file(&book)?;
            Ok((opened, book.metadata.quick_hash))
        })
        .await?;
    let total = opened.metadata.len();
    let etag = strong_etag(&quick_hash, &opened.metadata)?;
    let name = std::path::Path::new(&opened.name)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (parts, _) = request.into_parts();

    // 1970 年前无法表示为 HTTP-date；仅当 mtime >= UNIX_EPOCH 时生成精确到秒的 Last-Modified 并参与条件校验。
    let modified_http: Option<(SystemTime, HeaderValue)> = opened
        .metadata
        .modified()
        .ok()
        .filter(|t| t.duration_since(UNIX_EPOCH).is_ok())
        .and_then(|t| {
            let formatted = httpdate::fmt_http_date(t);
            let sec = httpdate::parse_http_date(&formatted).ok()?;
            let header = HeaderValue::from_str(&formatted).ok()?;
            Some((sec, header))
        });
    let modified_sec = modified_http.as_ref().map(|(t, _)| *t);

    if let Some(m) = modified_sec
        && let Some(ius) = parse_http_date_header(&parts.headers, header::IF_UNMODIFIED_SINCE)
        && m > ius
    {
        return Ok(error_response(StatusCode::PRECONDITION_FAILED, None));
    }
    if matches!(parts.method, Method::GET | Method::HEAD) {
        if let Some(inm) = parts.headers.get(header::IF_NONE_MATCH) {
            if if_none_match(inm, &etag) {
                return Ok(not_modified(&etag, modified_http.as_ref().map(|(_, h)| h)));
            }
        } else if let Some(m) = modified_sec
            && let Some(ims) = parse_http_date_header(&parts.headers, header::IF_MODIFIED_SINCE)
            && m <= ims
        {
            return Ok(not_modified(&etag, modified_http.as_ref().map(|(_, h)| h)));
        }
    }

    let range_result = evaluate_range(&parts.headers, total, &etag, modified_sec);
    let (status, start, len, content_range) = match range_result {
        RangeDecision::Full => (StatusCode::OK, 0, total, None),
        RangeDecision::Partial(start, end) => (
            StatusCode::PARTIAL_CONTENT,
            start,
            end - start + 1,
            Some(format!("bytes {start}-{end}/{total}")),
        ),
        RangeDecision::Unsatisfiable => {
            let cr = HeaderValue::from_str(&format!("bytes */{total}"))
                .map_err(|e| Error::File(e.to_string()))?;
            return Ok(error_response(StatusCode::RANGE_NOT_SATISFIABLE, Some(&cr)));
        }
    };

    let body = if parts.method == Method::HEAD {
        Body::empty()
    } else {
        let mut file = tokio::fs::File::from_std(opened.file);
        if start > 0 {
            file.seek(SeekFrom::Start(start)).await?;
        }
        Body::new(AsyncReadBody::with_capacity(
            file.take(len),
            STREAM_BUFFER_BYTES,
        ))
    };

    let mut response = Response::new(body);
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&len.to_string()).map_err(|e| Error::File(e.to_string()))?,
    );
    response.headers_mut().insert(header::ETAG, etag);
    if let Some((_, last_mod)) = modified_http {
        response
            .headers_mut()
            .insert(header::LAST_MODIFIED, last_mod);
    }
    if let Some(cr) = content_range {
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&cr).map_err(|e| Error::File(e.to_string()))?,
        );
    }
    attach_download_headers(response.headers_mut(), &name)?;
    Ok(response)
}

/// 基于已打开 FD 的文件身份与归档 quick_hash 生成强 ETag，同秒原地改写或换文件均立即可区分。
fn strong_etag(quick_hash: &str, metadata: &std::fs::Metadata) -> Result<HeaderValue> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(quick_hash.as_bytes());
    hasher.update(&metadata.len().to_le_bytes());
    hasher.update(&crate::copies::file_stamp(metadata)?.to_le_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hasher.update(&metadata.dev().to_le_bytes());
        hasher.update(&metadata.ino().to_le_bytes());
        hasher.update(&metadata.mtime().to_le_bytes());
        hasher.update(&metadata.mtime_nsec().to_le_bytes());
    }
    let hex = hasher.finalize().to_hex();
    let tag = format!("\"{}\"", &hex[..32]);
    HeaderValue::from_str(&tag).map_err(|e| Error::File(e.to_string()))
}

fn not_modified(etag: &HeaderValue, last_modified: Option<&HeaderValue>) -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NOT_MODIFIED;
    response.headers_mut().insert(header::ETAG, etag.clone());
    if let Some(last_mod) = last_modified {
        response
            .headers_mut()
            .insert(header::LAST_MODIFIED, last_mod.clone());
    }
    response
}

fn if_none_match(header_val: &HeaderValue, etag: &HeaderValue) -> bool {
    let (Ok(raw), Ok(current)) = (header_val.to_str(), etag.to_str()) else {
        return false;
    };
    raw.split(',').any(|token| {
        let t = token.trim();
        t == "*" || t.strip_prefix("W/").unwrap_or(t) == current
    })
}

fn parse_http_date_header(headers: &HeaderMap, name: header::HeaderName) -> Option<SystemTime> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| httpdate::parse_http_date(value).ok())
}

enum RangeDecision {
    Full,
    Partial(u64, u64),
    Unsatisfiable,
}

fn evaluate_range(
    headers: &HeaderMap,
    total: u64,
    etag: &HeaderValue,
    modified: Option<SystemTime>,
) -> RangeDecision {
    let mut range_headers = headers.get_all(header::RANGE).iter();
    let Some(first) = range_headers.next() else {
        return RangeDecision::Full;
    };
    if let Some(condition) = headers.get(header::IF_RANGE)
        && !same_version(condition, etag, modified)
    {
        return RangeDecision::Full;
    }
    // 多个 Range 头等价于多段 Range，统一返回 416。
    if range_headers.next().is_some() {
        return RangeDecision::Unsatisfiable;
    }
    let Ok(raw) = first.to_str() else {
        return RangeDecision::Unsatisfiable;
    };
    parse_byte_range(raw, total)
}

fn parse_byte_range(raw: &str, total: u64) -> RangeDecision {
    let Some((unit, spec)) = raw.trim().split_once('=') else {
        return RangeDecision::Unsatisfiable;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return RangeDecision::Full;
    }
    // 不支持多段 Range，统一返回 416。
    if spec.contains(',') {
        return RangeDecision::Unsatisfiable;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return RangeDecision::Unsatisfiable;
    };
    let (a, b) = (a.trim(), b.trim());
    match (a.is_empty(), b.is_empty()) {
        (true, true) => RangeDecision::Unsatisfiable,
        (true, false) => {
            let Ok(suffix) = b.parse::<u64>() else {
                return RangeDecision::Unsatisfiable;
            };
            if suffix == 0 || total == 0 {
                RangeDecision::Unsatisfiable
            } else {
                RangeDecision::Partial(total.saturating_sub(suffix), total - 1)
            }
        }
        (false, true) => {
            let Ok(start) = a.parse::<u64>() else {
                return RangeDecision::Unsatisfiable;
            };
            if start >= total {
                RangeDecision::Unsatisfiable
            } else {
                RangeDecision::Partial(start, total - 1)
            }
        }
        (false, false) => {
            let (Ok(start), Ok(end)) = (a.parse::<u64>(), b.parse::<u64>()) else {
                return RangeDecision::Unsatisfiable;
            };
            if start > end || start >= total {
                RangeDecision::Unsatisfiable
            } else {
                RangeDecision::Partial(start, end.min(total - 1))
            }
        }
    }
}

fn error_response(status: StatusCode, content_range: Option<&HeaderValue>) -> Response {
    let mut error = Error::Http {
        status,
        message: match status {
            StatusCode::RANGE_NOT_SATISFIABLE => "Range 超出文件大小或格式不支持".into(),
            _ => status.canonical_reason().unwrap_or("下载失败").into(),
        },
    }
    .into_response();
    if let Some(range) = content_range {
        error
            .headers_mut()
            .insert(header::CONTENT_RANGE, range.clone());
    }
    error
}

fn attach_download_headers(headers: &mut HeaderMap, name: &str) -> Result<()> {
    // 统一用 octet-stream，避免 .cbz 被猜成其他类型，同时保持下载文件名原样。
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&content_disposition(name))
            .map_err(|error| Error::File(error.to_string()))?,
    );
    Ok(())
}

/// If-Range 支持强 ETag 精确匹配（RFC 9110 §13.1.5 拒绝弱 ETag `W/`），亦兼容精确到秒的 HTTP 日期。
fn same_version(condition: &HeaderValue, etag: &HeaderValue, modified: Option<SystemTime>) -> bool {
    let Ok(raw) = condition.to_str() else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.starts_with('"') {
        return etag.to_str().is_ok_and(|current| trimmed == current);
    }
    if trimmed.starts_with("W/") {
        return false;
    }
    let parsed = httpdate::parse_http_date(trimmed).ok();
    matches!((parsed, modified), (Some(a), Some(b)) if a == b)
}

/// `filename*` 带 UTF-8 的原名；不认识它的客户端用 `filename`，里面的非 ASCII 字符换成下划线。
fn content_disposition(name: &str) -> String {
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::content_disposition;
    use crate::{App, Config};
    use axum::{
        body::{Body, HttpBody, to_bytes},
        http::{Request, StatusCode, header},
    };
    use std::{
        io::{Cursor, Write},
        pin::Pin,
        time::{Duration, UNIX_EPOCH},
    };
    use tower::ServiceExt;

    async fn collect_stream_frames(mut body: Body) -> (usize, Vec<u8>) {
        let mut frames = 0;
        let mut out = Vec::new();
        while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await
        {
            if let Ok(data) = frame.unwrap().into_data() {
                frames += 1;
                out.extend_from_slice(&data);
            }
        }
        (frames, out)
    }

    #[test]
    fn content_disposition_keeps_utf8_name_and_ascii_fallback() {
        assert_eq!(
            content_disposition("作品 \"1\".cbz"),
            "attachment; filename=\"__ _1_.cbz\"; filename*=UTF-8''%E4%BD%9C%E5%93%81%20%221%22.cbz"
        );
    }

    #[tokio::test]
    async fn pre_1970_archive_streams_and_rejects_multi_range_without_panicking() {
        let root = tempfile::tempdir().unwrap();
        let config = Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        std::fs::create_dir(&config.content_dir).unwrap();
        let path = config.content_dir.join("old.cbz");
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 6))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
            zip.start_file("1.png", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(png.get_ref()).unwrap();
            // 放入大于 64 KiB 的额外非图片条目，确保下载走多帧异步流式读取而非整文件缓冲。
            zip.start_file(
                "pad.bin",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            let pad = vec![0x5Au8; 160 * 1024];
            zip.write_all(&pad).unwrap();
            zip.finish().unwrap();
        }
        let expected = std::fs::read(&path).unwrap();
        assert!(expected.len() > 160 * 1024);

        let app = App::open(config).await.unwrap();
        app.scan().await.unwrap();
        let id = app
            .reader()
            .unwrap()
            .find_by_path("old.cbz")
            .unwrap()
            .unwrap();
        let uri = format!("/api/archives/{id}/file");

        // 正常时间文件：校验强 ETag 续传、弱 ETag 回退 200、多段 Range 416 与 If-Modified-Since 304。
        let normal_resp = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(normal_resp.status(), StatusCode::OK);
        let etag = normal_resp.headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_owned();
        let last_mod = normal_resp.headers()[header::LAST_MODIFIED]
            .to_str()
            .unwrap()
            .to_owned();

        let etag_resume = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=0-15")
                    .header(header::IF_RANGE, &etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(etag_resume.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            to_bytes(etag_resume.into_body(), usize::MAX)
                .await
                .unwrap()
                .as_ref(),
            &expected[..16]
        );

        let weak_if_range = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=0-15")
                    .header(header::IF_RANGE, format!("W/{etag}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(weak_if_range.status(), StatusCode::OK);

        let not_mod = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::IF_MODIFIED_SINCE, &last_mod)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);

        let inm_304 = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::IF_NONE_MATCH, &etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(inm_304.status(), StatusCode::NOT_MODIFIED);

        let multi_normal = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=0-3, 5-8")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(multi_normal.status(), StatusCode::RANGE_NOT_SATISFIABLE);

        // 同秒等长替换为不同内容：未重新扫描前必须返回 409（INV-V11）；重新扫描后，
        // 原强 ETag 携带 If-Range 必须退回 200 全量新文件，禁止同秒拼接。
        let same_sec = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(same_sec)
            .unwrap();
        let before_rescan = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(before_rescan.status(), StatusCode::CONFLICT);
        app.scan().await.unwrap();
        let first_etag = app
            .router()
            .oneshot(Request::head(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap()
            .headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_owned();

        // 若完整指纹已知且仅时间戳变化而字节一致，单副本应经 content_hash 回退放行 200。
        app.hash_contents().await.unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(same_sec + Duration::from_secs(5))
            .unwrap();
        let touched_ok = app
            .router()
            .oneshot(Request::head(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(touched_ok.status(), StatusCode::OK);
        // 恢复 same_sec 以便测试同秒等长替换。
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(same_sec)
            .unwrap();

        let tmp_path = path.with_extension("cbz.new");
        {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&tmp_path).unwrap());
            zip.start_file("1.png", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(png.get_ref()).unwrap();
            zip.start_file(
                "pad.bin",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            let pad = vec![0x5Bu8; 160 * 1024];
            zip.write_all(&pad).unwrap();
            zip.finish().unwrap();
        }
        let mutated = std::fs::read(&tmp_path).unwrap();
        assert_eq!(mutated.len(), expected.len());
        assert_ne!(mutated, expected);
        std::fs::File::options()
            .write(true)
            .open(&tmp_path)
            .unwrap()
            .set_modified(same_sec)
            .unwrap();
        std::fs::rename(&tmp_path, &path).unwrap();

        let replaced_before_scan = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(replaced_before_scan.status(), StatusCode::CONFLICT);
        app.scan().await.unwrap();

        let replaced = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=0-15")
                    .header(header::IF_RANGE, &first_etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(replaced.status(), StatusCode::OK);
        assert_ne!(replaced.headers()[header::ETAG], first_etag.as_str());
        assert_eq!(
            to_bytes(replaced.into_body(), usize::MAX)
                .await
                .unwrap()
                .as_ref(),
            mutated.as_slice()
        );

        // 改为 1970 年前 mtime，重新扫描后验证流式多帧传输、强 ETag 续传、HEAD、单段 Range、多段 416 与 If-Range 回退。
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH - Duration::from_secs(60))
            .unwrap();
        let pre_before_scan = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(pre_before_scan.status(), StatusCode::CONFLICT);
        app.scan().await.unwrap();

        let resp = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(header::LAST_MODIFIED).is_none());
        let pre_etag = resp.headers()[header::ETAG].to_str().unwrap().to_owned();
        let (frames, body) = collect_stream_frames(resp.into_body()).await;
        assert!(frames >= 2, "应按分块流式输出，实际帧数 {frames}");
        assert_eq!(body, mutated);

        let head = app
            .router()
            .oneshot(Request::head(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(
            head.headers()[header::CONTENT_LENGTH],
            mutated.len().to_string()
        );
        assert!(
            to_bytes(head.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );

        let resp = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=0-3")
                    .header(header::IF_RANGE, &pre_etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap()
                .as_ref(),
            &mutated[..4]
        );

        let multi_pre = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=0-3, 5-8")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(multi_pre.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            multi_pre.headers()[header::CONTENT_RANGE],
            format!("bytes */{}", mutated.len())
        );

        let resp = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=0-3")
                    .header(header::IF_RANGE, "Thu, 01 Jan 1970 00:00:00 GMT")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap()
                .as_ref(),
            mutated.as_slice()
        );

        let resp = app
            .router()
            .oneshot(
                Request::get(&uri)
                    .header(header::RANGE, "bytes=999999-")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    }
}
