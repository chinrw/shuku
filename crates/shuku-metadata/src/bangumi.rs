//! 在 Bangumi（bgm.tv）上按系列找书籍条目，取作者、出版社、连载杂志、简介和用户标签。
//! 接口文档：<https://bangumi.github.io/api/>。

use crate::{
    Error, Metadata, Result,
    http::{Client, Http, SharedHttp},
    json_arr, json_opt_str, json_str, json_u64, non_empty, parse_host_id, push_tag, resolve_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const API: &str = "https://api.bgm.tv/v0";
const HOSTS: &[&str] = &[
    "bgm.tv",
    "bangumi.tv",
    "chii.in",
    "www.bgm.tv",
    "www.bangumi.tv",
];
const BOOK: u8 = 1;
const ARTIST_KEYS: &[&str] = &["作者", "作画", "原作", "脚本", "插图"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BangumiOptions {
    /// 系列名用中文名（有的话），否则用原名。
    pub prefer_chinese: bool,
    /// 最多加这么多个用户标签，按标注人数从多到少。
    pub tag_limit: usize,
}

impl Default for BangumiOptions {
    fn default() -> Self {
        Self {
            prefer_chinese: true,
            tag_limit: 10,
        }
    }
}

/// 带访问令牌的客户端。没有令牌也能查，但搜不到被标成 NSFW 的条目。
pub fn client(token: &str) -> Result<Client> {
    Ok(client_with(&SharedHttp::new()?, token))
}

/// 复用共享连接池构造 Bangumi 客户端，只附加本次请求的访问令牌。
pub fn client_with(shared: &SharedHttp, token: &str) -> Client {
    let token = token.trim();
    shared.with_header(
        (!token.is_empty()).then(|| (reqwest::header::AUTHORIZATION, format!("Bearer {token}"))),
    )
}

#[derive(Debug, Default)]
pub struct Lookup<'a> {
    pub query: Option<&'a str>,
    pub source_url: Option<&'a str>,
    pub subject_url: Option<&'a str>,
}

pub async fn lookup(
    http: &impl Http,
    options: &BangumiOptions,
    lookup: &Lookup<'_>,
) -> Result<Metadata> {
    let known = resolve_id(lookup.subject_url, lookup.source_url, subject_id)?;
    let (body, is_search) = match known {
        Some(id) => (
            http.get(&format!("{API}/subjects/{id}"))
                .await
                .map_err(|e| match e {
                    Error::Status(404) => Error::NotFound,
                    other => other,
                })?,
            false,
        ),
        None => {
            let query = lookup.query.ok_or(Error::NotFound)?;
            let req = json!({"keyword": query, "filter": {"type": [BOOK]}});
            (
                http.post_json(&format!("{API}/search/subjects?limit=1"), &req)
                    .await?,
                true,
            )
        }
    };
    let root: Value = serde_json::from_str(&body)
        .map_err(|e| Error::Api(format!("Bangumi 的回复无法解析：{e}")))?;
    let subject = if is_search {
        json_arr(&root, "data")
            .first()
            .filter(|v| v.is_object())
            .ok_or(Error::NotFound)?
    } else {
        &root
    };
    let mut metadata = subject_metadata(subject, options)?;
    if known.is_some() && lookup.subject_url.is_none() {
        metadata.source_url = None;
    }
    Ok(metadata)
}

/// `https://bgm.tv/subject/12345` 这样的条目地址里的 ID。
pub fn subject_id(url: &str) -> Option<u64> {
    parse_host_id(url, HOSTS, "subject")
}

pub(crate) fn subject_metadata(subject: &Value, options: &BangumiOptions) -> Result<Metadata> {
    let id =
        json_u64(subject, "id").ok_or_else(|| Error::Api("Bangumi 的回复缺少条目 ID".into()))?;
    let mut tags = Vec::new();
    let (cn, orig) = (
        json_opt_str(subject, "name_cn"),
        json_opt_str(subject, "name"),
    );
    let (a, b) = if options.prefer_chinese {
        (cn, orig)
    } else {
        (orig, cn)
    };
    if let Some(series) = non_empty(a).or_else(|| non_empty(b)) {
        push_tag(&mut tags, "series", series);
    }
    for item in json_arr(subject, "infobox") {
        let ns = match json_str(item, "key") {
            k if ARTIST_KEYS.contains(&k) => "artist",
            "出版社" => "publisher",
            "连载杂志" => "magazine",
            _ => continue,
        };
        let texts: Vec<&str> = match item.get("value") {
            Some(Value::String(s)) => vec![s.as_str()],
            Some(Value::Array(arr)) => arr.iter().filter_map(|v| json_opt_str(v, "v")).collect(),
            _ => Vec::new(),
        };
        for name in texts
            .into_iter()
            .flat_map(|s| s.split(['、', ',', '，', '/', '／', '&']))
        {
            push_tag(&mut tags, ns, name);
        }
    }
    let known: Vec<String> = tags.iter().map(|t| t.value.to_lowercase()).collect();
    let mut user_tags: Vec<(&str, u64)> = json_arr(subject, "tags")
        .iter()
        .filter_map(|t| {
            Some((
                non_empty(json_opt_str(t, "name"))?,
                json_u64(t, "count").unwrap_or(0),
            ))
        })
        .collect();
    user_tags.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
    for (name, _) in user_tags
        .into_iter()
        .filter(|(n, _)| {
            *n != "漫画"
                && !n.chars().all(|c| c.is_ascii_digit())
                && !known.contains(&n.to_lowercase())
        })
        .take(options.tag_limit)
    {
        push_tag(&mut tags, "", name);
    }
    let lines: Vec<_> = json_str(subject, "summary")
        .lines()
        .map(str::trim_end)
        .collect();
    let summary = lines.join("\n");
    let summary = (!summary.trim().is_empty()).then(|| summary.trim().to_owned());
    Ok(Metadata {
        title: None,
        summary,
        tags,
        source_url: Some(format!("https://bgm.tv/subject/{id}")),
        volume: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{http::fake::FakeHttp, test_util::join_tags};

    const SUBJECT: &str = r#"{"id":305429,"name":"葬送のフリーレン","name_cn":"葬送的芙莉莲","summary":"故事从“冒险的结束”开始。\r\n后日谈奇幻作品！","tags":[{"name":"漫画","count":1076},{"name":"旅行","count":689},{"name":"奇幻","count":650},{"name":"山田鐘人","count":384},{"name":"2020","count":249},{"name":"治愈","count":591}],"infobox":[{"key":"中文名","value":"葬送的芙莉莲"},{"key":"别名","value":[{"v":"FRIEREN"}]},{"key":"作画","value":"アベツカサ"},{"key":"原作","value":"山田鐘人"},{"key":"出版社","value":"小学館"},{"key":"连载杂志","value":"週刊少年サンデー"},{"key":"版本:东立版","value":[{"k":"出版社","v":"東立出版社"}]}]}"#;

    async fn run(
        replies: Vec<Result<String>>,
        opts: &BangumiOptions,
        req: Lookup<'_>,
    ) -> (Result<Metadata>, Vec<String>) {
        let http = FakeHttp::new(replies);
        (lookup(&http, opts, &req).await, http.requests())
    }

    #[tokio::test]
    async fn search_direct_fetch_errors_and_urls() {
        let opt = |cn, lim| BangumiOptions {
            prefer_chinese: cn,
            tag_limit: lim,
        };
        let req = |q, s, u| Lookup {
            query: q,
            source_url: s,
            subject_url: u,
        };
        let body = format!(r#"{{"data":[{SUBJECT}],"total":1}}"#);
        let (res, reqs) = run(
            vec![Ok(body)],
            &opt(true, 2),
            req(Some("葬送的芙莉莲"), None, None),
        )
        .await;
        let m = res.unwrap();
        let want_req = r#"POST https://api.bgm.tv/v0/search/subjects?limit=1 {"filter":{"type":[1]},"keyword":"葬送的芙莉莲"}"#;
        assert_eq!(reqs, [want_req]);
        assert_eq!(
            m.summary.as_deref(),
            Some("故事从“冒险的结束”开始。\n后日谈奇幻作品！")
        );
        assert!(
            m.title.is_none() && m.source_url.as_deref() == Some("https://bgm.tv/subject/305429")
        );
        assert_eq!(
            join_tags(&m.tags),
            "series:葬送的芙莉莲|artist:アベツカサ|artist:山田鐘人|publisher:小学館|magazine:週刊少年サンデー|:旅行|:奇幻"
        );

        let (res, reqs) = run(
            vec![Ok(SUBJECT.into())],
            &opt(false, 10),
            req(Some("x"), Some("https://bgm.tv/subject/305429"), None),
        )
        .await;
        let m = res.unwrap();
        assert_eq!(reqs, ["GET https://api.bgm.tv/v0/subjects/305429"]);
        assert!(
            join_tags(&m.tags).starts_with("series:葬送のフリーレン|") && m.source_url.is_none()
        );

        let list = r#"{"id":1,"name":"作品","summary":null,"tags":null,"infobox":[{"key":"作者","value":[{"v":"作者甲"},{"v":"作者乙、作者丙"}]},{"key":"出版社","value":[{"k":"日本","v":"社甲"}]}]}"#;
        let m = run(
            vec![Ok(list.into())],
            &Default::default(),
            req(None, None, Some("https://bgm.tv/subject/1")),
        )
        .await
        .0
        .unwrap();
        assert_eq!(
            join_tags(&m.tags),
            "series:作品|artist:作者甲|artist:作者乙|artist:作者丙|publisher:社甲"
        );
        assert_eq!(m.summary, None);

        for (replies, r, kind) in [
            (
                vec![Ok(r#"{"data":[]}"#.into())],
                req(Some("x"), None, None),
                "NotFound",
            ),
            (
                vec![Err(Error::Status(404))],
                req(None, None, Some("https://bgm.tv/subject/1")),
                "NotFound",
            ),
            (
                vec![],
                req(None, None, Some("https://example.org/subject/1")),
                "GalleryUrl",
            ),
            (vec![], Lookup::default(), "NotFound"),
        ] {
            let err = run(replies, &Default::default(), r).await.0.unwrap_err();
            assert!(format!("{err:?}").starts_with(kind), "{err:?}");
        }
        assert_eq!(subject_id("https://bgm.tv/subject/305429"), Some(305429));
        assert_eq!(subject_id("bangumi.tv/subject/305429/ep"), Some(305429));
        assert_eq!(subject_id("https://example.org/bgm.tv/subject/1"), None);
        assert_eq!(subject_id("https://bgm.tv/person/1"), None);
    }
}
