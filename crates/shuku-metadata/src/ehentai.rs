//! 在 E-Hentai 或 ExHentai 上找到归档对应的画廊，取标题和标签。查找顺序和选项照
//! LRR 的 E-Hentai 元数据插件（2.6）和 ETagCN（2.5.3）：已知画廊地址、封面 SHA-1、
//! 标题里的画廊 ID、标题文字。

use crate::{
    Error, Metadata, Result,
    ehentai_match::{CandidateInfo, Selection, search_title_query, select_best},
    http::{Client, Http, SharedHttp},
    json_arr, json_str, parse_host_url, parse_tag, push_tag, resolve_id,
    translate::Translations,
    unescape_html,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use shuku_store::Tag;
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

pub use crate::ehentai_match::{MatchConfidence, MatchInfo, MatchSignals, ScoredCandidate};

const API_URL: &str = "https://api.e-hentai.org/api.php";
const EH: &str = "e-hentai.org";
const EX: &str = "exhentai.org";
const HOSTS: &[&str] = &[EH, EX, "g.e-hentai.org", "www.e-hentai.org"];
/// Maximum number of deduplicated search candidates fetched via batched `gdata` (E-Hentai API cap is 25).
const MAX_CANDIDATES: usize = 12;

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
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cookies {
    pub ipb_member_id: String,
    pub ipb_pass_hash: String,
    /// 可选，有它不用 ExHentai 也能看被隐藏的画廊。
    pub star: String,
    /// 可选，有它在欧美以外的 IP 上也能访问 ExHentai。
    pub igneous: String,
}

impl std::fmt::Debug for Cookies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mask = |s: &str| {
            if s.trim().is_empty() {
                "<unset>"
            } else {
                "<redacted>"
            }
        };
        f.debug_struct("Cookies")
            .field("ipb_member_id", &mask(&self.ipb_member_id))
            .field("ipb_pass_hash", &mask(&self.ipb_pass_hash))
            .field("star", &mask(&self.star))
            .field("igneous", &mask(&self.igneous))
            .finish()
    }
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
    Ok(client_with(&SharedHttp::new()?, cookies))
}

/// 复用共享连接池构造 E-Hentai 客户端，只附加本次请求的登录 cookie。
pub fn client_with(shared: &SharedHttp, cookies: &Cookies) -> Client {
    shared.with_header(cookies.header().map(|c| (reqwest::header::COOKIE, c)))
}

#[derive(Debug, Default)]
pub struct Lookup<'a> {
    pub title: &'a str,
    pub tags: &'a [Tag],
    pub source_url: Option<&'a str>,
    pub gallery_url: Option<&'a str>,
    pub cover_hash: Option<&'a str>,
    pub page_count: Option<u32>,
}

#[derive(Debug)]
pub struct Found {
    pub metadata: Metadata,
    /// E-Hentai 提示请求太频繁了，下一次之前应该多等一会儿。
    pub slow_down: bool,
    /// Confidence tier: `Direct` for reliable URL/source/gid, `High` or `NeedsReview` for inferred search.
    pub confidence: MatchConfidence,
    /// Structured candidate details and matching evidence for preview and agent/human review.
    pub match_info: MatchInfo,
}

/// 文件内容的 SHA-1。E-Hentai 的以图搜图比对的就是原图文件的 SHA-1。
pub fn image_hash(bytes: &[u8]) -> String {
    let mut h = Sha1Hasher::new();
    h.update(bytes);
    h.finalize_hex()
}

/// 流式 SHA-1 计算器（供单页散列接口在 O(1) 内存下同步计算 E-Hentai `f_shash`）。
#[derive(Default)]
pub struct Sha1Hasher(Sha1);

impl Sha1Hasher {
    pub fn new() -> Self {
        Self(Sha1::new())
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub fn finalize_hex(self) -> String {
        let mut s = String::with_capacity(40);
        for b in self.0.finalize() {
            use std::fmt::Write as _;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }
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

    // 1. Direct paths: explicit gallery URL or authoritative `source_url`.
    if let Some((site, id, token)) =
        resolve_id(lookup.gallery_url, lookup.source_url, parse_gallery_url)?
    {
        let has_source = lookup.gallery_url.is_none();
        return fetch_direct(
            http,
            site,
            (id, token),
            has_source,
            false,
            MatchConfidence::Direct,
            None,
            options,
            translations,
        )
        .await;
    }
    // Legacy `source:` tags are unverified leads (often historical/other-translation copies from
    // old workflows) and MUST NOT masquerade as confirmed current-version `Direct` matches.
    if let Some((site, id, token)) = tag_gallery_url(lookup.tags) {
        return fetch_direct(
            http,
            site,
            (id, token),
            false,
            false,
            MatchConfidence::NeedsReview,
            Some(
                "命中来自未审核的旧 source: 标签，不能自动当作已确认的当前版本，需人工复核".into(),
            ),
            options,
            translations,
        )
        .await;
    }

    // 2. Gallery ID lookup (`source_url` tokenless URL -> Direct; legacy tag or title `[gid]` -> NeedsReview).
    if let Some((gid_str, gid_origin)) = lookup_gid_with_origin(lookup, options.search_gid)
        && let Ok(wanted_gid) = gid_str.parse::<u64>()
    {
        let url = gid_search_url(domain, &gid_str);
        let page = parse_search_candidates(&http.get(&url).await?, MAX_CANDIDATES)?;
        slow_down |= page.slow_down;
        if let Some((id, token)) = page.galleries.into_iter().find(|(id, _)| *id == wanted_gid) {
            let (confidence, reason) = match gid_origin {
                GidOrigin::SourceUrl => (MatchConfidence::Direct, None),
                GidOrigin::LegacyTag => (
                    MatchConfidence::NeedsReview,
                    Some(
                        "命中来自未审核的旧来源/GID 标签，不能自动当作已确认的当前版本，需人工复核"
                            .into(),
                    ),
                ),
                GidOrigin::TitleGid => (
                    MatchConfidence::NeedsReview,
                    Some("命中来自标题中的画廊 ID，需人工复核是否为当前版本".into()),
                ),
            };
            return fetch_direct(
                http,
                domain,
                (id, token),
                false,
                slow_down,
                confidence,
                reason,
                options,
                translations,
            )
            .await;
        }
        if page.slow_down {
            return Err(Error::Throttled);
        }
    }

    // 3. Inferred multi-candidate search (no reliable source/URL/gid).
    let mut pool: Vec<(CandidateInfo, Metadata)> = Vec::new();
    let mut seen: HashMap<u64, usize> = HashMap::new();
    let mut attempted: HashSet<u64> = HashSet::new();

    if options.use_thumbnail
        && let Some(hash) = lookup.cover_hash
    {
        let url = cover_search_url(domain, hash);
        let page = parse_search_candidates(&http.get(&url).await?, MAX_CANDIDATES)?;
        slow_down |= page.slow_down;
        if !page.galleries.is_empty() {
            for (gid, _) in &page.galleries {
                attempted.insert(*gid);
            }
            let fetched = fetch_batch_gdata(
                http,
                domain,
                &page.galleries,
                true,
                false,
                options,
                translations.is_some(),
            )
            .await?;
            for entry in fetched {
                insert_pool_entry(&mut pool, &mut seen, entry);
            }
            let infos: Vec<_> = pool.iter().map(|(info, _)| info.clone()).collect();
            match select_best(lookup.title, lookup.tags, lookup.page_count, &infos) {
                Selection::Picked {
                    index,
                    confidence: MatchConfidence::High,
                    signals,
                    reason,
                    allow_cover_short_circuit: true,
                    candidates,
                } => {
                    return Ok(finalize_candidate(
                        pool.swap_remove(index),
                        slow_down,
                        MatchConfidence::High,
                        signals,
                        reason,
                        candidates,
                        translations,
                    ));
                }
                Selection::Picked {
                    index,
                    confidence,
                    signals,
                    reason,
                    candidates,
                    ..
                } if slow_down => {
                    return Ok(finalize_candidate(
                        pool.swap_remove(index),
                        slow_down,
                        confidence,
                        signals,
                        reason,
                        candidates,
                        translations,
                    ));
                }
                Selection::Uncertain { .. } if slow_down => return Err(Error::Throttled),
                _ => {}
            }
        } else if page.slow_down {
            return Err(Error::Throttled);
        }
    }

    if !slow_down {
        let url = title_search_url(domain, options, lookup);
        let page = parse_search_candidates(&http.get(&url).await?, MAX_CANDIDATES)?;
        slow_down |= page.slow_down;
        let mut new_batch = Vec::new();
        for (gid, tok) in page.galleries {
            if let Some(&idx) = seen.get(&gid) {
                pool[idx].0.from_title = true;
            } else if attempted.insert(gid) {
                new_batch.push((gid, tok));
                if new_batch.len() >= MAX_CANDIDATES {
                    break;
                }
            }
        }
        if !new_batch.is_empty() {
            let fetched = fetch_batch_gdata(
                http,
                domain,
                &new_batch,
                false,
                true,
                options,
                translations.is_some(),
            )
            .await?;
            for entry in fetched {
                insert_pool_entry(&mut pool, &mut seen, entry);
            }
        } else if pool.is_empty() && page.slow_down {
            return Err(Error::Throttled);
        }
    }

    if pool.is_empty() {
        return Err(Error::NotFound);
    }
    let infos: Vec<_> = pool.iter().map(|(info, _)| info.clone()).collect();
    match select_best(lookup.title, lookup.tags, lookup.page_count, &infos) {
        Selection::Picked {
            index,
            confidence,
            signals,
            reason,
            candidates,
            ..
        } => Ok(finalize_candidate(
            pool.swap_remove(index),
            slow_down,
            confidence,
            signals,
            reason,
            candidates,
            translations,
        )),
        Selection::Uncertain { reason, candidates } => Err(Error::Uncertain {
            reason,
            slow_down,
            candidates,
        }),
    }
}

fn insert_pool_entry(
    pool: &mut Vec<(CandidateInfo, Metadata)>,
    seen: &mut HashMap<u64, usize>,
    entry: (CandidateInfo, Metadata),
) {
    if let Some(&idx) = seen.get(&entry.0.gid) {
        pool[idx].0.from_cover |= entry.0.from_cover;
        pool[idx].0.from_title |= entry.0.from_title;
    } else {
        let idx = pool.len();
        seen.insert(entry.0.gid, idx);
        pool.push(entry);
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal direct gallery fetch helper"
)]
async fn fetch_direct(
    http: &impl Http,
    site: &'static str,
    gallery: (u64, String),
    has_source: bool,
    slow_down: bool,
    confidence: MatchConfidence,
    reason: Option<String>,
    options: &EhOptions,
    translations: Option<&Translations>,
) -> Result<Found> {
    let req = json!({"method": "gdata", "gidlist": [[gallery.0, gallery.1]], "namespace": 1});
    let raw = http.post_json(API_URL, &req).await?;
    let value = parse_gdata_json(&raw)?;
    let entry = json_arr(&value, "gmetadata")
        .first()
        .filter(|e| e.is_object())
        .ok_or_else(|| Error::Api("回复里没有画廊".into()))?;
    check_api_error(entry)?;
    let mut metadata = entry_metadata(entry, options, translations.is_some());
    let candidate_title = entry_title(entry, "title");
    let candidate_title_jpn = entry_title(entry, "title_jpn");
    let candidate_pages = json_u64_or_str(entry, "filecount")
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0);
    if let Some(tr) = translations {
        metadata.tags = metadata.tags.iter().map(|t| tr.translate_safe(t)).collect();
    }
    let candidate_url = format!("https://{site}/g/{}/{}/", gallery.0, gallery.1);
    if !has_source {
        metadata.source_url = Some(candidate_url.clone());
    }
    Ok(Found {
        metadata,
        slow_down,
        confidence,
        match_info: MatchInfo {
            confidence,
            candidate_url,
            candidate_title,
            candidate_title_jpn,
            candidate_pages,
            reason,
            signals: None,
            candidates: Vec::new(),
        },
    })
}

fn finalize_candidate(
    (info, mut metadata): (CandidateInfo, Metadata),
    slow_down: bool,
    confidence: MatchConfidence,
    signals: MatchSignals,
    reason: Option<String>,
    candidates: Vec<ScoredCandidate>,
    translations: Option<&Translations>,
) -> Found {
    if let Some(tr) = translations {
        metadata.tags = metadata.tags.iter().map(|t| tr.translate_safe(t)).collect();
    }
    let candidate_url = format!("https://{}/g/{}/{}/", info.site, info.gid, info.token);
    metadata.source_url = Some(candidate_url.clone());
    Found {
        metadata,
        slow_down,
        confidence,
        match_info: MatchInfo {
            confidence,
            candidate_url,
            candidate_title: info.title,
            candidate_title_jpn: info.title_jpn,
            candidate_pages: info.filecount,
            reason,
            signals: Some(signals),
            candidates,
        },
    }
}

async fn fetch_batch_gdata(
    http: &impl Http,
    site: &'static str,
    batch: &[(u64, String)],
    from_cover: bool,
    from_title: bool,
    options: &EhOptions,
    chinese: bool,
) -> Result<Vec<(CandidateInfo, Metadata)>> {
    let gidlist: Vec<Value> = batch.iter().map(|(id, tok)| json!([id, tok])).collect();
    let req = json!({"method": "gdata", "gidlist": gidlist, "namespace": 1});
    let response = http.post_json(API_URL, &req).await?;
    parse_batch_gdata(
        &response, site, batch, from_cover, from_title, options, chinese,
    )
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

/// Resolve a full `(gid, token)` pair ONLY from the archive's `source_url` (never from unverified
/// legacy `source:` tags, which may belong to historical versions or other translations).
pub fn known_gallery(source_url: Option<&str>, _tags: &[Tag]) -> Option<(u64, String)> {
    source_url
        .and_then(parse_gallery_url)
        .map(|(_, id, tok)| (id, tok))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GidOrigin {
    SourceUrl,
    LegacyTag,
    TitleGid,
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

fn lookup_gid_with_origin(
    lookup: &Lookup<'_>,
    search_title_gid: bool,
) -> Option<(String, GidOrigin)> {
    if let Some(gid) = lookup.source_url.and_then(parse_gallery_gid) {
        return Some((gid.to_string(), GidOrigin::SourceUrl));
    }
    for tag in lookup.tags {
        if tag.namespace.eq_ignore_ascii_case("source")
            && let Some(gid) = parse_gallery_gid(&tag.value)
        {
            return Some((gid.to_string(), GidOrigin::LegacyTag));
        }
    }
    for tag in lookup.tags {
        if (tag.namespace.eq_ignore_ascii_case("gid")
            || tag.namespace.eq_ignore_ascii_case("eh_gid"))
            && let Some(gid) = parse_positive_gid(&tag.value)
        {
            return Some((gid.to_string(), GidOrigin::LegacyTag));
        }
    }
    search_title_gid
        .then(|| title_gid(lookup.title).map(|g| (g.to_owned(), GidOrigin::TitleGid)))
        .flatten()
}

#[cfg(test)]
fn lookup_gid(lookup: &Lookup<'_>, search_title_gid: bool) -> Option<String> {
    lookup_gid_with_origin(lookup, search_title_gid).map(|(g, _)| g)
}

fn gid_search_url(domain: &str, gid: &str) -> String {
    format!(
        "https://{domain}/?f_search={}",
        encode(&format!("gid:{gid}"))
    )
}

fn cover_search_url(domain: &str, hash: &str) -> String {
    format!("https://{domain}/?f_shash={hash}&fs_similar=on&fs_covers=on")
}

fn title_search_url(domain: &str, options: &EhOptions, lookup: &Lookup<'_>) -> String {
    let base = format!("https://{domain}/");
    let query = search_title_query(lookup.title);
    let mut url = format!(
        "{base}?advsearch=1&f_sfu=on&f_sft=on&f_sfl=on&f_search={}",
        encode(&format!("\"{query}\""))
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
    url
}

#[cfg(test)]
fn search_urls(domain: &str, options: &EhOptions, lookup: &Lookup<'_>) -> Vec<String> {
    let mut urls = Vec::new();
    // Search by gallery ID before cover-hash lookup so metadata IDs and `search_gid` take priority.
    if let Some(gid) = lookup_gid(lookup, options.search_gid) {
        urls.push(gid_search_url(domain, &gid));
    }
    if options.use_thumbnail
        && let Some(hash) = lookup.cover_hash
    {
        urls.push(cover_search_url(domain, hash));
    }
    urls.push(title_search_url(domain, options, lookup));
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
    pub(crate) galleries: Vec<(u64, String)>,
    pub(crate) slow_down: bool,
}

/// Rate-limit or IP-ban signal detected in an E-Hentai/ExHentai HTTP response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamSignal {
    Ok,
    Throttled,
    Banned,
}

/// Inspect an E-Hentai/ExHentai HTTP response body for throttle or IP-ban signals so callers
/// can apply per-request backoff before sending any follow-up request.
///
/// For `api.php` JSON POST responses (`is_api_post == true`), inspects only top-level and
/// per-gallery `error` fields when valid JSON is returned (matching `INV-Q5`); non-JSON bodies
/// and HTML search pages fall back to raw text inspection.
pub fn inspect_response(is_api_post: bool, body: &str) -> UpstreamSignal {
    let from_err = |err: &Error| match err {
        Error::Banned => UpstreamSignal::Banned,
        Error::Throttled => UpstreamSignal::Throttled,
        _ => UpstreamSignal::Ok,
    };
    if is_api_post {
        match serde_json::from_str::<Value>(body) {
            Ok(value) => {
                if let Err(err) = check_api_error(&value) {
                    return from_err(&err);
                }
                let mut signal = UpstreamSignal::Ok;
                for entry in json_arr(&value, "gmetadata") {
                    if let Err(err) = check_api_error(entry) {
                        match from_err(&err) {
                            UpstreamSignal::Banned => return UpstreamSignal::Banned,
                            UpstreamSignal::Throttled => signal = UpstreamSignal::Throttled,
                            UpstreamSignal::Ok => {}
                        }
                    }
                }
                signal
            }
            Err(_) => ban_or_throttle(body).map_or(UpstreamSignal::Ok, |e| from_err(&e)),
        }
    } else {
        ban_or_throttle(body).map_or(UpstreamSignal::Ok, |e| from_err(&e))
    }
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

#[cfg(test)]
pub(crate) fn parse_search(body: &str) -> Result<SearchPage> {
    parse_search_candidates(body, MAX_CANDIDATES)
}

pub(crate) fn parse_search_candidates(body: &str, limit: usize) -> Result<SearchPage> {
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
    let mut seen = HashSet::new();
    let mut galleries = Vec::new();
    for caps in re.captures_iter(body) {
        if let Ok(id) = caps[1].parse::<u64>()
            && seen.insert(id)
        {
            galleries.push((id, caps[2].to_owned()));
            if galleries.len() >= limit {
                break;
            }
        }
    }
    Ok(SearchPage {
        galleries,
        slow_down: matches!(ban_or_throttle(body), Some(Error::Throttled)),
    })
}

fn check_api_error(value: &Value) -> Result<()> {
    match value.get("error").and_then(Value::as_str) {
        Some(err) => Err(ban_or_throttle(err).unwrap_or_else(|| Error::Api(err.into()))),
        None => Ok(()),
    }
}

fn parse_gdata_json(response: &str) -> Result<Value> {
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
    Ok(value)
}

fn entry_title(entry: &Value, key: &str) -> Option<String> {
    // Unescape before trimming so `&#32;` / `&nbsp;` never produce blank titles.
    let s = unescape_html(json_str(entry, key));
    (!s.trim().is_empty()).then(|| s.trim().to_owned())
}

fn json_u64_or_str(entry: &Value, key: &str) -> Option<u64> {
    let val = entry.get(key)?;
    val.as_u64()
        .or_else(|| val.as_str()?.trim().parse::<u64>().ok())
}

fn entry_metadata(entry: &Value, options: &EhOptions, chinese: bool) -> Metadata {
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
    let title = if options.japanese_title {
        entry_title(entry, "title_jpn").or_else(|| entry_title(entry, "title"))
    } else {
        entry_title(entry, "title")
    };
    Metadata {
        title,
        tags,
        ..Metadata::default()
    }
}

fn parse_batch_gdata(
    response: &str,
    site: &'static str,
    batch: &[(u64, String)],
    from_cover: bool,
    from_title: bool,
    options: &EhOptions,
    chinese: bool,
) -> Result<Vec<(CandidateInfo, Metadata)>> {
    let value = parse_gdata_json(response)?;
    let entries = json_arr(&value, "gmetadata");
    if entries.is_empty() {
        return Err(Error::Api("回复里没有画廊".into()));
    }
    let requested: HashMap<u64, &str> = batch.iter().map(|(id, tok)| (*id, tok.as_str())).collect();
    let mut seen_gids: HashSet<u64> = HashSet::with_capacity(entries.len());
    let mut out = Vec::with_capacity(entries.len());
    let mut last_err: Option<Error> = None;

    for (idx, entry) in entries.iter().enumerate() {
        if !entry.is_object() {
            continue;
        }
        if let Err(err) = check_api_error(entry) {
            if matches!(err, Error::Banned | Error::Throttled) || batch.len() == 1 {
                return Err(err);
            }
            last_err = Some(err);
            continue;
        }
        let Some(gid) = json_u64_or_str(entry, "gid").or_else(|| batch.get(idx).map(|(id, _)| *id))
        else {
            continue;
        };
        if !seen_gids.insert(gid) {
            continue;
        }
        let token = requested
            .get(&gid)
            .map(|t| (*t).to_owned())
            .or_else(|| {
                let raw = json_str(entry, "token").trim();
                (!raw.is_empty()).then(|| raw.to_ascii_lowercase())
            })
            .or_else(|| batch.get(idx).map(|(_, tok)| tok.clone()));
        let Some(token) = token else {
            continue;
        };
        let raw_tags: Vec<Tag> = json_arr(entry, "tags")
            .iter()
            .filter_map(Value::as_str)
            .filter_map(parse_tag)
            .collect();
        let filecount = json_u64_or_str(entry, "filecount")
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n > 0);
        let info = CandidateInfo {
            gid,
            token,
            site,
            title: entry_title(entry, "title"),
            title_jpn: entry_title(entry, "title_jpn"),
            filecount,
            tags: raw_tags,
            from_cover,
            from_title,
        };
        let metadata = entry_metadata(entry, options, chinese);
        out.push((info, metadata));
    }

    if out.is_empty() {
        return Err(last_err.unwrap_or_else(|| Error::Api("回复里没有画廊".into())));
    }
    Ok(out)
}

/// 把 API 的 gdata 回复变成元数据。空响应、封禁和限速绝不降级成 `Error::Api`。
#[cfg(test)]
pub(crate) fn gallery_metadata(
    response: &str,
    options: &EhOptions,
    chinese: bool,
) -> Result<Metadata> {
    let value = parse_gdata_json(response)?;
    let entry = json_arr(&value, "gmetadata")
        .first()
        .filter(|e| e.is_object())
        .ok_or_else(|| Error::Api("回复里没有画廊".into()))?;
    check_api_error(entry)?;
    Ok(entry_metadata(entry, options, chinese))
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

        let tags = [tag("artist", "some artist"), tag("language", "chinese")];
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
        assert!(page.slow_down && page.galleries.first() == Some(&(123, "abcdef0123".into())));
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
        // Legacy `source:` tags are unverified leads: `known_gallery` MUST NOT treat them as
        // confirmed current-version galleries, and `lookup` flags them `NeedsReview`.
        let source_tags = [tag("source", "exhentai.org/g/123/abcdef0123/")];
        assert_eq!(
            known_gallery(
                Some("https://www.dlsite.com/maniax/work/=/product_id/RJ1.html"),
                &source_tags
            ),
            None
        );
        assert_eq!(
            known_gallery(Some("https://exhentai.org/g/123/abcdef0123/"), &[]),
            Some((123, "abcdef0123".into()))
        );
        assert_eq!(
            known_gallery(Some("nogalleryinehentai"), &source_tags),
            None
        );
        let r = Lookup {
            title: "Other Title",
            tags: &source_tags,
            source_url: Some("https://www.dlsite.com/maniax/work/=/product_id/RJ1.html"),
            cover_hash: Some("deadbeef"),
            ..Default::default()
        };
        let (res, reqs) = run(&[API], &Default::default(), &r, None).await;
        let found = res.unwrap();
        assert_eq!(found.confidence, MatchConfidence::NeedsReview);
        assert!(found.match_info.reason.is_some());
        let m = found.metadata;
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

    fn html_rows(entries: &[(u64, &str, &str)]) -> String {
        let mut s = String::from(r#"<table class="itg gltc">"#);
        for (gid, tok, title) in entries {
            s.push_str(&format!(
                r#"<tr><td class="gl3c glname"><a href="https://exhentai.org/g/{gid}/{tok}/"><div class="glink">{title}</div></a></td></tr>"#
            ));
        }
        s.push_str("</table>");
        s
    }

    #[tokio::test]
    async fn repro_similar_cover_must_not_blindly_pick_wrong_first_hit() {
        let html = html_rows(&[
            (100, "aaaaaaaaaa", "[WrongCircle] Unrelated Book"),
            (
                200,
                "bbbbbbbbbb",
                "[CircleA (ArtistA)] Starlight Promise [Chinese]",
            ),
        ]);
        let batch_gdata = r#"{"gmetadata":[
            {"gid":100,"token":"aaaaaaaaaa","title":"[WrongCircle] Unrelated Book","title_jpn":"[別サークル] 無関係な本","category":"Doujinshi","filecount":"48","tags":["artist:other","language:japanese"]},
            {"gid":200,"token":"bbbbbbbbbb","title":"[CircleA (ArtistA)] Starlight Promise [Chinese]","title_jpn":"[CircleA (ArtistA)] 星空の約束 [中国翻訳]","category":"Doujinshi","filecount":"28","tags":["group:circlea","artist:artista","language:chinese","language:translated"]}
        ]}"#;
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };
        let r = Lookup {
            title: "[CircleA (ArtistA)] 星空の約束 [中国翻訳]",
            cover_hash: Some("0123abcd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, reqs) = run(&[&html, batch_gdata], &opts, &r, None).await;
        let found = res.expect("should select matching second candidate");
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/200/bbbbbbbbbb/")
        );
        assert_eq!(found.confidence, MatchConfidence::High);
        // Short-circuits on High confidence without an extra title search GET.
        assert_eq!(reqs.len(), 2);
        assert!(reqs[1].contains(r#"[100,"aaaaaaaaaa"]"#));
        assert!(reqs[1].contains(r#"[200,"bbbbbbbbbb"]"#));
    }

    #[tokio::test]
    async fn fallback_title_search_recovers_after_saturated_wrong_cover_hits_with_dedup() {
        // Fill cover search with MAX_CANDIDATES (12) wrong similar-cover hits + duplicates.
        let mut cover_entries: Vec<(u64, &str, &str)> = Vec::new();
        let mut cover_meta = Vec::new();
        for i in 1..=14u64 {
            cover_entries.push((1000 + i, "aaaaaaaaaa", "[Other] Unrelated"));
            if i <= MAX_CANDIDATES as u64 {
                cover_meta.push(format!(
                    r#"{{"gid":{},"token":"aaaaaaaaaa","title":"[Other] Unrelated {}","title_jpn":"[別] 無関係{}","category":"Doujinshi","filecount":"40","tags":["artist:other"]}}"#,
                    1000 + i, i, i
                ));
            }
        }
        // Duplicate the first gallery in HTML to verify HTML-level dedup too.
        cover_entries.insert(1, (1001, "aaaaaaaaaa", "[Other] Unrelated dup"));
        let cover_html = html_rows(&cover_entries);
        let cover_gdata = format!(r#"{{"gmetadata":[{}]}}"#, cover_meta.join(","));

        // Fallback title search includes already-attempted 1001 plus the real match 2000.
        let title_html = html_rows(&[
            (1001, "aaaaaaaaaa", "[Other] Unrelated"),
            (2000, "cccccccccc", "[CircleB] Moonlit Garden [Chinese]"),
        ]);
        let title_gdata = r#"{"gmetadata":[
            {"gid":2000,"token":"cccccccccc","title":"[CircleB] Moonlit Garden [Chinese]","title_jpn":"[CircleB] 月光の庭 [中国翻訳]","category":"Doujinshi","filecount":"32","tags":["group:circleb","language:chinese","language:translated"]}
        ]}"#;

        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };
        let r = Lookup {
            title: "(C103) [CircleB] 月光の庭 [中国翻訳]",
            cover_hash: Some("deadbeef"),
            page_count: Some(32),
            ..Default::default()
        };
        let (res, reqs) = run(
            &[&cover_html, &cover_gdata, &title_html, title_gdata],
            &opts,
            &r,
            None,
        )
        .await;
        let found = res.expect("title fallback should find matching gallery");
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/2000/cccccccccc/")
        );
        assert_eq!(found.confidence, MatchConfidence::High);
        assert_eq!(reqs.len(), 4);
        // Cover batch is capped at MAX_CANDIDATES (12) and deduplicated.
        assert!(!reqs[1].contains("1013"));
        // Title search strips brackets so E-Hentai receives the core title.
        assert!(reqs[2].contains("%22%E6%9C%88%E5%85%89%E3%81%AE%E5%BA%AD%22"));
        // Already-attempted gid 1001 is not re-requested in the second gdata POST.
        assert!(!reqs[3].contains("1001"));
        assert!(reqs[3].contains(r#"[2000,"cccccccccc"]"#));
    }

    #[tokio::test]
    async fn same_artist_different_volume_picks_matching_and_rejects_conflict() {
        let html = html_rows(&[
            (301, "aaaaaaaaaa", "[CircleX (AuthorX)] Night Tale Vol. 1"),
            (302, "bbbbbbbbbb", "[CircleX (AuthorX)] Night Tale Vol. 2"),
        ]);
        let batch_gdata = r#"{"gmetadata":[
            {"gid":301,"token":"aaaaaaaaaa","title":"[CircleX (AuthorX)] Night Tale Vol. 1","title_jpn":"[CircleX (AuthorX)] 夜物語 1","category":"Doujinshi","filecount":"24","tags":["artist:authorx","language:chinese"]},
            {"gid":302,"token":"bbbbbbbbbb","title":"[CircleX (AuthorX)] Night Tale Vol. 2","title_jpn":"[CircleX (AuthorX)] 夜物語 2","category":"Doujinshi","filecount":"26","tags":["artist:authorx","language:chinese"]}
        ]}"#;
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };
        let r_vol2 = Lookup {
            title: "[AuthorX] 夜物語2 [中国翻訳]",
            cover_hash: Some("11223344"),
            page_count: Some(26),
            ..Default::default()
        };
        let (res, _) = run(&[&html, batch_gdata], &opts, &r_vol2, None).await;
        let found = res.expect("should pick Vol. 2 over Vol. 1");
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/302/bbbbbbbbbb/")
        );
        assert_eq!(found.confidence, MatchConfidence::High);

        // When only Vol. 1 is returned for a Vol. 2 archive, reject as Uncertain instead of wrong volume.
        let only_vol1_html =
            html_rows(&[(301, "aaaaaaaaaa", "[CircleX (AuthorX)] Night Tale Vol. 1")]);
        let only_vol1_gdata = r#"{"gmetadata":[
            {"gid":301,"token":"aaaaaaaaaa","title":"[CircleX (AuthorX)] Night Tale Vol. 1","title_jpn":"[CircleX (AuthorX)] 夜物語 1","category":"Doujinshi","filecount":"26","tags":["artist:authorx","language:chinese"]}
        ]}"#;
        let (res, _) = run(
            &[&only_vol1_html, only_vol1_gdata, NONE],
            &opts,
            &r_vol2,
            None,
        )
        .await;
        assert!(matches!(res.unwrap_err(), Error::Uncertain { .. }));

        // Multi-part 上巻 vs 下巻 conflict is also rejected.
        let part_html = html_rows(&[(303, "cccccccccc", "[AuthorX] 蒼穹物語 上巻")]);
        let part_gdata = r#"{"gmetadata":[
            {"gid":303,"token":"cccccccccc","title":"[AuthorX] Sky Story Part 1","title_jpn":"[AuthorX] 蒼穹物語 上巻","category":"Doujinshi","filecount":"30","tags":["artist:authorx"]}
        ]}"#;
        let r_part2 = Lookup {
            title: "[AuthorX] 蒼穹物語 下巻",
            cover_hash: Some("11223344"),
            page_count: Some(30),
            ..Default::default()
        };
        let (res, _) = run(&[&part_html, part_gdata, NONE], &opts, &r_part2, None).await;
        assert!(matches!(res.unwrap_err(), Error::Uncertain { .. }));
    }

    #[tokio::test]
    async fn cross_language_same_work_requires_review_and_prefers_matching_language() {
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };
        // Local Chinese translated title has zero lexical overlap with Japanese original,
        // but creator + cover search + close page count (28 vs 29) independently corroborate it.
        let cover_html = html_rows(&[(401, "aaaaaaaaaa", "[CircleK (Kuro)] Midnight Tea")]);
        let cover_gdata = r#"{"gmetadata":[
            {"gid":401,"token":"aaaaaaaaaa","title":"[CircleK (Kuro)] Midnight Tea","title_jpn":"[CircleK (Kuro)] 真夜中の紅茶","category":"Doujinshi","filecount":"29","tags":["group:circlek","artist:kuro"]}
        ]}"#;
        let r = Lookup {
            title: "[CircleK (Kuro)] 午夜红茶物语 [某汉化组]",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(&[&cover_html, cover_gdata, NONE], &opts, &r, None).await;
        let found = res.expect("cross-language match must not be rejected as wrong");
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/401/aaaaaaaaaa/")
        );
        assert_eq!(found.confidence, MatchConfidence::NeedsReview);

        // When both Japanese raw and Chinese edition exist for the same work, prefer Chinese.
        let both_html = html_rows(&[
            (401, "aaaaaaaaaa", "[CircleK (Kuro)] Midnight Tea"),
            (402, "bbbbbbbbbb", "[CircleK (Kuro)] Midnight Tea [Chinese]"),
        ]);
        let both_gdata = r#"{"gmetadata":[
            {"gid":401,"token":"aaaaaaaaaa","title":"[CircleK (Kuro)] Midnight Tea","title_jpn":"[CircleK (Kuro)] 真夜中の紅茶","category":"Doujinshi","filecount":"28","tags":["group:circlek","artist:kuro"]},
            {"gid":402,"token":"bbbbbbbbbb","title":"[CircleK (Kuro)] Midnight Tea [Chinese]","title_jpn":"[CircleK (Kuro)] 真夜中の紅茶 [中国翻訳]","category":"Doujinshi","filecount":"28","tags":["group:circlek","artist:kuro","language:chinese","language:translated"]}
        ]}"#;
        let (res, _) = run(&[&both_html, both_gdata, NONE], &opts, &r, None).await;
        let found = res.expect("should prefer matching language edition");
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/402/bbbbbbbbbb/")
        );
        assert_eq!(found.confidence, MatchConfidence::NeedsReview);
    }

    #[tokio::test]
    async fn rejects_uncorroborated_fuzzy_cover_same_artist_only_page_conflict_and_ties() {
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };

        // 1. Fuzzy cover hit alone with unrelated title and creator -> Uncertain.
        let cover_only_html = html_rows(&[(501, "aaaaaaaaaa", "[Stranger] Completely Different")]);
        let cover_only_gdata = r#"{"gmetadata":[
            {"gid":501,"token":"aaaaaaaaaa","title":"[Stranger] Completely Different","title_jpn":"[別人] 全く別の本","category":"Doujinshi","filecount":"24","tags":["artist:stranger"]}
        ]}"#;
        let r = Lookup {
            title: "[MyArtist] 冬の記憶 [中国翻訳]",
            cover_hash: Some("55667788"),
            page_count: Some(24),
            ..Default::default()
        };
        let (res, _) = run(&[&cover_only_html, cover_only_gdata, NONE], &opts, &r, None).await;
        assert!(matches!(res.unwrap_err(), Error::Uncertain { .. }));

        // 2. Same artist alone from title search (no cover match, different title) -> Uncertain.
        let no_thumb = EhOptions {
            exhentai: true,
            use_thumbnail: false,
            ..Default::default()
        };
        let same_artist_html = html_rows(&[(502, "bbbbbbbbbb", "[MyArtist] Unrelated Summer")]);
        let same_artist_gdata = r#"{"gmetadata":[
            {"gid":502,"token":"bbbbbbbbbb","title":"[MyArtist] Unrelated Summer","title_jpn":"[MyArtist] 別の夏本","category":"Doujinshi","filecount":"24","tags":["artist:myartist","language:chinese"]}
        ]}"#;
        let (res, _) = run(&[&same_artist_html, same_artist_gdata], &no_thumb, &r, None).await;
        assert!(matches!(res.unwrap_err(), Error::Uncertain { .. }));

        // 3. Severe page-count mismatch (24p vs 180p omnibus) without exact title+creator -> Uncertain.
        let page_bad_html = html_rows(&[(503, "cccccccccc", "[MyArtist] 冬の記憶 完全版")]);
        let page_bad_gdata = r#"{"gmetadata":[
            {"gid":503,"token":"cccccccccc","title":"[MyArtist] Winter Memory Complete","title_jpn":"[MyArtist] 冬の記憶 完全版","category":"Doujinshi","filecount":"180","tags":["artist:myartist","language:chinese"]}
        ]}"#;
        let (res, _) = run(&[&page_bad_html, page_bad_gdata, NONE], &opts, &r, None).await;
        assert!(matches!(res.unwrap_err(), Error::Uncertain { .. }));

        // 4. Two indistinguishable tied candidates -> Uncertain (never arbitrary order pick).
        let tie_html = html_rows(&[
            (504, "dddddddddd", "[MyArtist] 冬の記憶 [中国翻訳]"),
            (505, "eeeeeeeeee", "[MyArtist] 冬の記憶 [中国翻訳]"),
        ]);
        let tie_gdata = r#"{"gmetadata":[
            {"gid":504,"token":"dddddddddd","title":"[MyArtist] Winter Memory [Chinese]","title_jpn":"[MyArtist] 冬の記憶 [中国翻訳]","category":"Doujinshi","filecount":"24","tags":["artist:myartist","language:chinese"]},
            {"gid":505,"token":"eeeeeeeeee","title":"[MyArtist] Winter Memory [Chinese]","title_jpn":"[MyArtist] 冬の記憶 [中国翻訳]","category":"Doujinshi","filecount":"24","tags":["artist:myartist","language:chinese"]}
        ]}"#;
        let (res, _) = run(&[&tie_html, tie_gdata, NONE], &opts, &r, None).await;
        assert!(matches!(res.unwrap_err(), Error::Uncertain { .. }));
    }

    #[tokio::test]
    async fn direct_sources_and_verified_gid_bypass_inferred_scoring() {
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };
        let unrelated_api = r#"{"gmetadata":[{"gid":777,"token":"abcdef0123","title":"Totally Different Title","title_jpn":"全く違う名前","category":"Doujinshi","filecount":"200","tags":["artist:someone"]}]}"#;

        // Explicit gallery_url -> Direct even when local title and page count differ completely.
        let r = Lookup {
            title: "Local Name",
            gallery_url: Some("https://exhentai.org/g/777/abcdef0123/"),
            cover_hash: Some("deadbeef"),
            page_count: Some(12),
            ..Default::default()
        };
        let (res, reqs) = run(&[unrelated_api], &opts, &r, None).await;
        let found = res.expect("explicit url must succeed directly");
        assert_eq!(found.confidence, MatchConfidence::Direct);
        assert_eq!(reqs.len(), 1);

        // Legacy `gid:` tag verifies matching gid=777 (ignoring wrong first link gid=999),
        // AND marks the result `NeedsReview` so an unverified tag never auto-applies as confirmed.
        let gid_tags = [tag("gid", "777")];
        let gid_html = html_rows(&[
            (999, "wrongtoken", "Wrong First Hit"),
            (777, "abcdef0123", "Exact Gid Hit"),
        ]);
        let r_gid = Lookup {
            title: "Local Name",
            tags: &gid_tags,
            cover_hash: Some("deadbeef"),
            page_count: Some(12),
            ..Default::default()
        };
        let (res, reqs) = run(&[&gid_html, unrelated_api], &opts, &r_gid, None).await;
        let found = res.expect("verified gid must return a reviewable candidate");
        assert_eq!(found.confidence, MatchConfidence::NeedsReview);
        assert!(found.match_info.reason.is_some());
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/777/abcdef0123/")
        );
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].contains("gid%3A777"));

        // Tokenless `source_url` (canonical field, not legacy tag) still resolves Direct.
        let r_src_gid = Lookup {
            title: "Local Name",
            source_url: Some("https://exhentai.org/g/777/"),
            cover_hash: Some("deadbeef"),
            page_count: Some(12),
            ..Default::default()
        };
        let (res_src, _) = run(&[&gid_html, unrelated_api], &opts, &r_src_gid, None).await;
        assert_eq!(res_src.unwrap().confidence, MatchConfidence::Direct);

        // Unmatched gid search (returns only wrong gid=999) does NOT pass as Direct.
        let wrong_gid_html = html_rows(&[(999, "wrongtoken", "Wrong First Hit")]);
        let (res, reqs) = run(&[&wrong_gid_html, NONE, NONE], &opts, &r_gid, None).await;
        assert!(matches!(res.unwrap_err(), Error::NotFound));
        assert_eq!(reqs.len(), 3);
    }

    #[tokio::test]
    async fn slow_down_and_partial_gdata_errors_preserve_contracts() {
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };
        let r = Lookup {
            title: "[CircleK (Kuro)] 午夜红茶物语 [某汉化组]",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };

        // Throttled warning alongside a NeedsReview cover match stops further search GETs and propagates slow_down.
        let throttled_html = format!(
            "You are opening pages too fast {}",
            html_rows(&[(401, "aaaaaaaaaa", "[CircleK (Kuro)] Midnight Tea")])
        );
        let gdata = r#"{"gmetadata":[
            {"gid":401,"token":"aaaaaaaaaa","title":"[CircleK (Kuro)] Midnight Tea","title_jpn":"[CircleK (Kuro)] 真夜中の紅茶","category":"Doujinshi","filecount":"29","tags":["group:circlek","artist:kuro"]}
        ]}"#;
        let (res, reqs) = run(&[&throttled_html, gdata], &opts, &r, None).await;
        let found = res.expect("valid throttled cover match should return with slow_down");
        assert!(found.slow_down);
        assert_eq!(found.confidence, MatchConfidence::NeedsReview);
        assert_eq!(reqs.len(), 2);

        // One broken gallery entry in a batch gdata response must not discard valid sibling candidates.
        let two_html = html_rows(&[
            (601, "aaaaaaaaaa", "Broken Entry"),
            (602, "bbbbbbbbbb", "[CircleK (Kuro)] Midnight Tea"),
        ]);
        let mixed_gdata = r#"{"gmetadata":[
            {"gid":601,"error":"Key missing, or incorrect key provided."},
            {"gid":602,"token":"bbbbbbbbbb","title":"[CircleK (Kuro)] Midnight Tea","title_jpn":"[CircleK (Kuro)] 真夜中の紅茶","category":"Doujinshi","filecount":"28","tags":["group:circlek","artist:kuro"]}
        ]}"#;
        let (res, _) = run(&[&two_html, mixed_gdata, NONE], &opts, &r, None).await;
        let found = res.expect("valid sibling in batch should survive partial entry error");
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/602/bbbbbbbbbb/")
        );
    }

    #[tokio::test]
    async fn repro_first_result_wrong_and_unverified_inferred_match() {
        let two_hits = concat!(
            r#"<table class="itg gltc">"#,
            r#"<tr><td class="gl3c glname"><a href="https://exhentai.org/g/101/aaaaaaaaaa/"><div class="glink">[OtherArtist] Unrelated Book</div></a></td></tr>"#,
            r#"<tr><td class="gl3c glname"><a href="https://exhentai.org/g/202/bbbbbbbbbb/"><div class="glink">[Circle (TargetArtist)] Exact Story Vol.2 [Chinese]</div></a></td></tr>"#,
            r#"</table>"#
        );
        let batch_api = r#"{"gmetadata":[
            {"gid":101,"token":"aaaaaaaaaa","title":"[OtherArtist] Unrelated Book","title_jpn":"[別作者] 無関係な本","category":"Doujinshi","filecount":"44","tags":["artist:otherartist","language:japanese"]},
            {"gid":202,"token":"bbbbbbbbbb","title":"[Circle (TargetArtist)] Exact Story Vol.2 [Chinese]","title_jpn":"[サークル (TargetArtist)] Exact Story 2 [中国翻訳]","category":"Doujinshi","filecount":"28","tags":["group:circle","artist:targetartist","language:chinese","language:translated"]}
        ]}"#;
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: false,
            ..Default::default()
        };
        let req = Lookup {
            title: "[Circle (TargetArtist)] Exact Story Vol.2 [Chinese]",
            ..Default::default()
        };
        let (res, _reqs) = run(&[two_hits, batch_api], &opts, &req, None).await;
        let m = res
            .expect("should select the better second candidate")
            .metadata;
        assert_eq!(
            m.source_url.as_deref(),
            Some("https://exhentai.org/g/202/bbbbbbbbbb/")
        );
    }

    #[tokio::test]
    async fn independent_review_p1_p2_p3_regressions() {
        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };

        // P1-1: Bracketed volumes `(2)` vs `(1)`, `(下)` vs `(上)`, simplified `前编`/`后编`, and
        // CJK-adjacent `Vol.2` vs `Vol. 1` must all reject as volume conflicts.
        for (local_title, cand_title, pages) in [
            (
                "[AuthorX] 夜物語 (2) [中国翻訳]",
                "[AuthorX] 夜物語 (1) [中国翻訳]",
                26,
            ),
            ("[AuthorX] 蒼穹物語 (下)", "[AuthorX] 蒼穹物語 (上)", 30),
            (
                "[AuthorX] 星空的约定物语 前编",
                "[AuthorX] 星空的约定物语 后编",
                30,
            ),
            (
                "[AuthorX] 星空的约定真夜物語Vol.2",
                "[AuthorX] 星空的约定真夜物語 Vol. 1",
                30,
            ),
        ] {
            let html = html_rows(&[(311, "aaaaaaaaaa", cand_title)]);
            let gdata = json!({"gmetadata":[{
                "gid": 311, "token": "aaaaaaaaaa", "title": cand_title, "title_jpn": cand_title,
                "category": "Doujinshi", "filecount": pages.to_string(), "tags": ["artist:authorx"]
            }]})
            .to_string();
            let req = Lookup {
                title: local_title,
                cover_hash: Some("aabbccdd"),
                page_count: Some(pages),
                ..Default::default()
            };
            let (res, _) = run(&[&html, &gdata, NONE], &opts, &req, None).await;
            assert!(
                matches!(res, Err(Error::Uncertain { .. })),
                "expected volume conflict for {local_title} vs {cand_title}, got {res:?}"
            );
        }

        // P1-2a: Global `options.language="chinese"` must not contaminate an untagged Japanese raw.
        let cn_opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            language: "chinese".into(),
            ..Default::default()
        };
        let jp_cn_html = html_rows(&[
            (605, "aaaaaaaaaa", "[CircleA (ArtistA)] 星空の約束"),
            (
                606,
                "bbbbbbbbbb",
                "[CircleA (ArtistA)] 星空の約束 [中国翻訳]",
            ),
        ]);
        let jp_cn_gdata = r#"{"gmetadata":[
            {"gid":605,"token":"aaaaaaaaaa","title":"[CircleA (ArtistA)] Starry Promise","title_jpn":"[CircleA (ArtistA)] 星空の約束","category":"Doujinshi","filecount":"28","tags":["group:circlea","artist:artista"]},
            {"gid":606,"token":"bbbbbbbbbb","title":"[CircleA (ArtistA)] Starry Promise [Chinese]","title_jpn":"[CircleA (ArtistA)] 星空の約束 [中国翻訳]","category":"Doujinshi","filecount":"30","tags":["group:circlea","artist:artista","language:chinese","language:translated"]}
        ]}"#;
        let raw_req = Lookup {
            title: "[CircleA (ArtistA)] 星空の約束",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(&[&jp_cn_html, jp_cn_gdata, NONE], &cn_opts, &raw_req, None).await;
        assert!(
            !matches!(&res, Ok(f) if f.metadata.source_url.as_deref() == Some("https://exhentai.org/g/606/bbbbbbbbbb/")),
            "untagged Japanese raw must never silently pick Chinese 606: {res:?}"
        );

        // P1-2b: Circle name containing "日本" must not override explicit `[中国翻訳]`.
        let circle_html = html_rows(&[
            (607, "aaaaaaaaaa", "[大日本帝国 (AuthorZ)] 星空の約束"),
            (
                608,
                "bbbbbbbbbb",
                "[大日本帝国 (AuthorZ)] 星空の約束 [中国翻訳]",
            ),
        ]);
        let circle_gdata = r#"{"gmetadata":[
            {"gid":607,"token":"aaaaaaaaaa","title":"[Dainippon (AuthorZ)] Starry Promise","title_jpn":"[大日本帝国 (AuthorZ)] 星空の約束","category":"Doujinshi","filecount":"28","tags":["artist:authorz"]},
            {"gid":608,"token":"bbbbbbbbbb","title":"[Dainippon (AuthorZ)] Starry Promise [Chinese]","title_jpn":"[大日本帝国 (AuthorZ)] 星空の約束 [中国翻訳]","category":"Doujinshi","filecount":"28","tags":["artist:authorz","language:chinese","language:translated"]}
        ]}"#;
        let circle_req = Lookup {
            title: "[大日本帝国 (AuthorZ)] 星空の約束 [中国翻訳]",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(&[&circle_html, circle_gdata], &opts, &circle_req, None).await;
        let found = res.expect("circle name must not trigger false Japanese language match");
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/608/bbbbbbbbbb/")
        );
        assert_eq!(found.confidence, MatchConfidence::High);

        // P1-3a: Cover hit from a different scanlation group `[汉化组A]` must not short-circuit;
        // title fallback discovers matching `[汉化组B]`.
        let group_a_html = html_rows(&[(
            603,
            "aaaaaaaaaa",
            "[CircleA (ArtistA)] 星空の約束 [汉化组A]",
        )]);
        let group_a_gdata = r#"{"gmetadata":[
            {"gid":603,"token":"aaaaaaaaaa","title":"[CircleA (ArtistA)] Starry Promise [Chinese]","title_jpn":"[CircleA (ArtistA)] 星空の約束 [汉化组A]","category":"Doujinshi","filecount":"28","tags":["group:circlea","artist:artista","language:chinese","language:translated"]}
        ]}"#;
        let group_b_html = html_rows(&[(
            604,
            "bbbbbbbbbb",
            "[CircleA (ArtistA)] 星空の約束 [汉化组B]",
        )]);
        let group_b_gdata = r#"{"gmetadata":[
            {"gid":604,"token":"bbbbbbbbbb","title":"[CircleA (ArtistA)] Starry Promise [Chinese]","title_jpn":"[CircleA (ArtistA)] 星空の約束 [汉化组B]","category":"Doujinshi","filecount":"28","tags":["group:circlea","artist:artista","language:chinese","language:translated"]}
        ]}"#;
        let group_req = Lookup {
            title: "[CircleA (ArtistA)] 星空の約束 [汉化组B]",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, reqs) = run(
            &[&group_a_html, group_a_gdata, &group_b_html, group_b_gdata],
            &opts,
            &group_req,
            None,
        )
        .await;
        let found = res.expect("title fallback must pick matching scanlator group B");
        assert_eq!(reqs.len(), 4);
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/604/bbbbbbbbbb/")
        );
        assert_eq!(found.confidence, MatchConfidence::High);

        // P1-3b: Spin-off suffix `番外編` must not auto-pick `High` for the main work.
        let extra_html = html_rows(&[(203, "aaaaaaaaaa", "[ArtistA] 魔法少女の日常 番外編")]);
        let extra_gdata = r#"{"gmetadata":[
            {"gid":203,"token":"aaaaaaaaaa","title":"[ArtistA] Magical Girl Daily Extra","title_jpn":"[ArtistA] 魔法少女の日常 番外編","category":"Doujinshi","filecount":"28","tags":["artist:artista"]}
        ]}"#;
        let main_req = Lookup {
            title: "[ArtistA] 魔法少女の日常",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(&[&extra_html, extra_gdata, NONE], &opts, &main_req, None).await;
        assert!(matches!(res, Err(Error::Uncertain { .. })));

        // P1-4: Bilingual gallery with `title: Part 1` and `title_jpn: 上巻` matches `Part 1` as High.
        let bilingual_html = html_rows(&[(315, "aaaaaaaaaa", "[AuthorX] Sky Story Part 1")]);
        let bilingual_gdata = r#"{"gmetadata":[
            {"gid":315,"token":"aaaaaaaaaa","title":"[AuthorX] Sky Story Part 1","title_jpn":"[AuthorX] 蒼穹物語 上巻","category":"Doujinshi","filecount":"30","tags":["artist:authorx"]}
        ]}"#;
        let part1_req = Lookup {
            title: "[AuthorX] Sky Story Part 1",
            cover_hash: Some("aabbccdd"),
            page_count: Some(30),
            ..Default::default()
        };
        let (res, _) = run(&[&bilingual_html, bilingual_gdata], &opts, &part1_req, None).await;
        let found = res.expect("bilingual Part 1 / 上巻 must not self-conflict");
        assert_eq!(found.confidence, MatchConfidence::High);
        assert_eq!(
            found.metadata.source_url.as_deref(),
            Some("https://exhentai.org/g/315/aaaaaaaaaa/")
        );

        // P1-5: Final title search with soft throttle returns Uncertain { slow_down: true }, NOT Throttled.
        let throttled_title_html = format!(
            "You are opening pages too fast {}",
            html_rows(&[(301, "aaaaaaaaaa", "[AuthorX] 夜物語 1")])
        );
        let vol1_gdata = r#"{"gmetadata":[
            {"gid":301,"token":"aaaaaaaaaa","title":"[AuthorX] Night Tale 1","title_jpn":"[AuthorX] 夜物語 1","category":"Doujinshi","filecount":"26","tags":["artist:authorx","language:chinese"]}
        ]}"#;
        let vol2_req = Lookup {
            title: "[AuthorX] 夜物語2 [中国翻訳]",
            cover_hash: Some("aabbccdd"),
            page_count: Some(26),
            ..Default::default()
        };
        let (res, _) = run(
            &[NONE, &throttled_title_html, vol1_gdata],
            &opts,
            &vol2_req,
            None,
        )
        .await;
        assert!(matches!(
            res,
            Err(Error::Uncertain {
                slow_down: true,
                ..
            })
        ));

        // P2-1: Single-character creator `[泉]` matches both exact (`High`) and cross-language (`NeedsReview`).
        let single_html = html_rows(&[(703, "aaaaaaaaaa", "[泉] 星空の約束")]);
        let single_gdata = r#"{"gmetadata":[
            {"gid":703,"token":"aaaaaaaaaa","title":"[Izumi] Starry Promise","title_jpn":"[泉] 星空の約束","category":"Doujinshi","filecount":"28","tags":["artist:izumi"]}
        ]}"#;
        let single_req = Lookup {
            title: "[泉] 星空の約束",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(&[&single_html, single_gdata], &opts, &single_req, None).await;
        assert_eq!(
            res.expect("single-char exact").confidence,
            MatchConfidence::High
        );

        let single_xl_html = html_rows(&[(704, "aaaaaaaaaa", "[泉] 真夜中の紅茶")]);
        let single_xl_gdata = r#"{"gmetadata":[
            {"gid":704,"token":"aaaaaaaaaa","title":"[Izumi] Midnight Tea","title_jpn":"[泉] 真夜中の紅茶","category":"Doujinshi","filecount":"28","tags":["artist:izumi"]}
        ]}"#;
        let single_xl_req = Lookup {
            title: "[泉] 午夜红茶物语 [某汉化组]",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(
            &[&single_xl_html, single_xl_gdata, NONE],
            &opts,
            &single_xl_req,
            None,
        )
        .await;
        assert_eq!(
            res.expect("single-char cross-language").confidence,
            MatchConfidence::NeedsReview
        );

        // P2-2: Duplicate gid entries returned by `gdata` deduplicate instead of self-tying.
        let dup_html = html_rows(&[(200, "aaaaaaaaaa", "[ArtistA] 星空の約束")]);
        let dup_gdata = r#"{"gmetadata":[
            {"gid":200,"token":"aaaaaaaaaa","title":"[ArtistA] Starry Promise","title_jpn":"[ArtistA] 星空の約束","category":"Doujinshi","filecount":"28","tags":["artist:artista"]},
            {"gid":200,"token":"aaaaaaaaaa","title":"[ArtistA] Starry Promise","title_jpn":"[ArtistA] 星空の約束","category":"Doujinshi","filecount":"28","tags":["artist:artista"]}
        ]}"#;
        let dup_req = Lookup {
            title: "[ArtistA] 星空の約束",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(&[&dup_html, dup_gdata], &opts, &dup_req, None).await;
        assert_eq!(
            res.expect("duplicate gid must dedup").confidence,
            MatchConfidence::High
        );

        // P2-3: Cross-language +3p scanlator credits goes to NeedsReview with structured `match_info`,
        // while same-language Japanese unrelated work with equal pages is rejected.
        let xl_plus3_html = html_rows(&[(702, "aaaaaaaaaa", "[CircleK (Kuro)] Midnight Tea")]);
        let xl_plus3_gdata = r#"{"gmetadata":[
            {"gid":702,"token":"aaaaaaaaaa","title":"[CircleK (Kuro)] Midnight Tea","title_jpn":"[CircleK (Kuro)] 真夜中の紅茶","category":"Doujinshi","filecount":"28","tags":["group:circlek","artist:kuro"]}
        ]}"#;
        let xl_plus3_req = Lookup {
            title: "[CircleK (Kuro)] 午夜红茶物语 [某汉化组]",
            cover_hash: Some("aabbccdd"),
            page_count: Some(31),
            ..Default::default()
        };
        let (res, _) = run(
            &[&xl_plus3_html, xl_plus3_gdata, NONE],
            &opts,
            &xl_plus3_req,
            None,
        )
        .await;
        let found =
            res.expect("cross-language +3p credits should enter NeedsReview for agent/human");
        assert_eq!(found.confidence, MatchConfidence::NeedsReview);
        assert!(found.match_info.reason.is_some());
        assert_eq!(
            found.match_info.signals.as_ref().unwrap().pages,
            "compatible"
        );

        let same_lang_diff_html = html_rows(&[(202, "aaaaaaaaaa", "[ArtistA] 夏の海")]);
        let same_lang_diff_gdata = r#"{"gmetadata":[
            {"gid":202,"token":"aaaaaaaaaa","title":"[ArtistA] Natsu no Umi","title_jpn":"[ArtistA] 夏の海","category":"Doujinshi","filecount":"28","tags":["artist:artista"]}
        ]}"#;
        let same_lang_req = Lookup {
            title: "[ArtistA] 冬の記憶",
            cover_hash: Some("aabbccdd"),
            page_count: Some(28),
            ..Default::default()
        };
        let (res, _) = run(
            &[&same_lang_diff_html, same_lang_diff_gdata, NONE],
            &opts,
            &same_lang_req,
            None,
        )
        .await;
        assert!(matches!(res, Err(Error::Uncertain { .. })));

        // P3-1: Tokenless `source:` URL takes priority over `gid:` regardless of tag order.
        let order_tags = [
            tag("gid", "111"),
            tag("source", "https://e-hentai.org/g/222/"),
        ];
        let order_req = Lookup {
            title: "Book",
            tags: &order_tags,
            ..Default::default()
        };
        assert_eq!(lookup_gid(&order_req, false).as_deref(), Some("222"));

        // P3-2: Cookies Debug formatting never exposes secret values.
        let cookies = Cookies {
            ipb_member_id: "12345".into(),
            ipb_pass_hash: "super-secret-pass-hash".into(),
            star: "secret-star".into(),
            igneous: "secret-igneous".into(),
        };
        let dbg = format!("{cookies:?}");
        assert!(!dbg.contains("super-secret-pass-hash") && !dbg.contains("secret-igneous"));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn inspect_response_detects_throttles_and_bans_without_title_false_positives() {
        assert_eq!(
            inspect_response(false, "<html>ok</html>"),
            UpstreamSignal::Ok
        );
        assert_eq!(
            inspect_response(false, "You are opening pages too fast!"),
            UpstreamSignal::Throttled
        );
        assert_eq!(
            inspect_response(false, "Your IP address has been temporarily banned"),
            UpstreamSignal::Banned
        );
        // Valid JSON API response whose gallery title contains ban/throttle phrases is NOT flagged (INV-Q5).
        let safe_title_json = r#"{"gmetadata":[{"gid":1,"token":"a","title":"Your IP address has been stolen & You are opening doors","tags":[]}]}"#;
        assert_eq!(inspect_response(true, safe_title_json), UpstreamSignal::Ok);
        assert_eq!(
            inspect_response(true, r#"{"error":"You are opening pages too fast"}"#),
            UpstreamSignal::Throttled
        );
        assert_eq!(
            inspect_response(
                true,
                r#"{"gmetadata":[{"gid":1,"error":"Your IP address has been temporarily banned"}]}"#
            ),
            UpstreamSignal::Banned
        );
        assert_eq!(
            inspect_response(true, "Your IP address has been temporarily banned"),
            UpstreamSignal::Banned
        );
    }

    #[tokio::test]
    async fn uncertain_and_inferred_match_info_expose_ranked_candidates_and_streaming_sha1() {
        // Streaming Sha1Hasher matches single-shot image_hash across chunk boundaries.
        let mut h = Sha1Hasher::new();
        h.update(b"ab");
        h.update(b"");
        h.update(b"c");
        assert_eq!(h.finalize_hex(), image_hash(b"abc"));

        let opts = EhOptions {
            exhentai: true,
            use_thumbnail: true,
            ..Default::default()
        };

        // 1. Tie rejection carries BOTH candidates with qualified=true, tags, and signals.
        let tie_html = html_rows(&[
            (601, "aaaaaaaaaa", "[MyArtist] Winter Memory [Chinese]"),
            (602, "bbbbbbbbbb", "[MyArtist] Winter Memory [Chinese]"),
        ]);
        let tie_gdata = r#"{"gmetadata":[
            {"gid":601,"token":"aaaaaaaaaa","title":"[MyArtist] Winter Memory [Chinese]","title_jpn":"[MyArtist] 冬の記憶 [中国翻訳]","category":"Doujinshi","filecount":"24","tags":["artist:myartist","language:chinese"]},
            {"gid":602,"token":"bbbbbbbbbb","title":"[MyArtist] Winter Memory [Chinese]","title_jpn":"[MyArtist] 冬の記憶 [中国翻訳]","category":"Doujinshi","filecount":"24","tags":["artist:myartist","language:chinese"]}
        ]}"#;
        let r = Lookup {
            title: "[MyArtist] 冬の記憶 [中国翻訳]",
            cover_hash: Some("55667788"),
            page_count: Some(24),
            ..Default::default()
        };
        let (res, _) = run(&[&tie_html, tie_gdata, NONE], &opts, &r, None).await;
        match res.unwrap_err() {
            Error::Uncertain { candidates, .. } => {
                assert_eq!(candidates.len(), 2);
                assert_eq!(candidates[0].url, "https://exhentai.org/g/601/aaaaaaaaaa/");
                assert_eq!(candidates[1].url, "https://exhentai.org/g/602/bbbbbbbbbb/");
                assert!(candidates[0].qualified && candidates[1].qualified);
                assert!(candidates[0].rejection_reason.is_none());
                assert_eq!(candidates[0].pages, Some(24));
                assert!(candidates[0].tags.contains(&"artist:myartist".to_owned()));
                assert!(candidates[0].signals.score > 0);
            }
            other => panic!("expected Uncertain with candidates, got {other:?}"),
        }

        // 2. Rejected conflict carries qualified=false and a concrete rejection_reason.
        let vol_html = html_rows(&[(603, "cccccccccc", "[MyArtist] Winter Memory Vol. 1")]);
        let vol_gdata = r#"{"gmetadata":[
            {"gid":603,"token":"cccccccccc","title":"[MyArtist] Winter Memory Vol. 1","title_jpn":"[MyArtist] 冬の記憶 1","category":"Doujinshi","filecount":"24","tags":["artist:myartist","language:chinese"]}
        ]}"#;
        let r_vol2 = Lookup {
            title: "[MyArtist] 冬の記憶 2 [中国翻訳]",
            cover_hash: Some("55667788"),
            page_count: Some(24),
            ..Default::default()
        };
        let (res, _) = run(&[&vol_html, vol_gdata, NONE], &opts, &r_vol2, None).await;
        match res.unwrap_err() {
            Error::Uncertain { candidates, .. } => {
                assert_eq!(candidates.len(), 1);
                assert_eq!(candidates[0].url, "https://exhentai.org/g/603/cccccccccc/");
                assert!(!candidates[0].qualified);
                assert!(candidates[0].rejection_reason.is_some());
            }
            other => panic!("expected Uncertain with rejected candidate, got {other:?}"),
        }

        // 3. Inferred winner attaches ranked candidates list to `MatchInfo.candidates` (qualified first).
        let pick_html = html_rows(&[
            (604, "dddddddddd", "[Wrong] Unrelated"),
            (605, "eeeeeeeeee", "[MyArtist] Winter Memory [Chinese]"),
        ]);
        let pick_gdata = r#"{"gmetadata":[
            {"gid":604,"token":"dddddddddd","title":"[Wrong] Unrelated","title_jpn":"[別] 無関係","category":"Doujinshi","filecount":"60","tags":["artist:wrong"]},
            {"gid":605,"token":"eeeeeeeeee","title":"[MyArtist] Winter Memory [Chinese]","title_jpn":"[MyArtist] 冬の記憶 [中国翻訳]","category":"Doujinshi","filecount":"24","tags":["artist:myartist","language:chinese"]}
        ]}"#;
        let (res, _) = run(&[&pick_html, pick_gdata], &opts, &r, None).await;
        let found = res.expect("should pick gid 605");
        assert_eq!(found.match_info.candidates.len(), 2);
        assert_eq!(
            found.match_info.candidates[0].url,
            "https://exhentai.org/g/605/eeeeeeeeee/"
        );
        assert!(found.match_info.candidates[0].qualified);
        assert_eq!(
            found.match_info.candidates[1].url,
            "https://exhentai.org/g/604/dddddddddd/"
        );
        assert!(!found.match_info.candidates[1].qualified);
    }

    #[tokio::test]
    async fn ehentai_translation_falls_back_to_namespace_only_on_comma_values() {
        let tr = Translations::from_json(
            r#"{
                "data": [
                    {
                        "namespace": "female",
                        "frontMatters": {"name": "女性"},
                        "data": {
                            "multi": {"name": "甲,乙"},
                            "good": {"name": "正常"}
                        }
                    }
                ]
            }"#
            .as_bytes(),
        )
        .unwrap();
        let opts = EhOptions::default();

        // 1. Direct gallery fetch (`fetch_direct`)
        let gdata = r#"{"gmetadata":[
            {"gid":701,"token":"aaaaaaaaaa","title":"[A] Test","title_jpn":"[A] テスト","category":"Doujinshi","filecount":"12","tags":["female:multi","female:good"]}
        ]}"#;
        let direct_req = Lookup {
            title: "[A] Test",
            gallery_url: Some("https://e-hentai.org/g/701/aaaaaaaaaa/"),
            ..Default::default()
        };
        let (res, _) = run(&[gdata], &opts, &direct_req, Some(&tr)).await;
        let direct = res.unwrap();
        let multi = Tag {
            namespace: "女性".into(),
            value: "multi".into(),
        };
        let good = Tag {
            namespace: "女性".into(),
            value: "正常".into(),
        };
        assert!(
            direct.metadata.tags.contains(&multi),
            "direct fetch must fall back to namespace-only instead of emitting comma value: {:?}",
            direct.metadata.tags
        );
        assert!(direct.metadata.tags.contains(&good));

        // 2. Inferred search candidate (`finalize_candidate`)
        let html = html_rows(&[(702, "bbbbbbbbbb", "[MyArtist] Safe Tag Test [Chinese]")]);
        let cand_gdata = r#"{"gmetadata":[
            {"gid":702,"token":"bbbbbbbbbb","title":"[MyArtist] Safe Tag Test [Chinese]","title_jpn":"[MyArtist] Safe Tag Test [中国翻訳]","category":"Doujinshi","filecount":"24","tags":["artist:myartist","female:multi","female:good"]}
        ]}"#;
        let search_req = Lookup {
            title: "[MyArtist] Safe Tag Test [中国翻訳]",
            cover_hash: Some("11223344"),
            page_count: Some(24),
            ..Default::default()
        };
        let (res, _) = run(&[&html, cand_gdata], &opts, &search_req, Some(&tr)).await;
        let inferred = res.unwrap();
        assert!(
            inferred.metadata.tags.contains(&multi),
            "inferred fetch must fall back to namespace-only instead of emitting comma value: {:?}",
            inferred.metadata.tags
        );
        assert!(inferred.metadata.tags.contains(&good));
    }
}
