//! 用 EhTagTranslation 项目的 `db.text.json` 把 E-Hentai 的英文标签译成中文，
//! 代替 LRR 的 ETagCN 插件。命名空间按 `frontMatters.name` 译，值按同一命名空间下的条目译；
//! 同时支持对已是中文命名空间但值仍为英文的标签补译，并严格保持幂等性。

use crate::{Error, Result};
use serde::Deserialize;
use shuku_store::Tag;
use std::{
    collections::{HashMap, HashSet},
    net::{Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use url::{Host, Url};

/// Official EhTagTranslation latest release asset for `db.text.json`.
pub const DEFAULT_URL: &str =
    "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json";

const MAX_URL_CHARS: usize = 2000;
const MAX_REDIRECTS: usize = 10;
const TAG_LIMIT: usize = 500;

/// 载入后的翻译表，键都是小写。
#[derive(Debug, Default)]
pub struct Translations {
    namespaces: HashMap<String, Namespace>,
    /// 小写 `frontMatters.name` -> 对应的英文命名空间键，用于识别已是中文命名空间的标签。
    by_translated_name: HashMap<String, String>,
}

#[derive(Debug)]
struct Namespace {
    name: String,
    values: HashMap<String, String>,
    /// 该命名空间下所有规范译文值（精确大小写），防止循环映射或二次链式翻译破坏幂等性。
    translated_values: HashSet<String>,
}

impl Namespace {
    fn lookup_value(&self, ns_key: &str, raw_value: &str) -> Option<&str> {
        let lowered = raw_value.trim().to_lowercase();
        if let Some(found) = self.values.get(&lowered) {
            return Some(found.as_str());
        }
        // E-Hentai API returns space-separated categories ("artist cg", "image set", "game cg",
        // "asian porn") whereas EhTagTranslation's `reclass` keys omit spaces ("artistcg", ...).
        if ns_key == "reclass" && lowered.chars().any(char::is_whitespace) {
            let compact: String = lowered.chars().filter(|c| !c.is_whitespace()).collect();
            if let Some(found) = self.values.get(&compact) {
                return Some(found.as_str());
            }
        }
        None
    }
}

#[derive(Deserialize)]
struct Database {
    data: Vec<NamespaceEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NamespaceEntry {
    namespace: String,
    front_matters: NameEntry,
    #[serde(default)]
    data: HashMap<String, NameEntry>,
}

#[derive(Deserialize)]
struct NameEntry {
    name: String,
}

impl Translations {
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let database: Database = serde_json::from_slice(bytes)?;
        let mut namespaces = HashMap::new();
        let mut ordered_names = Vec::new();
        for entry in database.data {
            let key = entry.namespace.trim().to_lowercase();
            if key.is_empty() {
                continue;
            }
            let values: HashMap<String, String> = entry
                .data
                .into_iter()
                .filter_map(|(k, v)| {
                    let (k, v) = (k.trim().to_lowercase(), v.name.trim());
                    (!k.is_empty() && !v.is_empty()).then(|| (k, v.to_owned()))
                })
                .collect();
            let translated_values: HashSet<String> = values.values().cloned().collect();
            let name = entry.front_matters.name.trim().to_owned();
            if !name.is_empty() {
                ordered_names.push((name.to_lowercase(), key.clone()));
            }
            namespaces.insert(
                key,
                Namespace {
                    name,
                    values,
                    translated_values,
                },
            );
        }
        let mut by_translated_name = HashMap::new();
        for (name_lower, key) in ordered_names {
            if !namespaces.contains_key(&name_lower) {
                by_translated_name.entry(name_lower).or_insert(key);
            }
        }
        Ok(Self {
            namespaces,
            by_translated_name,
        })
    }

    /// 能译的值的总数，控制台用来确认数据库载入了。
    pub fn len(&self) -> usize {
        self.namespaces.values().map(|ns| ns.values.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 翻译单个标签：支持英文命名空间（如 `female:big breasts` → `女性:巨乳`）以及已是译文命名空间
    /// 但值尚未翻译的标签（如 `其他:ai generated` → `其他:AI生成`、`重新分类:artist cg` → `重新分类:画师CG`）。
    /// 没有命名空间或非 E-Hentai 命名空间的标签保持原样。严格满足幂等性：`translate(translate(t)) == translate(t)`。
    pub fn translate(&self, tag: &Tag) -> Tag {
        let ns_trimmed = tag.namespace.trim();
        if ns_trimmed.is_empty() {
            return tag.clone();
        }
        let ns_lower = ns_trimmed.to_lowercase();
        let (ns_key, ns, already_localized) =
            if let Some((key, ns)) = self.namespaces.get_key_value(&ns_lower) {
                let localized = ns.name.is_empty() || ns.name.to_lowercase() == ns_lower;
                (key.as_str(), ns, localized)
            } else if let Some(key) = self.by_translated_name.get(&ns_lower)
                && let Some(ns) = self.namespaces.get(key)
            {
                (key.as_str(), ns, true)
            } else {
                return tag.clone();
            };

        let namespace = if ns.name.is_empty() {
            tag.namespace.clone()
        } else {
            ns.name.clone()
        };

        let val_trimmed = tag.value.trim();
        if already_localized && ns.translated_values.contains(val_trimmed) {
            return Tag {
                namespace,
                value: val_trimmed.to_owned(),
            };
        }

        let value = ns
            .lookup_value(ns_key, val_trimmed)
            .map(str::to_owned)
            .unwrap_or_else(|| tag.value.clone());
        Tag { namespace, value }
    }

    /// Translate one tag while guaranteeing Shuku's tag-syntax invariants (trimmed non-empty
    /// value, no commas or control chars, no `:` in namespace, and total length <= 500 chars).
    /// Falls back to namespace-only translation when a localized value violates tag validation,
    /// preserving idempotency and avoiding silent tag drops downstream.
    pub fn translate_safe(&self, tag: &Tag) -> Tag {
        let translated = self.translate(tag);
        if is_valid_tag_syntax(&translated) {
            return translated;
        }
        let ns_only = Tag {
            namespace: translated.namespace,
            value: tag.value.clone(),
        };
        if is_valid_tag_syntax(&ns_only) {
            ns_only
        } else {
            tag.clone()
        }
    }
}

fn is_valid_tag_syntax(tag: &Tag) -> bool {
    if tag.value.trim().is_empty() || tag.value.trim() != tag.value {
        return false;
    }
    if tag.namespace.trim() != tag.namespace {
        return false;
    }
    if tag.namespace.contains(',') || tag.value.contains(',') {
        return false;
    }
    if tag.namespace.chars().any(char::is_control) || tag.value.chars().any(char::is_control) {
        return false;
    }
    if tag.namespace.contains(':') {
        return false;
    }
    let len = tag.value.chars().count()
        + if tag.namespace.is_empty() {
            0
        } else {
            tag.namespace.chars().count() + 1
        };
    len <= TAG_LIMIT
}

/// Successful download payload from a remote translation database URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFetch {
    pub bytes: Vec<u8>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Outcome of a conditional remote fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchOutcome {
    NotModified,
    Downloaded(RemoteFetch),
}

/// Validate a remote translation database URL: must be `https://`, contain no credentials or
/// whitespace/control chars, and target a public host (rejecting localhost, loopback, private,
/// link-local, CGNAT, and reserved addresses to prevent SSRF).
pub fn validate_remote_url(raw: &str) -> std::result::Result<Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("翻译库地址不能为空".into());
    }
    if trimmed.chars().count() > MAX_URL_CHARS {
        return Err(format!("翻译库地址不能超过 {MAX_URL_CHARS} 个字"));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("翻译库地址不能包含空白或控制字符".into());
    }
    let url = Url::parse(trimmed).map_err(|e| format!("翻译库地址格式无效：{e}"))?;
    if url.scheme() != "https" {
        return Err("翻译库地址必须使用 https://".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("翻译库地址不能包含用户名或密码".into());
    }
    match url.host() {
        Some(Host::Domain(domain)) => {
            let host = domain.trim_end_matches('.').to_ascii_lowercase();
            if host.is_empty()
                || host == "localhost"
                || host.ends_with(".localhost")
                || host.ends_with(".local")
                || host.ends_with(".internal")
                || host.ends_with(".home.arpa")
                || !host.contains('.')
            {
                return Err("翻译库地址不能指向本机或内网主机".into());
            }
        }
        Some(Host::Ipv4(ip)) => {
            if is_forbidden_ipv4(ip) {
                return Err("翻译库地址不能指向本机、私有或保留 IP 地址".into());
            }
        }
        Some(Host::Ipv6(ip)) => {
            if is_forbidden_ipv6(ip) {
                return Err("翻译库地址不能指向本机、私有或保留 IP 地址".into());
            }
        }
        None => return Err("翻译库地址缺少主机名".into()),
    }
    Ok(url)
}

fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_unspecified()
        || o[0] == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        // Shared Address Space / CGNAT (100.64.0.0/10, incl. Tailscale).
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        // Benchmarking (198.18.0.0/15).
        || (o[0] == 198 && matches!(o[1], 18 | 19))
        // Reserved (240.0.0.0/4).
        || o[0] >= 240
}

fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(v4);
    }
    let s = ip.segments();
    // IPv4-compatible legacy form `::/96` (excluding `::` and `::1` handled below).
    if s[0..6] == [0, 0, 0, 0, 0, 0]
        && let Some(v4) = ip.to_ipv4()
        && !ip.is_unspecified()
        && !ip.is_loopback()
    {
        return is_forbidden_ipv4(v4);
    }
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_multicast()
        // Unique Local Addresses (fc00::/7).
        || (s[0] & 0xfe00) == 0xfc00
        // Link-local unicast (fe80::/10) and deprecated site-local (fec0::/10).
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        // Discard-Only (100::/64) and Documentation (2001:db8::/32).
        || (s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0)
        || (s[0] == 0x2001 && s[1] == 0x0db8)
}

fn clean_header(value: Option<&reqwest::header::HeaderValue>) -> Option<String> {
    let text = value?.to_str().ok()?.trim();
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_owned())
}

/// Download a remote `db.text.json` with SSRF validation on the initial URL and every redirect,
/// proxy awareness via environment variables, timeout, conditional GET headers, and a hard byte cap.
pub async fn fetch_remote(
    url: &str,
    max_bytes: usize,
    timeout: Duration,
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> Result<FetchOutcome> {
    let validated = validate_remote_url(url).map_err(Error::GalleryUrl)?;
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("重定向次数过多");
        }
        if let Err(msg) = validate_remote_url(attempt.url().as_str()) {
            return attempt.error(msg);
        }
        attempt.follow()
    });
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .user_agent(crate::http::USER_AGENT)
        .redirect(policy)
        .build()?;
    let mut req = client.get(validated);
    if let Some(tag) = etag
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    {
        req = req.header(reqwest::header::IF_NONE_MATCH, tag);
    }
    if let Some(lm) = last_modified
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    {
        req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm);
    }
    let mut response = req.send().await?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(FetchOutcome::NotModified);
    }
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(Error::Throttled);
    }
    if !status.is_success() {
        return Err(Error::Status(status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|n| n > max_bytes as u64)
    {
        return Err(Error::Api("远程翻译库超过大小上限".into()));
    }
    let etag = clean_header(response.headers().get(reqwest::header::ETAG));
    let last_modified = clean_header(response.headers().get(reqwest::header::LAST_MODIFIED));
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(Error::Api("远程翻译库超过大小上限".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(FetchOutcome::Downloaded(RemoteFetch {
        bytes,
        etag,
        last_modified,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::tag;

    const DATABASE: &str = r#"{"head":{},"version":6,"data":[
        {"namespace":"rows","frontMatters":{"name":"行名","key":"rows"},"data":{"female":{"name":"女性","intro":""}}},
        {"namespace":" female ","frontMatters":{"name":"女性","key":"female"},"data":{" big breasts ":{"name":"巨乳","intro":"","links":""}}},
        {"namespace":"reclass","frontMatters":{"name":"重新分类"},"data":{"doujinshi":{"name":"同人志"},"artistcg":{"name":"画师CG"},"imageset":{"name":"图集"},"gamecg":{"name":"游戏CG"},"cosplay":{"name":"Cosplay"}}}
    ]}"#;

    const FULL_DATABASE: &str = r#"{"head":{},"version":7,"data":[
        {"namespace":"rows","frontMatters":{"name":"内容索引"},"data":{"female":{"name":"女性"}}},
        {"namespace":"female","frontMatters":{"name":"女性"},"data":{"big breasts":{"name":"巨乳"},"sole female":{"name":"唯一女性"}}},
        {"namespace":"male","frontMatters":{"name":"男性"},"data":{"sole male":{"name":"唯一男性"}}},
        {"namespace":"artist","frontMatters":{"name":"艺术家"},"data":{"eixen":{"name":"EIXIN"},"eixin":{"name":"Eixen"},"mmchair":{"name":"MM"},"mm":{"name":"えむえむ"},"qblade":{"name":"blade"},"blade":{"name":"BLADE"}}},
        {"namespace":"group","frontMatters":{"name":"团队"},"data":{"circle a":{"name":"社团A"}}},
        {"namespace":"parody","frontMatters":{"name":"原作"},"data":{"original":{"name":"原创"}}},
        {"namespace":"character","frontMatters":{"name":"角色"},"data":{"alice":{"name":"爱丽丝"}}},
        {"namespace":"language","frontMatters":{"name":"语言"},"data":{"chinese":{"name":"汉语"},"translated":{"name":"翻译"}}},
        {"namespace":"mixed","frontMatters":{"name":"混合"},"data":{"ffm threesome":{"name":"女男女3P"}}},
        {"namespace":"other","frontMatters":{"name":"其他"},"data":{"ai generated":{"name":"AI生成"},"full color":{"name":"全彩"},"3d":{"name":"3D"}}},
        {"namespace":"cosplayer","frontMatters":{"name":"Coser"},"data":{"enako":{"name":"Enako"}}},
        {"namespace":"reclass","frontMatters":{"name":"重新分类"},"data":{"doujinshi":{"name":"同人志"},"artistcg":{"name":"画师CG"},"imageset":{"name":"图集"},"gamecg":{"name":"游戏CG"},"asianporn":{"name":"亚洲色情"},"cosplay":{"name":"Cosplay"}}}
    ]}"#;

    #[test]
    fn known_namespaces_and_values_are_translated() {
        let tr = Translations::from_json(DATABASE.as_bytes()).unwrap();
        assert_eq!(tr.len(), 7);
        for ((ns, val), (ens, eval)) in [
            (("female", "Big Breasts"), ("女性", "巨乳")),
            (("reclass", "doujinshi"), ("重新分类", "同人志")),
            (("reclass", "artist cg"), ("重新分类", "画师CG")),
            (("重新分类", "artist cg"), ("重新分类", "画师CG")),
            (("重新分类", "image set"), ("重新分类", "图集")),
            (("重新分类", "game cg"), ("重新分类", "游戏CG")),
            (("重新分类", "cosplay"), ("重新分类", "Cosplay")),
            (("female", "unknown"), ("女性", "unknown")),
            (("uploader", "someone"), ("uploader", "someone")),
            (("", "plain"), ("", "plain")),
        ] {
            let out = tr.translate(&tag(ns, val));
            assert_eq!(out, tag(ens, eval), "{ns}:{val}");
            assert_eq!(tr.translate(&out), out, "idempotency failed for {ns}:{val}");
        }
        assert!(Translations::from_json(b"{}").is_err());
        assert!(Translations::from_json(b"not json").is_err());
    }

    #[test]
    fn translates_chinese_namespaces_preserves_non_eh_and_is_strictly_idempotent() {
        let tr = Translations::from_json(FULL_DATABASE.as_bytes()).unwrap();

        // English namespaces -> Chinese namespace + value.
        for ((ns, val), (ens, eval)) in [
            (("female", "big breasts"), ("女性", "巨乳")),
            (("male", "sole male"), ("男性", "唯一男性")),
            (("group", "circle a"), ("团队", "社团A")),
            (("parody", "original"), ("原作", "原创")),
            (("character", "alice"), ("角色", "爱丽丝")),
            (("language", "chinese"), ("语言", "汉语")),
            (("mixed", "ffm threesome"), ("混合", "女男女3P")),
            (("other", "ai generated"), ("其他", "AI生成")),
            (("cosplayer", "enako"), ("Coser", "Enako")),
            (("cosplayer", "unknown_coser"), ("Coser", "unknown_coser")),
            (("reclass", "Asian Porn"), ("重新分类", "亚洲色情")),
            // Already-translated Chinese namespaces with untranslated English values.
            (("其他", "ai generated"), ("其他", "AI生成")),
            (("其他", "full color"), ("其他", "全彩")),
            (("其他", "3d"), ("其他", "3D")),
            (("女性", "big breasts"), ("女性", "巨乳")),
            (("男性", "sole male"), ("男性", "唯一男性")),
            (("重新分类", "artist cg"), ("重新分类", "画师CG")),
            (("语言", "chinese"), ("语言", "汉语")),
            (("混合", "ffm threesome"), ("混合", "女男女3P")),
            (("原作", "original"), ("原作", "原创")),
            (("角色", "alice"), ("角色", "爱丽丝")),
            (("团队", "circle a"), ("团队", "社团A")),
            (("coser", "enako"), ("Coser", "Enako")),
            // Already-Chinese tags stay untouched.
            (("其他", "AI生成"), ("其他", "AI生成")),
            (("其他", "未收录中文值"), ("其他", "未收录中文值")),
            // Non-EH namespaces stay completely untouched.
            (
                ("source", "https://exhentai.org/g/1/a/"),
                ("source", "https://exhentai.org/g/1/a/"),
            ),
            (("18comic_id", "12345"), ("18comic_id", "12345")),
            (("18comic", "tag"), ("18comic", "tag")),
            (("uploader", "someone"), ("uploader", "someone")),
            (("timestamp", "1700000000"), ("timestamp", "1700000000")),
            (("series", "original"), ("series", "original")),
            (("event", "C100"), ("event", "C100")),
            (("来源", "jm"), ("来源", "jm")),
            (("格式", "单行本"), ("格式", "单行本")),
            (("题材", "校园"), ("题材", "校园")),
            (("", "big breasts"), ("", "big breasts")),
        ] {
            let first = tr.translate(&tag(ns, val));
            assert_eq!(first, tag(ens, eval), "first translate of {ns}:{val}");
            let second = tr.translate(&first);
            assert_eq!(
                second, first,
                "idempotency failed for {ns}:{val} -> {first:?}"
            );
        }

        // Upstream 2-cycles & chained aliases must remain strictly idempotent!
        for (ns, val, expected_val) in [
            ("artist", "eixen", "EIXIN"),
            ("artist", "eixin", "Eixen"),
            ("艺术家", "EIXIN", "EIXIN"),
            ("艺术家", "Eixen", "Eixen"),
            ("artist", "mmchair", "MM"),
            ("艺术家", "MM", "MM"),
            ("artist", "qblade", "blade"),
            ("艺术家", "blade", "blade"),
        ] {
            let first = tr.translate(&tag(ns, val));
            assert_eq!(first, tag("艺术家", expected_val), "cycle case {ns}:{val}");
            assert_eq!(tr.translate(&first), first, "cycle idempotency {ns}:{val}");
        }
    }

    #[test]
    fn validates_remote_translation_urls_and_blocks_ssrf() {
        assert!(validate_remote_url(DEFAULT_URL).is_ok());
        assert!(validate_remote_url("https://cdn.example.com/db.text.json").is_ok());
        assert!(validate_remote_url("https://1.1.1.1/db.text.json").is_ok());
        assert!(validate_remote_url("https://[2606:4700:4700::1111]/db.text.json").is_ok());

        for bad in [
            "",
            "   ",
            "http://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
            "file:///etc/passwd",
            "ftp://example.com/db.text.json",
            "https://user:pass@example.com/db.text.json",
            "https://localhost/db.text.json",
            "https://sub.localhost/db.text.json",
            "https://printer.local/db.text.json",
            "https://service.internal/db.text.json",
            "https://intranet/db.text.json",
            "https://127.0.0.1/db.text.json",
            "https://127.1.2.3:8443/db.text.json",
            "https://0.0.0.0/db.text.json",
            "https://10.0.0.1/db.text.json",
            "https://172.16.0.1/db.text.json",
            "https://192.168.0.231:3002/db.text.json",
            "https://169.254.169.254/latest/meta-data/",
            "https://100.64.0.1/db.text.json",
            "https://198.18.0.1/db.text.json",
            "https://[::1]/db.text.json",
            "https://[fe80::1]/db.text.json",
            "https://[fc00::1]/db.text.json",
            "https://[fd12:3456::1]/db.text.json",
            "https://[::ffff:127.0.0.1]/db.text.json",
            "https://[::ffff:192.168.0.1]/db.text.json",
            "https://example.com/db.text.json\nX-Injected: 1",
            "https://example.com/db text.json",
        ] {
            assert!(
                validate_remote_url(bad).is_err(),
                "expected URL to be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn translate_safe_falls_back_to_namespace_only_on_invalid_syntax() {
        let json = r#"{
            "data": [
                {
                    "namespace": "female",
                    "frontMatters": {"name": "女性"},
                    "data": {
                        "comma tag": {"name": "甲,乙"},
                        "ctrl tag": {"name": "甲\n乙"},
                        "ok tag": {"name": "正常"}
                    }
                },
                {
                    "namespace": "badns",
                    "frontMatters": {"name": "含:冒号"},
                    "data": {
                        "v": {"name": "译文"}
                    }
                }
            ]
        }"#;
        let tr = Translations::from_json(json.as_bytes()).unwrap();
        let comma = tr.translate_safe(&tag("female", "comma tag"));
        assert_eq!(comma, tag("女性", "comma tag"));
        assert_eq!(tr.translate_safe(&comma), comma);

        let ctrl = tr.translate_safe(&tag("female", "ctrl tag"));
        assert_eq!(ctrl, tag("女性", "ctrl tag"));
        assert_eq!(tr.translate_safe(&ctrl), ctrl);

        assert_eq!(
            tr.translate_safe(&tag("female", "ok tag")),
            tag("女性", "正常")
        );
        assert_eq!(tr.translate_safe(&tag("badns", "v")), tag("badns", "v"));
    }
}
