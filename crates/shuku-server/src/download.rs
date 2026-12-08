use crate::{App, Error, Result, ValidPath, api::require_archive};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::time::SystemTime;
use tower::ServiceExt;

/// 下载原始归档文件。ServeFile 处理 Range 和 If-Modified-Since，大文件可以断点续传。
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
        let mut error = Error::Http {
            status,
            message: match status {
                StatusCode::RANGE_NOT_SATISFIABLE => "Range 超出文件大小或格式不支持".into(),
                _ => status.canonical_reason().unwrap_or("下载失败").into(),
            },
        }
        .into_response();
        if let Some(range) = response.headers().get(header::CONTENT_RANGE) {
            error
                .headers_mut()
                .insert(header::CONTENT_RANGE, range.clone());
        }
        return Ok(error);
    }
    let mut response = response.map(Body::new);
    if status == StatusCode::NOT_MODIFIED {
        return Ok(response);
    }
    // ServeFile 按扩展名猜类型，.cbz 会被标成 application/x-cbr。统一用 octet-stream，让文件名保持原样。
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&content_disposition(&name))
            .map_err(|error| Error::File(error.to_string()))?,
    );
    Ok(response)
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

    #[test]
    fn content_disposition_keeps_utf8_name_and_ascii_fallback() {
        assert_eq!(
            content_disposition("作品 \"1\".cbz"),
            "attachment; filename=\"__ _1_.cbz\"; filename*=UTF-8''%E4%BD%9C%E5%93%81%20%221%22.cbz"
        );
    }
}
