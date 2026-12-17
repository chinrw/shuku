//! Read-only version-link and reading-progress migration preview.
//!
//! Compares two distinct library archives without ever modifying progress, metadata, files,
//! copies, or redirects. Exact copy merging (`POST /api/admin/duplicates/merge`) requires
//! byte-identical full files (`content_hash`); this endpoint analyzes different versions and
//! produces an auditable migration plan instead.

use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use shuku_store::{
    Archive, ArchivePreviewRecord, ArchiveTankoubonRef, Page, PreviewTargetState, Progress, Tag,
    detect_source_conflicts, extract_archive_sources, sanitize_source_url,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::{App, Error, Result, ValidJson, edit::conflict, images::verify_source_readonly};

/// Cap full dynamic-programming LCS table at 2M cells (~8 MiB) so huge archives stay bounded.
const MAX_LCS_CELLS: usize = 2_000_000;
const MAX_SAMPLE_DIFFS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct VersionPreviewRequest {
    source_id: i64,
    target_id: i64,
    source_image_revision: Option<i64>,
    target_image_revision: Option<i64>,
}

#[derive(Serialize)]
struct ArchiveSummary {
    id: i64,
    title: String,
    path: String,
    copies: Vec<String>,
    missing: bool,
    rescan_required: bool,
    page_count: u32,
    file_size: u64,
    image_revision: i64,
    content_hash: Option<String>,
    source_url: Option<String>,
    progress: Option<ProgressSnapshot>,
}

#[derive(Serialize)]
struct ProgressSnapshot {
    page: u32,
    client_time: i64,
    finished: bool,
}

#[derive(Serialize)]
struct PageAnalysis {
    verified_on_disk: bool,
    source_page_count: usize,
    target_page_count: usize,
    same_page_count: bool,
    exact_file_hash_match: bool,
    exact_order_match: bool,
    same_page_multiset: bool,
    shared_page_count: usize,
    shared_ratio: f64,
    lcs_length: usize,
    inserted_in_target_count: usize,
    deleted_from_source_count: usize,
    reordered_page_count: usize,
    inserted_in_target_sample: Vec<usize>,
    deleted_from_source_sample: Vec<usize>,
    reordered_sample: Vec<(usize, usize)>,
    spread_changes: SpreadAnalysis,
    translation_suspected: bool,
    source_languages: Vec<String>,
    target_languages: Vec<String>,
    unverified_reasons: Vec<String>,
}

#[derive(Serialize)]
struct SpreadAnalysis {
    source_spread_count: usize,
    target_spread_count: usize,
    spread_layout_changed: bool,
    source_spread_pages: Vec<usize>,
    target_spread_pages: Vec<usize>,
}

#[derive(Serialize)]
struct ProgressMigrationPlan {
    status: &'static str,
    requires_manual_decision: bool,
    source: Option<ProgressSnapshot>,
    target: Option<ProgressSnapshot>,
    proposed_target_page: Option<u32>,
    proposed_finished: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_offset: Option<isize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_mapped_page_hint: Option<u32>,
    reasons: Vec<String>,
}

#[derive(Serialize)]
struct MetadataConflicts {
    title_differs: bool,
    summary_conflict: bool,
    source_conflict: bool,
    source_conflict_reasons: Vec<&'static str>,
    tags_only_in_source: Vec<String>,
    tags_only_in_target: Vec<String>,
    shared_tag_count: usize,
    language_conflict: bool,
    categories_only_in_source: Vec<(i64, String)>,
    categories_only_in_target: Vec<(i64, String)>,
    shared_categories: Vec<(i64, String)>,
    tankoubons_only_in_source: Vec<ArchiveTankoubonRef>,
    tankoubons_only_in_target: Vec<ArchiveTankoubonRef>,
    tankoubon_position_conflicts: Vec<TankoubonConflict>,
    series_conflict: bool,
    source_series: Option<SeriesRef>,
    target_series: Option<SeriesRef>,
    copy_conflict: bool,
    copy_conflict_reasons: Vec<&'static str>,
    bookmarks: BookmarkStatus,
}

#[derive(Serialize)]
struct TankoubonConflict {
    id: i64,
    name: String,
    source_position: u32,
    target_position: u32,
}

#[derive(Serialize)]
struct SeriesRef {
    id: i64,
    name: String,
    volume: Option<f64>,
}

#[derive(Serialize)]
struct BookmarkStatus {
    supported: bool,
    source: Vec<serde_json::Value>,
    target: Vec<serde_json::Value>,
    conflicts: Vec<serde_json::Value>,
}

#[derive(Serialize)]
pub(crate) struct VersionPreviewResponse {
    read_only: bool,
    data_version: i64,
    overall_status: &'static str,
    snapshot_changed: bool,
    snapshot_reasons: Vec<String>,
    exact_copy_merge_eligible: bool,
    exact_copy_merge_note: &'static str,
    source: ArchiveSummary,
    target: ArchiveSummary,
    pages: PageAnalysis,
    progress_plan: ProgressMigrationPlan,
    conflicts: MetadataConflicts,
}

pub(crate) async fn preview(
    State(app): State<App>,
    ValidJson(req): ValidJson<VersionPreviewRequest>,
) -> Result<Json<VersionPreviewResponse>> {
    if req.source_id == req.target_id {
        return Err(Error::bad_request("source_id 和 target_id 不能相同"));
    }
    app.blocking(move |app| build_preview(&app, req).map(Json))
        .await
}

fn build_preview(app: &App, req: VersionPreviewRequest) -> Result<VersionPreviewResponse> {
    let (_, src_state, dst_state) = app
        .reader()?
        .archive_preview_pair(req.source_id, req.target_id)?;
    let data_version = app.db_version()?;

    let src = match src_state {
        PreviewTargetState::Found(r) => *r,
        PreviewTargetState::Redirected(to) => {
            return Err(conflict(&format!(
                "source_id {} 已合并重定向到归档 {}，请刷新后使用目标 ID 预览",
                req.source_id, to
            )));
        }
        PreviewTargetState::NotFound => return Err(Error::not_found()),
    };
    let dst = match dst_state {
        PreviewTargetState::Found(r) => *r,
        PreviewTargetState::Redirected(to) => {
            return Err(conflict(&format!(
                "target_id {} 已合并重定向到归档 {}，请刷新后使用目标 ID 预览",
                req.target_id, to
            )));
        }
        PreviewTargetState::NotFound => return Err(Error::not_found()),
    };

    let mut snapshot_reasons = Vec::new();
    if let Some(expected) = req.source_image_revision
        && src.archive.image_revision != expected
    {
        snapshot_reasons.push(format!(
            "source_image_revision_changed:expected={expected},actual={}",
            src.archive.image_revision
        ));
    }
    if let Some(expected) = req.target_image_revision
        && dst.archive.image_revision != expected
    {
        snapshot_reasons.push(format!(
            "target_image_revision_changed:expected={expected},actual={}",
            dst.archive.image_revision
        ));
    }
    if src.rescan_required {
        snapshot_reasons.push("source_rescan_required".into());
    }
    if dst.rescan_required {
        snapshot_reasons.push("target_rescan_required".into());
    }

    let exact_file_hash_match = src.archive.metadata.content_hash.is_some()
        && src.archive.metadata.content_hash == dst.archive.metadata.content_hash;
    let src_is_folder = is_folder_book(app, &src);
    let dst_is_folder = is_folder_book(app, &dst);
    let exact_copy_merge_eligible = exact_file_hash_match && !src_is_folder && !dst_is_folder;
    let exact_copy_merge_note = if exact_copy_merge_eligible {
        "两侧完整文件哈希一致且均为归档文件，可走现有精确副本合并接口；本预览本身不执行任何合并。"
    } else if exact_file_hash_match {
        "两侧完整哈希一致但包含文件夹书，目录书不参与精确副本合并。"
    } else {
        "两侧完整文件哈希不同（或尚未计算），属于不同版本，绝不能直接套用精确副本合并或 ID 重定向。"
    };

    // Read-only per-page digest verification on disk (never modifies files or DB).
    let mut unverified_reasons = Vec::new();
    let src_digests = read_verified_digests(
        app,
        &src,
        src_is_folder,
        "source",
        &mut snapshot_reasons,
        &mut unverified_reasons,
    );
    let dst_digests = read_verified_digests(
        app,
        &dst,
        dst_is_folder,
        "target",
        &mut snapshot_reasons,
        &mut unverified_reasons,
    );

    let (page_analysis, alignment_map) = analyze_pages(
        &src,
        &dst,
        src_digests.as_deref(),
        dst_digests.as_deref(),
        exact_file_hash_match,
        unverified_reasons,
    );

    let snapshot_changed = !snapshot_reasons.is_empty();
    let progress_plan = build_progress_plan(
        src.archive.progress.as_ref(),
        dst.archive.progress.as_ref(),
        &page_analysis,
        alignment_map.as_ref(),
        snapshot_changed,
    );
    let conflicts = build_conflicts(&src, &dst, &page_analysis);

    let overall_status = if snapshot_changed {
        "snapshot_changed"
    } else if !page_analysis.verified_on_disk {
        "unverified"
    } else if progress_plan.status == "conflict_both_have_progress"
        || conflicts.source_conflict
        || conflicts.copy_conflict
        || conflicts.summary_conflict
        || conflicts.series_conflict
        || conflicts.language_conflict
        || !conflicts.tankoubon_position_conflicts.is_empty()
    {
        "conflict"
    } else if progress_plan.status == "unmappable" {
        "unmappable"
    } else {
        "review_ready"
    };

    Ok(VersionPreviewResponse {
        read_only: true,
        data_version,
        overall_status,
        snapshot_changed,
        snapshot_reasons,
        exact_copy_merge_eligible,
        exact_copy_merge_note,
        source: summarize_archive(&src),
        target: summarize_archive(&dst),
        pages: page_analysis,
        progress_plan,
        conflicts,
    })
}

fn is_folder_book(app: &App, rec: &ArchivePreviewRecord) -> bool {
    match rec.pages.first() {
        Some(p) => p.data_offset == 0,
        None => {
            rec.archive.copy_stamp.is_none()
                && app
                    .0
                    .config
                    .content_dir
                    .join(&rec.archive.metadata.path)
                    .is_dir()
        }
    }
}

fn read_verified_digests(
    app: &App,
    rec: &ArchivePreviewRecord,
    is_folder: bool,
    label: &str,
    snapshot_reasons: &mut Vec<String>,
    unverified_reasons: &mut Vec<String>,
) -> Option<Vec<[u8; 32]>> {
    if rec.archive.missing {
        unverified_reasons.push(format!("{label}_missing"));
        return None;
    }
    let (source_rel, mtime) = match app.source_file(&rec.archive) {
        Ok(pair) => pair,
        Err(_) => {
            snapshot_reasons.push(format!("{label}_source_file_changed"));
            unverified_reasons.push(format!("{label}_source_file_unavailable"));
            return None;
        }
    };
    let path = app.0.config.content_dir.join(source_rel);
    let before_stamp =
        match verify_source_readonly(app, &rec.archive, is_folder, source_rel, &path, mtime) {
            Ok(stamp) => stamp,
            Err(_) => {
                snapshot_reasons.push(format!("{label}_file_changed_on_disk"));
                unverified_reasons.push(format!("{label}_file_changed_on_disk"));
                return None;
            }
        };
    let before = match shuku_archive::identity(&path) {
        Ok(id) => id,
        Err(_) => {
            unverified_reasons.push(format!("{label}_identity_unreadable"));
            return None;
        }
    };
    if before.size != rec.archive.metadata.file_size || before.modified != mtime {
        snapshot_reasons.push(format!("{label}_file_changed_on_disk"));
        unverified_reasons.push(format!("{label}_file_changed_on_disk"));
        return None;
    }
    let ordered = match shuku_archive::ordered_page_sha256(&path) {
        Ok(list) => list,
        Err(err) => {
            let code = match err {
                shuku_archive::Error::CorruptEntry { .. } | shuku_archive::Error::Zip(_) => {
                    "page_hash_corrupt"
                }
                shuku_archive::Error::Io(_) => "page_hash_io_error",
                _ => "page_hash_failed",
            };
            unverified_reasons.push(format!("{label}_{code}"));
            return None;
        }
    };
    let after_stamp =
        verify_source_readonly(app, &rec.archive, is_folder, source_rel, &path, mtime).ok();
    if ordered.len() != rec.pages.len()
        || after_stamp != Some(before_stamp)
        || shuku_archive::identity(&path).ok().as_ref() != Some(&before)
    {
        snapshot_reasons.push(format!("{label}_changed_during_preview"));
        unverified_reasons.push(format!("{label}_changed_during_preview"));
        return None;
    }
    Some(ordered.into_iter().map(|(_, d)| d).collect())
}

pub(crate) struct AlignmentMap {
    /// For each source page index `i`, `Some(j)` if matched monotonically in LCS to target `j`,
    /// and `unique` indicates whether `src[i]` appears only once in source & target.
    pub(crate) lcs_target: Vec<Option<usize>>,
    pub(crate) reordered_source: BTreeSet<usize>,
    pub(crate) duplicate_digest_source: BTreeSet<usize>,
}

fn analyze_pages(
    src: &ArchivePreviewRecord,
    dst: &ArchivePreviewRecord,
    src_digests: Option<&[[u8; 32]]>,
    dst_digests: Option<&[[u8; 32]]>,
    exact_file_hash_match: bool,
    unverified_reasons: Vec<String>,
) -> (PageAnalysis, Option<AlignmentMap>) {
    let m = src.pages.len();
    let n = dst.pages.len();
    let same_page_count = m == n;

    let spread_changes = analyze_spreads(&src.pages, &dst.pages);
    let source_languages = extract_languages(&src.archive);
    let target_languages = extract_languages(&dst.archive);
    let lang_differs = !source_languages.is_empty()
        && !target_languages.is_empty()
        && source_languages != target_languages;

    let (Some(sd), Some(dd)) = (src_digests, dst_digests) else {
        return (
            PageAnalysis {
                verified_on_disk: false,
                source_page_count: m,
                target_page_count: n,
                same_page_count,
                exact_file_hash_match,
                exact_order_match: false,
                same_page_multiset: false,
                shared_page_count: 0,
                shared_ratio: 0.0,
                lcs_length: 0,
                inserted_in_target_count: 0,
                deleted_from_source_count: 0,
                reordered_page_count: 0,
                inserted_in_target_sample: Vec::new(),
                deleted_from_source_sample: Vec::new(),
                reordered_sample: Vec::new(),
                spread_changes,
                translation_suspected: lang_differs,
                source_languages,
                target_languages,
                unverified_reasons,
            },
            None,
        );
    };

    let exact_order_match = m == n && sd == dd;

    let mut src_counts: HashMap<[u8; 32], usize> = HashMap::with_capacity(m);
    for &d in sd {
        *src_counts.entry(d).or_insert(0) += 1;
    }
    let mut dst_counts: HashMap<[u8; 32], usize> = HashMap::with_capacity(n);
    for &d in dd {
        *dst_counts.entry(d).or_insert(0) += 1;
    }
    let same_page_multiset = src_counts == dst_counts;

    let mut shared_page_count = 0usize;
    for (d, &sc) in &src_counts {
        if let Some(&dc) = dst_counts.get(d) {
            shared_page_count += sc.min(dc);
        }
    }
    let denom = m.max(n);
    let shared_ratio = if denom == 0 {
        1.0
    } else {
        shared_page_count as f64 / denom as f64
    };

    let lcs_pairs = compute_lcs_pairs(sd, dd);
    let lcs_length = lcs_pairs.len();
    let mut lcs_target = vec![None; m];
    let mut matched_dst = vec![false; n];
    for &(i, j) in &lcs_pairs {
        lcs_target[i] = Some(j);
        matched_dst[j] = true;
    }

    // Detect pages present in both books with matching SHA-256 whose relative order changed.
    let mut unmatched_dst_by_hash: HashMap<[u8; 32], VecDeque<usize>> = HashMap::new();
    for (j, &d) in dd.iter().enumerate() {
        if !matched_dst[j] {
            unmatched_dst_by_hash.entry(d).or_default().push_back(j);
        }
    }
    let mut reordered_pairs = Vec::new();
    let mut reordered_source = BTreeSet::new();
    let mut reordered_dst = vec![false; n];
    for (i, &d) in sd.iter().enumerate() {
        if lcs_target[i].is_none()
            && let Some(list) = unmatched_dst_by_hash.get_mut(&d)
            && let Some(j) = list.pop_front()
        {
            reordered_pairs.push((i, j));
            reordered_source.insert(i);
            reordered_dst[j] = true;
        }
    }

    let deleted_from_source: Vec<usize> = (0..m)
        .filter(|&i| lcs_target[i].is_none() && !reordered_source.contains(&i))
        .collect();
    let inserted_in_target: Vec<usize> = (0..n)
        .filter(|&j| !matched_dst[j] && !reordered_dst[j])
        .collect();

    let mut duplicate_digest_source = BTreeSet::new();
    for (i, &d) in sd.iter().enumerate() {
        if src_counts.get(&d).copied().unwrap_or(0) > 1
            || dst_counts.get(&d).copied().unwrap_or(0) > 1
        {
            duplicate_digest_source.insert(i);
        }
    }

    let translation_suspected = lang_differs
        || (!exact_order_match
            && m > 0
            && n > 0
            && shared_ratio < 0.25
            && m.abs_diff(n) <= (m.max(n) / 10).max(3));

    let analysis = PageAnalysis {
        verified_on_disk: true,
        source_page_count: m,
        target_page_count: n,
        same_page_count,
        exact_file_hash_match,
        exact_order_match,
        same_page_multiset,
        shared_page_count,
        shared_ratio,
        lcs_length,
        inserted_in_target_count: inserted_in_target.len(),
        deleted_from_source_count: deleted_from_source.len(),
        reordered_page_count: reordered_pairs.len(),
        inserted_in_target_sample: inserted_in_target
            .into_iter()
            .take(MAX_SAMPLE_DIFFS)
            .collect(),
        deleted_from_source_sample: deleted_from_source
            .into_iter()
            .take(MAX_SAMPLE_DIFFS)
            .collect(),
        reordered_sample: reordered_pairs.into_iter().take(MAX_SAMPLE_DIFFS).collect(),
        spread_changes,
        translation_suspected,
        source_languages,
        target_languages,
        unverified_reasons,
    };
    let map = AlignmentMap {
        lcs_target,
        reordered_source,
        duplicate_digest_source,
    };
    (analysis, Some(map))
}

fn is_landscape_spread(p: &Page) -> bool {
    p.width > 0 && p.height > 0 && u64::from(p.width) * 100 > u64::from(p.height) * 115
}

fn analyze_spreads(src: &[Page], dst: &[Page]) -> SpreadAnalysis {
    let source_spread_pages: Vec<usize> = src
        .iter()
        .enumerate()
        .filter(|(_, p)| is_landscape_spread(p))
        .map(|(i, _)| i)
        .collect();
    let target_spread_pages: Vec<usize> = dst
        .iter()
        .enumerate()
        .filter(|(_, p)| is_landscape_spread(p))
        .map(|(i, _)| i)
        .collect();
    let spread_layout_changed = source_spread_pages.len() != target_spread_pages.len();
    SpreadAnalysis {
        source_spread_count: source_spread_pages.len(),
        target_spread_count: target_spread_pages.len(),
        spread_layout_changed,
        source_spread_pages: source_spread_pages
            .into_iter()
            .take(MAX_SAMPLE_DIFFS)
            .collect(),
        target_spread_pages: target_spread_pages
            .into_iter()
            .take(MAX_SAMPLE_DIFFS)
            .collect(),
    }
}

/// Compute monotonically aligned `(source_idx, target_idx)` pairs by exact page SHA-256.
/// Uses exact DP when `m * n <= MAX_LCS_CELLS`, and falls back to unique-anchor alignment for huge books.
fn dp_lcs_pairs(a: &[[u8; 32]], b: &[[u8; 32]], a_off: usize, b_off: usize) -> Vec<(usize, usize)> {
    let (m, n) = (a.len(), b.len());
    if m == 0 || n == 0 {
        return Vec::new();
    }
    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];
    for i in (0..m).rev() {
        let row = i * cols;
        let next_row = (i + 1) * cols;
        for j in (0..n).rev() {
            dp[row + j] = if a[i] == b[j] {
                dp[next_row + j + 1] + 1
            } else {
                dp[next_row + j].max(dp[row + j + 1])
            };
        }
    }
    let mut pairs = Vec::with_capacity(dp[0] as usize);
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if a[i] == b[j] {
            pairs.push((a_off + i, b_off + j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

fn fill_gap_monotonic(
    a: &[[u8; 32]],
    b: &[[u8; 32]],
    a_start: usize,
    a_end: usize,
    b_start: usize,
    b_end: usize,
    out: &mut Vec<(usize, usize)>,
) {
    let ga = a_end.saturating_sub(a_start);
    let gb = b_end.saturating_sub(b_start);
    if ga == 0 || gb == 0 {
        return;
    }
    if ga.saturating_mul(gb) <= 65_536 {
        out.extend(dp_lcs_pairs(
            &a[a_start..a_end],
            &b[b_start..b_end],
            a_start,
            b_start,
        ));
        return;
    }
    let mut b_positions: HashMap<[u8; 32], VecDeque<usize>> = HashMap::new();
    for (offset, &d) in b[b_start..b_end].iter().enumerate() {
        b_positions
            .entry(d)
            .or_default()
            .push_back(b_start + offset);
    }
    let mut min_b = b_start;
    for (offset, &d) in a[a_start..a_end].iter().enumerate() {
        if let Some(q) = b_positions.get_mut(&d) {
            while let Some(&front) = q.front() {
                if front < min_b {
                    q.pop_front();
                } else {
                    break;
                }
            }
            if let Some(j) = q.pop_front() {
                out.push((a_start + offset, j));
                min_b = j + 1;
            }
        }
    }
}

fn compute_lcs_pairs(a: &[[u8; 32]], b: &[[u8; 32]]) -> Vec<(usize, usize)> {
    let (m, n) = (a.len(), b.len());
    if m == 0 || n == 0 {
        return Vec::new();
    }
    if m.saturating_mul(n) <= MAX_LCS_CELLS {
        return dp_lcs_pairs(a, b, 0, 0);
    }

    // Fallback for giant multi-thousand-page archives: LIS on unique hashes, then align duplicate
    // or non-unique pages monotonically inside every gap between consecutive unique anchors.
    let mut b_pos: HashMap<[u8; 32], Option<usize>> = HashMap::with_capacity(n);
    for (j, &d) in b.iter().enumerate() {
        b_pos
            .entry(d)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(j));
    }
    let mut a_counts: HashMap<[u8; 32], usize> = HashMap::with_capacity(m);
    for &d in a {
        *a_counts.entry(d).or_insert(0) += 1;
    }
    let mut anchors: Vec<(usize, usize)> = Vec::new();
    for (i, &d) in a.iter().enumerate() {
        if a_counts.get(&d) == Some(&1)
            && let Some(Some(j)) = b_pos.get(&d)
        {
            anchors.push((i, *j));
        }
    }
    let core = lis_anchors(&anchors);
    let mut out = Vec::with_capacity(core.len());
    let (mut prev_a, mut prev_b) = (0usize, 0usize);
    for (ai, bi) in core {
        fill_gap_monotonic(a, b, prev_a, ai, prev_b, bi, &mut out);
        out.push((ai, bi));
        prev_a = ai + 1;
        prev_b = bi + 1;
    }
    fill_gap_monotonic(a, b, prev_a, m, prev_b, n, &mut out);
    out
}

fn lis_anchors(anchors: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if anchors.is_empty() {
        return Vec::new();
    }
    let mut tails: Vec<usize> = Vec::new();
    let mut tail_idx: Vec<usize> = Vec::new();
    let mut prev = vec![usize::MAX; anchors.len()];
    for (k, &(_, j)) in anchors.iter().enumerate() {
        let pos = tails.partition_point(|&val| val < j);
        if pos == tails.len() {
            tails.push(j);
            tail_idx.push(k);
        } else {
            tails[pos] = j;
            tail_idx[pos] = k;
        }
        if pos > 0 {
            prev[k] = tail_idx[pos - 1];
        }
    }
    let mut out = Vec::with_capacity(tails.len());
    let mut cur = *tail_idx.last().unwrap();
    while cur != usize::MAX {
        out.push(anchors[cur]);
        cur = prev[cur];
    }
    out.reverse();
    out
}

fn build_progress_plan(
    src_prog: Option<&Progress>,
    dst_prog: Option<&Progress>,
    pages: &PageAnalysis,
    alignment: Option<&AlignmentMap>,
    snapshot_changed: bool,
) -> ProgressMigrationPlan {
    let source = src_prog.map(snap_progress);
    let target = dst_prog.map(snap_progress);

    let map_source_page = |page: u32| -> (Option<u32>, Vec<String>) {
        if snapshot_changed {
            return (None, vec!["snapshot_changed".into()]);
        }
        if !pages.verified_on_disk {
            return (None, vec!["pages_not_verified_on_disk".into()]);
        }
        if pages.target_page_count == 0 {
            return (None, vec!["target_has_zero_pages".into()]);
        }
        if pages.exact_order_match {
            return (Some(page), Vec::new());
        }
        let idx = page as usize;
        if let Some(map) = alignment {
            if let Some(target_idx) = map.lcs_target.get(idx).copied().flatten() {
                if map.duplicate_digest_source.contains(&idx) {
                    return (None, vec!["ambiguous_duplicate_page_digest".into()]);
                }
                if pages.reordered_page_count > 0 {
                    return (
                        None,
                        vec!["page_order_changed_requires_manual_check".into()],
                    );
                }
                return (u32::try_from(target_idx).ok(), Vec::new());
            }
            let mut reasons = Vec::new();
            if map.reordered_source.contains(&idx) {
                reasons.push("source_progress_page_reordered".into());
            } else {
                reasons.push("source_progress_page_not_found_in_target".into());
            }
            if pages.spread_changes.spread_layout_changed {
                reasons.push("spread_layout_changed".into());
            }
            if pages.translation_suspected {
                reasons.push("translated_or_reencoded_pages".into());
            }
            return (None, reasons);
        }
        (None, vec!["unmappable".into()])
    };

    match (src_prog, dst_prog) {
        (None, None) => ProgressMigrationPlan {
            status: "no_progress",
            requires_manual_decision: false,
            source,
            target,
            proposed_target_page: None,
            proposed_finished: None,
            page_offset: None,
            source_mapped_page_hint: None,
            reasons: Vec::new(),
        },
        (None, Some(t)) => ProgressMigrationPlan {
            status: "keep_target",
            requires_manual_decision: snapshot_changed,
            source,
            target,
            proposed_target_page: (!snapshot_changed).then_some(t.page),
            proposed_finished: (!snapshot_changed).then_some(t.finished),
            page_offset: None,
            source_mapped_page_hint: None,
            reasons: if snapshot_changed {
                vec!["snapshot_changed".into()]
            } else {
                Vec::new()
            },
        },
        (Some(s), Some(_)) => {
            // Both sides have reading progress: NEVER default to max(page) or overwrite either side.
            let (mapped_hint, mut reasons) = map_source_page(s.page);
            reasons.insert(0, "both_versions_have_reading_progress".into());
            if pages.same_page_count && !pages.exact_order_match {
                reasons.push("same_page_count_but_page_content_or_order_differs".into());
            }
            ProgressMigrationPlan {
                status: "conflict_both_have_progress",
                requires_manual_decision: true,
                source,
                target,
                proposed_target_page: None,
                proposed_finished: None,
                page_offset: None,
                source_mapped_page_hint: mapped_hint,
                reasons,
            }
        }
        (Some(s), None) => {
            if snapshot_changed {
                return ProgressMigrationPlan {
                    status: "snapshot_changed",
                    requires_manual_decision: true,
                    source,
                    target,
                    proposed_target_page: None,
                    proposed_finished: None,
                    page_offset: None,
                    source_mapped_page_hint: None,
                    reasons: vec!["snapshot_changed".into()],
                };
            }
            let (mapped, mut reasons) = map_source_page(s.page);
            match mapped {
                Some(target_page) => {
                    let offset = target_page as isize - s.page as isize;
                    let status = if pages.exact_order_match {
                        "mappable_exact"
                    } else {
                        "mappable_anchored"
                    };
                    if offset != 0 {
                        reasons.push(format!("page_shifted_by_{offset:+}"));
                    }
                    let reaches_target_end = (target_page as usize + 1) >= pages.target_page_count;
                    if s.finished && !reaches_target_end {
                        reasons.push("source_finished_before_target_added_trailing_pages".into());
                    }
                    ProgressMigrationPlan {
                        status,
                        requires_manual_decision: true,
                        source,
                        target,
                        proposed_target_page: Some(target_page),
                        proposed_finished: Some(s.finished || reaches_target_end),
                        page_offset: Some(offset),
                        source_mapped_page_hint: None,
                        reasons,
                    }
                }
                None => ProgressMigrationPlan {
                    status: "unmappable",
                    requires_manual_decision: true,
                    source,
                    target,
                    proposed_target_page: None,
                    proposed_finished: None,
                    page_offset: None,
                    source_mapped_page_hint: None,
                    reasons,
                },
            }
        }
    }
}

fn build_conflicts(
    src: &ArchivePreviewRecord,
    dst: &ArchivePreviewRecord,
    pages: &PageAnalysis,
) -> MetadataConflicts {
    let title_differs = src.archive.metadata.title != dst.archive.metadata.title;
    let src_sum = src.archive.metadata.summary.trim();
    let dst_sum = dst.archive.metadata.summary.trim();
    let summary_conflict = !src_sum.is_empty() && !dst_sum.is_empty() && src_sum != dst_sum;

    let mut combined_sources = extract_archive_sources(
        src.archive.metadata.source_url.as_deref(),
        &src.archive.tags,
    );
    combined_sources.extend(extract_archive_sources(
        dst.archive.metadata.source_url.as_deref(),
        &dst.archive.tags,
    ));
    let source_conflict_reasons = detect_source_conflicts(&combined_sources);
    let source_conflict = !source_conflict_reasons.is_empty();

    let src_tags: BTreeMap<String, String> = src
        .archive
        .tags
        .iter()
        .map(|t| (t.full_name(), format_tag(t)))
        .collect();
    let dst_tags: BTreeMap<String, String> = dst
        .archive
        .tags
        .iter()
        .map(|t| (t.full_name(), format_tag(t)))
        .collect();
    let tags_only_in_source = src_tags
        .iter()
        .filter(|(k, _)| !dst_tags.contains_key(*k))
        .map(|(_, v)| v.clone())
        .collect();
    let tags_only_in_target = dst_tags
        .iter()
        .filter(|(k, _)| !src_tags.contains_key(*k))
        .map(|(_, v)| v.clone())
        .collect();
    let shared_tag_count = src_tags
        .keys()
        .filter(|k| dst_tags.contains_key(*k))
        .count();
    let language_conflict = !pages.source_languages.is_empty()
        && !pages.target_languages.is_empty()
        && pages.source_languages != pages.target_languages;

    let src_cats: BTreeMap<i64, String> = src.categories.iter().cloned().collect();
    let dst_cats: BTreeMap<i64, String> = dst.categories.iter().cloned().collect();
    let categories_only_in_source = src_cats
        .iter()
        .filter(|(id, _)| !dst_cats.contains_key(id))
        .map(|(id, n)| (*id, n.clone()))
        .collect();
    let categories_only_in_target = dst_cats
        .iter()
        .filter(|(id, _)| !src_cats.contains_key(id))
        .map(|(id, n)| (*id, n.clone()))
        .collect();
    let shared_categories = src_cats
        .iter()
        .filter(|(id, _)| dst_cats.contains_key(id))
        .map(|(id, n)| (*id, n.clone()))
        .collect();

    let src_tanks: BTreeMap<i64, &ArchiveTankoubonRef> =
        src.tankoubons.iter().map(|t| (t.id, t)).collect();
    let dst_tanks: BTreeMap<i64, &ArchiveTankoubonRef> =
        dst.tankoubons.iter().map(|t| (t.id, t)).collect();
    let tankoubons_only_in_source = src
        .tankoubons
        .iter()
        .filter(|t| !dst_tanks.contains_key(&t.id))
        .cloned()
        .collect();
    let tankoubons_only_in_target = dst
        .tankoubons
        .iter()
        .filter(|t| !src_tanks.contains_key(&t.id))
        .cloned()
        .collect();
    let tankoubon_position_conflicts = src_tanks
        .iter()
        .filter_map(|(id, st)| {
            let dt = dst_tanks.get(id)?;
            (st.position != dt.position).then(|| TankoubonConflict {
                id: *id,
                name: st.name.clone(),
                source_position: st.position,
                target_position: dt.position,
            })
        })
        .collect();

    let source_series = src.series.as_ref().map(|(id, name, volume)| SeriesRef {
        id: *id,
        name: name.clone(),
        volume: *volume,
    });
    let target_series = dst.series.as_ref().map(|(id, name, volume)| SeriesRef {
        id: *id,
        name: name.clone(),
        volume: *volume,
    });
    let series_conflict = match (&src.series, &dst.series) {
        (Some((a, _, va)), Some((b, _, vb))) => a != b || va != vb,
        _ => false,
    };

    let mut copy_conflict_reasons = Vec::new();
    if !src.archive.copies.is_empty() {
        copy_conflict_reasons.push("source_has_extra_copies");
    }
    if !dst.archive.copies.is_empty() {
        copy_conflict_reasons.push("target_has_extra_copies");
    }
    if src.archive.missing {
        copy_conflict_reasons.push("source_missing");
    }
    if dst.archive.missing {
        copy_conflict_reasons.push("target_missing");
    }

    MetadataConflicts {
        title_differs,
        summary_conflict,
        source_conflict,
        source_conflict_reasons,
        tags_only_in_source,
        tags_only_in_target,
        shared_tag_count,
        language_conflict,
        categories_only_in_source,
        categories_only_in_target,
        shared_categories,
        tankoubons_only_in_source,
        tankoubons_only_in_target,
        tankoubon_position_conflicts,
        series_conflict,
        source_series,
        target_series,
        copy_conflict: !copy_conflict_reasons.is_empty(),
        copy_conflict_reasons,
        bookmarks: BookmarkStatus {
            supported: false,
            source: Vec::new(),
            target: Vec::new(),
            conflicts: Vec::new(),
        },
    }
}

pub(crate) fn extract_languages(archive: &Archive) -> Vec<String> {
    let mut langs = BTreeSet::new();
    for tag in &archive.tags {
        if matches!(
            tag.namespace.to_ascii_lowercase().as_str(),
            "language" | "语言"
        ) {
            let v = tag.value.trim().to_ascii_lowercase();
            if !matches!(
                v.as_str(),
                "" | "translated" | "rewrite" | "已翻译" | "改写"
            ) {
                langs.insert(canonical_lang(&v));
            }
        }
    }
    if langs.is_empty() {
        let lower = archive.metadata.title.to_lowercase();
        for (needle, lang) in [
            ("chinese", "chinese"),
            ("中文", "chinese"),
            ("中国", "chinese"),
            ("中國", "chinese"),
            ("汉化", "chinese"),
            ("漢化", "chinese"),
            ("english", "english"),
            ("japanese", "japanese"),
            ("日本語", "japanese"),
            ("korean", "korean"),
        ] {
            if lower.contains(needle) {
                langs.insert(lang.to_owned());
            }
        }
    }
    langs.into_iter().collect()
}

fn canonical_lang(raw: &str) -> String {
    if raw.contains("chinese")
        || raw.contains("中文")
        || raw.contains("中国")
        || raw.contains("中國")
        || raw.contains("汉")
        || raw.contains("漢")
    {
        "chinese".into()
    } else if raw.contains("english") || raw.contains("英") {
        "english".into()
    } else if raw.contains("japanese") || raw.contains("日") {
        "japanese".into()
    } else if raw.contains("korean") || raw.contains("韩") || raw.contains("韓") {
        "korean".into()
    } else {
        raw.to_owned()
    }
}

fn format_tag(t: &Tag) -> String {
    if t.namespace.is_empty() {
        t.value.clone()
    } else {
        format!("{}:{}", t.namespace, t.value)
    }
}

fn snap_progress(p: &Progress) -> ProgressSnapshot {
    ProgressSnapshot {
        page: p.page,
        client_time: p.client_time,
        finished: p.finished,
    }
}

fn summarize_archive(rec: &ArchivePreviewRecord) -> ArchiveSummary {
    ArchiveSummary {
        id: rec.archive.id,
        title: rec.archive.metadata.title.clone(),
        path: rec.archive.metadata.path.clone(),
        copies: rec.archive.copies.iter().map(|(p, ..)| p.clone()).collect(),
        missing: rec.archive.missing,
        rescan_required: rec.rescan_required,
        page_count: rec.archive.page_count,
        file_size: rec.archive.metadata.file_size,
        image_revision: rec.archive.image_revision,
        content_hash: rec.archive.metadata.content_hash.clone(),
        source_url: rec
            .archive
            .metadata
            .source_url
            .as_deref()
            .and_then(sanitize_source_url),
        progress: rec.archive.progress.as_ref().map(snap_progress),
    }
}
