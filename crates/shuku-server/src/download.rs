use crate::{App, Error, Result, ValidPath, api::require_archive};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::{
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tower::ServiceExt;

/// 下载原始归档文件。普通文件走 ServeFile 处理 Range 和 If-Modified-Since；
/// 修改时间早于 1970-01-01 的文件走内置安全分支，避免 `httpdate` 对负时间戳 panic。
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
    let metadata = match tokio::fs::metadata(&path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::not_found());
        }
        Err(error) => return Err(error.into()),
    };
    // 散放图片的文件夹没有单个原文件。
    if metadata.is_dir() {
        return Err(Error::Http {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: "这本书是散放图片的文件夹，没有原文件可以下载".into(),
        });
    }
    let name = std::path::Path::new(&relative)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (parts, _) = request.into_parts();
    if metadata
        .modified()
        .ok()
        .is_some_and(|t| t.duration_since(UNIX_EPOCH).is_err())
    {
        return serve_pre_epoch(
            &app,
            path,
            metadata.len(),
            &name,
            &parts.method,
            &parts.headers,
        )
        .await;
    }
    let serve = |headers: HeaderMap| {
        let mut request = Request::new(Body::empty());
        *request.method_mut() = parts.method.clone();
        *request.uri_mut() = parts.uri.clone();
        *request.headers_mut() = headers;
        tower_http::services::ServeFile::new(&path).oneshot(request)
    };
    let mut response = serve(parts.headers.clone())
        .await
        .unwrap_or_else(|never| match never {});
    // ServeFile 不看 If-Range；且 416 响应可能不带 Last-Modified，回退到文件当前 mtime 比较，
    // 确保文件未变时的越界 Range 保持 416，文件变化时才回退为 200 全量下载。
    if matches!(
        response.status(),
        StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE
    ) && let Some(condition) = parts.headers.get(header::IF_RANGE)
    {
        let modified = response
            .headers()
            .get(header::LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| httpdate::parse_http_date(value).ok())
            .or_else(|| {
                std::fs::metadata(&path)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .filter(|t| t.duration_since(UNIX_EPOCH).is_ok())
                    .and_then(|t| httpdate::parse_http_date(&httpdate::fmt_http_date(t)).ok())
            });
        if !same_version(condition, modified) {
            let mut headers = parts.headers.clone();
            headers.remove(header::RANGE);
            response = serve(headers).await.unwrap_or_else(|never| match never {});
        }
    }
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        return Ok(error_response(
            status,
            response.headers().get(header::CONTENT_RANGE),
        ));
    }
    let mut response = response.map(Body::new);
    if status == StatusCode::NOT_MODIFIED {
        return Ok(response);
    }
    attach_download_headers(response.headers_mut(), &name)?;
    Ok(response)
}

async fn serve_pre_epoch(
    app: &App,
    path: PathBuf,
    total: u64,
    name: &str,
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response> {
    // 1970 年前无法表示为 HTTP-date，省略 Last-Modified；带 If-Range 时恒视为不匹配并回退 200 全量。
    let range = if headers.contains_key(header::IF_RANGE) {
        None
    } else {
        headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| parse_byte_range(s, total))
    };
    let (status, start, len, content_range) = match range {
        Some(Err(())) => {
            let cr = HeaderValue::from_str(&format!("bytes */{total}"))
                .map_err(|e| Error::File(e.to_string()))?;
            return Ok(error_response(StatusCode::RANGE_NOT_SATISFIABLE, Some(&cr)));
        }
        Some(Ok((start, end))) => (
            StatusCode::PARTIAL_CONTENT,
            start,
            end - start + 1,
            Some(format!("bytes {start}-{end}/{total}")),
        ),
        None => (StatusCode::OK, 0, total, None),
    };
    let body = if *method == Method::HEAD {
        Body::empty()
    } else {
        let bytes = app
            .blocking(move |_| {
                let mut f = std::fs::File::open(&path)?;
                if start > 0 {
                    f.seek(SeekFrom::Start(start))?;
                }
                let mut out = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
                f.take(len).read_to_end(&mut out)?;
                Ok(out)
            })
            .await?;
        Body::from(bytes)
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
    if let Some(cr) = content_range {
        response.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&cr).map_err(|e| Error::File(e.to_string()))?,
        );
    }
    attach_download_headers(response.headers_mut(), name)?;
    Ok(response)
}

fn parse_byte_range(raw: &str, total: u64) -> Option<std::result::Result<(u64, u64), ()>> {
    let spec = raw.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.trim().split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    match (a.is_empty(), b.is_empty()) {
        (true, true) => None,
        (true, false) => {
            let suffix: u64 = b.parse().ok()?;
            if suffix == 0 || total == 0 {
                Some(Err(()))
            } else {
                Some(Ok((total.saturating_sub(suffix), total - 1)))
            }
        }
        (false, true) => {
            let start: u64 = a.parse().ok()?;
            if start >= total {
                Some(Err(()))
            } else {
                Some(Ok((start, total - 1)))
            }
        }
        (false, false) => {
            let (start, end): (u64, u64) = (a.parse().ok()?, b.parse().ok()?);
            if start > end {
                None
            } else if start >= total {
                Some(Err(()))
            } else {
                Some(Ok((start, end.min(total - 1))))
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
    // ServeFile 按扩展名猜类型，.cbz 会被标成 application/x-cbr。统一用 octet-stream，让文件名保持原样。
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
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use std::{
        io::{Cursor, Write},
        time::{Duration, UNIX_EPOCH},
    };
    use tower::ServiceExt;

    #[test]
    fn content_disposition_keeps_utf8_name_and_ascii_fallback() {
        assert_eq!(
            content_disposition("作品 \"1\".cbz"),
            "attachment; filename=\"__ _1_.cbz\"; filename*=UTF-8''%E4%BD%9C%E5%93%81%20%221%22.cbz"
        );
    }

    #[tokio::test]
    async fn pre_1970_archive_downloads_without_panicking() {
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
            zip.finish().unwrap();
        }
        let expected = std::fs::read(&path).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH - Duration::from_secs(60))
            .unwrap();

        let app = App::open(config).await.unwrap();
        app.scan().await.unwrap();
        let id = app
            .reader()
            .unwrap()
            .find_by_path("old.cbz")
            .unwrap()
            .unwrap();
        let uri = format!("/api/archives/{id}/file");

        let resp = app
            .router()
            .oneshot(Request::get(&uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(header::LAST_MODIFIED).is_none());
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
