//! Read-only preview of embedded `18comic_metadata.json` inside a ZIP archive.
//!
//! Never modifies the ZIP, never writes to SQLite, and never treats embedded JSON as a trusted
//! download receipt. Preserves the user's title, existing tags, and existing source URL.

use axum::{Json, extract::State};
use serde::Serialize;
use shuku_metadata::comic18;
use shuku_store::{
    ArchiveSourceRecord, SourceEvidence, SourceKind, SourceOrigin, SourceStatus, Tag,
    detect_source_conflicts, extract_archive_sources, normalize_source_url, sanitize_source_url,
};
use std::collections::{BTreeSet, HashSet};

use crate::{App, Error, Result, ValidPath, images::verify_source_readonly};

const RECEIPT_DISCLAIMER: &str = "embedded_json_is_not_trusted_download_receipt";

#[derive(Serialize)]
struct TagOut {
    namespace: String,
    value: String,
}

#[derive(Serialize)]
struct ProposedAdditions {
    title: Option<String>,
    source_url: Option<String>,
    summary: Option<String>,
    tags: Vec<TagOut>,
}

#[derive(Serialize)]
struct ExistingState {
    title: String,
    source_url: Option<String>,
    matched_tags: Vec<TagOut>,
    total_tags: usize,
}

#[derive(Serialize)]
pub(crate) struct Comic18PreviewResponse {
    read_only: bool,
    trusted_download_receipt: bool,
    user_title_preserved: bool,
    archive_id: i64,
    status: &'static str,
    members: Vec<String>,
    declared_size: Option<u64>,
    oversized: bool,
    album_id: Option<u64>,
    embedded_title: Option<String>,
    embedded_url: Option<String>,
    to_add: ProposedAdditions,
    existing: ExistingState,
    conflicts: Vec<String>,
    missing_evidence: Vec<String>,
    invalid_tags: Vec<String>,
}

pub(crate) async fn preview(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
) -> Result<Json<Comic18PreviewResponse>> {
    app.blocking(move |app| build_preview(&app, id).map(Json))
        .await
}

/// Build flat conflict-detection evidence strictly from active (`status != 'rejected'`)
/// structured `archive_source` rows instead of raw legacy `source:`/`gid:` tags.
pub(crate) fn active_source_evidence(records: &[ArchiveSourceRecord]) -> Vec<SourceEvidence> {
    let mut set = BTreeSet::new();
    for rec in records {
        if rec.status == SourceStatus::Rejected {
            continue;
        }
        match rec.kind {
            SourceKind::EhGid => {
                let key = rec.external_id.as_deref().unwrap_or(rec.key.as_str());
                set.insert(SourceEvidence {
                    kind: SourceKind::EhGid,
                    key: key.to_owned(),
                    origin: SourceOrigin::SourceRecord,
                });
            }
            SourceKind::Url => {
                let key = rec.url.as_deref().unwrap_or(rec.key.as_str());
                set.insert(SourceEvidence {
                    kind: SourceKind::Url,
                    key: key.to_owned(),
                    origin: SourceOrigin::SourceRecord,
                });
                if let Some(norm) = normalize_source_url(key)
                    && let Some(gid) = norm.eh_gid
                {
                    set.insert(SourceEvidence {
                        kind: SourceKind::EhGid,
                        key: gid.to_string(),
                        origin: SourceOrigin::SourceRecord,
                    });
                }
            }
        }
    }
    set.into_iter().collect()
}

fn build_preview(app: &App, id: i64) -> Result<Comic18PreviewResponse> {
    let reader = app.reader()?;
    let (archive, pages) = reader
        .archive_with_pages(id)?
        .ok_or_else(Error::not_found)?;
    let source_records = reader.archive_sources(id)?;
    Ok(build_preview_for(app, &archive, &pages, &source_records))
}

pub(crate) fn build_preview_for(
    app: &App,
    archive: &shuku_store::Archive,
    pages: &[shuku_store::Page],
    source_records: &[ArchiveSourceRecord],
) -> Comic18PreviewResponse {
    let id = archive.id;

    let existing_source_sanitized = archive
        .metadata
        .source_url
        .as_deref()
        .and_then(sanitize_source_url);
    let base_existing = || ExistingState {
        title: archive.metadata.title.clone(),
        source_url: existing_source_sanitized.clone(),
        matched_tags: Vec::new(),
        total_tags: archive.tags.len(),
    };
    let empty_add = || ProposedAdditions {
        title: None,
        source_url: None,
        summary: None,
        tags: Vec::new(),
    };

    if archive.missing {
        return Comic18PreviewResponse {
            read_only: true,
            trusted_download_receipt: false,
            user_title_preserved: true,
            archive_id: id,
            status: "file_unavailable",
            members: Vec::new(),
            declared_size: None,
            oversized: false,
            album_id: None,
            embedded_title: None,
            embedded_url: None,
            to_add: empty_add(),
            existing: base_existing(),
            conflicts: Vec::new(),
            missing_evidence: vec!["archive_missing".into(), RECEIPT_DISCLAIMER.into()],
            invalid_tags: Vec::new(),
        };
    }

    let (source_rel, mtime) = match app.source_file(archive) {
        Ok(pair) => pair,
        Err(_) => {
            return Comic18PreviewResponse {
                read_only: true,
                trusted_download_receipt: false,
                user_title_preserved: true,
                archive_id: id,
                status: "file_unavailable",
                members: Vec::new(),
                declared_size: None,
                oversized: false,
                album_id: None,
                embedded_title: None,
                embedded_url: None,
                to_add: empty_add(),
                existing: base_existing(),
                conflicts: vec!["source_file_changed_on_disk".into()],
                missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
                invalid_tags: Vec::new(),
            };
        }
    };
    let path = app.0.config.content_dir.join(source_rel);
    let is_folder = pages
        .first()
        .map_or_else(|| path.is_dir(), |p| p.data_offset == 0);
    let before_stamp =
        match verify_source_readonly(app, archive, is_folder, source_rel, &path, mtime) {
            Ok(s) => s,
            Err(_) => {
                return Comic18PreviewResponse {
                    read_only: true,
                    trusted_download_receipt: false,
                    user_title_preserved: true,
                    archive_id: id,
                    status: "file_unavailable",
                    members: Vec::new(),
                    declared_size: None,
                    oversized: false,
                    album_id: None,
                    embedded_title: None,
                    embedded_url: None,
                    to_add: empty_add(),
                    existing: base_existing(),
                    conflicts: vec!["source_file_changed_on_disk".into()],
                    missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
                    invalid_tags: Vec::new(),
                };
            }
        };
    if is_folder || path.is_dir() {
        return Comic18PreviewResponse {
            read_only: true,
            trusted_download_receipt: false,
            user_title_preserved: true,
            archive_id: id,
            status: "not_zip",
            members: Vec::new(),
            declared_size: None,
            oversized: false,
            album_id: None,
            embedded_title: None,
            embedded_url: None,
            to_add: empty_add(),
            existing: base_existing(),
            conflicts: Vec::new(),
            missing_evidence: vec!["not_a_zip".into(), RECEIPT_DISCLAIMER.into()],
            invalid_tags: Vec::new(),
        };
    }

    let inspection =
        match shuku_archive::inspect_named_entries(&path, comic18::FILE_NAME, comic18::MAX_SIZE) {
            Ok(i) => i,
            Err(shuku_archive::Error::UnsupportedFormat) => {
                return Comic18PreviewResponse {
                    read_only: true,
                    trusted_download_receipt: false,
                    user_title_preserved: true,
                    archive_id: id,
                    status: "not_zip",
                    members: Vec::new(),
                    declared_size: None,
                    oversized: false,
                    album_id: None,
                    embedded_title: None,
                    embedded_url: None,
                    to_add: empty_add(),
                    existing: base_existing(),
                    conflicts: Vec::new(),
                    missing_evidence: vec!["not_a_zip".into(), RECEIPT_DISCLAIMER.into()],
                    invalid_tags: Vec::new(),
                };
            }
            Err(err) => {
                return Comic18PreviewResponse {
                    read_only: true,
                    trusted_download_receipt: false,
                    user_title_preserved: true,
                    archive_id: id,
                    status: "invalid",
                    members: Vec::new(),
                    declared_size: None,
                    oversized: false,
                    album_id: None,
                    embedded_title: None,
                    embedded_url: None,
                    to_add: empty_add(),
                    existing: base_existing(),
                    conflicts: vec![format!("zip_read_error:{err}")],
                    missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
                    invalid_tags: Vec::new(),
                };
            }
        };

    let after_stamp =
        match verify_source_readonly(app, archive, is_folder, source_rel, &path, mtime) {
            Ok(s) => s,
            Err(_) => {
                return Comic18PreviewResponse {
                    read_only: true,
                    trusted_download_receipt: false,
                    user_title_preserved: true,
                    archive_id: id,
                    status: "file_unavailable",
                    members: Vec::new(),
                    declared_size: None,
                    oversized: false,
                    album_id: None,
                    embedded_title: None,
                    embedded_url: None,
                    to_add: empty_add(),
                    existing: base_existing(),
                    conflicts: vec!["source_file_changed_on_disk".into()],
                    missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
                    invalid_tags: Vec::new(),
                };
            }
        };
    if before_stamp != after_stamp {
        return Comic18PreviewResponse {
            read_only: true,
            trusted_download_receipt: false,
            user_title_preserved: true,
            archive_id: id,
            status: "file_unavailable",
            members: Vec::new(),
            declared_size: None,
            oversized: false,
            album_id: None,
            embedded_title: None,
            embedded_url: None,
            to_add: empty_add(),
            existing: base_existing(),
            conflicts: vec!["source_file_changed_on_disk".into()],
            missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
            invalid_tags: Vec::new(),
        };
    }

    if inspection.members.is_empty() {
        return Comic18PreviewResponse {
            read_only: true,
            trusted_download_receipt: false,
            user_title_preserved: true,
            archive_id: id,
            status: "not_found",
            members: Vec::new(),
            declared_size: None,
            oversized: false,
            album_id: None,
            embedded_title: None,
            embedded_url: None,
            to_add: empty_add(),
            existing: base_existing(),
            conflicts: Vec::new(),
            missing_evidence: vec!["entry_not_found".into(), RECEIPT_DISCLAIMER.into()],
            invalid_tags: Vec::new(),
        };
    }

    if inspection.members.len() > 1 {
        return Comic18PreviewResponse {
            read_only: true,
            trusted_download_receipt: false,
            user_title_preserved: true,
            archive_id: id,
            status: "conflict",
            members: inspection.members,
            declared_size: None,
            oversized: false,
            album_id: None,
            embedded_title: None,
            embedded_url: None,
            to_add: empty_add(),
            existing: base_existing(),
            conflicts: vec!["duplicate_metadata_members".into()],
            missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
            invalid_tags: Vec::new(),
        };
    }

    if inspection.oversized {
        return Comic18PreviewResponse {
            read_only: true,
            trusted_download_receipt: false,
            user_title_preserved: true,
            archive_id: id,
            status: "invalid",
            members: inspection.members,
            declared_size: inspection.declared_size,
            oversized: true,
            album_id: None,
            embedded_title: None,
            embedded_url: None,
            to_add: empty_add(),
            existing: base_existing(),
            conflicts: vec!["metadata_entry_oversized".into()],
            missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
            invalid_tags: Vec::new(),
        };
    }

    let bytes = inspection.bytes.as_deref().unwrap_or(&[]);
    let parsed = match comic18::parse_json(bytes) {
        Ok(p) => p,
        Err(msg) => {
            return Comic18PreviewResponse {
                read_only: true,
                trusted_download_receipt: false,
                user_title_preserved: true,
                archive_id: id,
                status: "invalid",
                members: inspection.members,
                declared_size: inspection.declared_size,
                oversized: false,
                album_id: None,
                embedded_title: None,
                embedded_url: None,
                to_add: empty_add(),
                existing: base_existing(),
                conflicts: vec![format!("invalid_json_format:{msg}")],
                missing_evidence: vec![RECEIPT_DISCLAIMER.into()],
                invalid_tags: Vec::new(),
            };
        }
    };

    let mut conflicts = parsed.conflicts;
    let mut missing_evidence: Vec<String> = parsed
        .missing_fields
        .into_iter()
        .map(str::to_owned)
        .collect();
    missing_evidence.push(RECEIPT_DISCLAIMER.into());

    // Compare proposed source (and any embedded source/gid tags) against active (`status != rejected`)
    // structured `archive_source` records instead of raw legacy tags.
    let existing_sources = active_source_evidence(source_records);
    let existing_has_source = archive
        .metadata
        .source_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let existing_has_eh_gid = existing_sources
        .iter()
        .any(|ev| ev.kind == SourceKind::EhGid);

    let proposed_norm = parsed
        .source_url
        .as_deref()
        .and_then(normalize_source_url)
        .map(|n| n.canonical);

    let mut source_conflict = false;
    if let Some(ref prop_url) = proposed_norm {
        if let Some(ref cur_url) = existing_source_sanitized {
            if cur_url != prop_url {
                conflicts.push(format!(
                    "existing_source_url_differs:existing={cur_url},embedded={prop_url}"
                ));
                source_conflict = true;
            }
        } else if existing_has_source {
            if shuku_store::is_placeholder_source(
                archive.metadata.source_url.as_deref().unwrap_or(""),
            ) {
                conflicts.push("existing_source_url_is_placeholder".into());
            } else {
                conflicts.push("existing_source_url_unparseable_preserved".into());
            }
            source_conflict = true;
        }
        if existing_has_eh_gid {
            conflicts.push("existing_eh_gid_present_on_archive".into());
            source_conflict = true;
        }
        // Check active `archive_source` URLs even when `archive.source_url` is NULL.
        for ev in &existing_sources {
            if ev.kind == SourceKind::Url && ev.key != *prop_url {
                conflicts.push(format!(
                    "existing_source_tag_differs:existing={},embedded={prop_url}",
                    ev.key
                ));
                source_conflict = true;
            }
        }
    }

    // Check combined source evidence from active `archive_source` rows plus newly proposed URL/tags.
    let mut combined_sources = existing_sources;
    combined_sources.extend(extract_archive_sources(
        proposed_norm.as_deref(),
        &parsed.tags,
    ));
    for reason in detect_source_conflicts(&combined_sources) {
        let code = format!("combined_source_conflict:{reason}");
        if !conflicts.contains(&code) {
            conflicts.push(code);
        }
        source_conflict = true;
    }

    let to_add_source_url = if !existing_has_source && !source_conflict {
        proposed_norm.clone()
    } else {
        None
    };

    // Split tags into existing matches vs proposed additions (strictly preserving existing tags).
    let existing_tag_keys: HashSet<String> = archive.tags.iter().map(Tag::full_name).collect();
    let mut to_add_tags = Vec::new();
    let mut matched_tags = Vec::new();
    for tag in parsed.tags {
        let out = TagOut {
            namespace: tag.namespace.clone(),
            value: tag.value.clone(),
        };
        if existing_tag_keys.contains(&tag.full_name()) {
            matched_tags.push(out);
        } else {
            to_add_tags.push(out);
        }
    }

    let to_add_summary = if archive.metadata.summary.trim().is_empty() {
        parsed.summary
    } else {
        None
    };

    let status = if !conflicts.is_empty() {
        "conflict"
    } else {
        "preview_ready"
    };

    Comic18PreviewResponse {
        read_only: true,
        trusted_download_receipt: false,
        user_title_preserved: true,
        archive_id: id,
        status,
        members: inspection.members,
        declared_size: inspection.declared_size,
        oversized: false,
        album_id: parsed.album_id,
        embedded_title: parsed.title,
        embedded_url: parsed.embedded_url,
        to_add: ProposedAdditions {
            // Never overwrite user title automatically.
            title: None,
            source_url: to_add_source_url,
            summary: to_add_summary,
            tags: to_add_tags,
        },
        existing: ExistingState {
            title: archive.metadata.title.clone(),
            source_url: existing_source_sanitized,
            matched_tags,
            total_tags: archive.tags.len(),
        },
        conflicts,
        missing_evidence,
        invalid_tags: parsed.invalid_tags,
    }
}
