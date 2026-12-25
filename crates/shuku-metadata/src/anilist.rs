//! 在 AniList 上按系列找漫画条目，取作者、类型、标签和简介。接口文档：<https://docs.anilist.co/>。

use crate::{
    Error, Metadata, Result,
    http::{Client, Http, SharedHttp},
    json_arr, json_bool, json_opt_str, json_str, json_u64, non_empty, parse_host_id, push_tag,
    resolve_id, unescape_html,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const API: &str = "https://graphql.anilist.co";
const HOSTS: &[&str] = &["anilist.co", "www.anilist.co"];
const QUERY: &str = "query ($id: Int, $search: String) {
  Media(id: $id, search: $search, type: MANGA, sort: SEARCH_MATCH) {
    id siteUrl description(asHtml: false) genres
    title { romaji english native }
    tags { name rank isMediaSpoiler isGeneralSpoiler }
    staff(perPage: 25) { edges { role node { name { full native } } } }
  }
}";
const ARTIST_ROLES: &[&str] = &[
    "Story & Art",
    "Story",
    "Art",
    "Original Story",
    "Original Creator",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TitleLanguage {
    Romaji,
    English,
    #[default]
    Native,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnilistOptions {
    /// `series:` 标签用哪种标题，没有时依次退到罗马字、原名、英文。
    pub title: TitleLanguage,
    /// 作者名用原文（例如日文）写法，否则用罗马字。
    pub native_names: bool,
    /// 只要相关度（0 到 100）不低于这个值的标签。
    pub min_tag_rank: u8,
    /// 也要剧透标签。
    pub spoilers: bool,
}

impl Default for AnilistOptions {
    fn default() -> Self {
        Self {
            title: TitleLanguage::Native,
            native_names: true,
            min_tag_rank: 60,
            spoilers: false,
        }
    }
}

pub fn client() -> Result<Client> {
    Ok(client_with(&SharedHttp::new()?))
}

pub fn client_with(shared: &SharedHttp) -> Client {
    shared.with_header(None)
}

#[derive(Debug, Default)]
pub struct Lookup<'a> {
    pub query: Option<&'a str>,
    pub source_url: Option<&'a str>,
    pub media_url: Option<&'a str>,
}

pub async fn lookup(
    http: &impl Http,
    options: &AnilistOptions,
    lookup: &Lookup<'_>,
) -> Result<Metadata> {
    let known = resolve_id(lookup.media_url, lookup.source_url, media_id)?;
    let variables = match known {
        Some(id) => json!({ "id": id }),
        None => json!({ "search": lookup.query.ok_or(Error::NotFound)? }),
    };
    let req = json!({"query": QUERY, "variables": variables});
    let body = match http.post_json(API, &req).await {
        Err(Error::Status(404)) => return Err(Error::NotFound),
        res => res?,
    };
    let root: Value = serde_json::from_str(&body)
        .map_err(|e| Error::Api(format!("AniList 的回复无法解析：{e}")))?;
    if let Some(err) = json_arr(&root, "errors").first() {
        let status = json_u64(err, "status").and_then(|s| u16::try_from(s).ok());
        let msg = json_opt_str(err, "message").unwrap_or("AniList 返回错误");
        return Err(match status {
            Some(404) => Error::NotFound,
            Some(429) => Error::Throttled,
            Some(s @ (401 | 403 | 500..)) => Error::Status(s),
            _ => Error::Api(msg.into()),
        });
    }
    let media = root
        .pointer("/data/Media")
        .filter(|v| v.is_object())
        .ok_or(Error::NotFound)?;
    let mut metadata = media_metadata(media, options)?;
    if known.is_some() && lookup.media_url.is_none() {
        metadata.source_url = None;
    }
    Ok(metadata)
}

/// `https://anilist.co/manga/118586/...` 这样的条目地址里的 ID。
pub fn media_id(url: &str) -> Option<u64> {
    parse_host_id(url, HOSTS, "manga")
}

pub(crate) fn media_metadata(media: &Value, options: &AnilistOptions) -> Result<Metadata> {
    let id = json_u64(media, "id").ok_or_else(|| Error::Api("AniList 的回复缺少条目 ID".into()))?;
    let mut tags = Vec::new();
    let title_of = |k| media.get("title").and_then(|t| json_opt_str(t, k));
    let (romaji, english, native) = (title_of("romaji"), title_of("english"), title_of("native"));
    let pref = match options.title {
        TitleLanguage::Romaji => romaji,
        TitleLanguage::English => english,
        TitleLanguage::Native => native,
    };
    if let Some(series) = [pref, romaji, native, english]
        .into_iter()
        .find_map(non_empty)
    {
        push_tag(&mut tags, "series", series);
    }
    for edge in media
        .pointer("/staff/edges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let role = json_str(edge, "role")
            .split(" (")
            .next()
            .unwrap_or("")
            .trim();
        if !ARTIST_ROLES.contains(&role) {
            continue;
        }
        let native = edge.pointer("/node/name/native").and_then(Value::as_str);
        let full = edge.pointer("/node/name/full").and_then(Value::as_str);
        let (a, b) = if options.native_names {
            (native, full)
        } else {
            (full, native)
        };
        if let Some(name) = non_empty(a).or_else(|| non_empty(b)) {
            push_tag(&mut tags, "artist", name);
        }
    }
    for g in json_arr(media, "genres").iter().filter_map(Value::as_str) {
        push_tag(&mut tags, "genre", g);
    }
    for t in json_arr(media, "tags") {
        let Some(name) = json_opt_str(t, "name") else {
            continue;
        };
        let rank = json_u64(t, "rank").unwrap_or(0);
        let spoiler = json_bool(t, "isMediaSpoiler") || json_bool(t, "isGeneralSpoiler");
        if rank >= u64::from(options.min_tag_rank) && (options.spoilers || !spoiler) {
            push_tag(&mut tags, "", name);
        }
    }
    let summary = json_opt_str(media, "description")
        .map(plain_text)
        .filter(|s| !s.is_empty());
    let source_url = non_empty(json_opt_str(media, "siteUrl"))
        .filter(|u| !u.contains(char::is_whitespace))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://anilist.co/manga/{id}"));
    Ok(Metadata {
        title: None,
        summary,
        tags,
        source_url: Some(source_url),
        volume: None,
    })
}

/// 简介里有 `<br>`、`<i>` 这类标签，转成纯文本。
pub(crate) fn plain_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            text.push_str(&rest[start..]);
            rest = "";
            break;
        };
        if rest[start + 1..start + end]
            .trim()
            .as_bytes()
            .get(..2)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"br"))
        {
            text.push('\n');
        }
        rest = &rest[start + end + 1..];
    }
    text.push_str(rest);
    let text = unescape_html(&text);
    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines().map(str::trim_end) {
        if !(line.trim().is_empty() && lines.last().is_none_or(|l| l.trim().is_empty())) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{http::fake::FakeHttp, test_util::join_tags};

    const MEDIA: &str = r#"{"data":{"Media":{"id":118586,"siteUrl":"https://anilist.co/manga/118586","description":"The adventure is over.\n<br><br>\nElf mage <i>Frieren</i> &amp; friends.<br><br>\n(Source: VIZ Media)","genres":["Adventure","Fantasy"],"title":{"romaji":"Sousou no Frieren","english":"Frieren: Beyond Journey’s End","native":"葬送のフリーレン"},"tags":[{"name":"Magic","rank":96,"isMediaSpoiler":false,"isGeneralSpoiler":false},{"name":"Time Skip","rank":84,"isMediaSpoiler":false,"isGeneralSpoiler":true},{"name":"Iyashikei","rank":40,"isMediaSpoiler":false,"isGeneralSpoiler":false}],"staff":{"edges":[{"role":"Story","node":{"name":{"full":"Kanehito Yamada","native":"山田鐘人"}}},{"role":"Art","node":{"name":{"full":"Tsukasa Abe","native":"アベツカサ"}}},{"role":"Translator (English)","node":{"name":{"full":"Someone","native":null}}}]}}}}"#;

    async fn run(
        reply: Result<String>,
        opts: &AnilistOptions,
        q: Option<&str>,
        u: Option<&str>,
    ) -> (Result<Metadata>, Vec<String>) {
        let http = FakeHttp::new(vec![reply]);
        let r = Lookup {
            query: q,
            source_url: None,
            media_url: u,
        };
        (lookup(&http, opts, &r).await, http.requests())
    }

    #[tokio::test]
    async fn search_options_errors_and_urls() {
        let (res, reqs) = run(
            Ok(MEDIA.into()),
            &Default::default(),
            Some("Sousou no Frieren"),
            None,
        )
        .await;
        let m = res.unwrap();
        assert!(reqs[0].contains(r#""variables":{"search":"Sousou no Frieren"}"#));
        assert_eq!(
            join_tags(&m.tags),
            "series:葬送のフリーレン|artist:山田鐘人|artist:アベツカサ|genre:Adventure|genre:Fantasy|:Magic"
        );
        assert_eq!(
            m.summary.as_deref(),
            Some("The adventure is over.\n\nElf mage Frieren & friends.\n\n(Source: VIZ Media)")
        );
        assert_eq!(
            m.source_url.as_deref(),
            Some("https://anilist.co/manga/118586")
        );

        let opts = AnilistOptions {
            title: TitleLanguage::English,
            native_names: false,
            min_tag_rank: 30,
            spoilers: true,
        };
        let url = Some("https://anilist.co/manga/118586/Sousou-no-Frieren");
        let (res, reqs) = run(Ok(MEDIA.into()), &opts, None, url).await;
        let tags = join_tags(&res.unwrap().tags);
        assert!(
            reqs[0].contains(r#""variables":{"id":118586}"#)
                && tags.starts_with("series:Frieren: Beyond Journey’s End|")
        );
        assert!(
            tags.contains("artist:Kanehito Yamada")
                && tags.contains(":Time Skip")
                && tags.contains(":Iyashikei")
        );

        let sparse = r#"{"data":{"Media":{"id":7,"siteUrl":" ","description":null,"genres":null,"title":{"romaji":"R","english":null,"native":""},"tags":[{"name":"Magic","rank":null,"isMediaSpoiler":null,"isGeneralSpoiler":null}],"staff":{"edges":[{"role":"Story","node":{"name":{"full":"Kanehito Yamada","native":""}}}]}}}}"#;
        let opts = AnilistOptions {
            min_tag_rank: 0,
            ..Default::default()
        };
        let m = run(Ok(sparse.into()), &opts, Some("R"), None)
            .await
            .0
            .unwrap();
        assert_eq!(join_tags(&m.tags), "series:R|artist:Kanehito Yamada|:Magic");
        assert_eq!(m.source_url.as_deref(), Some("https://anilist.co/manga/7"));

        let gql = |s: u16| {
            Ok(format!(
                r#"{{"data":null,"errors":[{{"message":"e","status":{s}}}]}}"#
            ))
        };
        for (reply, exp) in [
            (Err(Error::Status(404)), "NotFound"),
            (gql(404), "NotFound"),
            (gql(429), "Throttled"),
            (gql(500), "Status(500)"),
            (gql(403), "Status(403)"),
        ] {
            let err = run(reply, &Default::default(), Some("x"), None)
                .await
                .0
                .unwrap_err();
            assert!(format!("{err:?}").contains(exp), "{err:?}");
        }
        assert_eq!(media_id("https://anilist.co/manga/118586/x"), Some(118586));
        assert_eq!(media_id("https://anilist.co/anime/1"), None);
        assert_eq!(media_id("https://example.org/anilist.co/manga/1"), None);
    }
}
