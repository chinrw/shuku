//! Multi-source provenance, normalized source indexing, conflict detection, and bounded batch
//! lookup for exact gallery GIDs, canonical URLs, and library-relative paths.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::{Reader, Result, Tag, exec, query_opt, query_vec, reader::ReadTx};

pub const PLACEHOLDER_NO_EH: &str = "nogalleryinehentai";

/// Machine-readable conflict codes emitted by [`detect_source_record_conflicts`].
pub const SOURCE_CONFLICT_REASONS: &[&str] = &[
    "multiple_eh_gids",
    "conflicting_eh_tokens",
    "multiple_urls",
    "mixed_url_and_eh_gid",
    "multiple_current_same_site",
    "placeholder_source_url",
    "unparseable_source_url",
    "primary_revision_stale",
    "unverified_sources_pending",
];

/// Validate a conflict reason query parameter against [`SOURCE_CONFLICT_REASONS`].
pub fn parse_conflict_reason(raw: &str) -> Option<&'static str> {
    SOURCE_CONFLICT_REASONS
        .iter()
        .copied()
        .find(|&code| code == raw)
}

const EH_HOSTS: &[&str] = &[
    "e-hentai.org",
    "exhentai.org",
    "g.e-hentai.org",
    "www.e-hentai.org",
];
const COMIC18_HOSTS: &[&str] = &["18comic.vip", "18comic.org", "jmcomic.me", "jmcomic1.me"];
const BANGUMI_HOSTS: &[&str] = &["bgm.tv", "bangumi.tv", "chii.in"];
const ANILIST_HOSTS: &[&str] = &["anilist.co"];
const NHENTAI_HOSTS: &[&str] = &["nhentai.net"];
const BARE_HOSTS: &[&str] = &[
    "e-hentai.org",
    "exhentai.org",
    "g.e-hentai.org",
    "www.e-hentai.org",
    "bgm.tv",
    "bangumi.tv",
    "chii.in",
    "anilist.co",
    "18comic.vip",
    "18comic.org",
    "jmcomic.me",
    "jmcomic1.me",
    "nhentai.net",
];
const FILE_EXT_TLDS: &[&str] = &[
    "zip", "cbz", "cbr", "rar", "7z", "tar", "gz", "pdf", "epub", "jpg", "jpeg", "jfif", "png",
    "gif", "webp", "avif", "jxl", "bmp", "txt", "xml", "json", "toml", "yaml", "yml", "md",
];
const SQL_CHUNK: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceSite {
    Ehentai,
    #[serde(rename = "18comic")]
    Comic18,
    Bangumi,
    Anilist,
    Nhentai,
    Url,
}

impl SourceSite {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ehentai => "ehentai",
            Self::Comic18 => "18comic",
            Self::Bangumi => "bangumi",
            Self::Anilist => "anilist",
            Self::Nhentai => "nhentai",
            Self::Url => "url",
        }
    }

    pub fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "ehentai" => Some(Self::Ehentai),
            "18comic" => Some(Self::Comic18),
            "bangumi" => Some(Self::Bangumi),
            "anilist" => Some(Self::Anilist),
            "nhentai" => Some(Self::Nhentai),
            "url" => Some(Self::Url),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    EhGid,
    Url,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EhGid => "eh_gid",
            Self::Url => "url",
        }
    }

    pub(crate) fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "eh_gid" => Some(Self::EhGid),
            "url" => Some(Self::Url),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRole {
    CurrentVersion,
    RepackedSamePages,
    OtherTranslation,
    RevisionOrHistorical,
    UnverifiedLead,
}

impl SourceRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CurrentVersion => "current_version",
            Self::RepackedSamePages => "repacked_same_pages",
            Self::OtherTranslation => "other_translation",
            Self::RevisionOrHistorical => "revision_or_historical",
            Self::UnverifiedLead => "unverified_lead",
        }
    }

    pub fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "current_version" => Some(Self::CurrentVersion),
            "repacked_same_pages" => Some(Self::RepackedSamePages),
            "other_translation" => Some(Self::OtherTranslation),
            "revision_or_historical" => Some(Self::RevisionOrHistorical),
            "unverified_lead" => Some(Self::UnverifiedLead),
            _ => None,
        }
    }

    pub fn is_non_current(self) -> bool {
        matches!(self, Self::OtherTranslation | Self::RevisionOrHistorical)
    }

    pub fn can_be_primary(self) -> bool {
        matches!(self, Self::CurrentVersion | Self::RepackedSamePages)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceStatus {
    Unverified,
    Confirmed,
    Rejected,
}

impl SourceStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::Confirmed => "confirmed",
            Self::Rejected => "rejected",
        }
    }

    pub fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "unverified" => Some(Self::Unverified),
            "confirmed" => Some(Self::Confirmed),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceEvidenceKind {
    LegacySourceUrl,
    TagSource,
    TagGid,
    TagEhGid,
    LrrImport,
    MetadataFetch,
    CopyMerge,
    HumanReview,
    ExternalReport,
}

impl SourceEvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LegacySourceUrl => "legacy_source_url",
            Self::TagSource => "tag_source",
            Self::TagGid => "tag_gid",
            Self::TagEhGid => "tag_eh_gid",
            Self::LrrImport => "lrr_import",
            Self::MetadataFetch => "metadata_fetch",
            Self::CopyMerge => "copy_merge",
            Self::HumanReview => "human_review",
            Self::ExternalReport => "external_report",
        }
    }

    pub fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "legacy_source_url" => Some(Self::LegacySourceUrl),
            "tag_source" => Some(Self::TagSource),
            "tag_gid" => Some(Self::TagGid),
            "tag_eh_gid" => Some(Self::TagEhGid),
            "lrr_import" => Some(Self::LrrImport),
            "metadata_fetch" => Some(Self::MetadataFetch),
            "copy_merge" => Some(Self::CopyMerge),
            "human_review" => Some(Self::HumanReview),
            "external_report" => Some(Self::ExternalReport),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SourceOrigin {
    #[serde(rename = "source_url")]
    SourceUrl,
    #[serde(rename = "tag:source")]
    TagSource,
    #[serde(rename = "tag:gid")]
    TagGid,
    #[serde(rename = "tag:eh_gid")]
    TagEhGid,
    #[serde(rename = "source_record")]
    SourceRecord,
}

impl SourceOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SourceUrl => "source_url",
            Self::TagSource => "tag:source",
            Self::TagGid => "tag:gid",
            Self::TagEhGid => "tag:eh_gid",
            Self::SourceRecord => "source_record",
        }
    }

    pub(crate) fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "source_url" => Some(Self::SourceUrl),
            "tag:source" => Some(Self::TagSource),
            "tag:gid" => Some(Self::TagGid),
            "tag:eh_gid" => Some(Self::TagEhGid),
            "source_record" => Some(Self::SourceRecord),
            _ => None,
        }
    }
}

/// Legacy flat index entry exposed in `lookup` `sources` for backward compatibility.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct SourceEvidence {
    pub kind: SourceKind,
    pub key: String,
    pub origin: SourceOrigin,
}

/// Traceable provenance entry attached to an [`ArchiveSourceRecord`].
/// Never stores credentials, cookies, access logs, or absolute server paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceEvidenceItem {
    pub id: i64,
    pub kind: SourceEvidenceKind,
    pub created_at: i64,
    pub image_revision: Option<i64>,
    pub related_archive_id: Option<i64>,
    pub ref_label: Option<String>,
    pub summary: Option<String>,
}

/// Persisted multi-source relationship attached to an archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchiveSourceRecord {
    pub id: i64,
    pub archive_id: i64,
    pub site: SourceSite,
    pub kind: SourceKind,
    pub key: String,
    pub url: Option<String>,
    pub external_id: Option<String>,
    pub role: SourceRole,
    pub status: SourceStatus,
    pub is_primary: bool,
    pub linked_image_revision: Option<i64>,
    pub stale_revision: bool,
    pub note: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub reviewed_at: Option<i64>,
    pub evidence: Vec<SourceEvidenceItem>,
    #[serde(skip)]
    pub raw_value: Option<String>,
}

/// Compact summary of an archive source record embedded in batch lookup responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CompactSourceRecord {
    pub id: i64,
    pub site: SourceSite,
    pub kind: SourceKind,
    pub key: String,
    pub url: Option<String>,
    pub external_id: Option<String>,
    pub role: SourceRole,
    pub status: SourceStatus,
    pub is_primary: bool,
    pub linked_image_revision: Option<i64>,
    pub stale_revision: bool,
    pub evidence_kinds: Vec<SourceEvidenceKind>,
}

impl ArchiveSourceRecord {
    pub fn to_compact(&self) -> CompactSourceRecord {
        let mut kinds = BTreeSet::new();
        for ev in &self.evidence {
            kinds.insert(ev.kind);
        }
        CompactSourceRecord {
            id: self.id,
            site: self.site,
            kind: self.kind,
            key: self.key.clone(),
            url: self.url.clone(),
            external_id: self.external_id.clone(),
            role: self.role,
            status: self.status,
            is_primary: self.is_primary,
            linked_image_revision: self.linked_image_revision,
            stale_revision: self.stale_revision,
            evidence_kinds: kinds.into_iter().collect(),
        }
    }

    pub fn projected_source_url(&self) -> String {
        if let Some(raw) = self.raw_value.as_deref()
            && !raw.trim().is_empty()
        {
            return raw.to_owned();
        }
        if let Some(url) = self.url.as_deref() {
            return url.to_owned();
        }
        if self.site == SourceSite::Ehentai
            && let Some(gid) = self.external_id.as_deref()
        {
            return format!("https://e-hentai.org/g/{gid}/");
        }
        self.key.clone()
    }

    pub fn matches_lookup(&self, kind: SourceKind, key: &str) -> bool {
        if self.status == SourceStatus::Rejected {
            return false;
        }
        match kind {
            SourceKind::Url => self.url.as_deref() == Some(key) || self.key == key,
            SourceKind::EhGid => {
                self.site == SourceSite::Ehentai
                    && (self.external_id.as_deref() == Some(key)
                        || (self.kind == SourceKind::EhGid && self.key == key))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedUrl {
    pub canonical: String,
    pub site: SourceSite,
    pub external_id: Option<String>,
    pub eh_gid: Option<u64>,
    pub eh_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSourceInput {
    pub site: SourceSite,
    pub kind: SourceKind,
    pub canonical_key: String,
    pub url: Option<String>,
    pub external_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupArchive {
    pub id: i64,
    pub title: String,
    pub path: String,
    pub copies: Vec<String>,
    pub missing: bool,
    pub rescan_required: bool,
    pub page_count: u32,
    pub file_size: u64,
    pub image_revision: i64,
    pub source_version: i64,
    pub source_url: Option<String>,
    pub source_placeholder: Option<String>,
    pub sources: Vec<SourceEvidence>,
    pub source_records: Vec<ArchiveSourceRecord>,
    pub conflict_reasons: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathMatchKind {
    Primary,
    Copy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLookupResult {
    pub data_version: i64,
    pub archives: HashMap<i64, LookupArchive>,
    pub by_gid: HashMap<String, Vec<(i64, Vec<SourceOrigin>)>>,
    pub by_url: HashMap<String, Vec<(i64, Vec<SourceOrigin>)>>,
    pub by_path: HashMap<String, (i64, PathMatchKind)>,
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Legacy placeholder strings such as `nogalleryinehentai` are neither valid URLs nor proof
/// that a book has no external source.
pub fn is_placeholder_source(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case(PLACEHOLDER_NO_EH)
}

pub fn placeholder_source(raw: Option<&str>) -> Option<String> {
    raw.filter(|s| is_placeholder_source(s))
        .map(|s| s.trim().to_ascii_lowercase())
}

pub fn is_source_tag_namespace(ns: &str) -> bool {
    ns.eq_ignore_ascii_case("source")
        || ns.eq_ignore_ascii_case("gid")
        || ns.eq_ignore_ascii_case("eh_gid")
}

/// Strictly parse a positive base-10 gallery ID without accepting substrings, signs, or noise.
pub fn parse_positive_gid(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u64>().ok().filter(|&id| id > 0)
}

/// Parse user-supplied URL or explicit EH GID (`gid:123` / `eh_gid:123` / `123`) for source review.
pub fn parse_source_input(raw: &str) -> Option<ParsedSourceInput> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_placeholder_source(trimmed) {
        return None;
    }
    if let Some(norm) = normalize_source_url(trimmed) {
        return Some(ParsedSourceInput {
            site: norm.site,
            kind: SourceKind::Url,
            canonical_key: norm.canonical.clone(),
            url: Some(norm.canonical),
            external_id: norm.external_id,
        });
    }
    let gid_str = trimmed
        .strip_prefix("gid:")
        .or_else(|| trimmed.strip_prefix("GID:"))
        .or_else(|| trimmed.strip_prefix("eh_gid:"))
        .or_else(|| trimmed.strip_prefix("EH_GID:"))
        .unwrap_or(trimmed);
    let gid = parse_positive_gid(gid_str)?;
    let key = gid.to_string();
    Some(ParsedSourceInput {
        site: SourceSite::Ehentai,
        kind: SourceKind::EhGid,
        canonical_key: key.clone(),
        url: None,
        external_id: Some(key),
    })
}

/// Validate a human/external note or reference so credentials, cookies, and absolute filesystem
/// paths are never stored in provenance evidence.
pub fn validate_sanitized_text(raw: &str, max_chars: usize) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().count() > max_chars {
        return Err(format!("文本长度不能超过 {max_chars} 个字符"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("不能包含换行或控制字符".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    for forbidden in [
        "ipb_pass_hash",
        "ipb_member_id",
        "igneous=",
        "authorization:",
        "bearer ",
        "shuku_",
        "cookie:",
        "set-cookie:",
        "file://",
    ] {
        if lower.contains(forbidden) {
            return Err("证据与备注中不能包含凭据、Cookie 或本地文件 URI".into());
        }
    }
    for token in trimmed.split_whitespace() {
        let stripped =
            token.trim_matches(|c| matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | ','));
        if (stripped.starts_with('/') && stripped.len() > 1)
            || stripped.starts_with("~/")
            || stripped.starts_with("\\\\")
            || (stripped.len() >= 3
                && stripped.as_bytes()[0].is_ascii_alphabetic()
                && stripped.as_bytes()[1] == b':'
                && (stripped.as_bytes()[2] == b'\\' || stripped.as_bytes()[2] == b'/'))
        {
            return Err("证据与备注中不能包含绝对文件路径".into());
        }
        if let Some(pos) = stripped.find("://") {
            let after = &stripped[pos + 3..];
            let authority = after.split('/').next().unwrap_or(after);
            if authority.contains('@') {
                return Err("证据与备注中不能包含带账号密码的 URL".into());
            }
        }
    }
    Ok(trimmed.to_owned())
}

/// Preserve a clean display string only if it contains no credentials, queries, or fragments.
pub(crate) fn safe_raw_source_display(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('@')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    normalize_source_url(trimmed)?;
    Some(trimmed.to_owned())
}

/// Sanitize a raw `archive.source_url` value for persistence or API display:
/// - Clean parseable URLs keep their original display form.
/// - Parseable URLs containing userinfo, queries, or fragments project to their canonical URL.
/// - Legacy placeholders and safe unparseable values without `@`, `?`, `#`, or control chars stay.
/// - Empty strings or unparseable values containing `@`, `?`, `#`, or control chars become `None`.
pub(crate) fn sanitize_archive_source_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if is_placeholder_source(trimmed) {
        return Some(trimmed.to_owned());
    }
    if let Some(display) = safe_raw_source_display(trimmed) {
        return Some(display);
    }
    if let Some(norm) = normalize_source_url(trimmed) {
        return Some(norm.canonical);
    }
    (!trimmed.contains('@')
        && !trimmed.contains('?')
        && !trimmed.contains('#')
        && !trimmed.chars().any(char::is_control))
    .then(|| trimmed.to_owned())
}

/// Normalize an HTTP(S) source URL for exact matching while stripping credentials, query strings,
/// and fragments so secret tokens/passwords are never indexed or echoed back.
pub fn normalize_source_url(raw: &str) -> Option<NormalizedUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || is_placeholder_source(trimmed)
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains('\\')
    {
        return None;
    }
    let (scheme, rest) = if let Some(idx) = trimmed.find("://") {
        let s = &trimmed[..idx];
        let scheme = if s.eq_ignore_ascii_case("http") {
            "http"
        } else if s.eq_ignore_ascii_case("https") {
            "https"
        } else {
            return None;
        };
        (scheme, &trimmed[idx + 3..])
    } else {
        // Reject other schemes like `javascript:...` or `ftp:...`.
        let head = trimmed.split('/').next()?;
        if head.contains(':') {
            return None;
        }
        let lower_head = head.to_ascii_lowercase();
        let bare_known = BARE_HOSTS.contains(&lower_head.as_str());
        let bare_domain_with_path = trimmed.contains('/') && looks_like_bare_domain(&lower_head);
        if !bare_known && !bare_domain_with_path {
            return None;
        }
        ("https", trimmed)
    };

    // Strip fragment and query first so neither secrets nor query parameters leak into authority/path.
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let (authority_raw, path_raw) = match without_query.find('/') {
        Some(idx) => (&without_query[..idx], &without_query[idx..]),
        None => (without_query, "/"),
    };
    if authority_raw.is_empty() {
        return None;
    }
    // Strip any embedded userinfo (`user:pass@host`) — host validation runs strictly on the real host.
    let host_port = authority_raw.rsplit('@').next()?;
    let (host, port) = parse_host_port(host_port)?;
    let default_port = (scheme == "http" && port == Some(80))
        || (scheme == "https" && port == Some(443))
        || port.is_none();

    let clean_path = normalize_path(path_raw)?;

    // Canonicalize known E-Hentai/ExHentai gallery paths across all 4 official hostnames.
    if EH_HOSTS.contains(&host.as_str()) && default_port {
        let mut segs = clean_path.split('/').filter(|s| !s.is_empty());
        if segs.next() == Some("g")
            && let Some(gid_seg) = segs.next()
            && let Some(gid) = parse_positive_gid(gid_seg)
        {
            if let Some(tok_seg) = segs.next() {
                if segs.next().is_none()
                    && !tok_seg.is_empty()
                    && tok_seg.bytes().all(|b| b.is_ascii_alphanumeric())
                {
                    let tok = tok_seg.to_ascii_lowercase();
                    return Some(NormalizedUrl {
                        canonical: format!("https://e-hentai.org/g/{gid}/{tok}/"),
                        site: SourceSite::Ehentai,
                        external_id: Some(gid.to_string()),
                        eh_gid: Some(gid),
                        eh_token: Some(tok),
                    });
                }
                return None;
            }
            return Some(NormalizedUrl {
                canonical: format!("https://e-hentai.org/g/{gid}/"),
                site: SourceSite::Ehentai,
                external_id: Some(gid.to_string()),
                eh_gid: Some(gid),
                eh_token: None,
            });
        }
    }

    let (site, external_id) = detect_site_and_id(&host, &clean_path, default_port);
    let final_scheme = if default_port { "https" } else { scheme };
    let authority = match port {
        Some(p) if !default_port => format!("{host}:{p}"),
        _ => host,
    };
    let path_str = if clean_path == "/" {
        String::new()
    } else {
        clean_path.trim_end_matches('/').to_owned()
    };
    Some(NormalizedUrl {
        canonical: format!("{final_scheme}://{authority}{path_str}"),
        site,
        external_id,
        eh_gid: None,
        eh_token: None,
    })
}

fn looks_like_bare_domain(head: &str) -> bool {
    if head.contains('@') || head.starts_with('.') || head.ends_with('.') || head.contains("..") {
        return false;
    }
    let labels: Vec<&str> = head.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for label in &labels {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2
        && tld.len() <= 24
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && !FILE_EXT_TLDS.contains(&tld)
}

fn detect_site_and_id(host: &str, path: &str, default_port: bool) -> (SourceSite, Option<String>) {
    if !default_port {
        return (SourceSite::Url, None);
    }
    let mut segs = path.split('/').filter(|s| !s.is_empty());
    let first = segs.next();
    let second = segs.next();
    if COMIC18_HOSTS.contains(&host) {
        let id = match (first, second) {
            (Some("album" | "photo"), Some(s)) => parse_positive_gid(s).map(|n| n.to_string()),
            _ => None,
        };
        return (SourceSite::Comic18, id);
    }
    if BANGUMI_HOSTS.contains(&host) {
        let id = match (first, second) {
            (Some("subject"), Some(s)) => parse_positive_gid(s).map(|n| n.to_string()),
            _ => None,
        };
        return (SourceSite::Bangumi, id);
    }
    if ANILIST_HOSTS.contains(&host) {
        let id = match (first, second) {
            (Some("manga"), Some(s)) => parse_positive_gid(s).map(|n| n.to_string()),
            _ => None,
        };
        return (SourceSite::Anilist, id);
    }
    if NHENTAI_HOSTS.contains(&host) {
        let id = match (first, second) {
            (Some("g"), Some(s)) => parse_positive_gid(s).map(|n| n.to_string()),
            _ => None,
        };
        return (SourceSite::Nhentai, id);
    }
    if EH_HOSTS.contains(&host) {
        return (SourceSite::Ehentai, None);
    }
    (SourceSite::Url, None)
}

/// Sanitize a stored or user-supplied URL for safe display (strips credentials, query, fragment).
pub fn sanitize_source_url(raw: &str) -> Option<String> {
    normalize_source_url(raw).map(|n| n.canonical)
}

fn parse_host_port(input: &str) -> Option<(String, Option<u16>)> {
    if input.is_empty() {
        return None;
    }
    if input.starts_with('[') {
        let end = input.find(']')?;
        let host = &input[..=end];
        let inner = &input[1..end];
        if inner.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        let rest = &input[end + 1..];
        let port = if rest.is_empty() {
            None
        } else {
            Some(
                rest.strip_prefix(':')?
                    .parse::<u16>()
                    .ok()
                    .filter(|&p| p > 0)?,
            )
        };
        return Some((host.to_ascii_lowercase(), port));
    }
    let (host_raw, port) = match input.rsplit_once(':') {
        Some((h, p)) => {
            if h.contains(':') {
                return None;
            }
            let parsed = p.parse::<u16>().ok()?;
            if parsed == 0 {
                return None;
            }
            (h, Some(parsed))
        }
        None => (input, None),
    };
    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || host.starts_with('.')
        || host.contains("..")
    {
        return None;
    }
    Some((host, port))
}

fn normalize_path(raw: &str) -> Option<String> {
    let mut out = String::from("/");
    let mut prev_slash = true;
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        if !prev_slash {
            out.push('/');
        }
        out.push_str(seg);
        prev_slash = false;
    }
    Some(out)
}

pub fn extract_archive_sources(source_url: Option<&str>, tags: &[Tag]) -> Vec<SourceEvidence> {
    let mut set = BTreeSet::new();
    if let Some(raw) = source_url
        && let Some(norm) = normalize_source_url(raw)
    {
        set.insert(SourceEvidence {
            kind: SourceKind::Url,
            key: norm.canonical,
            origin: SourceOrigin::SourceUrl,
        });
        if let Some(gid) = norm.eh_gid {
            set.insert(SourceEvidence {
                kind: SourceKind::EhGid,
                key: gid.to_string(),
                origin: SourceOrigin::SourceUrl,
            });
        }
    }
    for tag in tags {
        if tag.namespace.eq_ignore_ascii_case("source") {
            if let Some(norm) = normalize_source_url(&tag.value) {
                set.insert(SourceEvidence {
                    kind: SourceKind::Url,
                    key: norm.canonical,
                    origin: SourceOrigin::TagSource,
                });
                if let Some(gid) = norm.eh_gid {
                    set.insert(SourceEvidence {
                        kind: SourceKind::EhGid,
                        key: gid.to_string(),
                        origin: SourceOrigin::TagSource,
                    });
                }
            }
        } else if tag.namespace.eq_ignore_ascii_case("gid") {
            if let Some(gid) = parse_positive_gid(&tag.value) {
                set.insert(SourceEvidence {
                    kind: SourceKind::EhGid,
                    key: gid.to_string(),
                    origin: SourceOrigin::TagGid,
                });
            }
        } else if tag.namespace.eq_ignore_ascii_case("eh_gid")
            && let Some(gid) = parse_positive_gid(&tag.value)
        {
            set.insert(SourceEvidence {
                kind: SourceKind::EhGid,
                key: gid.to_string(),
                origin: SourceOrigin::TagEhGid,
            });
        }
    }
    set.into_iter().collect()
}

/// Legacy flat conflict detection helper (used by `comic18` and `version_preview` cross-archive checks).
pub fn detect_source_conflicts(sources: &[SourceEvidence]) -> Vec<&'static str> {
    let mut gids = BTreeSet::new();
    let mut non_eh_urls = BTreeSet::new();
    let mut eh_tokens_by_gid: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    let mut has_eh_url = false;

    for ev in sources {
        match ev.kind {
            SourceKind::EhGid => {
                gids.insert(ev.key.as_str());
            }
            SourceKind::Url => {
                if let Some(norm) = normalize_source_url(&ev.key)
                    && let Some(gid) = norm.eh_gid
                {
                    has_eh_url = true;
                    if let Some(tok) = norm.eh_token {
                        eh_tokens_by_gid.entry(gid).or_default().insert(tok);
                    }
                } else {
                    non_eh_urls.insert(ev.key.as_str());
                }
            }
        }
    }

    let mut reasons = Vec::new();
    if gids.len() > 1 {
        reasons.push("multiple_eh_gids");
    }
    if eh_tokens_by_gid.values().any(|toks| toks.len() > 1) {
        reasons.push("conflicting_eh_tokens");
    }
    if non_eh_urls.len() > 1 || (!non_eh_urls.is_empty() && has_eh_url) {
        reasons.push("multiple_urls");
    }
    if !non_eh_urls.is_empty() && !gids.is_empty() && !has_eh_url {
        reasons.push("mixed_url_and_eh_gid");
    }
    reasons
}

/// Role- and status-aware conflict detection on structured [`ArchiveSourceRecord`] rows.
///
/// Reviewed, coherent multi-source relationships (for example a confirmed `current_version`
/// primary alongside a confirmed `other_translation` or `revision_or_historical` record, or
/// confirmed multi-site links) do NOT stay permanently flagged as unresolved conflicts.
pub fn detect_source_record_conflicts(
    raw_source_url: Option<&str>,
    image_revision: i64,
    records: &[ArchiveSourceRecord],
) -> Vec<&'static str> {
    let active: Vec<&ArchiveSourceRecord> = records
        .iter()
        .filter(|r| r.status != SourceStatus::Rejected)
        .collect();
    let has_placeholder = raw_source_url.is_some_and(is_placeholder_source);
    let has_unparseable = raw_source_url.is_some_and(|u| {
        !u.trim().is_empty() && !is_placeholder_source(u) && normalize_source_url(u).is_none()
    });

    let mut eh_gids = BTreeSet::new();
    let mut eh_tokens_by_gid: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    let mut non_eh_urls = BTreeSet::new();
    let mut has_eh_url = false;
    let mut has_stale_confirmed = false;
    let mut confirmed_current_by_site: BTreeMap<SourceSite, BTreeSet<&str>> = BTreeMap::new();

    for rec in &active {
        if rec.status == SourceStatus::Confirmed
            && matches!(
                rec.role,
                SourceRole::CurrentVersion | SourceRole::RepackedSamePages
            )
            && rec
                .linked_image_revision
                .is_some_and(|rev| rev != image_revision)
        {
            has_stale_confirmed = true;
        }
        if rec.status == SourceStatus::Confirmed && rec.role == SourceRole::CurrentVersion {
            let ident = rec.external_id.as_deref().unwrap_or(rec.key.as_str());
            confirmed_current_by_site
                .entry(rec.site)
                .or_default()
                .insert(ident);
        }
        if rec.site == SourceSite::Ehentai {
            if let Some(gid) = rec.external_id.as_deref() {
                eh_gids.insert(gid);
            }
            if let Some(url) = rec.url.as_deref()
                && let Some(norm) = normalize_source_url(url)
                && let Some(gid) = norm.eh_gid
            {
                has_eh_url = true;
                if let Some(tok) = norm.eh_token {
                    eh_tokens_by_gid.entry(gid).or_default().insert(tok);
                }
            }
        } else {
            non_eh_urls.insert(rec.key.as_str());
        }
    }

    let mut reasons = Vec::new();
    if has_placeholder && !active.is_empty() {
        reasons.push("placeholder_source_url");
    }
    if has_unparseable && !active.is_empty() {
        reasons.push("unparseable_source_url");
    }
    if eh_tokens_by_gid.values().any(|toks| toks.len() > 1) {
        reasons.push("conflicting_eh_tokens");
    }
    if has_stale_confirmed {
        reasons.push("primary_revision_stale");
    }

    let all_confirmed =
        !active.is_empty() && active.iter().all(|r| r.status == SourceStatus::Confirmed);
    if all_confirmed {
        for (site, ids) in confirmed_current_by_site {
            if ids.len() > 1 {
                if site == SourceSite::Ehentai {
                    reasons.push("multiple_eh_gids");
                } else if !reasons.contains(&"multiple_current_same_site") {
                    reasons.push("multiple_current_same_site");
                }
            }
        }
        return reasons;
    }

    // At least one active source is unverified: surface all unresolved multi-source ambiguities.
    if eh_gids.len() > 1 {
        reasons.push("multiple_eh_gids");
    }
    if non_eh_urls.len() > 1 || (!non_eh_urls.is_empty() && has_eh_url) {
        reasons.push("multiple_urls");
    }
    if !non_eh_urls.is_empty() && !eh_gids.is_empty() && !has_eh_url {
        reasons.push("mixed_url_and_eh_gid");
    }
    if active.len() > 1 && reasons.is_empty() {
        // E.g. unverified primary alongside confirmed secondary, or bare GID alongside same-GID URL.
        let distinct_identities: BTreeSet<(SourceSite, &str)> = active
            .iter()
            .map(|r| (r.site, r.external_id.as_deref().unwrap_or(r.key.as_str())))
            .collect();
        if distinct_identities.len() > 1
            || active
                .iter()
                .any(|r| r.is_primary && r.status != SourceStatus::Confirmed)
        {
            reasons.push("unverified_sources_pending");
        }
    }
    reasons
}

/// Migration 019 Rust step: populate `archive_source_index` from legacy columns/tags.
pub(crate) fn rebuild_source_index_legacy(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM archive_source_index", [])?;
    let mut insert = conn.prepare(
        "INSERT OR IGNORE INTO archive_source_index (kind, key, archive_id, origin)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    {
        let mut stmt = conn.prepare(
            "SELECT id, source_url FROM archive WHERE source_url IS NOT NULL AND source_url <> ''",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let raw: String = r.get(1)?;
            if let Some(norm) = normalize_source_url(&raw) {
                insert.execute(params![
                    SourceKind::Url.as_str(),
                    norm.canonical,
                    id,
                    SourceOrigin::SourceUrl.as_str()
                ])?;
                if let Some(gid) = norm.eh_gid {
                    insert.execute(params![
                        SourceKind::EhGid.as_str(),
                        gid.to_string(),
                        id,
                        SourceOrigin::SourceUrl.as_str()
                    ])?;
                }
            }
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT at.archive_id, t.namespace, t.value
             FROM tag t JOIN archive_tag at ON at.tag_id = t.id
             WHERE (t.full >= 'source:' AND t.full < 'source;')
                OR (t.full >= 'gid:' AND t.full < 'gid;')
                OR (t.full >= 'eh_gid:' AND t.full < 'eh_gid;')",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let tag = Tag {
                namespace: r.get(1)?,
                value: r.get(2)?,
            };
            for ev in extract_archive_sources(None, &[tag]) {
                insert.execute(params![ev.kind.as_str(), ev.key, id, ev.origin.as_str()])?;
            }
        }
    }
    Ok(())
}

/// Migration 020 Rust step: backfill `archive_source` and `archive_source_evidence` from all
/// existing `archive.source_url` values and `source:`/`gid:`/`eh_gid:` tags without ever
/// auto-confirming records or treating placeholders (`nogalleryinehentai`) as authoritative.
pub(crate) fn backfill_archive_sources(conn: &Connection) -> Result<()> {
    let now = now_ms();
    // 1. Primary source_url values (non-placeholder, parseable URLs).
    let primary_rows: Vec<(i64, String, i64)> = query_vec(
        conn,
        "SELECT id, source_url, image_revision FROM archive
         WHERE source_url IS NOT NULL AND trim(source_url) <> '' ORDER BY id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    for (archive_id, raw, image_rev) in primary_rows {
        if is_placeholder_source(&raw) {
            continue;
        }
        let Some(norm) = normalize_source_url(&raw) else {
            continue;
        };
        let raw_display = safe_raw_source_display(&raw);
        let source_id = upsert_source_row(
            conn,
            archive_id,
            norm.site,
            SourceKind::Url,
            &norm.canonical,
            Some(&norm.canonical),
            norm.external_id.as_deref(),
            raw_display.as_deref(),
            SourceRole::CurrentVersion,
            SourceStatus::Unverified,
            true,
            now,
        )?;
        insert_evidence_row(
            conn,
            source_id,
            SourceEvidenceKind::LegacySourceUrl,
            now,
            Some(image_rev),
            None,
            Some("source_url"),
            None,
            "legacy_source_url",
        )?;
    }

    // 2. Legacy `source:`, `gid:`, `eh_gid:` tags (always unverified_lead, never auto-primary).
    let tag_rows: Vec<(i64, i64, String, String)> = query_vec(
        conn,
        "SELECT at.archive_id, a.image_revision, t.namespace, t.value
         FROM tag t
         JOIN archive_tag at ON at.tag_id = t.id
         JOIN archive a ON a.id = at.archive_id
         WHERE (t.full >= 'source:' AND t.full < 'source;')
            OR (t.full >= 'gid:' AND t.full < 'gid;')
            OR (t.full >= 'eh_gid:' AND t.full < 'eh_gid;')
         ORDER BY at.archive_id, t.full",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut by_archive: BTreeMap<i64, (i64, Vec<Tag>)> = BTreeMap::new();
    for (aid, rev, ns, val) in tag_rows {
        by_archive
            .entry(aid)
            .or_insert_with(|| (rev, Vec::new()))
            .1
            .push(Tag {
                namespace: ns,
                value: val,
            });
    }
    for (archive_id, (image_rev, tags)) in by_archive {
        ingest_source_tags(conn, archive_id, image_rev, &tags, None, now)?;
    }

    // 3. Rebuild `archive_source_index` cleanly from `archive_source`.
    rebuild_source_index_from_records(conn)
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal SQLite row insert helper"
)]
pub(crate) fn upsert_source_row(
    conn: &Connection,
    archive_id: i64,
    site: SourceSite,
    kind: SourceKind,
    canonical_key: &str,
    url: Option<&str>,
    external_id: Option<&str>,
    raw_value: Option<&str>,
    role: SourceRole,
    status: SourceStatus,
    is_primary: bool,
    now: i64,
) -> Result<i64> {
    if let Some(existing_id) = query_opt(
        conn,
        "SELECT id FROM archive_source WHERE archive_id = ?1 AND kind = ?2 AND canonical_key = ?3",
        params![archive_id, kind.as_str(), canonical_key],
        |r| r.get::<_, i64>(0),
    )? {
        return Ok(existing_id);
    }
    conn.prepare_cached(
        "INSERT INTO archive_source (
             archive_id, site, kind, canonical_key, url, external_id, raw_value,
             role, status, is_primary, linked_image_revision, note,
             created_at, updated_at, reviewed_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, '', ?11, ?11, NULL)
         RETURNING id",
    )?
    .query_row(
        params![
            archive_id,
            site.as_str(),
            kind.as_str(),
            canonical_key,
            url,
            external_id,
            raw_value,
            role.as_str(),
            status.as_str(),
            i64::from(is_primary),
            now,
        ],
        |r| r.get(0),
    )
    .map_err(Into::into)
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal SQLite row insert helper"
)]
pub(crate) fn insert_evidence_row(
    conn: &Connection,
    source_id: i64,
    kind: SourceEvidenceKind,
    created_at: i64,
    image_revision: Option<i64>,
    related_archive_id: Option<i64>,
    ref_label: Option<&str>,
    summary: Option<&str>,
    dedup_key: &str,
) -> Result<bool> {
    let changed = exec(
        conn,
        "INSERT OR IGNORE INTO archive_source_evidence (
             source_id, kind, created_at, image_revision, related_archive_id,
             ref_label, summary, dedup_key
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            source_id,
            kind.as_str(),
            created_at,
            image_revision,
            related_archive_id,
            ref_label,
            summary,
            dedup_key,
        ],
    )?;
    Ok(changed > 0)
}

/// Ingest `source:`, `gid:`, `eh_gid:` tags onto an archive as unverified evidence without
/// touching any existing `confirmed` / `rejected` / `is_primary` decisions.
fn ingest_source_tags(
    conn: &Connection,
    archive_id: i64,
    image_revision: i64,
    tags: &[Tag],
    extra_evidence: Option<(SourceEvidenceKind, &'static str, &'static str)>,
    now: i64,
) -> Result<bool> {
    let mut changed = false;
    // Pass 1: `source:` URL tags first so bare `gid:`/`eh_gid:` tags can attach cleanly to matching URL rows.
    for tag in tags {
        if tag.namespace.eq_ignore_ascii_case("source")
            && let Some(norm) = normalize_source_url(&tag.value)
        {
            let existing = query_opt(
                conn,
                "SELECT id FROM archive_source WHERE archive_id = ?1 AND kind = 'url' AND canonical_key = ?2",
                params![archive_id, norm.canonical],
                |r| r.get::<_, i64>(0),
            )?;
            let source_id = match existing {
                Some(id) => id,
                None => {
                    changed = true;
                    upsert_source_row(
                        conn,
                        archive_id,
                        norm.site,
                        SourceKind::Url,
                        &norm.canonical,
                        Some(&norm.canonical),
                        norm.external_id.as_deref(),
                        None,
                        SourceRole::UnverifiedLead,
                        SourceStatus::Unverified,
                        false,
                        now,
                    )?
                }
            };
            let dedup = format!("tag:source:{}", norm.canonical);
            changed |= insert_evidence_row(
                conn,
                source_id,
                SourceEvidenceKind::TagSource,
                now,
                Some(image_revision),
                None,
                Some("tag:source"),
                None,
                &dedup,
            )?;
            if let Some((ev_kind, ref_label, key_prefix)) = extra_evidence {
                let extra_dedup = format!("{key_prefix}:{}", norm.canonical);
                changed |= insert_evidence_row(
                    conn,
                    source_id,
                    ev_kind,
                    now,
                    Some(image_revision),
                    None,
                    Some(ref_label),
                    None,
                    &extra_dedup,
                )?;
            }
        }
    }
    // Pass 2: `gid:` and `eh_gid:` tags.
    for tag in tags {
        let (ev_kind, ref_label) = if tag.namespace.eq_ignore_ascii_case("gid") {
            (SourceEvidenceKind::TagGid, "tag:gid")
        } else if tag.namespace.eq_ignore_ascii_case("eh_gid") {
            (SourceEvidenceKind::TagEhGid, "tag:eh_gid")
        } else {
            continue;
        };
        let Some(gid) = parse_positive_gid(&tag.value) else {
            continue;
        };
        let gid_str = gid.to_string();
        // Keep an existing bare GID; otherwise prefer an unambiguous active URL.
        let bare_existing = query_opt(
            conn,
            "SELECT id FROM archive_source WHERE archive_id = ?1 AND kind = 'eh_gid' AND canonical_key = ?2",
            params![archive_id, gid_str],
            |r| r.get::<_, i64>(0),
        )?;
        let source_id = if let Some(id) = bare_existing {
            id
        } else {
            let mut matching_urls: Vec<(i64, bool)> = query_vec(
                conn,
                "SELECT id, status = 'rejected' FROM archive_source
                 WHERE archive_id = ?1 AND site = 'ehentai' AND kind = 'url' AND external_id = ?2",
                params![archive_id, gid_str],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            // A tag on a rejected URL remains evidence, not a new active lead.
            // If several tokens were all rejected, don't guess which one it belongs to.
            if matching_urls.len() > 1 {
                matching_urls.retain(|&(_, rejected)| !rejected);
                if matching_urls.is_empty() {
                    continue;
                }
            }
            if let [(id, _)] = matching_urls.as_slice() {
                *id
            } else {
                changed = true;
                upsert_source_row(
                    conn,
                    archive_id,
                    SourceSite::Ehentai,
                    SourceKind::EhGid,
                    &gid_str,
                    None,
                    Some(&gid_str),
                    None,
                    SourceRole::UnverifiedLead,
                    SourceStatus::Unverified,
                    false,
                    now,
                )?
            }
        };
        let dedup = format!("{ref_label}:{gid_str}");
        changed |= insert_evidence_row(
            conn,
            source_id,
            ev_kind,
            now,
            Some(image_revision),
            None,
            Some(ref_label),
            None,
            &dedup,
        )?;
        if let Some((extra_kind, extra_ref, key_prefix)) = extra_evidence {
            let extra_dedup = format!("{key_prefix}:gid:{gid_str}");
            changed |= insert_evidence_row(
                conn,
                source_id,
                extra_kind,
                now,
                Some(image_revision),
                None,
                Some(extra_ref),
                None,
                &extra_dedup,
            )?;
        }
    }
    Ok(changed)
}

/// Rebuild `archive_source_index` for all archives from active (`status != 'rejected'`) rows in
/// `archive_source` and their evidence origins.
pub(crate) fn rebuild_source_index_from_records(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM archive_source_index", [])?;
    let archive_ids: Vec<i64> = query_vec(
        conn,
        "SELECT DISTINCT archive_id FROM archive_source WHERE status != 'rejected' ORDER BY archive_id",
        [],
        |r| r.get(0),
    )?;
    for archive_id in archive_ids {
        sync_source_index_rows(conn, archive_id)?;
    }
    Ok(())
}

/// Synchronize `archive_source_index` rows for one archive strictly from its active `archive_source`
/// rows (`status != 'rejected'`) and their `archive_source_evidence` origins.
pub(crate) fn sync_source_index_rows(conn: &Connection, archive_id: i64) -> Result<()> {
    exec(
        conn,
        "DELETE FROM archive_source_index WHERE archive_id = ?1",
        [archive_id],
    )?;
    let records = load_archive_sources(conn, archive_id, 0)?;
    let mut insert = conn.prepare_cached(
        "INSERT OR IGNORE INTO archive_source_index (kind, key, archive_id, origin)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for rec in records {
        if rec.status == SourceStatus::Rejected {
            continue;
        }
        let mut url_origins = BTreeSet::new();
        let mut gid_origins = BTreeSet::new();
        if rec.is_primary {
            url_origins.insert(SourceOrigin::SourceUrl);
            gid_origins.insert(SourceOrigin::SourceUrl);
        }
        for ev in &rec.evidence {
            match ev.kind {
                SourceEvidenceKind::LegacySourceUrl => {
                    url_origins.insert(SourceOrigin::SourceUrl);
                    gid_origins.insert(SourceOrigin::SourceUrl);
                }
                SourceEvidenceKind::TagSource => {
                    url_origins.insert(SourceOrigin::TagSource);
                    gid_origins.insert(SourceOrigin::TagSource);
                }
                SourceEvidenceKind::TagGid => {
                    gid_origins.insert(SourceOrigin::TagGid);
                }
                SourceEvidenceKind::TagEhGid => {
                    gid_origins.insert(SourceOrigin::TagEhGid);
                }
                SourceEvidenceKind::LrrImport
                | SourceEvidenceKind::MetadataFetch
                | SourceEvidenceKind::CopyMerge
                | SourceEvidenceKind::HumanReview
                | SourceEvidenceKind::ExternalReport => {}
            }
        }
        if url_origins.is_empty() {
            url_origins.insert(SourceOrigin::SourceRecord);
        }
        if gid_origins.is_empty() {
            gid_origins.insert(SourceOrigin::SourceRecord);
        }
        if let Some(url) = rec.url.as_deref() {
            for origin in &url_origins {
                insert.execute(params![
                    SourceKind::Url.as_str(),
                    url,
                    archive_id,
                    origin.as_str()
                ])?;
            }
        }
        if rec.site == SourceSite::Ehentai
            && let Some(gid) = rec.external_id.as_deref()
        {
            for origin in &gid_origins {
                insert.execute(params![
                    SourceKind::EhGid.as_str(),
                    gid,
                    archive_id,
                    origin.as_str()
                ])?;
            }
        }
    }
    Ok(())
}

/// Reconcile `archive_source` when `archive.source_url` is explicitly set or cleared via legacy
/// `PATCH /api/archives/{id}` or metadata apply.
///
/// Guarantees a single non-drifting primary source projection without silently deleting reviewed
/// decisions or evidence-backed secondary sources.
pub(crate) fn sync_after_set_source_url(
    conn: &Connection,
    archive_id: i64,
    new_source_url: Option<&str>,
    evidence_kind: SourceEvidenceKind,
    ref_label: &str,
) -> Result<()> {
    let image_rev: i64 = query_opt(
        conn,
        "SELECT image_revision FROM archive WHERE id = ?1",
        [archive_id],
        |r| r.get(0),
    )?
    .unwrap_or(0);
    let now = now_ms();
    let parsed_new = new_source_url.and_then(normalize_source_url);
    let new_canonical = parsed_new.as_ref().map(|n| n.canonical.as_str());

    // Handle any existing primary row that no longer matches the new source_url.
    let existing_primary: Option<(i64, String, String, String)> = query_opt(
        conn,
        "SELECT id, kind, canonical_key, status FROM archive_source
         WHERE archive_id = ?1 AND is_primary = 1",
        [archive_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if let Some((old_id, old_kind, old_key, old_status)) = existing_primary {
        let same = old_kind == "url" && new_canonical == Some(old_key.as_str());
        if !same {
            exec(
                conn,
                "UPDATE archive_source SET is_primary = 0, updated_at = ?2 WHERE id = ?1",
                params![old_id, now],
            )?;
            // Remove the legacy_source_url evidence since it no longer occupies archive.source_url.
            exec(
                conn,
                "DELETE FROM archive_source_evidence WHERE source_id = ?1 AND kind = 'legacy_source_url'",
                [old_id],
            )?;
            let remaining_ev: i64 = conn
                .prepare_cached(
                    "SELECT count(*) FROM archive_source_evidence WHERE source_id = ?1",
                )?
                .query_row([old_id], |r| r.get(0))?;
            if old_status == SourceStatus::Unverified.as_str() && remaining_ev == 0 {
                exec(conn, "DELETE FROM archive_source WHERE id = ?1", [old_id])?;
            } else if old_status == SourceStatus::Unverified.as_str() {
                exec(
                    conn,
                    "UPDATE archive_source SET role = 'unverified_lead', updated_at = ?2 WHERE id = ?1",
                    params![old_id, now],
                )?;
            }
        }
    }

    if let Some(norm) = parsed_new {
        let raw_display = new_source_url.and_then(safe_raw_source_display);
        let existing: Option<(i64, String, String)> = query_opt(
            conn,
            "SELECT id, role, status FROM archive_source
             WHERE archive_id = ?1 AND kind = 'url' AND canonical_key = ?2",
            params![archive_id, norm.canonical],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let source_id = if let Some((id, role_str, status_str)) = existing {
            // Explicit edit on archive.source_url promotes this record to primary.
            // Never silently auto-confirm a role change or revived rejected source.
            let next_role = if role_str == SourceRole::RepackedSamePages.as_str() {
                SourceRole::RepackedSamePages.as_str()
            } else {
                SourceRole::CurrentVersion.as_str()
            };
            let reset_review =
                role_str != next_role || status_str == SourceStatus::Rejected.as_str();
            let next_status = if reset_review {
                SourceStatus::Unverified.as_str()
            } else {
                status_str.as_str()
            };
            if reset_review {
                exec(
                    conn,
                    "UPDATE archive_source
                     SET is_primary = 1, role = ?2, status = ?3,
                         linked_image_revision = NULL, reviewed_at = NULL,
                         raw_value = COALESCE(?4, raw_value), updated_at = ?5
                     WHERE id = ?1",
                    params![id, next_role, next_status, raw_display, now],
                )?;
            } else {
                exec(
                    conn,
                    "UPDATE archive_source
                     SET is_primary = 1, role = ?2, status = ?3,
                         raw_value = COALESCE(?4, raw_value), updated_at = ?5
                     WHERE id = ?1",
                    params![id, next_role, next_status, raw_display, now],
                )?;
            }
            id
        } else {
            let id = upsert_source_row(
                conn,
                archive_id,
                norm.site,
                SourceKind::Url,
                &norm.canonical,
                Some(&norm.canonical),
                norm.external_id.as_deref(),
                raw_display.as_deref(),
                SourceRole::CurrentVersion,
                SourceStatus::Unverified,
                true,
                now,
            )?;
            // If an unverified non-primary bare `eh_gid` row existed for the same GID, fold its evidence
            // into this canonical URL row so we don't duplicate the same GID.
            if let Some(gid) = norm.eh_gid {
                fold_unverified_bare_gid_into_url(conn, archive_id, &gid.to_string(), id)?;
            }
            id
        };
        let dedup = if evidence_kind == SourceEvidenceKind::LegacySourceUrl {
            "legacy_source_url".to_owned()
        } else {
            format!(
                "{}:{}:{}",
                evidence_kind.as_str(),
                ref_label,
                norm.canonical
            )
        };
        insert_evidence_row(
            conn,
            source_id,
            evidence_kind,
            now,
            Some(image_rev),
            None,
            Some(ref_label),
            None,
            &dedup,
        )?;
    }

    // Re-attach any current source tags (e.g. if clearing primary should keep tag:gid alive).
    let tags = read_source_tags(conn, archive_id)?;
    ingest_source_tags(conn, archive_id, image_rev, &tags, None, now)?;
    bump_source_version(conn, archive_id)?;
    sync_source_index_rows(conn, archive_id)
}

/// Synchronize tag-derived source evidence after tag edits (`replace_tags`, `add_tags`,
/// `remove_tags`, `rename_tag`). Never touches reviewed (`confirmed`/`rejected`) decisions
/// or primary selection.
pub(crate) fn sync_after_tag_change(
    conn: &Connection,
    archive_id: i64,
    extra_evidence: Option<(SourceEvidenceKind, &'static str, &'static str)>,
) -> Result<()> {
    let image_rev: i64 = query_opt(
        conn,
        "SELECT image_revision FROM archive WHERE id = ?1",
        [archive_id],
        |r| r.get(0),
    )?
    .unwrap_or(0);
    let now = now_ms();
    let tags = read_source_tags(conn, archive_id)?;

    // Build expected set of tag-evidence dedup keys currently present on this archive.
    let mut expected_tag_dedups = HashSet::new();
    for tag in &tags {
        if tag.namespace.eq_ignore_ascii_case("source") {
            if let Some(norm) = normalize_source_url(&tag.value) {
                expected_tag_dedups.insert(format!("tag:source:{}", norm.canonical));
            }
        } else if tag.namespace.eq_ignore_ascii_case("gid") {
            if let Some(gid) = parse_positive_gid(&tag.value) {
                expected_tag_dedups.insert(format!("tag:gid:{gid}"));
            }
        } else if tag.namespace.eq_ignore_ascii_case("eh_gid")
            && let Some(gid) = parse_positive_gid(&tag.value)
        {
            expected_tag_dedups.insert(format!("tag:eh_gid:{gid}"));
        }
    }

    let mut changed = false;
    // Remove stale tag_* evidence rows for tags that were explicitly removed from archive_tag,
    // preserving historical copy-merge provenance (`dedup_key LIKE 'merged:%'`, INV-S11).
    let existing_tag_ev: Vec<(i64, i64, String, String)> = query_vec(
        conn,
        "SELECT e.id, e.source_id, e.dedup_key, e.kind
         FROM archive_source_evidence e
         JOIN archive_source s ON s.id = e.source_id
         WHERE s.archive_id = ?1 AND e.kind IN ('tag_source', 'tag_gid', 'tag_eh_gid')
           AND e.dedup_key NOT LIKE 'merged:%'",
        [archive_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let mut touched_sources: HashMap<i64, bool> = HashMap::new();
    for (ev_id, source_id, dedup_key, ev_kind) in existing_tag_ev {
        if !expected_tag_dedups.contains(&dedup_key) {
            exec(
                conn,
                "DELETE FROM archive_source_evidence WHERE id = ?1",
                [ev_id],
            )?;
            let lost_tag_source = touched_sources.entry(source_id).or_insert(false);
            if ev_kind == SourceEvidenceKind::TagSource.as_str() {
                *lost_tag_source = true;
            }
            changed = true;
        }
    }
    for (source_id, lost_tag_source) in touched_sources {
        let info: Option<(String, String, bool, i64, i64)> = query_opt(
            conn,
            "SELECT s.status, s.kind, s.is_primary,
                    (SELECT count(*) FROM archive_source_evidence WHERE source_id = s.id),
                    (SELECT count(*) FROM archive_source_evidence
                     WHERE source_id = s.id
                       AND (kind NOT IN ('tag_gid', 'tag_eh_gid') OR dedup_key LIKE 'merged:%'))
             FROM archive_source s WHERE s.id = ?1",
            [source_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
        // Delete unverified non-primary rows with no remaining evidence, or URL rows that lost
        // their `tag_source` attestation leaving only bare `tag_gid`/`tag_eh_gid` evidence
        // (so `ingest_source_tags` below cleanly recreates a bare `eh_gid` record without the
        // deleted URL+token).
        if let Some((status, kind, is_primary, ev_count, url_attesting_ev_count)) = info
            && status == SourceStatus::Unverified.as_str()
            && !is_primary
            && (ev_count == 0
                || (lost_tag_source
                    && kind == SourceKind::Url.as_str()
                    && url_attesting_ev_count == 0))
        {
            exec(
                conn,
                "DELETE FROM archive_source WHERE id = ?1",
                [source_id],
            )?;
        }
    }

    changed |= ingest_source_tags(conn, archive_id, image_rev, &tags, extra_evidence, now)?;
    if changed {
        bump_source_version(conn, archive_id)?;
    }
    sync_source_index_rows(conn, archive_id)
}

/// Synchronize sources during `save_archive` (new scan or rescan update) without ever
/// overwriting reviewed decisions or bumping `source_version` on unchanged rescans.
pub(crate) fn sync_after_save_archive(
    conn: &Connection,
    archive_id: i64,
    is_new: bool,
    source_url: Option<&str>,
) -> Result<()> {
    let image_rev: i64 = query_opt(
        conn,
        "SELECT image_revision FROM archive WHERE id = ?1",
        [archive_id],
        |r| r.get(0),
    )?
    .unwrap_or(0);
    let now = now_ms();
    let mut changed = false;
    if let Some(raw) = source_url
        && !is_placeholder_source(raw)
        && let Some(norm) = normalize_source_url(raw)
    {
        let has_primary = query_opt(
            conn,
            "SELECT id FROM archive_source WHERE archive_id = ?1 AND is_primary = 1",
            [archive_id],
            |r| r.get::<_, i64>(0),
        )?
        .is_some();
        let existing = query_opt(
            conn,
            "SELECT id FROM archive_source WHERE archive_id = ?1 AND kind = 'url' AND canonical_key = ?2",
            params![archive_id, norm.canonical],
            |r| r.get::<_, i64>(0),
        )?;
        let source_id = match existing {
            Some(id) => id,
            None => {
                changed = true;
                upsert_source_row(
                    conn,
                    archive_id,
                    norm.site,
                    SourceKind::Url,
                    &norm.canonical,
                    Some(&norm.canonical),
                    norm.external_id.as_deref(),
                    safe_raw_source_display(raw).as_deref(),
                    if has_primary {
                        SourceRole::UnverifiedLead
                    } else {
                        SourceRole::CurrentVersion
                    },
                    SourceStatus::Unverified,
                    !has_primary,
                    now,
                )?
            }
        };
        changed |= insert_evidence_row(
            conn,
            source_id,
            SourceEvidenceKind::LegacySourceUrl,
            now,
            Some(image_rev),
            None,
            Some("source_url"),
            None,
            "legacy_source_url",
        )?;
    }
    if changed && !is_new {
        bump_source_version(conn, archive_id)?;
    }
    sync_source_index_rows(conn, archive_id)
}

fn lrr_can_be_primary(
    existing_url: Option<&str>,
    existing_has_primary: bool,
    has_reviewed: bool,
) -> bool {
    let existing_has_real_url =
        existing_url.is_some_and(|u| !u.trim().is_empty() && !is_placeholder_source(u));
    !existing_has_real_url && !existing_has_primary && !has_reviewed
}

/// Compact existing source record used by read-only LRR migration previews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LrrExistingSource {
    pub site: SourceSite,
    pub kind: SourceKind,
    pub canonical_key: String,
    pub external_id: Option<String>,
    pub status: SourceStatus,
    pub is_primary: bool,
}

/// Per-archive source snapshot loaded in bulk inside one WAL snapshot for LRR migration preview.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LrrArchiveSourceState {
    pub source_url: Option<String>,
    pub sources: Vec<LrrExistingSource>,
}

/// Classification result matching [`apply_lrr_sources`] + [`ingest_source_tags`] for one archive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LrrSourceImportPlan {
    pub primary_sources_to_set: usize,
    pub secondary_leads_to_add: usize,
    pub source_conflicts: usize,
    pub skipped_reasons: BTreeMap<String, usize>,
}

/// Pure read-only classifier sharing the exact promotion, preservation, and `source:`/`gid:`
/// folding semantics of [`apply_lrr_sources`] and [`ingest_source_tags`].
pub fn preview_lrr_source_import(
    existing: &LrrArchiveSourceState,
    lrr_source_url: Option<&str>,
    lrr_tags: &[Tag],
) -> LrrSourceImportPlan {
    let mut plan = LrrSourceImportPlan::default();
    let bump = |map: &mut BTreeMap<String, usize>, reason: &str| {
        *map.entry(reason.to_owned()).or_insert(0) += 1;
    };

    let existing_has_primary = existing.sources.iter().any(|s| s.is_primary);
    let has_reviewed = existing
        .sources
        .iter()
        .any(|s| s.status != SourceStatus::Unverified);
    let can_be_primary = lrr_can_be_primary(
        existing.source_url.as_deref(),
        existing_has_primary,
        has_reviewed,
    );

    let mut tracked_urls: HashMap<String, (SourceStatus, bool)> = HashMap::new();
    let mut tracked_bare_gids: HashMap<String, SourceStatus> = HashMap::new();
    let mut eh_urls_by_gid: HashMap<String, Vec<SourceStatus>> = HashMap::new();

    for src in &existing.sources {
        match src.kind {
            SourceKind::Url => {
                tracked_urls.insert(src.canonical_key.clone(), (src.status, src.is_primary));
                if src.site == SourceSite::Ehentai
                    && let Some(gid) = src.external_id.as_deref()
                {
                    eh_urls_by_gid
                        .entry(gid.to_owned())
                        .or_default()
                        .push(src.status);
                }
            }
            SourceKind::EhGid => {
                tracked_bare_gids.insert(src.canonical_key.clone(), src.status);
            }
        }
    }

    if let Some(raw_lrr) = lrr_source_url.map(str::trim).filter(|s| !s.is_empty()) {
        if is_placeholder_source(raw_lrr) {
            bump(&mut plan.skipped_reasons, "placeholder_nogalleryinehentai");
        } else if let Some(norm) = normalize_source_url(raw_lrr) {
            if let Some(&(status, is_primary)) = tracked_urls.get(&norm.canonical) {
                if !is_primary && status == SourceStatus::Unverified && can_be_primary {
                    plan.primary_sources_to_set += 1;
                    tracked_urls.insert(norm.canonical, (SourceStatus::Unverified, true));
                } else if status != SourceStatus::Unverified {
                    bump(&mut plan.skipped_reasons, "preserved_reviewed_decision");
                } else {
                    bump(&mut plan.skipped_reasons, "already_tracked");
                }
            } else {
                if can_be_primary {
                    plan.primary_sources_to_set += 1;
                    tracked_urls.insert(norm.canonical.clone(), (SourceStatus::Unverified, true));
                } else {
                    plan.secondary_leads_to_add += 1;
                    plan.source_conflicts += 1;
                    bump(&mut plan.skipped_reasons, "preserved_existing_primary");
                    tracked_urls.insert(norm.canonical.clone(), (SourceStatus::Unverified, false));
                }
                if norm.site == SourceSite::Ehentai
                    && let Some(gid) = norm.external_id.as_deref()
                {
                    eh_urls_by_gid
                        .entry(gid.to_owned())
                        .or_default()
                        .push(SourceStatus::Unverified);
                }
            }
        } else {
            bump(&mut plan.skipped_reasons, "invalid_source_url");
        }
    }

    // Pass 1: `source:` tags first (matching `ingest_source_tags`).
    for tag in lrr_tags {
        if !tag.namespace.eq_ignore_ascii_case("source") {
            continue;
        }
        if is_placeholder_source(&tag.value) {
            bump(&mut plan.skipped_reasons, "placeholder_nogalleryinehentai");
        } else if let Some(norm) = normalize_source_url(&tag.value) {
            if let Some(&(status, _)) = tracked_urls.get(&norm.canonical) {
                if status != SourceStatus::Unverified {
                    bump(&mut plan.skipped_reasons, "preserved_reviewed_decision");
                } else {
                    bump(&mut plan.skipped_reasons, "already_tracked");
                }
            } else {
                plan.secondary_leads_to_add += 1;
                tracked_urls.insert(norm.canonical.clone(), (SourceStatus::Unverified, false));
                if norm.site == SourceSite::Ehentai
                    && let Some(gid) = norm.external_id.as_deref()
                {
                    eh_urls_by_gid
                        .entry(gid.to_owned())
                        .or_default()
                        .push(SourceStatus::Unverified);
                }
            }
        } else {
            bump(&mut plan.skipped_reasons, "invalid_source_tag");
        }
    }

    // Pass 2: `gid:` / `eh_gid:` tags fold onto an unambiguous matching EH URL row.
    for tag in lrr_tags {
        if !tag.namespace.eq_ignore_ascii_case("gid")
            && !tag.namespace.eq_ignore_ascii_case("eh_gid")
        {
            continue;
        }
        let Some(gid) = parse_positive_gid(&tag.value) else {
            bump(&mut plan.skipped_reasons, "invalid_source_tag");
            continue;
        };
        let gid_str = gid.to_string();
        if let Some(&status) = tracked_bare_gids.get(&gid_str) {
            if status != SourceStatus::Unverified {
                bump(&mut plan.skipped_reasons, "preserved_reviewed_decision");
            } else {
                bump(&mut plan.skipped_reasons, "already_tracked");
            }
            continue;
        }
        let mut matching_urls = eh_urls_by_gid.get(&gid_str).cloned().unwrap_or_default();
        if matching_urls.len() > 1 {
            matching_urls.retain(|&st| st != SourceStatus::Rejected);
            if matching_urls.is_empty() {
                bump(&mut plan.skipped_reasons, "preserved_reviewed_decision");
                continue;
            }
        }
        if let [status] = matching_urls.as_slice() {
            if *status != SourceStatus::Unverified {
                bump(&mut plan.skipped_reasons, "preserved_reviewed_decision");
            } else {
                bump(&mut plan.skipped_reasons, "already_tracked");
            }
        } else {
            plan.secondary_leads_to_add += 1;
            tracked_bare_gids.insert(gid_str, SourceStatus::Unverified);
        }
    }

    plan
}

/// Safe LRR archive source import:
/// - Never overwrites an existing real (non-placeholder) `archive.source_url` or confirmed primary.
/// - Never revives an explicitly `rejected` source into primary.
/// - Records competing LRR sources as unverified leads with `lrr_import` evidence.
/// - Idempotent across repeated imports and restarts.
pub(crate) fn apply_lrr_sources(
    conn: &Connection,
    archive_id: i64,
    lrr_source_url: Option<&str>,
    lrr_tags: &[Tag],
) -> Result<()> {
    let (existing_url, image_rev): (Option<String>, i64) = query_opt(
        conn,
        "SELECT source_url, image_revision FROM archive WHERE id = ?1",
        [archive_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?
    .unwrap_or((None, 0));
    let now = now_ms();
    let mut changed = false;

    let existing_has_real_url = existing_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty() && !is_placeholder_source(u));
    let existing_primary_id: Option<i64> = query_opt(
        conn,
        "SELECT id FROM archive_source WHERE archive_id = ?1 AND is_primary = 1",
        [archive_id],
        |r| r.get(0),
    )?;
    let has_reviewed_primary_or_clear = query_opt(
        conn,
        "SELECT 1 FROM archive_source WHERE archive_id = ?1 AND status != 'unverified' LIMIT 1",
        [archive_id],
        |_| Ok(()),
    )?
    .is_some();
    let can_be_primary = lrr_can_be_primary(
        existing_url.as_deref(),
        existing_primary_id.is_some(),
        has_reviewed_primary_or_clear,
    );

    if let Some(raw_lrr) = lrr_source_url.map(str::trim).filter(|s| !s.is_empty()) {
        if is_placeholder_source(raw_lrr) {
            // Only store placeholder in archive.source_url if currently empty (never overwrite real source).
            if existing_url.as_deref().is_none_or(|u| u.trim().is_empty())
                && existing_primary_id.is_none()
            {
                exec(
                    conn,
                    "UPDATE archive SET source_url = ?2 WHERE id = ?1",
                    params![archive_id, raw_lrr],
                )?;
                changed = true;
            }
        } else if let Some(norm) = normalize_source_url(raw_lrr) {
            let safe_display = safe_raw_source_display(raw_lrr);
            let stored_url = safe_display.as_deref().unwrap_or(norm.canonical.as_str());
            let existing_row: Option<(i64, String, bool)> = query_opt(
                conn,
                "SELECT id, status, is_primary FROM archive_source
                 WHERE archive_id = ?1 AND kind = 'url' AND canonical_key = ?2",
                params![archive_id, norm.canonical],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let source_id = match existing_row {
                Some((id, status, is_primary)) => {
                    // Never overwrite reviewed decisions or demote/revive rejected records!
                    if !is_primary && status == SourceStatus::Unverified.as_str() && can_be_primary
                    {
                        exec(
                            conn,
                            "UPDATE archive_source SET is_primary = 1, role = 'current_version',
                                 raw_value = COALESCE(?2, raw_value), updated_at = ?3
                             WHERE id = ?1",
                            params![id, safe_display, now],
                        )?;
                        exec(
                            conn,
                            "UPDATE archive SET source_url = ?2 WHERE id = ?1",
                            params![archive_id, stored_url],
                        )?;
                        changed = true;
                    }
                    id
                }
                None => {
                    let id = upsert_source_row(
                        conn,
                        archive_id,
                        norm.site,
                        SourceKind::Url,
                        &norm.canonical,
                        Some(&norm.canonical),
                        norm.external_id.as_deref(),
                        safe_display.as_deref(),
                        if can_be_primary {
                            SourceRole::CurrentVersion
                        } else {
                            SourceRole::UnverifiedLead
                        },
                        SourceStatus::Unverified,
                        can_be_primary,
                        now,
                    )?;
                    if can_be_primary {
                        exec(
                            conn,
                            "UPDATE archive SET source_url = ?2 WHERE id = ?1",
                            params![archive_id, stored_url],
                        )?;
                    }
                    changed = true;
                    id
                }
            };
            let dedup = format!("lrr_import:{}", norm.canonical);
            changed |= insert_evidence_row(
                conn,
                source_id,
                SourceEvidenceKind::LrrImport,
                now,
                Some(image_rev),
                None,
                Some("lrr:source"),
                None,
                &dedup,
            )?;
        } else if !existing_has_real_url
            && existing_primary_id.is_none()
            && let Some(clean_unparseable) = sanitize_archive_source_url(raw_lrr)
        {
            // Preserve legacy unparseable non-placeholder value only when archive has no real source.
            exec(
                conn,
                "UPDATE archive SET source_url = ?2 WHERE id = ?1",
                params![archive_id, clean_unparseable],
            )?;
            changed = true;
        }
    }

    changed |= ingest_source_tags(
        conn,
        archive_id,
        image_rev,
        lrr_tags,
        Some((SourceEvidenceKind::LrrImport, "lrr:tag", "lrr_tag")),
        now,
    )?;
    if changed {
        bump_source_version(conn, archive_id)?;
    }
    sync_source_index_rows(conn, archive_id)
}

/// Transfer all source records and evidence from `other` onto `keep` during exact-copy merge
/// (`Writer::merge_copy`) in the same SQLite transaction, preserving full traceability via
/// `copy_merge` evidence citing `related_archive_id = other` (`redirect:<other>`).
pub(crate) fn transfer_sources_on_copy_merge(
    conn: &Connection,
    keep: i64,
    other: i64,
) -> Result<()> {
    let keep_rev: i64 = query_opt(
        conn,
        "SELECT image_revision FROM archive WHERE id = ?1",
        [keep],
        |r| r.get(0),
    )?
    .unwrap_or(0);
    let other_rev: i64 = query_opt(
        conn,
        "SELECT image_revision FROM archive WHERE id = ?1",
        [other],
        |r| r.get(0),
    )?
    .unwrap_or(0);
    let keep_sources = load_archive_sources(conn, keep, keep_rev)?;
    let other_sources = load_archive_sources(conn, other, other_rev)?;
    let mut keep_has_primary = keep_sources.iter().any(|s| s.is_primary);
    let keep_has_any_sources = !keep_sources.is_empty();
    let other_has_primary = other_sources.iter().any(|s| s.is_primary);
    let keep_raw_url: Option<String> = query_opt(
        conn,
        "SELECT source_url FROM archive WHERE id = ?1",
        [keep],
        |r| r.get(0),
    )?
    .flatten();
    let other_raw_url: Option<String> = query_opt(
        conn,
        "SELECT source_url FROM archive WHERE id = ?1",
        [other],
        |r| r.get(0),
    )?
    .flatten();
    let keep_has_any_url = keep_raw_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty());

    let now = now_ms();
    let ref_label = format!("redirect:{other}");
    let mut transferred_any = false;

    for src in other_sources {
        let existing: Option<(i64, String, bool)> = query_opt(
            conn,
            "SELECT id, status, is_primary FROM archive_source
             WHERE archive_id = ?1 AND kind = ?2 AND canonical_key = ?3",
            params![keep, src.kind.as_str(), src.key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let target_source_id = match existing {
            Some((id, _, _)) => id,
            None => {
                // Only inherit primary if `keep` currently has NO primary and NO existing source_url
                // (including placeholder — never silently overwrite a placeholder or existing primary).
                let inherit_primary = src.is_primary
                    && !keep_has_primary
                    && !keep_has_any_url
                    && src.status != SourceStatus::Rejected
                    && src.role.can_be_primary();
                let next_role = if inherit_primary {
                    src.role
                } else if src.role == SourceRole::CurrentVersion
                    && src.status == SourceStatus::Unverified
                {
                    SourceRole::UnverifiedLead
                } else {
                    src.role
                };
                let linked_rev = if src.status == SourceStatus::Confirmed {
                    match src.linked_image_revision {
                        Some(rev) if rev == other_rev => Some(keep_rev),
                        Some(_) => Some(keep_rev - 1),
                        None => None,
                    }
                } else {
                    None
                };
                let id: i64 = conn
                    .prepare_cached(
                        "INSERT INTO archive_source (
                         archive_id, site, kind, canonical_key, url, external_id, raw_value,
                         role, status, is_primary, linked_image_revision, note,
                         created_at, updated_at, reviewed_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                     RETURNING id",
                    )?
                    .query_row(
                        params![
                            keep,
                            src.site.as_str(),
                            src.kind.as_str(),
                            src.key,
                            src.url,
                            src.external_id,
                            src.raw_value,
                            next_role.as_str(),
                            src.status.as_str(),
                            i64::from(inherit_primary),
                            linked_rev,
                            src.note,
                            src.created_at,
                            now,
                            src.reviewed_at,
                        ],
                        |r| r.get(0),
                    )?;
                if inherit_primary {
                    keep_has_primary = true;
                    let projected = sanitize_archive_source_url(&src.projected_source_url());
                    exec(
                        conn,
                        "UPDATE archive SET source_url = ?2 WHERE id = ?1",
                        params![keep, projected],
                    )?;
                }
                id
            }
        };
        // Copy all original evidence items with merge-scoped dedup keys, plus one `copy_merge` link.
        for ev in src.evidence {
            let dedup = format!(
                "merged:{other}:{}:{}:{}",
                ev.kind.as_str(),
                ev.ref_label.as_deref().unwrap_or(""),
                ev.summary.as_deref().unwrap_or("")
            );
            insert_evidence_row(
                conn,
                target_source_id,
                ev.kind,
                ev.created_at,
                ev.image_revision,
                ev.related_archive_id.or(Some(other)),
                ev.ref_label.as_deref(),
                ev.summary.as_deref(),
                &dedup,
            )?;
        }
        let merge_dedup = format!("copy_merge:{other}:{}", src.key);
        insert_evidence_row(
            conn,
            target_source_id,
            SourceEvidenceKind::CopyMerge,
            now,
            Some(keep_rev),
            Some(other),
            Some(&ref_label),
            Some("精确副本合并保留来源记录"),
            &merge_dedup,
        )?;
        transferred_any = true;
    }

    // Sole owner of `keep.source_url` inheritance (INV-S9): only carry over a non-primary
    // placeholder/unparseable `source_url` when `other` had no primary record and `keep` has
    // neither a `source_url` nor any existing `archive_source` records.
    if !keep_has_primary
        && !keep_has_any_url
        && !keep_has_any_sources
        && !other_has_primary
        && let Some(raw_other) = other_raw_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
        && normalize_source_url(raw_other).is_none()
        && let Some(clean_other) = sanitize_archive_source_url(raw_other)
    {
        exec(
            conn,
            "UPDATE archive SET source_url = ?2 WHERE id = ?1",
            params![keep, clean_other],
        )?;
        transferred_any = true;
    }

    if transferred_any {
        bump_source_version(conn, keep)?;
    }
    sync_source_index_rows(conn, keep)?;
    Ok(())
}

fn fold_unverified_bare_gid_into_url(
    conn: &Connection,
    archive_id: i64,
    gid: &str,
    url_source_id: i64,
) -> Result<()> {
    let bare: Option<(i64, String, bool)> = query_opt(
        conn,
        "SELECT id, status, is_primary FROM archive_source
         WHERE archive_id = ?1 AND kind = 'eh_gid' AND canonical_key = ?2",
        params![archive_id, gid],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let Some((bare_id, status, is_primary)) = bare else {
        return Ok(());
    };
    if status != SourceStatus::Unverified.as_str() || is_primary {
        return Ok(());
    }
    exec(
        conn,
        "INSERT OR IGNORE INTO archive_source_evidence (
             source_id, kind, created_at, image_revision, related_archive_id,
             ref_label, summary, dedup_key
         )
         SELECT ?1, kind, created_at, image_revision, related_archive_id,
                ref_label, summary, dedup_key
         FROM archive_source_evidence WHERE source_id = ?2",
        params![url_source_id, bare_id],
    )?;
    exec(conn, "DELETE FROM archive_source WHERE id = ?1", [bare_id])?;
    Ok(())
}

pub(crate) fn bump_source_version(conn: &Connection, archive_id: i64) -> Result<()> {
    exec(
        conn,
        "UPDATE archive SET source_version = source_version + 1 WHERE id = ?1",
        [archive_id],
    )?;
    Ok(())
}

fn read_source_tags(conn: &Connection, archive_id: i64) -> Result<Vec<Tag>> {
    query_vec(
        conn,
        "SELECT t.namespace, t.value
         FROM archive_tag at JOIN tag t ON t.id = at.tag_id
         WHERE at.archive_id = ?1
           AND ((t.full >= 'source:' AND t.full < 'source;')
             OR (t.full >= 'gid:' AND t.full < 'gid;')
             OR (t.full >= 'eh_gid:' AND t.full < 'eh_gid;'))
         ORDER BY t.full",
        [archive_id],
        |r| {
            Ok(Tag {
                namespace: r.get(0)?,
                value: r.get(1)?,
            })
        },
    )
}

pub(crate) fn load_archive_sources(
    conn: &Connection,
    archive_id: i64,
    image_revision: i64,
) -> Result<Vec<ArchiveSourceRecord>> {
    let mut map = load_archive_sources_batch(
        conn,
        &[archive_id],
        &HashMap::from([(archive_id, image_revision)]),
    )?;
    Ok(map.remove(&archive_id).unwrap_or_default())
}

pub(crate) fn load_archive_sources_batch(
    conn: &Connection,
    archive_ids: &[i64],
    revisions: &HashMap<i64, i64>,
) -> Result<HashMap<i64, Vec<ArchiveSourceRecord>>> {
    let mut by_archive: HashMap<i64, Vec<ArchiveSourceRecord>> =
        HashMap::with_capacity(archive_ids.len());
    if archive_ids.is_empty() {
        return Ok(by_archive);
    }
    let mut source_ids = Vec::new();
    let mut source_loc: HashMap<i64, (i64, usize)> = HashMap::new();

    for chunk in archive_ids.chunks(SQL_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT id, archive_id, site, kind, canonical_key, url, external_id, raw_value,
                    role, status, is_primary, linked_image_revision, note,
                    created_at, updated_at, reviewed_at
             FROM archive_source
             WHERE archive_id IN ({placeholders})
             ORDER BY archive_id, is_primary DESC,
                      CASE status WHEN 'confirmed' THEN 0 WHEN 'unverified' THEN 1 ELSE 2 END,
                      site, canonical_key, id"
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let aid: i64 = r.get(1)?;
            let site_s: String = r.get(2)?;
            let kind_s: String = r.get(3)?;
            let role_s: String = r.get(8)?;
            let status_s: String = r.get(9)?;
            let (Some(site), Some(kind), Some(role), Some(status)) = (
                SourceSite::from_db(&site_s),
                SourceKind::from_db(&kind_s),
                SourceRole::from_db(&role_s),
                SourceStatus::from_db(&status_s),
            ) else {
                continue;
            };
            let linked_image_revision: Option<i64> = r.get(11)?;
            let cur_rev = revisions.get(&aid).copied().unwrap_or(0);
            let stale_revision = status == SourceStatus::Confirmed
                && matches!(
                    role,
                    SourceRole::CurrentVersion | SourceRole::RepackedSamePages
                )
                && linked_image_revision.is_some_and(|rev| rev != cur_rev);
            let entry = by_archive.entry(aid).or_default();
            let pos = entry.len();
            entry.push(ArchiveSourceRecord {
                id,
                archive_id: aid,
                site,
                kind,
                key: r.get(4)?,
                url: r.get(5)?,
                external_id: r.get(6)?,
                raw_value: r.get(7)?,
                role,
                status,
                is_primary: r.get::<_, i64>(10)? != 0,
                linked_image_revision,
                stale_revision,
                note: r.get(12)?,
                created_at: r.get(13)?,
                updated_at: r.get(14)?,
                reviewed_at: r.get(15)?,
                evidence: Vec::new(),
            });
            source_ids.push(id);
            source_loc.insert(id, (aid, pos));
        }
    }

    for chunk in source_ids.chunks(SQL_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let ev_sql = format!(
            "SELECT id, source_id, kind, created_at, image_revision, related_archive_id,
                    ref_label, summary
             FROM archive_source_evidence
             WHERE source_id IN ({placeholders})
             ORDER BY source_id, created_at, id"
        );
        let mut stmt = conn.prepare_cached(&ev_sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let sid: i64 = r.get(1)?;
            let kind_s: String = r.get(2)?;
            let Some(kind) = SourceEvidenceKind::from_db(&kind_s) else {
                continue;
            };
            if let Some(&(aid, pos)) = source_loc.get(&sid)
                && let Some(list) = by_archive.get_mut(&aid)
                && let Some(rec) = list.get_mut(pos)
            {
                rec.evidence.push(SourceEvidenceItem {
                    id: r.get(0)?,
                    kind,
                    created_at: r.get(3)?,
                    image_revision: r.get(4)?,
                    related_archive_id: r.get(5)?,
                    ref_label: r.get(6)?,
                    summary: r.get(7)?,
                });
            }
        }
    }

    Ok(by_archive)
}

impl Reader {
    /// Load existing `source_url` and structured source records for a batch of library-relative
    /// paths inside one WAL snapshot (INV-S4), used by read-only LRR migration previews.
    pub fn lrr_preview_states(
        &self,
        paths: &[&str],
    ) -> Result<HashMap<String, LrrArchiveSourceState>> {
        if paths.is_empty() {
            return Ok(HashMap::new());
        }
        ReadTx::run(&self.connection, |tx| {
            let unique_paths: Vec<&str> = paths
                .iter()
                .copied()
                .collect::<HashSet<_>>()
                .into_iter()
                .collect();
            let mut path_to_id: HashMap<String, i64> = HashMap::new();
            let mut by_archive: HashMap<i64, LrrArchiveSourceState> = HashMap::new();

            for chunk in unique_paths.chunks(SQL_CHUNK) {
                let placeholders = vec!["?"; chunk.len()].join(",");
                let primary_sql = format!(
                    "SELECT path, id, source_url FROM archive WHERE path IN ({placeholders})"
                );
                let mut stmt = tx.prepare(&primary_sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    let path: String = r.get(0)?;
                    let id: i64 = r.get(1)?;
                    let source_url: Option<String> = r.get(2)?;
                    path_to_id.insert(path, id);
                    by_archive
                        .entry(id)
                        .or_insert_with(|| LrrArchiveSourceState {
                            source_url,
                            sources: Vec::new(),
                        });
                }

                let copy_sql = format!(
                    "SELECT c.path, a.id, a.source_url
                     FROM archive_copy c
                     JOIN archive a ON a.id = c.archive_id
                     WHERE c.path IN ({placeholders})"
                );
                let mut stmt = tx.prepare(&copy_sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    let path: String = r.get(0)?;
                    let id: i64 = r.get(1)?;
                    let source_url: Option<String> = r.get(2)?;
                    path_to_id.entry(path).or_insert(id);
                    by_archive
                        .entry(id)
                        .or_insert_with(|| LrrArchiveSourceState {
                            source_url,
                            sources: Vec::new(),
                        });
                }
            }

            let archive_ids: Vec<i64> = by_archive.keys().copied().collect();
            for chunk in archive_ids.chunks(SQL_CHUNK) {
                let placeholders = vec!["?"; chunk.len()].join(",");
                let src_sql = format!(
                    "SELECT archive_id, site, kind, canonical_key, external_id, status, is_primary
                     FROM archive_source
                     WHERE archive_id IN ({placeholders})"
                );
                let mut stmt = tx.prepare(&src_sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
                while let Some(r) = rows.next()? {
                    let aid: i64 = r.get(0)?;
                    let site_s: String = r.get(1)?;
                    let kind_s: String = r.get(2)?;
                    let status_s: String = r.get(5)?;
                    let (Some(site), Some(kind), Some(status)) = (
                        SourceSite::from_db(&site_s),
                        SourceKind::from_db(&kind_s),
                        SourceStatus::from_db(&status_s),
                    ) else {
                        continue;
                    };
                    if let Some(state) = by_archive.get_mut(&aid) {
                        state.sources.push(LrrExistingSource {
                            site,
                            kind,
                            canonical_key: r.get(3)?,
                            external_id: r.get(4)?,
                            status,
                            is_primary: r.get::<_, i64>(6)? != 0,
                        });
                    }
                }
            }

            let mut out = HashMap::with_capacity(path_to_id.len());
            for (path, aid) in path_to_id {
                if let Some(state) = by_archive.get(&aid) {
                    out.insert(path, state.clone());
                }
            }
            Ok(out)
        })
    }

    /// Load structured multi-source records and evidence for one archive inside a WAL snapshot.
    pub fn archive_sources(&self, id: i64) -> Result<Vec<ArchiveSourceRecord>> {
        ReadTx::run(&self.connection, |tx| {
            let rev: Option<i64> = query_opt(
                tx,
                "SELECT image_revision FROM archive WHERE id = ?1",
                [id],
                |r| r.get(0),
            )?;
            let Some(rev) = rev else {
                return Ok(Vec::new());
            };
            load_archive_sources(tx, id, rev)
        })
    }

    /// Batched, B-tree indexed lookup by exact GID, normalized URL, and library-relative path,
    /// executed inside a single WAL snapshot (INV-S4) with zero full-library scans.
    pub fn lookup_sources(
        &self,
        gids: &[String],
        urls: &[String],
        paths: &[String],
    ) -> Result<SourceLookupResult> {
        ReadTx::run(&self.connection, |tx| {
            let mut by_gid_map: HashMap<String, BTreeMap<i64, BTreeSet<SourceOrigin>>> =
                HashMap::new();
            let mut by_url_map: HashMap<String, BTreeMap<i64, BTreeSet<SourceOrigin>>> =
                HashMap::new();
            let mut by_path: HashMap<String, (i64, PathMatchKind)> = HashMap::new();
            let mut matched_ids = BTreeSet::new();

            query_source_keys(
                tx,
                SourceKind::EhGid,
                gids,
                &mut by_gid_map,
                &mut matched_ids,
            )?;
            query_source_keys(tx, SourceKind::Url, urls, &mut by_url_map, &mut matched_ids)?;
            query_paths(tx, paths, &mut by_path, &mut matched_ids)?;

            let ids: Vec<i64> = matched_ids.into_iter().collect();
            let archives = load_lookup_archives(tx, &ids)?;
            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;

            let by_gid = flatten_matches(by_gid_map);
            let by_url = flatten_matches(by_url_map);

            Ok(SourceLookupResult {
                data_version,
                archives,
                by_gid,
                by_url,
                by_path,
            })
        })
    }
}

fn query_source_keys(
    tx: &Connection,
    kind: SourceKind,
    keys: &[String],
    out: &mut HashMap<String, BTreeMap<i64, BTreeSet<SourceOrigin>>>,
    matched_ids: &mut BTreeSet<i64>,
) -> Result<()> {
    let unique: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    for chunk in unique.chunks(SQL_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT key, archive_id, origin FROM archive_source_index
             WHERE kind = ?1 AND key IN ({placeholders})"
        );
        let mut stmt = tx.prepare_cached(&sql)?;
        let kind_str = kind.as_str();
        let params = std::iter::once(&kind_str as &dyn rusqlite::ToSql)
            .chain(chunk.iter().map(|s| s as &dyn rusqlite::ToSql));
        let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
        while let Some(r) = rows.next()? {
            let key: String = r.get(0)?;
            let id: i64 = r.get(1)?;
            let origin_str: String = r.get(2)?;
            if let Some(origin) = SourceOrigin::from_db(&origin_str) {
                matched_ids.insert(id);
                out.entry(key)
                    .or_default()
                    .entry(id)
                    .or_default()
                    .insert(origin);
            }
        }
    }
    Ok(())
}

fn query_paths(
    tx: &Connection,
    paths: &[String],
    out: &mut HashMap<String, (i64, PathMatchKind)>,
    matched_ids: &mut BTreeSet<i64>,
) -> Result<()> {
    let unique: Vec<&str> = paths
        .iter()
        .map(String::as_str)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    for chunk in unique.chunks(SQL_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let primary_sql = format!("SELECT path, id FROM archive WHERE path IN ({placeholders})");
        let mut stmt = tx.prepare_cached(&primary_sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let path: String = r.get(0)?;
            let id: i64 = r.get(1)?;
            matched_ids.insert(id);
            out.insert(path, (id, PathMatchKind::Primary));
        }

        let copy_sql =
            format!("SELECT path, archive_id FROM archive_copy WHERE path IN ({placeholders})");
        let mut stmt = tx.prepare_cached(&copy_sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let path: String = r.get(0)?;
            let id: i64 = r.get(1)?;
            matched_ids.insert(id);
            out.insert(path, (id, PathMatchKind::Copy));
        }
    }
    Ok(())
}

fn load_lookup_archives(tx: &Connection, ids: &[i64]) -> Result<HashMap<i64, LookupArchive>> {
    let mut map = HashMap::with_capacity(ids.len());
    let mut raw_urls: HashMap<i64, Option<String>> = HashMap::with_capacity(ids.len());
    let mut revisions: HashMap<i64, i64> = HashMap::with_capacity(ids.len());

    for chunk in ids.chunks(SQL_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT id, title, path, missing, rescan_required, page_count, file_size,
                    image_revision, source_version, source_url
             FROM archive WHERE id IN ({placeholders})"
        );
        let mut stmt = tx.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let image_revision: i64 = r.get(7)?;
            let raw_source: Option<String> = r.get(9)?;
            let sanitized = raw_source.as_deref().and_then(sanitize_source_url);
            let placeholder = placeholder_source(raw_source.as_deref());
            raw_urls.insert(id, raw_source);
            revisions.insert(id, image_revision);
            map.insert(
                id,
                LookupArchive {
                    id,
                    title: r.get(1)?,
                    path: r.get(2)?,
                    copies: Vec::new(),
                    missing: r.get(3)?,
                    rescan_required: r.get(4)?,
                    page_count: r.get(5)?,
                    file_size: r.get(6)?,
                    image_revision,
                    source_version: r.get(8)?,
                    source_url: sanitized,
                    source_placeholder: placeholder,
                    sources: Vec::new(),
                    source_records: Vec::new(),
                    conflict_reasons: Vec::new(),
                },
            );
        }

        let copy_sql = format!(
            "SELECT archive_id, path FROM archive_copy
             WHERE archive_id IN ({placeholders}) ORDER BY archive_id, path"
        );
        let mut stmt = tx.prepare_cached(&copy_sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let path: String = r.get(1)?;
            if let Some(book) = map.get_mut(&id) {
                book.copies.push(path);
            }
        }

        let src_sql = format!(
            "SELECT archive_id, kind, key, origin FROM archive_source_index
             WHERE archive_id IN ({placeholders}) ORDER BY archive_id, kind, key, origin"
        );
        let mut stmt = tx.prepare_cached(&src_sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let kind_str: String = r.get(1)?;
            let key: String = r.get(2)?;
            let origin_str: String = r.get(3)?;
            if let (Some(kind), Some(origin), Some(book)) = (
                SourceKind::from_db(&kind_str),
                SourceOrigin::from_db(&origin_str),
                map.get_mut(&id),
            ) {
                book.sources.push(SourceEvidence { kind, key, origin });
            }
        }
    }

    let mut records_by_archive = load_archive_sources_batch(tx, ids, &revisions)?;
    for (id, book) in &mut map {
        let recs = records_by_archive.remove(id).unwrap_or_default();
        let raw_url = raw_urls.get(id).and_then(|o| o.as_deref());
        book.conflict_reasons = detect_source_record_conflicts(raw_url, book.image_revision, &recs);
        book.source_records = recs;
    }
    Ok(map)
}

fn flatten_matches(
    raw: HashMap<String, BTreeMap<i64, BTreeSet<SourceOrigin>>>,
) -> HashMap<String, Vec<(i64, Vec<SourceOrigin>)>> {
    raw.into_iter()
        .map(|(key, per_id)| {
            let list = per_id
                .into_iter()
                .map(|(id, origins)| (id, origins.into_iter().collect()))
                .collect();
            (key, list)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizer_handles_eh_variants_bare_domains_placeholders_and_spoofs() {
        let a = normalize_source_url("https://exhentai.org/g/123456/AbCdEf0123/?p=2&sk=secret#top")
            .unwrap();
        let b = normalize_source_url("http://g.e-hentai.org/g/123456/abcdef0123").unwrap();
        let c = normalize_source_url("e-hentai.org/g/123456/abcdef0123/").unwrap();
        assert_eq!(a.canonical, "https://e-hentai.org/g/123456/abcdef0123/");
        assert_eq!(a.site, SourceSite::Ehentai);
        assert_eq!(a.external_id.as_deref(), Some("123456"));
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(a.eh_gid, Some(123456));

        // Bare generic domain with path (e.g. LRR legacy `source:example.org/gallery/99`).
        let bare = normalize_source_url("example.org/gallery/99").unwrap();
        assert_eq!(bare.canonical, "https://example.org/gallery/99");
        assert_eq!(bare.site, SourceSite::Url);
        assert_eq!(bare.eh_gid, None);

        // Strips embedded credentials and query params so secrets never leak.
        let cred = normalize_source_url(
            "https://user:supersecret@18comic.vip/album/456789/?token=leaked#frag",
        )
        .unwrap();
        assert_eq!(cred.canonical, "https://18comic.vip/album/456789");
        assert_eq!(cred.site, SourceSite::Comic18);
        assert_eq!(cred.external_id.as_deref(), Some("456789"));
        assert!(!cred.canonical.contains("supersecret"));
        assert!(!cred.canonical.contains("leaked"));
        assert_eq!(cred.eh_gid, None);

        // Fake domains and credential-host spoofing never extract EH GIDs.
        for spoof in [
            "https://e-hentai.org.evil.com/g/123/abcdef/",
            "https://e-hentai.org@evil.com/g/123/abcdef/",
            "https://evil.com/e-hentai.org/g/123/abcdef/",
        ] {
            let norm = normalize_source_url(spoof).unwrap();
            assert_eq!(norm.eh_gid, None, "{spoof}");
            assert_eq!(norm.site, SourceSite::Url, "{spoof}");
            assert!(
                !norm.canonical.starts_with("https://e-hentai.org/"),
                "{spoof}"
            );
        }

        // Legacy placeholder is explicitly recognized and never treated as a URL.
        assert!(is_placeholder_source("nogalleryinehentai"));
        assert!(is_placeholder_source("  NoGalleryInEHentai "));
        assert!(normalize_source_url("nogalleryinehentai").is_none());
        assert!(parse_source_input("nogalleryinehentai").is_none());

        for invalid in [
            "",
            "ftp://e-hentai.org/g/123/abc/",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://e-hentai.org/g/123/../456/",
            "https://e-hentai.org/g/123/abcdef0123/extra/garbage",
            "123456",
            "book.cbz",
            "book.cbz/01.jpg",
            "folder/sub",
        ] {
            assert!(normalize_source_url(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn sanitized_text_rejects_paths_cookies_and_credentials() {
        assert_eq!(
            validate_sanitized_text("36 pages / 32000000 bytes match", 500).unwrap(),
            "36 pages / 32000000 bytes match"
        );
        for bad in [
            "/srv/comics/book.cbz",
            "found at /var/lib/shuku/db.sqlite",
            "C:\\Users\\a\\book.cbz",
            "~/Documents/book.cbz",
            "ipb_pass_hash=abc",
            "Bearer shuku_0123",
            "https://user:pass@example.org/a",
            "line1\nline2",
        ] {
            assert!(validate_sanitized_text(bad, 500).is_err(), "{bad}");
        }
    }

    #[test]
    fn detects_source_conflicts_without_picking_first_silently() {
        let tags = [
            Tag {
                namespace: "gid".into(),
                value: "200".into(),
            },
            Tag {
                namespace: "source".into(),
                value: "https://exhentai.org/g/100/aaaaaaaaaa/".into(),
            },
        ];
        let sources =
            extract_archive_sources(Some("https://e-hentai.org/g/100/aaaaaaaaaa/"), &tags);
        let reasons = detect_source_conflicts(&sources);
        assert_eq!(reasons, ["multiple_eh_gids"]);

        let consistent = extract_archive_sources(
            Some("https://exhentai.org/g/100/aaaaaaaaaa/"),
            &[Tag {
                namespace: "gid".into(),
                value: "100".into(),
            }],
        );
        assert!(detect_source_conflicts(&consistent).is_empty());
    }
}
