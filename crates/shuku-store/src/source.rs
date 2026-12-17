//! Normalized source indexing and bounded batch lookup for exact gallery GIDs, canonical URLs,
//! and library-relative paths.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{Reader, Result, Tag, exec, query_opt, query_vec, reader::ReadTx};

const EH_HOSTS: &[&str] = &[
    "e-hentai.org",
    "exhentai.org",
    "g.e-hentai.org",
    "www.e-hentai.org",
];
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
const SQL_CHUNK: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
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

    fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "eh_gid" => Some(Self::EhGid),
            "url" => Some(Self::Url),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum SourceOrigin {
    #[serde(rename = "source_url")]
    SourceUrl,
    #[serde(rename = "tag:source")]
    TagSource,
    #[serde(rename = "tag:gid")]
    TagGid,
    #[serde(rename = "tag:eh_gid")]
    TagEhGid,
}

impl SourceOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SourceUrl => "source_url",
            Self::TagSource => "tag:source",
            Self::TagGid => "tag:gid",
            Self::TagEhGid => "tag:eh_gid",
        }
    }

    fn from_db(raw: &str) -> Option<Self> {
        match raw {
            "source_url" => Some(Self::SourceUrl),
            "tag:source" => Some(Self::TagSource),
            "tag:gid" => Some(Self::TagGid),
            "tag:eh_gid" => Some(Self::TagEhGid),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct SourceEvidence {
    pub kind: SourceKind,
    pub key: String,
    pub origin: SourceOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedUrl {
    pub canonical: String,
    pub eh_gid: Option<u64>,
    pub eh_token: Option<String>,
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
    pub source_url: Option<String>,
    pub sources: Vec<SourceEvidence>,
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

/// Normalize an HTTP(S) source URL for exact matching while stripping credentials, query strings,
/// and fragments so secret tokens/passwords are never indexed or echoed back.
pub fn normalize_source_url(raw: &str) -> Option<NormalizedUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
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
        if !BARE_HOSTS.contains(&lower_head.as_str()) {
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
                        eh_gid: Some(gid),
                        eh_token: Some(tok),
                    });
                }
                return None;
            }
            return Some(NormalizedUrl {
                canonical: format!("https://e-hentai.org/g/{gid}/"),
                eh_gid: Some(gid),
                eh_token: None,
            });
        }
    }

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
        eh_gid: None,
        eh_token: None,
    })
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

/// Detect source conflicts without silently picking the first entry.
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

/// Migration 019 Rust step: populate `archive_source_index` for all existing archives.
pub(crate) fn rebuild_source_index(conn: &Connection) -> Result<()> {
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

/// Re-synchronize `archive_source_index` rows for one archive inside the active write transaction.
pub(crate) fn sync_archive_sources(conn: &Connection, archive_id: i64) -> Result<()> {
    let source_url: Option<String> = query_opt(
        conn,
        "SELECT source_url FROM archive WHERE id = ?1",
        [archive_id],
        |r| r.get(0),
    )?
    .flatten();
    let tags = query_vec(
        conn,
        "SELECT t.namespace, t.value
         FROM archive_tag at JOIN tag t ON t.id = at.tag_id
         WHERE at.archive_id = ?1",
        [archive_id],
        |r| {
            Ok(Tag {
                namespace: r.get(0)?,
                value: r.get(1)?,
            })
        },
    )?;
    let desired = extract_archive_sources(source_url.as_deref(), &tags);
    exec(
        conn,
        "DELETE FROM archive_source_index WHERE archive_id = ?1",
        [archive_id],
    )?;
    if desired.is_empty() {
        return Ok(());
    }
    let mut insert = conn.prepare_cached(
        "INSERT OR IGNORE INTO archive_source_index (kind, key, archive_id, origin)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for ev in desired {
        insert.execute(params![
            ev.kind.as_str(),
            ev.key,
            archive_id,
            ev.origin.as_str()
        ])?;
    }
    Ok(())
}

impl Reader {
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
            let mut archives = load_lookup_archives(tx, &ids)?;
            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;

            let by_gid = flatten_matches(by_gid_map);
            let by_url = flatten_matches(by_url_map);
            // Compute conflict flags from the complete source evidence of every matched archive.
            for book in archives.values_mut() {
                book.conflict_reasons = detect_source_conflicts(&book.sources);
            }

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
    for chunk in ids.chunks(SQL_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT id, title, path, missing, rescan_required, page_count, file_size,
                    image_revision, source_url
             FROM archive WHERE id IN ({placeholders})"
        );
        let mut stmt = tx.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let raw_source: Option<String> = r.get(8)?;
            let sanitized = raw_source.as_deref().and_then(sanitize_source_url);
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
                    image_revision: r.get(7)?,
                    source_url: sanitized,
                    sources: Vec::new(),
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
    fn normalizer_handles_eh_variants_strips_secrets_and_rejects_fake_domains() {
        let a = normalize_source_url("https://exhentai.org/g/123456/AbCdEf0123/?p=2&sk=secret#top")
            .unwrap();
        let b = normalize_source_url("http://g.e-hentai.org/g/123456/abcdef0123").unwrap();
        let c = normalize_source_url("e-hentai.org/g/123456/abcdef0123/").unwrap();
        assert_eq!(a.canonical, "https://e-hentai.org/g/123456/abcdef0123/");
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(a.eh_gid, Some(123456));

        // Strips embedded credentials and query params so secrets never leak.
        let cred = normalize_source_url(
            "https://user:supersecret@18comic.vip/album/456789/?token=leaked#frag",
        )
        .unwrap();
        assert_eq!(cred.canonical, "https://18comic.vip/album/456789");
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
            assert!(
                !norm.canonical.starts_with("https://e-hentai.org/"),
                "{spoof}"
            );
        }

        for invalid in [
            "",
            "ftp://e-hentai.org/g/123/abc/",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://e-hentai.org/g/123/../456/",
            "https://e-hentai.org/g/123/abcdef0123/extra/garbage",
            "123456",
        ] {
            assert!(normalize_source_url(invalid).is_none(), "{invalid}");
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
        assert!(reasons.contains(&"multiple_eh_gids"));

        // Same GID with token + tokenless URL is refinement, not a conflict.
        let consistent = extract_archive_sources(
            Some("https://e-hentai.org/g/100/aaaaaaaaaa/"),
            &[Tag {
                namespace: "source".into(),
                value: "https://exhentai.org/g/100/".into(),
            }],
        );
        assert!(detect_source_conflicts(&consistent).is_empty());
    }
}
