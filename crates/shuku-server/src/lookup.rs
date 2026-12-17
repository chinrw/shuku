//! Bounded read-only batch lookup by exact GID, normalized source URL, and library-relative path,
//! plus keyset-paginated listing of archive primary and copy paths.

use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use shuku_store::{
    ArchiveFileEntry, LookupArchive, PathMatchKind, SourceEvidence, SourceOrigin,
    normalize_source_url, parse_positive_gid,
};

use crate::{App, Error, Result, ValidJson, ValidQuery, preflight::Coverage};

const MAX_LOOKUP_ITEMS: usize = 1000;
const DEFAULT_FILES_LIMIT: usize = 100;
const MAX_FILES_LIMIT: usize = 500;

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
    status: &'static str,
    matches: Vec<LookupMatch>,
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
    source_url: Option<String>,
    match_kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_path: Option<String>,
    origins: Vec<SourceOrigin>,
    source_conflict: bool,
    conflict_reasons: Vec<&'static str>,
    sources: Vec<SourceEvidence>,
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

fn build_match(
    book: &LookupArchive,
    match_kind: &'static str,
    matched_path: Option<String>,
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
        source_url: book.source_url.clone(),
        match_kind,
        matched_path,
        origins,
        source_conflict: !book.conflict_reasons.is_empty(),
        conflict_reasons: book.conflict_reasons.clone(),
        sources: book.sources.clone(),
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
                let matches: Vec<LookupMatch> = res
                    .by_gid
                    .get(&q)
                    .into_iter()
                    .flatten()
                    .filter_map(|(id, origins)| {
                        res.archives
                            .get(id)
                            .map(|book| build_match(book, "source", None, origins.clone()))
                    })
                    .collect();
                let status = entry_status(&matches, coverage);
                LookupEntry {
                    query: q,
                    status,
                    matches,
                }
            })
            .collect();

        let url_entries = urls
            .into_iter()
            .map(|q| {
                let matches: Vec<LookupMatch> = res
                    .by_url
                    .get(&q)
                    .into_iter()
                    .flatten()
                    .filter_map(|(id, origins)| {
                        res.archives
                            .get(id)
                            .map(|book| build_match(book, "source", None, origins.clone()))
                    })
                    .collect();
                let status = entry_status(&matches, coverage);
                LookupEntry {
                    query: q,
                    status,
                    matches,
                }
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
                        Some(build_match(book, kind_str, matched_path, Vec::new()))
                    })
                    .into_iter()
                    .collect();
                let status = entry_status(&matches, coverage);
                LookupEntry {
                    query: q,
                    status,
                    matches,
                }
            })
            .collect();

        Ok(Json(LookupResponse {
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
