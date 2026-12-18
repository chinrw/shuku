//! Transactional human source review, read-only diff preview, paginated review queue,
//! and read-only migration/audit preview.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::{
    Error, Reader, Result, Writer, exec, query_one, query_opt, query_vec,
    reader::ReadTx,
    source::{
        ArchiveSourceRecord, SourceEvidenceItem, SourceEvidenceKind, SourceKind, SourceRole,
        SourceSite, SourceStatus, bump_source_version, detect_source_record_conflicts,
        insert_evidence_row, is_placeholder_source, load_archive_sources,
        load_archive_sources_batch, normalize_source_url, now_ms, parse_positive_gid,
        parse_source_input, placeholder_source, sync_source_index_rows, validate_sanitized_text,
    },
};

const NOTE_LIMIT: usize = 500;
const REF_LIMIT: usize = 256;
const SQL_CHUNK: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArchiveSourceSnapshot {
    pub archive_id: i64,
    pub title: String,
    pub path: String,
    pub page_count: u32,
    pub file_size: u64,
    pub missing: bool,
    pub rescan_required: bool,
    pub image_revision: i64,
    pub source_version: i64,
    pub source_url: Option<String>,
    pub source_placeholder: Option<String>,
    pub primary_source_id: Option<i64>,
    pub source_conflict: bool,
    pub conflict_reasons: Vec<&'static str>,
    pub sources: Vec<ArchiveSourceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveSourceState {
    Found(Box<ArchiveSourceSnapshot>),
    Redirected(i64),
    NotFound,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceReviewAction {
    AddSource {
        url_or_gid: String,
        #[serde(default = "default_lead_role")]
        role: SourceRole,
        #[serde(default = "default_unverified_status")]
        status: SourceStatus,
        #[serde(default)]
        set_primary: bool,
        demote_existing_primary_role: Option<SourceRole>,
        demote_existing_primary_status: Option<SourceStatus>,
        note: Option<String>,
        evidence_kind: Option<SourceEvidenceKind>,
        evidence_summary: Option<String>,
        evidence_ref: Option<String>,
        related_archive_id: Option<i64>,
    },
    UpdateSource {
        source_id: i64,
        role: Option<SourceRole>,
        status: Option<SourceStatus>,
        set_primary: Option<bool>,
        demote_existing_primary_role: Option<SourceRole>,
        demote_existing_primary_status: Option<SourceStatus>,
        note: Option<String>,
        evidence_summary: Option<String>,
    },
    ClearPrimary {
        demote_role: Option<SourceRole>,
        note: Option<String>,
    },
    ClearPlaceholder {
        note: Option<String>,
    },
}

fn default_lead_role() -> SourceRole {
    SourceRole::UnverifiedLead
}

fn default_unverified_status() -> SourceStatus {
    SourceStatus::Unverified
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceReviewDiff {
    pub source_url_changed: bool,
    pub old_source_url: Option<String>,
    pub new_source_url: Option<String>,
    pub primary_source_changed: bool,
    pub old_primary_source_id: Option<i64>,
    pub new_primary_source_id: Option<i64>,
    pub changes: Vec<String>,
    pub untouched: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceReviewResult {
    pub applied: bool,
    pub archive_id: i64,
    pub image_revision: i64,
    pub before: ArchiveSourceSnapshot,
    pub after: ArchiveSourceSnapshot,
    pub diff: SourceReviewDiff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceReviewFilter {
    NeedsReview,
    Conflicts,
    Placeholders,
    MultiSource,
    Confirmed,
    Rejected,
}

impl SourceReviewFilter {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "needs_review" => Some(Self::NeedsReview),
            "conflicts" => Some(Self::Conflicts),
            "placeholders" => Some(Self::Placeholders),
            "multi_source" => Some(Self::MultiSource),
            "confirmed" => Some(Self::Confirmed),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsReview => "needs_review",
            Self::Conflicts => "conflicts",
            Self::Placeholders => "placeholders",
            Self::MultiSource => "multi_source",
            Self::Confirmed => "confirmed",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SourceReviewCounts {
    pub with_sources: u64,
    pub multi_source: u64,
    pub unverified_leads: u64,
    pub confirmed: u64,
    pub rejected: u64,
    pub placeholders: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceReviewPage {
    pub data_version: i64,
    pub filter: SourceReviewFilter,
    pub next_after: Option<i64>,
    pub more: bool,
    pub counts: SourceReviewCounts,
    pub items: Vec<ArchiveSourceSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceMigrationSample {
    pub archive_id: i64,
    pub title: String,
    pub source_placeholder: Option<String>,
    pub source_count: usize,
    pub conflict_reasons: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceMigrationPreview {
    pub read_only: bool,
    pub data_version: i64,
    pub total_archives: u64,
    pub with_primary_source: u64,
    pub with_multiple_sources: u64,
    pub with_placeholder_source: u64,
    pub with_unverified_leads: u64,
    pub with_confirmed_sources: u64,
    pub with_rejected_sources: u64,
    pub with_conflicts: u64,
    pub missing_primary_with_leads: u64,
    pub would_create_sources: u64,
    pub skipped_reasons: BTreeMap<String, u64>,
    pub conflict_samples: Vec<SourceMigrationSample>,
}

enum PlannedOp {
    InsertSource {
        site: SourceSite,
        kind: SourceKind,
        canonical_key: String,
        url: Option<String>,
        external_id: Option<String>,
        role: SourceRole,
        status: SourceStatus,
        is_primary: bool,
        linked_image_revision: Option<i64>,
        note: String,
        reviewed_at: Option<i64>,
        evidence_kind: SourceEvidenceKind,
        evidence_ref: String,
        evidence_summary: Option<String>,
        related_archive_id: Option<i64>,
    },
    UpdateSource {
        source_id: i64,
        role: SourceRole,
        status: SourceStatus,
        is_primary: bool,
        linked_image_revision: Option<i64>,
        note: String,
        reviewed_at: Option<i64>,
        evidence_summary: String,
    },
    SetArchiveSourceUrl(Option<String>),
}

struct ReviewPlan {
    after: ArchiveSourceSnapshot,
    diff: SourceReviewDiff,
    ops: Vec<PlannedOp>,
    source_url_changed: bool,
}

struct ArchiveRow {
    archive_id: i64,
    title: String,
    path: String,
    page_count: u32,
    file_size: u64,
    missing: bool,
    rescan_required: bool,
    image_revision: i64,
    source_version: i64,
    raw_source_url: Option<String>,
}

fn read_source_snapshot(tx: &Connection, id: i64) -> Result<ArchiveSourceState> {
    let row: Option<ArchiveRow> = query_opt(
        tx,
        "SELECT title, path, page_count, file_size, missing, rescan_required,
                image_revision, source_version, source_url
         FROM archive WHERE id = ?1",
        [id],
        |r| {
            Ok(ArchiveRow {
                archive_id: id,
                title: r.get(0)?,
                path: r.get(1)?,
                page_count: r.get(2)?,
                file_size: r.get(3)?,
                missing: r.get(4)?,
                rescan_required: r.get(5)?,
                image_revision: r.get(6)?,
                source_version: r.get(7)?,
                raw_source_url: r.get(8)?,
            })
        },
    )?;
    let Some(row) = row else {
        let redirected: Option<i64> = query_opt(
            tx,
            "SELECT archive_id FROM archive_redirect WHERE old_id = ?1",
            [id],
            |r| r.get(0),
        )?;
        return Ok(match redirected {
            Some(target) => ArchiveSourceState::Redirected(target),
            None => ArchiveSourceState::NotFound,
        });
    };
    let sources = load_archive_sources(tx, id, row.image_revision)?;
    let snapshot = build_snapshot(row, sources);
    Ok(ArchiveSourceState::Found(Box::new(snapshot)))
}

fn build_snapshot(row: ArchiveRow, sources: Vec<ArchiveSourceRecord>) -> ArchiveSourceSnapshot {
    let source_placeholder = placeholder_source(row.raw_source_url.as_deref());
    let primary_source_id = sources.iter().find(|s| s.is_primary).map(|s| s.id);
    let conflict_reasons =
        detect_source_record_conflicts(row.raw_source_url.as_deref(), row.image_revision, &sources);
    let sanitized_url = row.raw_source_url.as_deref().and_then(|u| {
        crate::source::sanitize_source_url(u).or_else(|| {
            let t = u.trim();
            (!t.is_empty() && !t.contains('@') && !t.contains('?') && !t.contains('#'))
                .then(|| t.to_owned())
        })
    });
    ArchiveSourceSnapshot {
        archive_id: row.archive_id,
        title: row.title,
        path: row.path,
        page_count: row.page_count,
        file_size: row.file_size,
        missing: row.missing,
        rescan_required: row.rescan_required,
        image_revision: row.image_revision,
        source_version: row.source_version,
        source_url: sanitized_url,
        source_placeholder,
        primary_source_id,
        source_conflict: !conflict_reasons.is_empty(),
        conflict_reasons,
        sources,
    }
}

fn check_preconditions(
    state: ArchiveSourceState,
    id: i64,
    expected_image_revision: i64,
    expected_source_version: i64,
) -> Result<ArchiveSourceSnapshot> {
    let snapshot = match state {
        ArchiveSourceState::Found(s) => *s,
        ArchiveSourceState::Redirected(to) => {
            return Err(Error::SourceConflict(format!(
                "归档 {id} 已合并重定向到归档 {to}，请刷新后使用新归档 ID 操作"
            )));
        }
        ArchiveSourceState::NotFound => return Err(Error::ArchiveNotFound(id)),
    };
    if snapshot.rescan_required {
        return Err(Error::SourceConflict(
            "归档待重新扫描，请先完成扫描并刷新后再审核来源".into(),
        ));
    }
    if snapshot.image_revision != expected_image_revision {
        return Err(Error::SourceConflict(format!(
            "归档内容版本已变化（期望 image_revision={expected_image_revision}，当前为 {}），预览已失效，请刷新后重试",
            snapshot.image_revision
        )));
    }
    if snapshot.source_version != expected_source_version {
        return Err(Error::SourceConflict(format!(
            "归档来源已被并发修改（期望 source_version={expected_source_version}，当前为 {}），请刷新后重试",
            snapshot.source_version
        )));
    }
    Ok(snapshot)
}

fn validate_role_status_primary(
    role: SourceRole,
    status: SourceStatus,
    is_primary: bool,
) -> Result<()> {
    if is_primary && status == SourceStatus::Rejected {
        return Err(Error::InvalidSourceReview(
            "已拒绝的来源不能设为主来源".into(),
        ));
    }
    if is_primary && !role.can_be_primary() {
        return Err(Error::InvalidSourceReview(
            "主来源的角色必须是 current_version 或 repacked_same_pages".into(),
        ));
    }
    if status == SourceStatus::Confirmed && role == SourceRole::UnverifiedLead {
        return Err(Error::InvalidSourceReview(
            "确认来源时必须指定明确关系角色（不能保持 unverified_lead）".into(),
        ));
    }
    Ok(())
}

fn check_no_confirmed_token_conflict(records: &[ArchiveSourceRecord]) -> Result<()> {
    let mut tokens_by_gid: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
    for rec in records {
        if rec.status != SourceStatus::Confirmed || rec.site != SourceSite::Ehentai {
            continue;
        }
        if let Some(url) = rec.url.as_deref()
            && let Some(norm) = normalize_source_url(url)
            && let Some(gid) = norm.eh_gid
            && let Some(tok) = norm.eh_token
        {
            tokens_by_gid.entry(gid).or_default().insert(tok);
        }
    }
    if tokens_by_gid.values().any(|s| s.len() > 1) {
        return Err(Error::InvalidSourceReview(
            "不能同时确认同一 GID 下的两个冲突 token".into(),
        ));
    }
    Ok(())
}

fn plan_review(
    before: &ArchiveSourceSnapshot,
    action: &SourceReviewAction,
    now: i64,
) -> Result<ReviewPlan> {
    let mut next_sources = before.sources.clone();
    let mut next_source_url = before.source_url.clone();
    let mut ops = Vec::new();
    let mut changes = Vec::new();

    match action {
        SourceReviewAction::AddSource {
            url_or_gid,
            role,
            status,
            set_primary,
            demote_existing_primary_role,
            demote_existing_primary_status,
            note,
            evidence_kind,
            evidence_summary,
            evidence_ref,
            related_archive_id,
        } => {
            if is_placeholder_source(url_or_gid) {
                return Err(Error::InvalidSourceReview(
                    "nogalleryinehentai 是历史占位，不能作为有效来源添加".into(),
                ));
            }
            let parsed = parse_source_input(url_or_gid).ok_or_else(|| {
                Error::InvalidSourceReview(
                    "请输入有效的 HTTP(S) 来源 URL 或正整数 E-Hentai GID（如 gid:12345）".into(),
                )
            })?;
            validate_role_status_primary(*role, *status, *set_primary)?;
            if next_sources
                .iter()
                .any(|s| s.kind == parsed.kind && s.key == parsed.canonical_key)
            {
                return Err(Error::SourceConflict(format!(
                    "来源 {} 已存在，请直接审核或更新已有条目",
                    parsed.canonical_key
                )));
            }
            let clean_note = match note.as_deref() {
                Some(n) => {
                    validate_sanitized_text(n, NOTE_LIMIT).map_err(Error::InvalidSourceReview)?
                }
                None => String::new(),
            };
            let ev_kind = match evidence_kind {
                None | Some(SourceEvidenceKind::HumanReview) => SourceEvidenceKind::HumanReview,
                Some(SourceEvidenceKind::ExternalReport) => SourceEvidenceKind::ExternalReport,
                Some(_) => {
                    return Err(Error::InvalidSourceReview(
                        "手动添加仅允许 human_review 或 external_report 证据类型".into(),
                    ));
                }
            };
            let clean_summary = match evidence_summary.as_deref() {
                Some(s) => {
                    let v = validate_sanitized_text(s, NOTE_LIMIT)
                        .map_err(Error::InvalidSourceReview)?;
                    (!v.is_empty()).then_some(v)
                }
                None => None,
            };
            let clean_ref = match evidence_ref.as_deref() {
                Some(r) => {
                    let v = validate_sanitized_text(r, REF_LIMIT)
                        .map_err(Error::InvalidSourceReview)?;
                    if v.is_empty() {
                        "review:manual".to_owned()
                    } else {
                        v
                    }
                }
                None => "review:manual".to_owned(),
            };

            if *set_primary {
                demote_existing_primary(
                    &mut next_sources,
                    None,
                    *demote_existing_primary_role,
                    *demote_existing_primary_status,
                    before.image_revision,
                    now,
                    &mut ops,
                    &mut changes,
                )?;
            }

            let reviewed_at = (*status != SourceStatus::Unverified).then_some(now);
            let linked_rev = (*status == SourceStatus::Confirmed).then_some(before.image_revision);
            let temp_id = -1;
            let new_rec = ArchiveSourceRecord {
                id: temp_id,
                archive_id: before.archive_id,
                site: parsed.site,
                kind: parsed.kind,
                key: parsed.canonical_key.clone(),
                url: parsed.url.clone(),
                external_id: parsed.external_id.clone(),
                role: *role,
                status: *status,
                is_primary: *set_primary,
                linked_image_revision: linked_rev,
                stale_revision: false,
                note: clean_note.clone(),
                created_at: now,
                updated_at: now,
                reviewed_at,
                evidence: vec![SourceEvidenceItem {
                    id: -1,
                    kind: ev_kind,
                    created_at: now,
                    image_revision: Some(before.image_revision),
                    related_archive_id: *related_archive_id,
                    ref_label: Some(clean_ref.clone()),
                    summary: clean_summary.clone(),
                }],
                raw_value: None,
            };
            if *set_primary {
                next_source_url = Some(new_rec.projected_source_url());
                ops.push(PlannedOp::SetArchiveSourceUrl(next_source_url.clone()));
            }
            changes.push(format!(
                "新增来源 {}（site={}, role={}, status={}, primary={}）",
                parsed.canonical_key,
                parsed.site.as_str(),
                role.as_str(),
                status.as_str(),
                set_primary
            ));
            ops.push(PlannedOp::InsertSource {
                site: parsed.site,
                kind: parsed.kind,
                canonical_key: parsed.canonical_key,
                url: parsed.url,
                external_id: parsed.external_id,
                role: *role,
                status: *status,
                is_primary: *set_primary,
                linked_image_revision: linked_rev,
                note: clean_note,
                reviewed_at,
                evidence_kind: ev_kind,
                evidence_ref: clean_ref,
                evidence_summary: clean_summary,
                related_archive_id: *related_archive_id,
            });
            next_sources.push(new_rec);
        }

        SourceReviewAction::UpdateSource {
            source_id,
            role,
            status,
            set_primary,
            demote_existing_primary_role,
            demote_existing_primary_status,
            note,
            evidence_summary,
        } => {
            let idx = next_sources
                .iter()
                .position(|s| s.id == *source_id)
                .ok_or_else(|| {
                    Error::InvalidSourceReview(format!(
                        "归档 {} 下不存在来源记录 #{source_id}",
                        before.archive_id
                    ))
                })?;
            let current = next_sources[idx].clone();
            let next_status = status.unwrap_or(current.status);
            let next_role = role.unwrap_or(current.role);
            let next_primary = if next_status == SourceStatus::Rejected {
                if *set_primary == Some(true) {
                    return Err(Error::InvalidSourceReview(
                        "不能把已拒绝的来源设为主来源".into(),
                    ));
                }
                false
            } else {
                set_primary.unwrap_or(current.is_primary)
            };
            validate_role_status_primary(next_role, next_status, next_primary)?;
            let next_note = match note.as_deref() {
                Some(n) => {
                    validate_sanitized_text(n, NOTE_LIMIT).map_err(Error::InvalidSourceReview)?
                }
                None => current.note.clone(),
            };
            let clean_ev = match evidence_summary.as_deref() {
                Some(s) => {
                    validate_sanitized_text(s, NOTE_LIMIT).map_err(Error::InvalidSourceReview)?
                }
                None => String::new(),
            };

            if next_primary && !current.is_primary {
                demote_existing_primary(
                    &mut next_sources,
                    Some(*source_id),
                    *demote_existing_primary_role,
                    *demote_existing_primary_status,
                    before.image_revision,
                    now,
                    &mut ops,
                    &mut changes,
                )?;
            }

            let next_reviewed_at = if next_status != SourceStatus::Unverified {
                Some(now)
            } else if current.status != SourceStatus::Unverified {
                // Explicitly revoked back to unverified.
                None
            } else {
                current.reviewed_at
            };
            let next_linked_rev = if next_status == SourceStatus::Confirmed {
                Some(before.image_revision)
            } else {
                None
            };

            let target = &mut next_sources[idx];
            target.role = next_role;
            target.status = next_status;
            target.is_primary = next_primary;
            target.linked_image_revision = next_linked_rev;
            target.stale_revision = false;
            target.note = next_note.clone();
            target.updated_at = now;
            target.reviewed_at = next_reviewed_at;

            let mut desc = Vec::new();
            if current.role != next_role {
                desc.push(format!(
                    "role {} -> {}",
                    current.role.as_str(),
                    next_role.as_str()
                ));
            }
            if current.status != next_status {
                desc.push(format!(
                    "status {} -> {}",
                    current.status.as_str(),
                    next_status.as_str()
                ));
            }
            if current.is_primary != next_primary {
                desc.push(format!(
                    "primary {} -> {}",
                    current.is_primary, next_primary
                ));
            }
            if current.stale_revision && next_status == SourceStatus::Confirmed {
                desc.push(format!(
                    "re-confirmed at image_revision={}",
                    before.image_revision
                ));
            }
            if current.note != next_note {
                desc.push("note updated".into());
            }
            if desc.is_empty() && clean_ev.is_empty() {
                return Err(Error::InvalidSourceReview("没有检测到任何状态变更".into()));
            }
            let summary = if clean_ev.is_empty() {
                desc.join(", ")
            } else {
                clean_ev
            };
            let detail = if desc.is_empty() {
                summary.clone()
            } else {
                desc.join(", ")
            };
            changes.push(format!("来源 #{} ({}): {detail}", current.id, current.key));

            ops.push(PlannedOp::UpdateSource {
                source_id: current.id,
                role: next_role,
                status: next_status,
                is_primary: next_primary,
                linked_image_revision: next_linked_rev,
                note: next_note,
                reviewed_at: next_reviewed_at,
                evidence_summary: summary,
            });

            if next_primary {
                let proj = next_sources[idx].projected_source_url();
                if next_source_url.as_deref() != Some(proj.as_str()) {
                    next_source_url = Some(proj);
                    ops.push(PlannedOp::SetArchiveSourceUrl(next_source_url.clone()));
                }
            } else if current.is_primary && !next_primary {
                next_source_url = None;
                ops.push(PlannedOp::SetArchiveSourceUrl(None));
            }
        }

        SourceReviewAction::ClearPrimary { demote_role, note } => {
            let clean_note = match note.as_deref() {
                Some(n) => {
                    validate_sanitized_text(n, NOTE_LIMIT).map_err(Error::InvalidSourceReview)?
                }
                None => String::new(),
            };
            let had_primary = next_sources.iter().any(|s| s.is_primary);
            let had_url = next_source_url.is_some();
            if !had_primary && !had_url {
                return Err(Error::InvalidSourceReview("当前没有主来源可取消".into()));
            }
            if had_primary {
                demote_existing_primary(
                    &mut next_sources,
                    None,
                    *demote_role,
                    None,
                    before.image_revision,
                    now,
                    &mut ops,
                    &mut changes,
                )?;
            } else if before.source_placeholder.is_some() {
                changes.push("清除历史占位 source_url".into());
            } else {
                changes.push("清空旧 source_url 字段".into());
            }
            if !clean_note.is_empty()
                && let Some(PlannedOp::UpdateSource {
                    evidence_summary, ..
                }) = ops.last_mut()
            {
                *evidence_summary = clean_note;
            }
            next_source_url = None;
            ops.push(PlannedOp::SetArchiveSourceUrl(None));
        }

        SourceReviewAction::ClearPlaceholder { note } => {
            if before.source_placeholder.is_none() {
                return Err(Error::InvalidSourceReview(
                    "当前 archive.source_url 不是历史占位".into(),
                ));
            }
            let _ = match note.as_deref() {
                Some(n) => {
                    validate_sanitized_text(n, NOTE_LIMIT).map_err(Error::InvalidSourceReview)?
                }
                None => String::new(),
            };
            next_source_url = None;
            changes.push("清除历史占位 nogalleryinehentai（未自动提升任何待核实线索）".into());
            ops.push(PlannedOp::SetArchiveSourceUrl(None));
        }
    }

    check_no_confirmed_token_conflict(&next_sources)?;

    // Sort deterministically matching SQL ORDER BY.
    next_sources.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| status_rank(a.status).cmp(&status_rank(b.status)))
            .then_with(|| a.site.cmp(&b.site))
            .then_with(|| a.key.cmp(&b.key))
            .then_with(|| a.id.cmp(&b.id))
    });

    let after = build_snapshot(
        ArchiveRow {
            archive_id: before.archive_id,
            title: before.title.clone(),
            path: before.path.clone(),
            page_count: before.page_count,
            file_size: before.file_size,
            missing: before.missing,
            rescan_required: before.rescan_required,
            image_revision: before.image_revision,
            source_version: before.source_version + 1,
            raw_source_url: next_source_url,
        },
        next_sources,
    );
    let source_url_changed = before.source_url != after.source_url;
    let primary_source_changed = before.primary_source_id != after.primary_source_id;
    let diff = SourceReviewDiff {
        source_url_changed,
        old_source_url: before.source_url.clone(),
        new_source_url: after.source_url.clone(),
        primary_source_changed,
        old_primary_source_id: before.primary_source_id,
        new_primary_source_id: after.primary_source_id,
        changes,
        untouched: &[
            "title",
            "tags",
            "progress",
            "categories",
            "tankoubons",
            "files",
        ],
    };
    Ok(ReviewPlan {
        after,
        diff,
        ops,
        source_url_changed,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal review plan mutation helper"
)]
fn demote_existing_primary(
    sources: &mut [ArchiveSourceRecord],
    except_id: Option<i64>,
    demote_role: Option<SourceRole>,
    demote_status: Option<SourceStatus>,
    image_revision: i64,
    now: i64,
    ops: &mut Vec<PlannedOp>,
    changes: &mut Vec<String>,
) -> Result<()> {
    let Some(old) = sources
        .iter_mut()
        .find(|s| s.is_primary && Some(s.id) != except_id)
    else {
        return Ok(());
    };
    let prev_role = old.role;
    let prev_status = old.status;
    let next_status = demote_status.unwrap_or(prev_status);
    let next_role = match demote_role {
        Some(r) => r,
        None if next_status == SourceStatus::Confirmed => {
            if prev_role == SourceRole::CurrentVersion {
                SourceRole::RevisionOrHistorical
            } else {
                prev_role
            }
        }
        None => SourceRole::UnverifiedLead,
    };
    validate_role_status_primary(next_role, next_status, false)?;

    let next_reviewed_at = if next_status != SourceStatus::Unverified {
        Some(now)
    } else {
        None
    };
    let next_linked_rev = if next_status == SourceStatus::Confirmed {
        Some(image_revision)
    } else {
        None
    };
    old.is_primary = false;
    old.role = next_role;
    old.status = next_status;
    old.linked_image_revision = next_linked_rev;
    old.stale_revision = false;
    old.updated_at = now;
    old.reviewed_at = next_reviewed_at;

    let msg = format!(
        "原主来源 #{} ({}): primary true -> false, role {} -> {}, status {} -> {}",
        old.id,
        old.key,
        prev_role.as_str(),
        next_role.as_str(),
        prev_status.as_str(),
        next_status.as_str()
    );
    changes.push(msg.clone());
    ops.push(PlannedOp::UpdateSource {
        source_id: old.id,
        role: next_role,
        status: next_status,
        is_primary: false,
        linked_image_revision: next_linked_rev,
        note: old.note.clone(),
        reviewed_at: next_reviewed_at,
        evidence_summary: format!("取消主来源（角色调整为 {}）", next_role.as_str()),
    });
    Ok(())
}

fn status_rank(s: SourceStatus) -> u8 {
    match s {
        SourceStatus::Confirmed => 0,
        SourceStatus::Unverified => 1,
        SourceStatus::Rejected => 2,
    }
}

impl Reader {
    pub fn archive_source_snapshot(&self, id: i64) -> Result<ArchiveSourceState> {
        ReadTx::run(&self.connection, |tx| read_source_snapshot(tx, id))
    }

    /// Strictly read-only diff preview of a source review action inside a single WAL snapshot.
    pub fn preview_source_review(
        &self,
        id: i64,
        expected_image_revision: i64,
        expected_source_version: i64,
        action: &SourceReviewAction,
    ) -> Result<SourceReviewResult> {
        ReadTx::run(&self.connection, |tx| {
            let state = read_source_snapshot(tx, id)?;
            let before =
                check_preconditions(state, id, expected_image_revision, expected_source_version)?;
            let plan = plan_review(&before, action, now_ms())?;
            Ok(SourceReviewResult {
                applied: false,
                archive_id: id,
                image_revision: before.image_revision,
                before,
                after: plan.after,
                diff: plan.diff,
            })
        })
    }

    /// Indexed keyset-paginated list of archives matching a source review filter (INV-S4).
    pub fn source_review_page(
        &self,
        filter: SourceReviewFilter,
        after: i64,
        limit: usize,
    ) -> Result<SourceReviewPage> {
        ReadTx::run(&self.connection, |tx| {
            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;
            let counts = compute_review_counts(tx)?;

            let candidate_ids: Vec<i64> = match filter {
                SourceReviewFilter::Placeholders => query_vec(
                    tx,
                    "SELECT id FROM archive
                     WHERE lower(trim(source_url)) = 'nogalleryinehentai' AND id > ?1
                     ORDER BY id LIMIT ?2",
                    params![after, (limit + 1) as i64],
                    |r| r.get(0),
                )?,
                SourceReviewFilter::MultiSource => query_vec(
                    tx,
                    "SELECT archive_id FROM archive_source
                     WHERE status != 'rejected' AND archive_id > ?1
                     GROUP BY archive_id HAVING count(*) > 1
                     ORDER BY archive_id LIMIT ?2",
                    params![after, (limit + 1) as i64],
                    |r| r.get(0),
                )?,
                SourceReviewFilter::Confirmed => query_vec(
                    tx,
                    "SELECT DISTINCT archive_id FROM archive_source
                     WHERE status != 'unverified' AND status = 'confirmed' AND archive_id > ?1
                     ORDER BY archive_id LIMIT ?2",
                    params![after, (limit + 1) as i64],
                    |r| r.get(0),
                )?,
                SourceReviewFilter::Rejected => query_vec(
                    tx,
                    "SELECT DISTINCT archive_id FROM archive_source
                     WHERE status != 'unverified' AND status = 'rejected' AND archive_id > ?1
                     ORDER BY archive_id LIMIT ?2",
                    params![after, (limit + 1) as i64],
                    |r| r.get(0),
                )?,
                SourceReviewFilter::NeedsReview | SourceReviewFilter::Conflicts => {
                    // Combine tiny partial-index scans (unverified leads/secondaries, placeholders,
                    // confirmed sources whose file image_revision bumped) without scanning clean books.
                    let mut set = BTreeSet::new();
                    for id in query_vec(
                        tx,
                        "SELECT DISTINCT archive_id FROM archive_source
                         WHERE status = 'unverified' AND is_primary = 0
                           AND archive_id > ?1
                         ORDER BY archive_id",
                        [after],
                        |r| r.get::<_, i64>(0),
                    )? {
                        set.insert(id);
                    }
                    for id in query_vec(
                        tx,
                        "SELECT id FROM archive
                         WHERE lower(trim(source_url)) = 'nogalleryinehentai' AND id > ?1
                         ORDER BY id",
                        [after],
                        |r| r.get::<_, i64>(0),
                    )? {
                        set.insert(id);
                    }
                    for id in query_vec(
                        tx,
                        "SELECT DISTINCT s.archive_id
                         FROM archive_source s JOIN archive a ON a.id = s.archive_id
                         WHERE s.status = 'confirmed' AND s.linked_image_revision IS NOT NULL
                           AND s.linked_image_revision != a.image_revision
                           AND s.archive_id > ?1
                         ORDER BY s.archive_id",
                        [after],
                        |r| r.get::<_, i64>(0),
                    )? {
                        set.insert(id);
                    }
                    for id in query_vec(
                        tx,
                        "SELECT DISTINCT s.archive_id
                         FROM archive_source s
                         WHERE s.status != 'unverified' AND s.status = 'confirmed'
                           AND s.archive_id > ?1
                           AND EXISTS (
                               SELECT 1 FROM archive_source o
                               WHERE o.archive_id = s.archive_id
                                 AND o.id != s.id
                                 AND o.status != 'rejected'
                                 AND (
                                     o.status = 'unverified'
                                     OR (s.role = 'current_version' AND o.role = 'current_version' AND o.site = s.site)
                                 )
                           )
                         ORDER BY s.archive_id",
                        [after],
                        |r| r.get::<_, i64>(0),
                    )? {
                        set.insert(id);
                    }
                    set.into_iter().collect()
                }
            };

            let mut items = Vec::with_capacity(limit);
            let mut more = false;
            if matches!(
                filter,
                SourceReviewFilter::NeedsReview | SourceReviewFilter::Conflicts
            ) {
                for chunk in candidate_ids.chunks(limit.max(64)) {
                    let snaps = load_snapshots_batch(tx, chunk)?;
                    for snap in snaps {
                        let keep = match filter {
                            SourceReviewFilter::Conflicts => snap.source_conflict,
                            SourceReviewFilter::NeedsReview => {
                                snap.source_conflict
                                    || snap.source_placeholder.is_some()
                                    || snap.sources.iter().any(|s| {
                                        s.status == SourceStatus::Unverified
                                            && (s.role == SourceRole::UnverifiedLead
                                                || !s.is_primary)
                                    })
                            }
                            _ => true,
                        };
                        if keep {
                            if items.len() == limit {
                                more = true;
                                break;
                            }
                            items.push(snap);
                        }
                    }
                    if more {
                        break;
                    }
                }
            } else {
                let mut ids = candidate_ids;
                if ids.len() > limit {
                    more = true;
                    ids.truncate(limit);
                }
                items = load_snapshots_batch(tx, &ids)?;
            }

            let next_after = if more {
                items.last().map(|s| s.archive_id)
            } else {
                None
            };
            Ok(SourceReviewPage {
                data_version,
                filter,
                next_after,
                more,
                counts,
                items,
            })
        })
    }

    /// Read-only migration and provenance audit preview reporting counts, conflicts, and
    /// skipped reasons without mutating SQLite.
    pub fn source_migration_preview(&self, sample_limit: usize) -> Result<SourceMigrationPreview> {
        ReadTx::run(&self.connection, |tx| {
            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;
            let total_archives: u64 =
                query_one(tx, "SELECT count(*) FROM archive", [], |r| r.get(0))?;
            let with_primary_source: u64 = query_one(
                tx,
                "SELECT count(*) FROM archive_source WHERE is_primary = 1",
                [],
                |r| r.get(0),
            )?;
            let with_multiple_sources: u64 = query_one(
                tx,
                "SELECT count(*) FROM (
                     SELECT archive_id FROM archive_source
                     WHERE status != 'rejected'
                     GROUP BY archive_id HAVING count(*) > 1
                 )",
                [],
                |r| r.get(0),
            )?;
            let with_placeholder_source: u64 = query_one(
                tx,
                "SELECT count(*) FROM archive
                 WHERE lower(trim(source_url)) = 'nogalleryinehentai'",
                [],
                |r| r.get(0),
            )?;
            let with_unverified_leads: u64 = query_one(
                tx,
                "SELECT count(DISTINCT archive_id) FROM archive_source
                 WHERE status = 'unverified' AND is_primary = 0",
                [],
                |r| r.get(0),
            )?;
            let with_confirmed_sources: u64 = query_one(
                tx,
                "SELECT count(DISTINCT archive_id) FROM archive_source
                 WHERE status != 'unverified' AND status = 'confirmed'",
                [],
                |r| r.get(0),
            )?;
            let with_rejected_sources: u64 = query_one(
                tx,
                "SELECT count(DISTINCT archive_id) FROM archive_source
                 WHERE status != 'unverified' AND status = 'rejected'",
                [],
                |r| r.get(0),
            )?;
            let missing_primary_with_leads: u64 = query_one(
                tx,
                "SELECT count(DISTINCT s.archive_id)
                 FROM archive_source s
                 WHERE s.status != 'rejected'
                   AND NOT EXISTS (
                       SELECT 1 FROM archive_source p
                       WHERE p.archive_id = s.archive_id AND p.is_primary = 1
                   )",
                [],
                |r| r.get(0),
            )?;

            let mut skipped_reasons: BTreeMap<String, u64> = BTreeMap::new();
            if with_placeholder_source > 0 {
                skipped_reasons.insert(
                    "placeholder_nogalleryinehentai".into(),
                    with_placeholder_source,
                );
            }
            let tracked_count: u64 =
                query_one(tx, "SELECT count(*) FROM archive_source", [], |r| r.get(0))?;
            if tracked_count > 0 {
                skipped_reasons.insert("already_tracked".into(), tracked_count);
            }
            let reviewed_rows: u64 = query_one(
                tx,
                "SELECT count(*) FROM archive_source WHERE status != 'unverified'",
                [],
                |r| r.get(0),
            )?;
            if reviewed_rows > 0 {
                skipped_reasons.insert("preserved_reviewed_decision".into(), reviewed_rows);
            }

            // Inspect any raw `source_url` or source tags that are invalid or not yet tracked.
            let mut would_create_sources = 0u64;
            let mut invalid_source_url = 0u64;
            let mut invalid_source_tag = 0u64;

            let unindexed_urls: Vec<(i64, String)> = query_vec(
                tx,
                "SELECT a.id, a.source_url FROM archive a
                 WHERE a.source_url IS NOT NULL AND trim(a.source_url) <> ''
                   AND lower(trim(a.source_url)) <> 'nogalleryinehentai'
                   AND NOT EXISTS (SELECT 1 FROM archive_source s WHERE s.archive_id = a.id AND s.is_primary = 1)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            for (aid, raw) in unindexed_urls {
                match normalize_source_url(&raw) {
                    Some(norm) => {
                        let exists = query_opt(
                            tx,
                            "SELECT 1 FROM archive_source WHERE archive_id = ?1 AND kind = 'url' AND canonical_key = ?2",
                            params![aid, norm.canonical],
                            |_| Ok(()),
                        )?
                        .is_some();
                        if !exists {
                            would_create_sources += 1;
                        }
                    }
                    None => invalid_source_url += 1,
                }
            }
            let tag_rows: Vec<(i64, String, String)> = query_vec(
                tx,
                "SELECT at.archive_id, t.namespace, t.value
                 FROM tag t JOIN archive_tag at ON at.tag_id = t.id
                 WHERE (t.full >= 'source:' AND t.full < 'source;')
                    OR (t.full >= 'gid:' AND t.full < 'gid;')
                    OR (t.full >= 'eh_gid:' AND t.full < 'eh_gid;')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            for (aid, ns, val) in tag_rows {
                if ns.eq_ignore_ascii_case("source") {
                    if is_placeholder_source(&val) {
                        *skipped_reasons
                            .entry("placeholder_nogalleryinehentai".into())
                            .or_insert(0) += 1;
                    } else if let Some(norm) = normalize_source_url(&val) {
                        let exists = query_opt(
                            tx,
                            "SELECT 1 FROM archive_source WHERE archive_id = ?1 AND kind = 'url' AND canonical_key = ?2",
                            params![aid, norm.canonical],
                            |_| Ok(()),
                        )?
                        .is_some();
                        if !exists {
                            would_create_sources += 1;
                        }
                    } else {
                        invalid_source_tag += 1;
                    }
                } else if parse_positive_gid(&val).is_none() {
                    invalid_source_tag += 1;
                }
            }
            if invalid_source_url > 0 {
                skipped_reasons.insert("invalid_source_url".into(), invalid_source_url);
            }
            if invalid_source_tag > 0 {
                skipped_reasons.insert("invalid_source_tag".into(), invalid_source_tag);
            }

            // Evaluate conflicts strictly across the indexed suspect set.
            let mut suspect_ids = BTreeSet::new();
            for id in query_vec(
                tx,
                "SELECT DISTINCT archive_id FROM archive_source
                 WHERE status = 'unverified' AND is_primary = 0",
                [],
                |r| r.get::<_, i64>(0),
            )? {
                suspect_ids.insert(id);
            }
            for id in query_vec(
                tx,
                "SELECT id FROM archive WHERE lower(trim(source_url)) = 'nogalleryinehentai'",
                [],
                |r| r.get::<_, i64>(0),
            )? {
                suspect_ids.insert(id);
            }
            for id in query_vec(
                tx,
                "SELECT DISTINCT s.archive_id
                 FROM archive_source s JOIN archive a ON a.id = s.archive_id
                 WHERE s.status = 'confirmed' AND s.linked_image_revision IS NOT NULL
                   AND s.linked_image_revision != a.image_revision",
                [],
                |r| r.get::<_, i64>(0),
            )? {
                suspect_ids.insert(id);
            }
            for id in query_vec(
                tx,
                "SELECT DISTINCT s.archive_id
                 FROM archive_source s
                 WHERE s.status != 'unverified' AND s.status = 'confirmed'
                   AND EXISTS (
                       SELECT 1 FROM archive_source o
                       WHERE o.archive_id = s.archive_id
                         AND o.id != s.id
                         AND o.status != 'rejected'
                         AND (
                             o.status = 'unverified'
                             OR (s.role = 'current_version' AND o.role = 'current_version' AND o.site = s.site)
                         )
                   )",
                [],
                |r| r.get::<_, i64>(0),
            )? {
                suspect_ids.insert(id);
            }
            let suspect_vec: Vec<i64> = suspect_ids.into_iter().collect();
            let mut with_conflicts = 0u64;
            let mut conflict_samples = Vec::new();
            for chunk in suspect_vec.chunks(SQL_CHUNK) {
                for snap in load_snapshots_batch(tx, chunk)? {
                    if snap.source_conflict {
                        with_conflicts += 1;
                        if conflict_samples.len() < sample_limit {
                            conflict_samples.push(SourceMigrationSample {
                                archive_id: snap.archive_id,
                                title: snap.title,
                                source_placeholder: snap.source_placeholder,
                                source_count: snap.sources.len(),
                                conflict_reasons: snap.conflict_reasons,
                            });
                        }
                    }
                }
            }

            Ok(SourceMigrationPreview {
                read_only: true,
                data_version,
                total_archives,
                with_primary_source,
                with_multiple_sources,
                with_placeholder_source,
                with_unverified_leads,
                with_confirmed_sources,
                with_rejected_sources,
                with_conflicts,
                missing_primary_with_leads,
                would_create_sources,
                skipped_reasons,
                conflict_samples,
            })
        })
    }
}

impl Writer<'_> {
    /// Atomically validate versions/redirects, apply a human source review decision, update
    /// `archive.source_url`, increment `archive.source_version`, and rebuild `archive_source_index`
    /// in the active SQLite write transaction. Returns `(SourceReviewResult, source_url_changed)`.
    pub fn apply_source_review(
        &mut self,
        id: i64,
        expected_image_revision: i64,
        expected_source_version: i64,
        action: &SourceReviewAction,
    ) -> Result<(SourceReviewResult, bool)> {
        let state = read_source_snapshot(self.connection, id)?;
        let before =
            check_preconditions(state, id, expected_image_revision, expected_source_version)?;
        let now = now_ms();
        let plan = plan_review(&before, action, now)?;

        // Execute all mutations in order (demotions run BEFORE promotions so the partial unique
        // index `archive_source_one_primary` is never violated even momentarily!).
        let mut inserted_id: Option<i64> = None;
        for op in &plan.ops {
            match op {
                PlannedOp::UpdateSource {
                    source_id,
                    role,
                    status,
                    is_primary,
                    linked_image_revision,
                    note,
                    reviewed_at,
                    evidence_summary,
                } => {
                    exec(
                        self.connection,
                        "UPDATE archive_source
                         SET role = ?2, status = ?3, is_primary = ?4,
                             linked_image_revision = ?5, note = ?6,
                             updated_at = ?7, reviewed_at = ?8
                         WHERE id = ?1 AND archive_id = ?9",
                        params![
                            source_id,
                            role.as_str(),
                            status.as_str(),
                            i64::from(*is_primary),
                            linked_image_revision,
                            note,
                            now,
                            reviewed_at,
                            id,
                        ],
                    )?;
                    let dedup = format!(
                        "human_review:{}:{}:{}:{}:{}",
                        before.source_version + 1,
                        source_id,
                        role.as_str(),
                        status.as_str(),
                        u8::from(*is_primary)
                    );
                    insert_evidence_row(
                        self.connection,
                        *source_id,
                        SourceEvidenceKind::HumanReview,
                        now,
                        Some(before.image_revision),
                        None,
                        Some("review:manual"),
                        Some(evidence_summary.as_str()),
                        &dedup,
                    )?;
                }
                PlannedOp::InsertSource {
                    site,
                    kind,
                    canonical_key,
                    url,
                    external_id,
                    role,
                    status,
                    is_primary,
                    linked_image_revision,
                    note,
                    reviewed_at,
                    evidence_kind,
                    evidence_ref,
                    evidence_summary,
                    related_archive_id,
                } => {
                    let new_id: i64 = self
                        .connection
                        .prepare_cached(
                            "INSERT INTO archive_source (
                                 archive_id, site, kind, canonical_key, url, external_id, raw_value,
                                 role, status, is_primary, linked_image_revision, note,
                                 created_at, updated_at, reviewed_at
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9, ?10, ?11, ?12, ?12, ?13)
                             RETURNING id",
                        )?
                        .query_row(
                            params![
                                id,
                                site.as_str(),
                                kind.as_str(),
                                canonical_key,
                                url,
                                external_id,
                                role.as_str(),
                                status.as_str(),
                                i64::from(*is_primary),
                                linked_image_revision,
                                note,
                                now,
                                reviewed_at,
                            ],
                            |r| r.get(0),
                        )?;
                    inserted_id = Some(new_id);
                    let dedup = format!(
                        "{}:{}:{}",
                        evidence_kind.as_str(),
                        before.source_version + 1,
                        canonical_key
                    );
                    insert_evidence_row(
                        self.connection,
                        new_id,
                        *evidence_kind,
                        now,
                        Some(before.image_revision),
                        *related_archive_id,
                        Some(evidence_ref.as_str()),
                        evidence_summary.as_deref(),
                        &dedup,
                    )?;
                }
                PlannedOp::SetArchiveSourceUrl(new_url) => {
                    exec(
                        self.connection,
                        "UPDATE archive SET source_url = ?2 WHERE id = ?1",
                        params![id, new_url],
                    )?;
                }
            }
        }

        bump_source_version(self.connection, id)?;
        sync_source_index_rows(self.connection, id)?;

        // Re-read committed-in-tx snapshot so returned IDs (for newly inserted sources) are exact.
        let ArchiveSourceState::Found(after) = read_source_snapshot(self.connection, id)? else {
            return Err(Error::ArchiveNotFound(id));
        };
        let mut diff = plan.diff;
        if let Some(new_id) = inserted_id
            && diff.new_primary_source_id == Some(-1)
        {
            diff.new_primary_source_id = Some(new_id);
        }
        let result = SourceReviewResult {
            applied: true,
            archive_id: id,
            image_revision: before.image_revision,
            before,
            after: *after,
            diff,
        };
        Ok((result, plan.source_url_changed))
    }
}

fn compute_review_counts(tx: &Connection) -> Result<SourceReviewCounts> {
    let with_sources: u64 = query_one(
        tx,
        "SELECT count(DISTINCT archive_id) FROM archive_source WHERE status != 'rejected'",
        [],
        |r| r.get(0),
    )?;
    let multi_source: u64 = query_one(
        tx,
        "SELECT count(*) FROM (
             SELECT archive_id FROM archive_source
             WHERE status != 'rejected'
             GROUP BY archive_id HAVING count(*) > 1
         )",
        [],
        |r| r.get(0),
    )?;
    let unverified_leads: u64 = query_one(
        tx,
        "SELECT count(DISTINCT archive_id) FROM archive_source
         WHERE status = 'unverified' AND is_primary = 0",
        [],
        |r| r.get(0),
    )?;
    let confirmed: u64 = query_one(
        tx,
        "SELECT count(DISTINCT archive_id) FROM archive_source
         WHERE status != 'unverified' AND status = 'confirmed'",
        [],
        |r| r.get(0),
    )?;
    let rejected: u64 = query_one(
        tx,
        "SELECT count(DISTINCT archive_id) FROM archive_source
         WHERE status != 'unverified' AND status = 'rejected'",
        [],
        |r| r.get(0),
    )?;
    let placeholders: u64 = query_one(
        tx,
        "SELECT count(*) FROM archive WHERE lower(trim(source_url)) = 'nogalleryinehentai'",
        [],
        |r| r.get(0),
    )?;
    Ok(SourceReviewCounts {
        with_sources,
        multi_source,
        unverified_leads,
        confirmed,
        rejected,
        placeholders,
    })
}

fn load_snapshots_batch(tx: &Connection, ids: &[i64]) -> Result<Vec<ArchiveSourceSnapshot>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut meta: HashMap<i64, ArchiveRow> = HashMap::with_capacity(ids.len());
    let mut revisions: HashMap<i64, i64> = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(SQL_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT id, title, path, page_count, file_size, missing, rescan_required,
                    image_revision, source_version, source_url
             FROM archive WHERE id IN ({placeholders})"
        );
        let mut stmt = tx.prepare_cached(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(chunk.iter()))?;
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            let rev: i64 = r.get(7)?;
            revisions.insert(id, rev);
            meta.insert(
                id,
                ArchiveRow {
                    archive_id: id,
                    title: r.get(1)?,
                    path: r.get(2)?,
                    page_count: r.get(3)?,
                    file_size: r.get(4)?,
                    missing: r.get(5)?,
                    rescan_required: r.get(6)?,
                    image_revision: rev,
                    source_version: r.get(8)?,
                    raw_source_url: r.get(9)?,
                },
            );
        }
    }
    let mut sources_map = load_archive_sources_batch(tx, ids, &revisions)?;
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if let Some(row) = meta.remove(&id) {
            let sources = sources_map.remove(&id).unwrap_or_default();
            out.push(build_snapshot(row, sources));
        }
    }
    Ok(out)
}
