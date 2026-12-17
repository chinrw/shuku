//! 在 E-Hentai 或 ExHentai 上找到归档对应的画廊，取标题和标签。查找顺序和选项照
//! LRR 的 E-Hentai 元数据插件（2.6）和 ETagCN（2.5.3）：已知画廊地址、封面 SHA-1、
//! 标题里的画廊 ID、标题文字。

use crate::{
    Error, Metadata, Result,
    http::{Client, Http},
    json_arr, json_str, parse_host_url, parse_tag, push_tag, resolve_id,
    translate::Translations,
    unescape_html,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use shuku_store::Tag;
use std::sync::OnceLock;

const API_URL: &str = "https://api.e-hentai.org/api.php";
const EH: &str = "e-hentai.org";
const EX: &str = "exhentai.org";
const HOSTS: &[&str] = &[EH, EX, "g.e-hentai.org", "www.e-hentai.org"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EhOptions {
    /// 在 ExHentai 上搜索。要有能访问 ExHentai 的登录 cookie。
    pub exhentai: bool,
    /// 搜索时限定的语言，例如 `chinese`。E-Hentai 的限制使日语不能用。
    pub language: String,
    /// 先用封面图的 SHA-1 搜索，找不到再按标题。
    pub use_thumbnail: bool,
    /// 标题里有 `[数字]` 时先按画廊 ID 搜索。
    pub search_gid: bool,
    /// 有日文标题时用日文标题。
    pub japanese_title: bool,
    /// 另加上传者和发布时间两个标签。
    pub extra_tags: bool,
    /// 也搜索已经被删除的画廊。
    pub expunged: bool,
}

impl Default for EhOptions {
    fn default() -> Self {
        Self {
            exhentai: false,
            language: String::new(),
            use_thumbnail: true,
            search_gid: false,
            japanese_title: false,
            extra_tags: false,
            expunged: false,
        }
    }
}

/// E-Hentai 的登录 cookie，和 LRR 的 E-Hentai 登录插件的四个参数一样。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cookies {
    pub ipb_member_id: String,
    pub ipb_pass_hash: String,
    /// 可选，有它不用 ExHentai 也能看被隐藏的画廊。
    pub star: String,
    /// 可选，有它在欧美以外的 IP 上也能访问 ExHentai。
    pub igneous: String,
}

impl Cookies {
    pub fn is_set(&self) -> bool {
        !self.ipb_member_id.trim().is_empty() && !self.ipb_pass_hash.trim().is_empty()
    }

    /// `Cookie` 请求头的值。没有登录信息时为 `None`，和 LRR 一样连 `nw` 也不带。
    fn header(&self) -> Option<String> {
        if !self.is_set() {
            return None;
        }
        let mut pairs = vec![
            format!("ipb_member_id={}", self.ipb_member_id.trim()),
            format!("ipb_pass_hash={}", self.ipb_pass_hash.trim()),
        ];
        for (name, val) in [("star", &self.star), ("igneous", &self.igneous)] {
            if !val.trim().is_empty() {
                pairs.push(format!("{name}={}", val.trim()));
            }
        }
        // 跳过“内容警告”页，直接拿到画廊链接。
        pairs.push("nw=1".into());
        Some(pairs.join("; "))
    }
}

/// 只给 E-Hentai 用的客户端，每个请求都带登录 cookie。
pub fn client(cookies: &Cookies) -> Result<Client> {
    Client::new(cookies.header().map(|c| (reqwest::header::COOKIE, c)))
}

#[derive(Debug, Default)]
pub struct Lookup<'a> {
    pub title: &'a str,
    pub tags: &'a [Tag],
    pub source_url: Option<&'a str>,
    pub gallery_url: Option<&'a str>,
    pub cover_hash: Option<&'a str>,
}

#[derive(Debug)]
pub struct Found {
    pub metadata: Metadata,
    /// E-Hentai 提示请求太频繁了，下一次之前应该多等一会儿。
    pub slow_down: bool,
}

/// 文件内容的 SHA-1。E-Hentai 的以图搜图比对的就是原图文件的 SHA-1。
pub fn image_hash(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 找画廊、取元数据。`translations` 不为空时把标签译成中文（ETagCN 命名空间写法）。
pub async fn lookup(
    http: &impl Http,
    options: &EhOptions,
    lookup: &Lookup<'_>,
    translations: Option<&Translations>,
) -> Result<Found> {
    let domain = if options.exhentai { EX } else { EH };
    let mut slow_down = false;
    let known = resolve_id(lookup.gallery_url, lookup.source_url, parse_gallery_url)?;
    let (site, gallery, has_source) = match known {
        Some((site, id, token)) => (site, (id, token), lookup.gallery_url.is_none()),
        None => match tag_gallery_url(lookup.tags) {
            Some((site, id, token)) => (site, (id, token), false),
            None => {
                let mut found = None;
                for url in search_urls(domain, options, lookup) {
                    let page = parse_search(&http.get(&url).await?)?;
                    slow_down |= page.slow_down;
                    if let Some(g) = page.gallery {
                        found = Some(g);
                        break;
                    }
                    if page.slow_down {
                        return Err(Error::Throttled);
                    }
                }
                (domain, found.ok_or(Error::NotFound)?, false)
            }
        },
    };
    let req = json!({"method": "gdata", "gidlist": [[gallery.0, gallery.1]], "namespace": 1});
    let mut metadata = gallery_metadata(
        &http.post_json(API_URL, &req).await?,
        options,
        translations.is_some(),
    )?;
    if let Some(tr) = translations {
        metadata.tags = metadata.tags.iter().map(|t| tr.translate(t)).collect();
    }
    if !has_source {
        metadata.source_url = Some(format!("https://{site}/g/{}/{}/", gallery.0, gallery.1));
    }
    Ok(Found {
        metadata,
        slow_down,
    })
}

fn parse_gallery_url(raw: &str) -> Option<(&'static str, u64, String)> {
    let url = parse_host_url(raw, HOSTS, "g")?;
    let site = if url.host_str() == Some(EX) { EX } else { EH };
    let mut seg = url.path_segments()?.skip(1);
    let (id, tok) = (seg.next()?.parse().ok()?, seg.next()?);
    (!tok.is_empty() && tok.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| (site, id, tok.to_lowercase()))
}

/// 画廊地址里的 ID 和 token，只认 E-Hentai / ExHentai 主机。
pub fn gallery_id(url: &str) -> Option<(u64, String)> {
    parse_gallery_url(url).map(|(_, id, tok)| (id, tok))
}

/// Resolve a full `(gid, token)` pair from either `source_url` or a `source:` tag.
pub fn known_gallery(source_url: Option<&str>, tags: &[Tag]) -> Option<(u64, String)> {
    source_url
        .and_then(parse_gallery_url)
        .or_else(|| tag_gallery_url(tags))
        .map(|(_, id, tok)| (id, tok))
}

fn tag_gallery_url(tags: &[Tag]) -> Option<(&'static str, u64, String)> {
    tags.iter()
        .filter(|t| t.namespace.eq_ignore_ascii_case("source"))
        .find_map(|t| parse_gallery_url(&t.value))
}

/// Extract a numeric gallery ID from an E-Hentai / ExHentai `/g/<gid>` URL even without a token.
fn parse_gallery_gid(raw: &str) -> Option<u64> {
    parse_host_url(raw, HOSTS, "g")?
        .path_segments()?
        .nth(1)?
        .parse::<u64>()
        .ok()
        .filter(|&id| id > 0)
}

fn parse_positive_gid(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    (!trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()))
        .then(|| trimmed.parse::<u64>().ok().filter(|&id| id > 0))
        .flatten()
}

fn lookup_gid(lookup: &Lookup<'_>, search_title_gid: bool) -> Option<String> {
    if let Some(gid) = lookup.source_url.and_then(parse_gallery_gid) {
        return Some(gid.to_string());
    }
    for tag in lookup.tags {
        if tag.namespace.eq_ignore_ascii_case("source")
            && let Some(gid) = parse_gallery_gid(&tag.value)
        {
            return Some(gid.to_string());
        }
        if (tag.namespace.eq_ignore_ascii_case("gid")
            || tag.namespace.eq_ignore_ascii_case("eh_gid"))
            && let Some(gid) = parse_positive_gid(&tag.value)
        {
            return Some(gid.to_string());
        }
    }
    search_title_gid
        .then(|| title_gid(lookup.title).map(str::to_owned))
        .flatten()
}

fn search_urls(domain: &str, options: &EhOptions, lookup: &Lookup<'_>) -> Vec<String> {
    let base = format!("https://{domain}/");
    let mut urls = Vec::new();
    // Search by gallery ID before cover-hash lookup so metadata IDs and `search_gid` take priority.
    if let Some(gid) = lookup_gid(lookup, options.search_gid) {
        urls.push(format!("{base}?f_search={}", encode(&format!("gid:{gid}"))));
    }
    if options.use_thumbnail
        && let Some(hash) = lookup.cover_hash
    {
        urls.push(format!("{base}?f_shash={hash}&fs_similar=on&fs_covers=on"));
    }
    let mut url = format!(
        "{base}?advsearch=1&f_sfu=on&f_sft=on&f_sfl=on&f_search={}",
        encode(&format!("\"{}\"", lookup.title))
    );
    if let Some(artist) = lookup
        .tags
        .iter()
        .find(|t| matches!(t.namespace.as_str(), "artist" | "艺术家"))
        .map(|t| t.value.as_str())
        .filter(|a| a.is_ascii())
    {
        url.push('+');
        url.push_str(&encode(&format!("artist:{artist}")));
    }
    if !options.language.is_empty() {
        url.push('+');
        url.push_str(&encode(&format!("language:{}", options.language)));
    }
    if options.expunged {
        url.push_str("&f_sh=on");
    }
    urls.push(url);
    urls
}

fn encode(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

fn title_gid(title: &str) -> Option<&str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\[([0-9]+)\]").expect("固定的正则"));
    re.captures(title)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

pub(crate) struct SearchPage {
    pub(crate) gallery: Option<(u64, String)>,
    pub(crate) slow_down: bool,
}

fn ban_or_throttle(text: &str) -> Option<Error> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("your ip address has been") {
        Some(Error::Banned)
    } else if lower.contains("you are opening") {
        Some(Error::Throttled)
    } else {
        None
    }
}

pub(crate) fn parse_search(body: &str) -> Result<SearchPage> {
    if body.trim().is_empty() {
        return Err(Error::EmptyPage);
    }
    if matches!(ban_or_throttle(body), Some(Error::Banned)) {
        return Err(Error::Banned);
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r#"<a href="https?://e(?:x|-)hentai\.org/g/([0-9]+)/([0-9a-z]+)/?"[^>]*>\s*<div class="[^"]*\bglink\b"#)
            .expect("固定的正则")
    });
    let gallery = re
        .captures(body)
        .and_then(|c| Some((c[1].parse().ok()?, c[2].to_owned())));
    Ok(SearchPage {
        gallery,
        slow_down: matches!(ban_or_throttle(body), Some(Error::Throttled)),
    })
}

fn check_api_error(value: &Value) -> Result<()> {
    match value.get("error").and_then(Value::as_str) {
        Some(err) => Err(ban_or_throttle(err).unwrap_or_else(|| Error::Api(err.into()))),
        None => Ok(()),
    }
}

/// 把 API 的 gdata 回复变成元数据。空响应、封禁和限速绝不降级成 `Error::Api`。
pub(crate) fn gallery_metadata(
    response: &str,
    options: &EhOptions,
    chinese: bool,
) -> Result<Metadata> {
    if response.trim().is_empty() {
        return Err(Error::EmptyPage);
    }
    let value: Value = match serde_json::from_str(response) {
        Ok(v) => v,
        Err(err) => {
            return Err(ban_or_throttle(response).unwrap_or_else(|| Error::Api(err.to_string())));
        }
    };
    check_api_error(&value)?;
    let entry = json_arr(&value, "gmetadata")
        .first()
        .filter(|e| e.is_object())
        .ok_or_else(|| Error::Api("回复里没有画廊".into()))?;
    check_api_error(entry)?;
    let mut tags: Vec<Tag> = json_arr(entry, "tags")
        .iter()
        .filter_map(Value::as_str)
        .filter_map(parse_tag)
        .collect();
    let (cat, up, ts) = if chinese {
        ("reclass", "上传者", "时间戳")
    } else {
        ("category", "uploader", "timestamp")
    };
    push_tag(&mut tags, cat, &json_str(entry, "category").to_lowercase());
    if options.extra_tags {
        push_tag(&mut tags, up, json_str(entry, "uploader"));
        push_tag(&mut tags, ts, json_str(entry, "posted"));
    }
    // 先反转义再 trim，避免 `&#32;`/`&nbsp;` 产出空白标题。
    let clean = |k| {
        let s = unescape_html(json_str(entry, k));
        (!s.trim().is_empty()).then(|| s.trim().to_owned())
    };
    let title = if options.japanese_title {
        clean("title_jpn").or_else(|| clean("title"))
    } else {
        clean("title")
    };
    Ok(Metadata {
        title,
        tags,
        ..Metadata::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        http::fake::FakeHttp,
        test_util::{join_tags, tag},
    };

    const API: &str = r#"{"gmetadata":[{"gid":123,"token":"abcdef0123","title":"Title &amp; More","title_jpn":"タイトル","category":"Doujinshi","uploader":"someone","posted":"1600000000","tags":["language:chinese","female:big breasts","other"]}]}"#;
    const RESULT: &str = r#"<table class="itg gltc"><tr><td class="gl3c glname"><a href="https://exhentai.org/g/123/abcdef0123/"><div class="glink">Title</div></a>"#;
    const NONE: &str = "<p>No hits found</p>";

    async fn run(
        replies: &[&str],
        opts: &EhOptions,
        r: &Lookup<'_>,
        tr: Option<&Translations>,
    ) -> (Result<Found>, Vec<String>) {
        let http = FakeHttp::ok(replies);
        (lookup(&http, opts, r, tr).await, http.requests())
    }

    fn by_url(u: &str) -> Lookup<'_> {
        Lookup {
            gallery_url: Some(u),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn lookup_flows_and_translation() {
        let r = Lookup {
            title: "w",
            source_url: Some("https://e-hentai.org/g/123/abcdef0123/"),
            ..Default::default()
        };
        let (res, reqs) = run(&[API], &Default::default(), &r, None).await;
        let m = res.unwrap().metadata;
        assert_eq!(m.title.as_deref(), Some("Title & More"));
        assert_eq!(
            join_tags(&m.tags),
            "language:chinese|female:big breasts|:other|category:doujinshi"
        );
        assert!(
            m.source_url.is_none()
                && reqs.len() == 1
                && reqs[0].contains(r#""gidlist":[[123,"abcdef0123"]]"#)
        );

        let tags = [tag("artist", "some artist")];
        let opts = EhOptions {
            exhentai: true,
            extra_tags: true,
            japanese_title: true,
            language: "chinese".into(),
            ..Default::default()
        };
        let r = Lookup {
            title: "A Title",
            tags: &tags,
            cover_hash: Some("0123abcd"),
            ..Default::default()
        };
        let (res, reqs) = run(&[NONE, RESULT, API], &opts, &r, None).await;
        let m = res.unwrap().metadata;
        assert_eq!(
            reqs[0],
            "GET https://exhentai.org/?f_shash=0123abcd&fs_similar=on&fs_covers=on"
        );
        assert_eq!(
            reqs[1],
            "GET https://exhentai.org/?advsearch=1&f_sfu=on&f_sft=on&f_sfl=on&f_search=%22A+Title%22+artist%3Asome+artist+language%3Achinese"
        );
        assert_eq!(m.title.as_deref(), Some("タイトル"));
        assert_eq!(
            m.source_url.as_deref(),
            Some("https://exhentai.org/g/123/abcdef0123/")
        );
        assert!(join_tags(&m.tags).ends_with("|uploader:someone|timestamp:1600000000"));

        let tr_db = r#"{"data":[{"namespace":"female","frontMatters":{"name":"女性"},"data":{"big breasts":{"name":"巨乳"}}},{"namespace":"reclass","frontMatters":{"name":"重新分类"},"data":{"doujinshi":{"name":"同人志"}}}]}"#;
        let tr = Translations::from_json(tr_db.as_bytes()).unwrap();
        let r = by_url("https://e-hentai.org/g/123/abcdef0123/?ref=exhentai.org");
        let opts = EhOptions {
            extra_tags: true,
            ..Default::default()
        };
        let m = run(&[API], &opts, &r, Some(&tr)).await.0.unwrap().metadata;
        assert_eq!(
            join_tags(&m.tags),
            "language:chinese|女性:巨乳|:other|重新分类:同人志|上传者:someone|时间戳:1600000000"
        );
        assert_eq!(
            m.source_url.as_deref(),
            Some("https://e-hentai.org/g/123/abcdef0123/")
        );
    }

    #[tokio::test]
    async fn error_handling_and_helpers() {
        let no_thumb = EhOptions {
            use_thumbnail: false,
            ..Default::default()
        };
        let t_req = Lookup {
            title: "t",
            ..Default::default()
        };
        for (page, exp) in [
            ("", "空页面"),
            ("Your IP address has been temporarily banned", "封禁"),
            (NONE, "没有找到"),
        ] {
            assert!(
                run(&[page], &no_thumb, &t_req, None)
                    .await
                    .0
                    .unwrap_err()
                    .to_string()
                    .contains(exp)
            );
        }
        let g = by_url("https://e-hentai.org/g/1/aaaa/");
        for (body, kind) in [
            ("", "EmptyPage"),
            ("  \n", "EmptyPage"),
            ("Your IP address has been temporarily banned", "Banned"),
            (r#"{"error":"Your IP address has been banned"}"#, "Banned"),
            ("You are opening pages too fast", "Throttled"),
            (r#"{"error":"You are opening pages too fast"}"#, "Throttled"),
            (
                r#"{"gmetadata":[{"gid":1,"error":"Key missing, or incorrect key provided."}]}"#,
                "Api",
            ),
        ] {
            let err = run(&[body], &Default::default(), &g, None)
                .await
                .0
                .unwrap_err();
            assert!(format!("{err:?}").starts_with(kind), "{body} => {err:?}");
        }
        let err = run(
            &[],
            &Default::default(),
            &by_url("https://example.org/"),
            None,
        )
        .await
        .0
        .unwrap_err();
        assert!(matches!(err, Error::GalleryUrl(_)));
        let cover = Lookup {
            title: "t",
            cover_hash: Some("abc"),
            ..Default::default()
        };
        let (res, reqs) = run(
            &["You are opening pages too fast"],
            &Default::default(),
            &cover,
            None,
        )
        .await;
        assert!(matches!(res.unwrap_err(), Error::Throttled) && reqs.len() == 1);

        let good_u = "https://e-hentai.org/g/123/abcdef0123/|http://exhentai.org/g/123/abcdef0123|exhentai.org/g/123/abcdef0123/?p=1|https://g.e-hentai.org/g/123/abcdef0123/";
        let bad_u = "https://example.org/e-hentai.org/g/123/abc/|https://example.org/?u=https://e-hentai.org/g/123/abc/|https://e-hentai.org.example.org/g/123/abc/|https://e-hentai.org/s/123/abc/|https://e-hentai.org/g/abc/def/|ftp://e-hentai.org/g/123/abc/";
        for u in good_u.split('|') {
            assert_eq!(gallery_id(u), Some((123, "abcdef0123".into())), "{u}");
        }
        for u in bad_u.split('|') {
            assert_eq!(gallery_id(u), None, "{u}");
        }
        let opts = EhOptions {
            use_thumbnail: false,
            search_gid: true,
            expunged: true,
            ..Default::default()
        };
        let urls = search_urls(
            EH,
            &opts,
            &Lookup {
                title: "Title [1234567]",
                ..Default::default()
            },
        );
        assert!(
            urls[0] == "https://e-hentai.org/?f_search=gid%3A1234567"
                && urls[1].ends_with("&f_sh=on")
        );

        let page = parse_search(&format!("You are opening pages too fast {RESULT}")).unwrap();
        assert!(page.slow_down && page.gallery == Some((123, "abcdef0123".into())));
        let ck = |id: &str, h: &str, s: &str, i: &str| Cookies {
            ipb_member_id: id.into(),
            ipb_pass_hash: h.into(),
            star: s.into(),
            igneous: i.into(),
        };
        assert!(Cookies::default().header().is_none() && !ck(" ", "x", "", "").is_set());
        assert_eq!(
            ck(" 1 ", "hash", " ", "ig").header().as_deref(),
            Some("ipb_member_id=1; ipb_pass_hash=hash; igneous=ig; nw=1")
        );
        assert_eq!(
            unescape_html("A &amp; B &#039;C&#x27; &unknown; & D"),
            "A & B 'C' &unknown; & D"
        );
        let jpn = EhOptions {
            japanese_title: true,
            ..Default::default()
        };
        let blank_t = r#"{"gmetadata":[{"title":"&#32;","title_jpn":"&nbsp;","tags":null}]}"#;
        assert_eq!(gallery_metadata(blank_t, &jpn, false).unwrap().title, None);
        assert_eq!(
            image_hash(b"abc"),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }

    #[tokio::test]
    async fn metadata_source_tags_and_gid_priority() {
        // Full E-Hentai URL in a `source:` tag hits gdata directly even when `source_url` is another site.
        let source_tags = [tag("source", "exhentai.org/g/123/abcdef0123/")];
        assert_eq!(
            known_gallery(
                Some("https://www.dlsite.com/maniax/work/=/product_id/RJ1.html"),
                &source_tags
            ),
            Some((123, "abcdef0123".into()))
        );
        let r = Lookup {
            title: "Other Title",
            tags: &source_tags,
            source_url: Some("https://www.dlsite.com/maniax/work/=/product_id/RJ1.html"),
            cover_hash: Some("deadbeef"),
            ..Default::default()
        };
        let (res, reqs) = run(&[API], &Default::default(), &r, None).await;
        let m = res.unwrap().metadata;
        assert_eq!(reqs.len(), 1);
        assert!(reqs[0].contains(r#""gidlist":[[123,"abcdef0123"]]"#));
        assert_eq!(
            m.source_url.as_deref(),
            Some("https://exhentai.org/g/123/abcdef0123/")
        );

        // Tokenless E-Hentai URL in `source_url`, `source:` tag, or `gid:`/`eh_gid:` tag triggers gid search
        // ahead of thumbnail lookup even when `search_gid` is false.
        let default_opts = EhOptions::default();
        let tokenless_src = search_urls(
            EH,
            &default_opts,
            &Lookup {
                title: "Title",
                source_url: Some("https://e-hentai.org/g/789012/"),
                cover_hash: Some("0123abcd"),
                ..Default::default()
            },
        );
        assert_eq!(
            tokenless_src[0],
            "https://e-hentai.org/?f_search=gid%3A789012"
        );
        assert_eq!(
            tokenless_src[1],
            "https://e-hentai.org/?f_shash=0123abcd&fs_similar=on&fs_covers=on"
        );

        let tokenless_tag = [tag("source", "e-hentai.org/g/456789")];
        let from_source_tag = search_urls(
            EH,
            &default_opts,
            &Lookup {
                title: "Title",
                tags: &tokenless_tag,
                cover_hash: Some("0123abcd"),
                ..Default::default()
            },
        );
        assert_eq!(
            from_source_tag[0],
            "https://e-hentai.org/?f_search=gid%3A456789"
        );

        for ns in ["gid", "eh_gid"] {
            let gid_tags = [tag(ns, " 654321 ")];
            let urls = search_urls(
                EH,
                &default_opts,
                &Lookup {
                    title: "Title",
                    tags: &gid_tags,
                    cover_hash: Some("0123abcd"),
                    ..Default::default()
                },
            );
            assert_eq!(
                urls[0], "https://e-hentai.org/?f_search=gid%3A654321",
                "{ns}"
            );
        }

        // Plain numeric `source:` tag (could belong to another site) must not trigger E-Hentai gid search.
        let ambiguous_source = [tag("source", "123456")];
        let urls = search_urls(
            EH,
            &default_opts,
            &Lookup {
                title: "Title",
                tags: &ambiguous_source,
                cover_hash: Some("0123abcd"),
                ..Default::default()
            },
        );
        assert_eq!(
            urls[0],
            "https://e-hentai.org/?f_shash=0123abcd&fs_similar=on&fs_covers=on"
        );

        // When both `use_thumbnail` and `search_gid` are enabled, title `[gid]` runs before cover hash.
        let both = EhOptions {
            use_thumbnail: true,
            search_gid: true,
            ..Default::default()
        };
        let urls = search_urls(
            EH,
            &both,
            &Lookup {
                title: "Title [1234567]",
                cover_hash: Some("0123abcd"),
                ..Default::default()
            },
        );
        assert_eq!(urls[0], "https://e-hentai.org/?f_search=gid%3A1234567");
        assert_eq!(
            urls[1],
            "https://e-hentai.org/?f_shash=0123abcd&fs_similar=on&fs_covers=on"
        );
    }
}
