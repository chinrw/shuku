//! Bounded read-only near-version report for local library books.
//!
//! Uses only existing indexed groupings (`content_hash`, `page_fingerprint`, and
//! `archive_source_index`) to avoid $O(N^2)$ library-wide comparisons. Never treats title,
//! file size, or cover similarity alone as duplicates, never touches external sites, and never
//! triggers merges or deletions.

use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use shuku_store::{Archive, NearVersionBucket, sanitize_source_url};
use std::collections::{BTreeSet, HashMap};

use crate::{
    App, Error, Result, ValidQuery, images::verify_source_readonly,
    version_preview::extract_languages,
};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
const MAX_BUCKET_MEMBERS: usize = 24;
const MAX_VERIFIED_GROUPS: usize = 20;

#[derive(Default, Deserialize)]
pub(crate) struct NearVersionParams {
    archive_id: Option<i64>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    #[serde(default)]
    verify_pages: bool,
}

#[derive(Serialize)]
pub(crate) struct NearVersionsResponse {
    read_only: bool,
    auto_action: &'static str,
    data_version: i64,
    total: u64,
    offset: usize,
    limit: usize,
    next_offset: Option<usize>,
    more: bool,
    groups: Vec<NearVersionGroup>,
}

#[derive(Serialize)]
struct NearVersionGroup {
    classification: &'static str,
    signal: String,
    key: String,
    members: Vec<NearVersionMember>,
    page_evidence: PageEvidenceSummary,
    uncertainty_reasons: Vec<String>,
}

#[derive(Serialize)]
struct NearVersionMember {
    id: i64,
    title: String,
    path: String,
    copies: Vec<String>,
    missing: bool,
    page_count: u32,
    file_size: u64,
    content_hash: Option<String>,
    has_page_fingerprint: bool,
    languages: Vec<String>,
    source_url: Option<String>,
}

#[derive(Serialize)]
struct PageEvidenceSummary {
    verified_on_disk: bool,
    pairs: Vec<PairPageEvidence>,
}

#[derive(Serialize)]
struct PairPageEvidence {
    reference_id: i64,
    candidate_id: i64,
    reference_pages: usize,
    candidate_pages: usize,
    exact_order_match: bool,
    same_page_multiset: bool,
    shared_page_count: usize,
    shared_ratio: f64,
}

pub(crate) async fn report(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<NearVersionParams>,
) -> Result<Json<NearVersionsResponse>> {
    let limit = p.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Error::bad_request(format!(
            "limit 必须在 1 到 {MAX_LIMIT} 之间"
        )));
    }
    app.blocking(move |app| {
        let reader = app.reader()?;
        let (_, total, buckets) =
            reader.near_version_buckets(p.archive_id, p.offset, limit, MAX_BUCKET_MEMBERS)?;
        drop(reader);
        let data_version = app.db_version()?;
        let next_offset = if (p.offset + buckets.len()) < total as usize && !buckets.is_empty() {
            Some(p.offset + buckets.len())
        } else {
            None
        };
        let more = next_offset.is_some();

        let mut verified_budget = if p.verify_pages {
            MAX_VERIFIED_GROUPS
        } else {
            0
        };
        let mut groups = Vec::with_capacity(buckets.len());
        for bucket in buckets {
            let verify_this = verified_budget > 0;
            if verify_this {
                verified_budget -= 1;
            }
            groups.push(classify_bucket(&app, bucket, verify_this));
        }

        Ok(Json(NearVersionsResponse {
            read_only: true,
            auto_action: "none",
            data_version,
            total,
            offset: p.offset,
            limit,
            next_offset,
            more,
            groups,
        }))
    })
    .await
}

fn classify_bucket(app: &App, bucket: NearVersionBucket, verify_pages: bool) -> NearVersionGroup {
    let mut members = Vec::with_capacity(bucket.members.len());
    let mut content_hashes: BTreeSet<&str> = BTreeSet::new();
    let mut all_have_ch = true;
    let mut page_fps: BTreeSet<&[u8]> = BTreeSet::new();
    let mut all_have_pf = true;
    let mut distinct_langs: BTreeSet<String> = BTreeSet::new();
    let mut translated_flags: BTreeSet<bool> = BTreeSet::new();
    let mut min_pages = u32::MAX;
    let mut max_pages = 0u32;

    for (archive, pf) in &bucket.members {
        match archive.metadata.content_hash.as_deref() {
            Some(ch) => {
                content_hashes.insert(ch);
            }
            None => all_have_ch = false,
        }
        match pf.as_deref() {
            Some(bytes) => {
                page_fps.insert(bytes);
            }
            None => all_have_pf = false,
        }
        let langs = extract_languages(archive);
        for l in &langs {
            distinct_langs.insert(l.clone());
        }
        let has_translated_tag = archive.tags.iter().any(|t| {
            matches!(
                t.namespace.to_ascii_lowercase().as_str(),
                "language" | "语言"
            ) && matches!(
                t.value.trim().to_ascii_lowercase().as_str(),
                "translated" | "已翻译"
            )
        });
        translated_flags.insert(has_translated_tag);
        min_pages = min_pages.min(archive.page_count);
        max_pages = max_pages.max(archive.page_count);

        members.push(NearVersionMember {
            id: archive.id,
            title: archive.metadata.title.clone(),
            path: archive.metadata.path.clone(),
            copies: archive.copies.iter().map(|(p, ..)| p.clone()).collect(),
            missing: archive.missing,
            page_count: archive.page_count,
            file_size: archive.metadata.file_size,
            content_hash: archive.metadata.content_hash.clone(),
            has_page_fingerprint: pf.is_some(),
            languages: langs,
            source_url: archive
                .metadata
                .source_url
                .as_deref()
                .and_then(sanitize_source_url),
        });
    }

    let mut uncertainty_reasons = Vec::new();
    let mut page_evidence = PageEvidenceSummary {
        verified_on_disk: false,
        pairs: Vec::new(),
    };

    if verify_pages {
        let mut digests_by_id: Vec<Option<Vec<[u8; 32]>>> =
            Vec::with_capacity(bucket.members.len());
        for (archive, _) in &bucket.members {
            digests_by_id.push(read_archive_digests_readonly(app, archive));
        }
        if let Some((ref_idx, ref_digests)) = digests_by_id
            .iter()
            .enumerate()
            .find_map(|(i, d)| d.as_ref().map(|v| (i, v)))
        {
            let mut all_ok = ref_idx == 0;
            for (idx, cand) in digests_by_id.iter().enumerate() {
                if idx == ref_idx {
                    continue;
                }
                if let Some(cand_digests) = cand {
                    page_evidence.pairs.push(compare_digest_pair(
                        bucket.members[ref_idx].0.id,
                        bucket.members[idx].0.id,
                        ref_digests,
                        cand_digests,
                    ));
                } else {
                    all_ok = false;
                }
            }
            page_evidence.verified_on_disk = all_ok && !page_evidence.pairs.is_empty();
            if !all_ok {
                uncertainty_reasons.push("some_member_pages_unreadable_on_disk".into());
            }
        } else {
            uncertainty_reasons.push("all_member_pages_unreadable_on_disk".into());
        }
    }

    let all_same_file = all_have_ch && content_hashes.len() == 1;
    let all_same_pages = all_have_pf && page_fps.len() == 1
        || (page_evidence.verified_on_disk
            && !page_evidence.pairs.is_empty()
            && page_evidence.pairs.iter().all(|p| p.same_page_multiset));
    let language_differs = distinct_langs.len() > 1 || translated_flags.len() > 1;
    let page_diff = max_pages.saturating_sub(min_pages);
    let pages_close = max_pages > 0 && page_diff <= (max_pages / 5).max(4);
    let any_shared_pages = page_evidence.pairs.iter().any(|p| p.shared_page_count > 0);

    let classification = if all_same_file {
        "identical_file"
    } else if all_same_pages {
        if !page_evidence.verified_on_disk {
            uncertainty_reasons.push("page_order_not_verified_on_disk".into());
        } else if page_evidence.pairs.iter().any(|p| !p.exact_order_match) {
            uncertainty_reasons.push("page_order_differs".into());
        }
        "repacked_same_pages"
    } else if language_differs {
        uncertainty_reasons.push("different_language_or_translation_markers".into());
        if !page_evidence.verified_on_disk {
            uncertainty_reasons.push("pages_not_verified_on_disk".into());
        } else if !any_shared_pages {
            uncertainty_reasons
                .push("zero_shared_page_hashes_typical_of_reencoded_translation".into());
        }
        "different_translation"
    } else if page_evidence.verified_on_disk {
        if any_shared_pages {
            if page_diff > 0 {
                uncertainty_reasons.push("page_count_differs_between_versions".into());
            }
            "suspected_revision"
        } else {
            uncertainty_reasons.push("zero_shared_page_hashes".into());
            uncertainty_reasons.push("source_key_only_without_page_overlap".into());
            "uncertain_same_source"
        }
    } else if pages_close {
        uncertainty_reasons.push("pages_not_verified_on_disk".into());
        uncertainty_reasons.push("grouped_by_known_source_only".into());
        "suspected_revision"
    } else {
        uncertainty_reasons.push("pages_not_verified_on_disk".into());
        uncertainty_reasons.push("page_counts_diverge_significantly".into());
        "uncertain_same_source"
    };

    NearVersionGroup {
        classification,
        signal: bucket.signal,
        key: bucket.key,
        members,
        page_evidence,
        uncertainty_reasons,
    }
}

fn read_archive_digests_readonly(app: &App, archive: &Archive) -> Option<Vec<[u8; 32]>> {
    if archive.missing {
        return None;
    }
    let (rel, mtime) = app.source_file(archive).ok()?;
    let path = app.0.config.content_dir.join(rel);
    let is_folder = path.is_dir();
    let before_stamp = verify_source_readonly(app, archive, is_folder, rel, &path, mtime).ok()?;
    let before_id = shuku_archive::identity(&path).ok()?;
    let ordered = shuku_archive::ordered_page_sha256(&path).ok()?;
    let after_stamp = verify_source_readonly(app, archive, is_folder, rel, &path, mtime).ok()?;
    let after_id = shuku_archive::identity(&path).ok()?;
    (before_stamp == after_stamp
        && before_id == after_id
        && ordered.len() == archive.page_count as usize)
        .then(|| ordered.into_iter().map(|(_, d)| d).collect())
}

fn compare_digest_pair(
    reference_id: i64,
    candidate_id: i64,
    a: &[[u8; 32]],
    b: &[[u8; 32]],
) -> PairPageEvidence {
    let exact_order_match = a.len() == b.len() && a == b;
    let mut ca: HashMap<[u8; 32], usize> = HashMap::with_capacity(a.len());
    for &d in a {
        *ca.entry(d).or_insert(0) += 1;
    }
    let mut cb: HashMap<[u8; 32], usize> = HashMap::with_capacity(b.len());
    for &d in b {
        *cb.entry(d).or_insert(0) += 1;
    }
    let same_page_multiset = ca == cb;
    let mut shared = 0usize;
    for (d, &na) in &ca {
        if let Some(&nb) = cb.get(d) {
            shared += na.min(nb);
        }
    }
    let denom = a.len().max(b.len());
    let shared_ratio = if denom == 0 {
        1.0
    } else {
        shared as f64 / denom as f64
    };
    PairPageEvidence {
        reference_id,
        candidate_id,
        reference_pages: a.len(),
        candidate_pages: b.len(),
        exact_order_match,
        same_page_multiset,
        shared_page_count: shared,
        shared_ratio,
    }
}
