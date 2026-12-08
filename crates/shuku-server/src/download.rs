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

/// 下载原始归档文件：单次打开文件句柄并流式传输，统一处理条件请求、Range、If-Range 与 1970 年前 mtime。
pub(crate) async fn file(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    request: Request,
) -> Result<Response> {
    let relative = app
        .blocking(move |app| {
            let reader = app.reader()?;
            let book = require_archive(&reader, id)?;
            Ok(app.source_file(&book)?.0.to_owned())
        })
        .await?;
    let path = app.0.config.content_dir.join(&relative);
    let mut file = match tokio::fs::File::open(&path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::not_found());
        }
        Err(error) if error.kind() == std::io::ErrorKind::IsADirectory => {
            return Err(dir_download_error());
        }
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata().await?;
    // 散放图片的文件夹没有单个原文件。
    if metadata.is_dir() {
        return Err(dir_download_error());
    }
    let total = metadata.len();
    let name = std::path::Path::new(&relative)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (parts, _) = request.into_parts();

    // 1970 年前无法表示为 HTTP-date；仅当 mtime >= UNIX_EPOCH 时生成精确到秒的 Last-Modified 并参与条件校验。
    let modified_http: Option<(SystemTime, HeaderValue)> = metadata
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

    if let Some(m) = modified_sec {
        if let Some(ius) = parse_http_date_header(&parts.headers, header::IF_UNMODIFIED_SINCE)
            && m > ius
        {
            return Ok(error_response(StatusCode::PRECONDITION_FAILED, None));
        }
        if matches!(parts.method, Method::GET | Method::HEAD)
            && !parts.headers.contains_key(header::IF_NONE_MATCH)
            && let Some(ims) = parse_http_date_header(&parts.headers, header::IF_MODIFIED_SINCE)
            && m <= ims
        {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            if let Some((_, last_mod)) = modified_http {
                response
                    .headers_mut()
                    .insert(header::LAST_MODIFIED, last_mod);
            }
            return Ok(response);
        }
    }

    let range_result = evaluate_range(&parts.headers, total, modified_sec);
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

fn dir_download_error() -> Error {
    Error::Http {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        message: "这本书是散放图片的文件夹，没有原文件可以下载".into(),
    }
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

fn evaluate_range(headers: &HeaderMap, total: u64, modified: Option<SystemTime>) -> RangeDecision {
    let mut range_headers = headers.get_all(header::RANGE).iter();
    let Some(first) = range_headers.next() else {
        return RangeDecision::Full;
    };
    if let Some(condition) = headers.get(header::IF_RANGE)
        && !same_version(condition, modified)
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

/// If-Range 只认精确到秒的 HTTP 日期；ETag 形式和解析不了的日期都当作不成立。
fn same_version(condition: &HeaderValue, modified: Option<SystemTime>) -> bool {
    let parsed = condition
        .to_str()
        .ok()
        .and_then(|value| httpdate::parse_http_date(value).ok());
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
        task::Poll,
        time::{Duration, UNIX_EPOCH},
    };
    use tower::ServiceExt;

    async fn collect_stream_frames(mut body: Body) -> (usize, Vec<u8>) {
        let mut frames = 0;
        let mut out = Vec::new();
        while let Some(frame) =
            std::future::poll_fn(|cx| match Pin::new(&mut body).poll_frame(cx) {
                Poll::Ready(item) => Poll::Ready(item),
                Poll::Pending => Poll::Pending,
            })
            .await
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
            zip.write_all(&vec![0x5Au8; 160 * 1024]).unwrap();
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

        // 正常时间文件：校验多段 Range 统一返回 416 以及 If-Modified-Since 返回 304。
        let normal_resp = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(normal_resp.status(), StatusCode::OK);
        let last_mod = normal_resp.headers()[header::LAST_MODIFIED]
            .to_str()
            .unwrap()
            .to_owned();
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

        // 改为 1970 年前 mtime，验证流式多帧传输、HEAD、单段 Range、多段 Range 416 与 If-Range 回退。
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH - Duration::from_secs(60))
            .unwrap();

        let resp = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(header::LAST_MODIFIED).is_none());
        let (frames, body) = collect_stream_frames(resp.into_body()).await;
        assert!(frames >= 2, "应按分块流式输出，实际帧数 {frames}");
        assert_eq!(body, expected);

        let head = app
            .router()
            .oneshot(Request::head(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(head.status(), StatusCode::OK);
        assert_eq!(
            head.headers()[header::CONTENT_LENGTH],
            expected.len().to_string()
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
            &expected[..4]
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
            format!("bytes */{}", expected.len())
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
            expected.as_slice()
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
