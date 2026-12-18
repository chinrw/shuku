//! Bounded read-only batch lookup by exact GID, normalized source URL, and library-relative path,
//! plus keyset-paginated listing of archive primary and copy paths.

use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use shuku_store::{
    ArchiveFileEntry, ArchiveSourceRecord, CompactSourceRecord, LookupArchive, PathMatchKind,
    SourceEvidence, SourceKind, SourceOrigin, SourceRole, SourceSite, SourceStatus,
    normalize_source_url, parse_positive_gid,
};

use crate::{App, Error, Result, ValidJson, ValidQuery, preflight::Coverage};

const MAX_LOOKUP_ITEMS: usize = 1000;
const DEFAULT_FILES_LIMIT: usize = 100;
const MAX_FILES_LIMIT: usize = 500;
const LOOKUP_SCHEMA_VERSION: u32 = 2;

#[derive(Deserialize)]
#[serde(untagged)]
enum GidInput {
    Num(u64),
    Str(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LookupRequest {
    #[serde(default)]
    gids: Vec<GidInput>,
    #[serde(default)]
    source_urls: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct LookupResponse {
    schema_version: u32,
    data_version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage: Option<Coverage>,
    gids: Vec<LookupEntry>,
    source_urls: Vec<LookupEntry>,
    paths: Vec<LookupEntry>,
}

#[derive(Serialize)]
struct LookupEntry {
    query: String,
    /// Backward-compatible 5-state lookup status driven by `matches` (current/repacked/unverified
    /// hits). Confirmed non-current associations (`other_translation` / `revision_or_historical`)
    /// are returned in `related_matches` so legacy callers never mis-skip new versions.
    status: &'static str,
    /// Explicit multi-source ownership classification for v2 callers.
    ownership: &'static str,
    matches: Vec<LookupMatch>,
    related_matches: Vec<LookupMatch>,
}

#[derive(Serialize)]
struct LookupMatch {
    id: i64,
    title: String,
    path: String,
    copies: Vec<String>,
    missing: bool,
    rescan_required: bool,
    page_count: u32,
    file_size: u64,
    image_revision: i64,
    source_version: i64,
    source_url: Option<String>,
    source_placeholder: Option<String>,
    match_kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_source_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_role: Option<SourceRole>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_status: Option<SourceStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_is_primary: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_site: Option<SourceSite>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_linked_image_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_stale_revision: Option<bool>,
    origins: Vec<SourceOrigin>,
    source_conflict: bool,
    conflict_reasons: Vec<&'static str>,
    sources: Vec<SourceEvidence>,
    source_records: Vec<CompactSourceRecord>,
}

fn validate_relative_path(raw: &str) -> Result<String> {
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
        || raw.chars().any(char::is_control)
    {
        return Err(Error::bad_request(
            "paths 必须是合法的库内相对路径（不能含前导/尾随斜杠、反斜杠或控制字符）",
        ));
    }
    if raw
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(Error::bad_request("paths 不能包含空段、. 或 .."));
    }
    Ok(raw.to_owned())
}

fn pick_matched_record<'a>(
    book: &'a LookupArchive,
    kind: SourceKind,
    key: &str,
) -> (Option<&'a ArchiveSourceRecord>, bool) {
    let matching: Vec<&ArchiveSourceRecord> = book
        .source_records
        .iter()
        .filter(|r| r.matches_lookup(kind, key))
        .collect();
    if matching.is_empty() {
        return (None, false);
    }
    // Only treat as purely non-current when EVERY matching active source record on this archive
    // for this queried key is explicitly confirmed as `other_translation` or `revision_or_historical`.
    let non_current_only = matching
        .iter()
        .all(|r| r.status == SourceStatus::Confirmed && r.role.is_non_current());
    // Prefer a primary / current / unverified record as representative when multiple exist.
    let best = matching.iter().copied().min_by_key(|r| {
        (
            u8::from(r.status == SourceStatus::Confirmed && r.role.is_non_current()),
            u8::from(!r.is_primary),
            u8::from(r.status != SourceStatus::Confirmed),
            r.id,
        )
    });
    (best, non_current_only)
}

fn build_match(
    book: &LookupArchive,
    match_kind: &'static str,
    matched_path: Option<String>,
    matched_rec: Option<&ArchiveSourceRecord>,
    origins: Vec<SourceOrigin>,
) -> LookupMatch {
    LookupMatch {
        id: book.id,
        title: book.title.clone(),
        path: book.path.clone(),
        copies: book.copies.clone(),
        missing: book.missing,
        rescan_required: book.rescan_required,
        page_count: book.page_count,
        file_size: book.file_size,
        image_revision: book.image_revision,
        source_version: book.source_version,
        source_url: book.source_url.clone(),
        source_placeholder: book.source_placeholder.clone(),
        match_kind,
        matched_path,
        matched_source_id: matched_rec.map(|r| r.id),
        matched_role: matched_rec.map(|r| r.role),
        matched_status: matched_rec.map(|r| r.status),
        matched_is_primary: matched_rec.map(|r| r.is_primary),
        matched_site: matched_rec.map(|r| r.site),
        matched_linked_image_revision: matched_rec.and_then(|r| r.linked_image_revision),
        matched_stale_revision: matched_rec.map(|r| r.stale_revision),
        origins,
        source_conflict: !book.conflict_reasons.is_empty(),
        conflict_reasons: book.conflict_reasons.clone(),
        sources: book.sources.clone(),
        source_records: book
            .source_records
            .iter()
            .map(ArchiveSourceRecord::to_compact)
            .collect(),
    }
}

fn entry_status(matches: &[LookupMatch], coverage: Option<Coverage>) -> &'static str {
    if matches.is_empty() {
        if coverage.is_some() {
            "unknown"
        } else {
            "not_found"
        }
    } else if matches.iter().all(|m| m.missing) {
        "missing"
    } else if matches.len() > 1 {
        "multiple"
    } else {
        "matched"
    }
}

fn entry_ownership(
    matches: &[LookupMatch],
    related_matches: &[LookupMatch],
    coverage: Option<Coverage>,
    is_path: bool,
) -> &'static str {
    if matches.is_empty() {
        if coverage.is_some() {
            "unknown"
        } else if !related_matches.is_empty() {
            "non_current_only"
        } else {
            "not_found"
        }
    } else if matches.iter().all(|m| m.missing) {
        "missing"
    } else if matches.len() > 1 {
        "multiple"
    } else {
        let m = &matches[0];
        if is_path {
            "path_matched"
        } else if m.source_conflict || m.matched_stale_revision == Some(true) {
            "conflict"
        } else {
            match (m.matched_status, m.matched_role) {
                (Some(SourceStatus::Confirmed), Some(SourceRole::CurrentVersion)) => {
                    "current_confirmed"
                }
                (Some(SourceStatus::Confirmed), Some(SourceRole::RepackedSamePages)) => {
                    "repacked_confirmed"
                }
                (Some(SourceStatus::Unverified), Some(SourceRole::CurrentVersion)) => {
                    "current_unverified"
                }
                _ => "unverified",
            }
        }
    }
}

fn build_source_entry(
    query: String,
    kind: SourceKind,
    hits: Option<&Vec<(i64, Vec<SourceOrigin>)>>,
    archives: &std::collections::HashMap<i64, LookupArchive>,
    coverage: Option<Coverage>,
) -> LookupEntry {
    let mut matches = Vec::new();
    let mut related_matches = Vec::new();
    for (id, origins) in hits.into_iter().flatten() {
        let Some(book) = archives.get(id) else {
            continue;
        };
        let (matched_rec, non_current_only) = pick_matched_record(book, kind, &query);
        let item = build_match(book, "source", None, matched_rec, origins.clone());
        if non_current_only {
            related_matches.push(item);
        } else {
            matches.push(item);
        }
    }
    let status = entry_status(&matches, coverage);
    let ownership = entry_ownership(&matches, &related_matches, coverage, false);
    LookupEntry {
        query,
        status,
        ownership,
        matches,
        related_matches,
    }
}

pub(crate) async fn lookup(
    State(app): State<App>,
    ValidJson(body): ValidJson<LookupRequest>,
) -> Result<Json<LookupResponse>> {
    let total = body.gids.len() + body.source_urls.len() + body.paths.len();
    if total == 0 || total > MAX_LOOKUP_ITEMS {
        return Err(Error::bad_request(format!(
            "gids、source_urls 和 paths 总计必须在 1 到 {MAX_LOOKUP_ITEMS} 条之间"
        )));
    }
    let mut gids = Vec::with_capacity(body.gids.len());
    for g in body.gids {
        let parsed = match g {
            GidInput::Num(n) if n > 0 => Some(n),
            GidInput::Num(_) => None,
            GidInput::Str(s) => parse_positive_gid(&s),
        }
        .ok_or_else(|| Error::bad_request("gids 的每项必须是正整数"))?;
        gids.push(parsed.to_string());
    }
    let mut urls = Vec::with_capacity(body.source_urls.len());
    for u in &body.source_urls {
        let norm = normalize_source_url(u)
            .ok_or_else(|| Error::bad_request("source_urls 包含无效或不支持的 URL"))?;
        urls.push(norm.canonical);
    }
    let mut paths = Vec::with_capacity(body.paths.len());
    for p in &body.paths {
        paths.push(validate_relative_path(p)?);
    }

    app.blocking(move |app| {
        let inventory = app.tasks(|t| t.scan.inventory());
        let res = app.reader()?.lookup_sources(&gids, &urls, &paths)?;
        let coverage = if inventory != app.tasks(|t| t.scan.inventory()) {
            Some(Coverage::ScanChanged)
        } else {
            inventory.1
        };

        let gid_entries = gids
            .into_iter()
            .map(|q| {
                let hits = res.by_gid.get(&q);
                build_source_entry(q, SourceKind::EhGid, hits, &res.archives, coverage)
            })
            .collect();

        let url_entries = urls
            .into_iter()
            .map(|q| {
                let hits = res.by_url.get(&q);
                build_source_entry(q, SourceKind::Url, hits, &res.archives, coverage)
            })
            .collect();

        let path_entries = paths
            .into_iter()
            .map(|q| {
                let matches: Vec<LookupMatch> = res
                    .by_path
                    .get(&q)
                    .and_then(|(id, kind)| {
                        let book = res.archives.get(id)?;
                        let (kind_str, matched_path) = match kind {
                            PathMatchKind::Primary => ("primary", Some(q.clone())),
                            PathMatchKind::Copy => ("copy", Some(q.clone())),
                        };
                        Some(build_match(book, kind_str, matched_path, None, Vec::new()))
                    })
                    .into_iter()
                    .collect();
                let status = entry_status(&matches, coverage);
                let ownership = entry_ownership(&matches, &[], coverage, true);
                LookupEntry {
                    query: q,
                    status,
                    ownership,
                    matches,
                    related_matches: Vec::new(),
                }
            })
            .collect();

        Ok(Json(LookupResponse {
            schema_version: LOOKUP_SCHEMA_VERSION,
            data_version: app.db_version()?,
            coverage,
            gids: gid_entries,
            source_urls: url_entries,
            paths: path_entries,
        }))
    })
    .await
}

#[derive(Default, Deserialize)]
pub(crate) struct FilesParams {
    #[serde(default)]
    after: i64,
    limit: Option<usize>,
    #[serde(default)]
    include_missing: bool,
}

#[derive(Serialize)]
pub(crate) struct FilesResponse {
    data_version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage: Option<Coverage>,
    total: u64,
    next_after: Option<i64>,
    more: bool,
    items: Vec<ArchiveFileEntry>,
}

pub(crate) async fn list_files(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<FilesParams>,
) -> Result<Json<FilesResponse>> {
    if p.after < 0 {
        return Err(Error::bad_request("after 不能为负数"));
    }
    let limit = p.limit.unwrap_or(DEFAULT_FILES_LIMIT);
    if !(1..=MAX_FILES_LIMIT).contains(&limit) {
        return Err(Error::bad_request(format!(
            "limit 必须在 1 到 {MAX_FILES_LIMIT} 之间"
        )));
    }
    app.blocking(move |app| {
        let inventory = app.tasks(|t| t.scan.inventory());
        let (_, total, items, next_after) =
            app.reader()?
                .archive_files_page(p.after, limit, p.include_missing)?;
        let data_version = app.db_version()?;
        let coverage = if inventory != app.tasks(|t| t.scan.inventory()) {
            Some(Coverage::ScanChanged)
        } else {
            inventory.1
        };
        let more = next_after.is_some();
        Ok(Json(FilesResponse {
            data_version,
            coverage,
            total,
            next_after,
            more,
            items,
        }))
    })
    .await
}
