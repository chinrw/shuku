//! Relay only the two public PICO release assets. Never copy inbound headers to GitHub.

use crate::{Error, Result, ValidPath};
use axum::{
    body::Body,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use http_body_util::Limited;
use reqwest::{Url, redirect::Policy};
use std::time::Duration;

const RELEASES: &str = "https://github.com/chinrw/shuku/releases/download";
const MANIFEST: &str = "pico-update.json";
const APK_MIME: &str = "application/vnd.android.package-archive";
const APK: &str = "shuku-pico-arm64.apk";

fn allowed_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn upstream_error() -> Error {
    // The upstream error may include a short-lived, signed asset URL.
    Error::Http {
        status: StatusCode::BAD_GATEWAY,
        message: "无法获取 PICO 更新，请检查书库服务器到 GitHub 的网络".into(),
    }
}

pub(crate) async fn relay(
    ValidPath((channel, asset)): ValidPath<(String, String)>,
) -> Result<Response> {
    if !matches!(channel.as_str(), "pico-stable" | "pico-nightly") {
        return Err(Error::not_found());
    }
    let (mime, limit, seconds) = match asset.as_str() {
        MANIFEST => ("application/json", 16 * 1024, 25),
        APK => (APK_MIME, 256 * 1024 * 1024, 1800),
        _ => return Err(Error::not_found()),
    };

    // Build a separate request: no device token, browser cookies or metadata credentials.
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() <= 5 && allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .referer(false)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(seconds))
        .user_agent(concat!("Shuku/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| upstream_error())?;
    let upstream = client
        .get(format!("{RELEASES}/{channel}/{asset}"))
        .send()
        .await
        .map_err(|_| upstream_error())?;
    relay_response(upstream, mime, limit)
}

fn relay_response(
    upstream: reqwest::Response,
    mime: &'static str,
    limit: usize,
) -> Result<Response> {
    if upstream.status() == StatusCode::NOT_FOUND {
        return Err(Error::not_found());
    }
    let length = upstream.content_length();
    if upstream.status() != StatusCode::OK || length.is_some_and(|n| n == 0 || n > limit as u64) {
        return Err(upstream_error());
    }

    // Backpressure and cancellation follow the headset connection. Bound chunked bodies too.
    let body = Body::new(Limited::new(reqwest::Body::from(upstream), limit));
    let mut response = (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        body,
    )
        .into_response();
    if mime == APK_MIME {
        response.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            header::HeaderValue::from_static("attachment; filename=\"shuku-pico-arm64.apk\""),
        );
    }
    if let Some(n) = length {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, n.into());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::to_bytes, http};

    #[test]
    fn github_asset_redirects_only() {
        for target in [
            "https://github.com/chinrw/shuku/",
            "https://release-assets.githubusercontent.com/release?signed=true",
            "https://objects.githubusercontent.com/file",
        ] {
            assert!(allowed_redirect(&Url::parse(target).unwrap()));
        }
        for target in [
            "http://github.com/file",
            "https://github.com.example.org/file",
            "https://github.com:8443/file",
            "https://user@github.com/file",
            "https://127.0.0.1/file",
        ] {
            assert!(!allowed_redirect(&Url::parse(target).unwrap()));
        }
    }

    #[tokio::test]
    async fn relays_only_successful_bounded_bodies_and_no_upstream_headers() {
        let remote = |status| {
            http::Response::builder()
                .status(status)
                .header(header::SET_COOKIE, "private=1")
                .header(header::LOCATION, "https://example.org/private")
                .body("1234")
                .unwrap()
                .into()
        };
        let response = relay_response(remote(200), "application/json", 4).unwrap();
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        assert!(!response.headers().contains_key(header::SET_COOKIE));
        assert!(!response.headers().contains_key(header::LOCATION));
        assert_eq!(to_bytes(response.into_body(), 4).await.unwrap(), "1234");
        let apk = relay_response(remote(200), APK_MIME, 4).unwrap();
        assert_eq!(apk.headers()[header::CONTENT_LENGTH], "4");
        assert_eq!(apk.headers()[header::CONTENT_TYPE], APK_MIME);
        assert!(apk.headers().contains_key(header::CONTENT_DISPOSITION));
        for (code, expected) in [(404, 404), (302, 502), (500, 502), (206, 502)] {
            let err = relay_response(remote(code), "application/json", 4).unwrap_err();
            assert_eq!(err.into_response().status(), expected);
        }
        assert!(relay_response(remote(200), "application/json", 3).is_err());
    }
}
