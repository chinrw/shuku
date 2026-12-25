//! 联网的那一层。各个在线来源只经过 [`Http`]，测试里换成假的。

use crate::{Error, Result};
use serde_json::Value;
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REDIRECTS: usize = 10;
/// 防止异常上游返回超大响应体耗尽内存。
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Bangumi 要求带能联系到作者的 User-Agent。
pub(crate) const USER_AGENT: &str = concat!(
    "shuku/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/chinrw/shuku)"
);

pub trait Http {
    fn get(&self, url: &str) -> impl Future<Output = Result<String>> + Send;
    fn post_json(&self, url: &str, body: &Value) -> impl Future<Output = Result<String>> + Send;
}

fn validate_redirect(previous_hops: usize, url: &str) -> std::result::Result<(), String> {
    if previous_hops >= MAX_REDIRECTS {
        return Err("重定向次数过多".into());
    }
    crate::translate::validate_remote_url(url)
        .map(|_| ())
        .map_err(|_| "重定向目标不允许非 HTTPS、带凭据或内网地址".into())
}

/// Shared, cheaply-cloneable HTTP transport reusing TLS roots and connection pools across lookups,
/// configured with a bounded connect timeout and strict HTTPS/public-host redirect validation.
#[derive(Clone)]
pub struct SharedHttp {
    http: reqwest::Client,
}

impl SharedHttp {
    pub fn new() -> Result<Self> {
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            match validate_redirect(attempt.previous().len(), attempt.url().as_str()) {
                Ok(()) => attempt.follow(),
                Err(msg) => attempt.error(msg),
            }
        });
        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .user_agent(USER_AGENT)
            .redirect(policy)
            .build()?;
        Ok(Self { http })
    }

    pub fn with_header(&self, header: Option<(reqwest::header::HeaderName, String)>) -> Client {
        Client {
            http: self.http.clone(),
            header,
        }
    }
}

/// 每个请求都带上同一个请求头（E-Hentai 的 cookie、Bangumi 的令牌）的客户端。
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    header: Option<(reqwest::header::HeaderName, String)>,
}

impl Client {
    pub fn new(header: Option<(reqwest::header::HeaderName, String)>) -> Result<Self> {
        Ok(SharedHttp::new()?.with_header(header))
    }

    async fn send(&self, mut builder: reqwest::RequestBuilder) -> Result<String> {
        if let Some((name, value)) = &self.header {
            builder = builder.header(name, value);
        }
        let mut response = builder.send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(Error::Throttled);
        }
        if !status.is_success() {
            return Err(Error::Status(status.as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BODY_BYTES as u64)
        {
            return Err(Error::Api("对方返回的内容太大".into()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len().saturating_add(chunk.len()) > MAX_BODY_BYTES {
                return Err(Error::Api("对方返回的内容太大".into()));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&body).into_owned())
    }
}

impl Http for Client {
    async fn get(&self, url: &str) -> Result<String> {
        self.send(self.http.get(url)).await
    }

    async fn post_json(&self, url: &str, body: &Value) -> Result<String> {
        self.send(self.http.post(url).json(body)).await
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// 按顺序回放预设的回复，GET 和 POST 共用一个队列，并记下每个请求。
    pub(crate) struct FakeHttp {
        replies: Mutex<Vec<Result<String>>>,
        requests: Mutex<Vec<String>>,
    }

    impl FakeHttp {
        pub(crate) fn new(replies: Vec<Result<String>>) -> Self {
            Self {
                replies: Mutex::new(replies.into_iter().rev().collect()),
                requests: Mutex::new(Vec::new()),
            }
        }

        pub(crate) fn ok(replies: &[&str]) -> Self {
            Self::new(replies.iter().map(|s| Ok((*s).into())).collect())
        }

        pub(crate) fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }

        fn reply(&self, req: String) -> Result<String> {
            self.requests.lock().unwrap().push(req);
            self.replies.lock().unwrap().pop().expect("多出来的请求")
        }
    }

    impl Http for FakeHttp {
        async fn get(&self, url: &str) -> Result<String> {
            self.reply(format!("GET {url}"))
        }

        async fn post_json(&self, url: &str, body: &Value) -> Result<String> {
            self.reply(format!("POST {url} {body}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_http_builds_and_redirect_policy_blocks_non_https_private_and_excess_hops() {
        let shared = SharedHttp::new().unwrap();
        let _c1 = shared.with_header(None);
        let _c2 = shared.with_header(Some((reqwest::header::COOKIE, "nw=1".into())));

        assert!(validate_redirect(0, "https://exhentai.org/g/1/a/").is_ok());
        assert!(validate_redirect(9, "https://api.bgm.tv/v0/subjects/1").is_ok());
        assert!(validate_redirect(MAX_REDIRECTS, "https://api.bgm.tv/v0/subjects/1").is_err());
        for bad in [
            "http://e-hentai.org/",
            "https://127.0.0.1/secret",
            "https://169.254.169.254/latest/meta-data/",
            "https://192.168.1.1/admin",
            "https://localhost/api",
            "https://[::1]/api",
        ] {
            let err = validate_redirect(0, bad)
                .expect_err(&format!("redirect should be rejected: {bad}"));
            assert!(
                !err.contains("翻译库"),
                "redirect error wording must be provider-neutral: {err}"
            );
        }
    }
}
