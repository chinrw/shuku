//! Bounded near-version report and revision-bound review endpoints for local library books.
//!
//! Uses only existing indexed groupings (`content_hash`, `page_fingerprint`, and
//! `archive_source_index`) to avoid $O(N^2)$ library-wide comparisons. Never treats title,
//! file size, or cover similarity alone as duplicates, never touches external sites, and never
//! triggers merges or deletions.

use axum::{Json, body::Bytes, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shuku_store::{
    Archive, NearVersionBucket, NearVersionClassification, NearVersionMemberRev,
    NearVersionReviewDecision, NearVersionReviewStatus, SaveNearVersionReviewOutcome,
    has_translated_tag, is_valid_near_version_signal, sanitize_source_url, validate_sanitized_text,
};
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::{
    App, Error, Result, ValidJson, ValidQuery, images::verify_source_readonly,
    version_preview::extract_languages,
};

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
const MAX_BUCKET_MEMBERS: usize = 24;
const MAX_VERIFIED_GROUPS: usize = 20;
const REVIEW_NOTE_LIMIT: usize = 500;

#[derive(Default, Deserialize)]
pub(crate) struct NearVersionParams {
    archive_id: Option<i64>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    #[serde(default)]
    verify_pages: bool,
    #[serde(default)]
    include_reviewed: bool,
    classification: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct NearVersionsResponse {
    read_only: bool,
    auto_action: &'static str,
    data_version: i64,
    total: u64,
    reviewed_hidden: u64,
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
    review: Option<NearVersionReviewStatus>,
    edition_group_id: Option<i64>,
}

#[derive(Serialize)]
struct NearVersionMember {
    id: i64,
    image_revision: i64,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveReviewRequest {
    signal: String,
    key: String,
    decision: String,
    expected_members: Vec<NearVersionMemberRev>,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Default, Deserialize)]
pub(crate) struct DeleteReviewQuery {
    signal: Option<String>,
    key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteReviewBody {
    signal: String,
    key: String,
}

pub(crate) async fn report(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<NearVersionParams>,
) -> Result<Json<NearVersionsResponse>> {
    let limit = p.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(Error::bad_request(format!(
            "limit must be between 1 and {MAX_LIMIT}"
        )));
    }
    let classification = match p.classification.as_deref() {
        None | Some("") => None,
        Some(raw) => Some(NearVersionClassification::parse(raw).ok_or_else(|| {
            Error::bad_request(
                "classification must be one of identical_file, repacked_same_pages, different_translation, suspected_revision, or uncertain_same_source",
            )
        })?),
    };
    app.blocking(move |app| {
        let reader = app.reader()?;
        let page = reader.near_version_page(
            p.archive_id,
            classification,
            p.include_reviewed,
            p.offset,
            limit,
            MAX_BUCKET_MEMBERS,
        )?;
        drop(reader);
        let data_version = app.db_version()?;
        let next_offset =
            if (p.offset + page.buckets.len()) < page.total as usize && !page.buckets.is_empty() {
                Some(p.offset + page.buckets.len())
            } else {
                None
            };
        let more = next_offset.is_some();

        let mut verified_budget = if p.verify_pages {
            MAX_VERIFIED_GROUPS
        } else {
            0
        };
        let mut groups = Vec::with_capacity(page.buckets.len());
        for bucket in page.buckets {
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
            total: page.total,
            reviewed_hidden: page.reviewed_hidden,
            offset: p.offset,
            limit,
            next_offset,
            more,
            groups,
        }))
    })
    .await
}

pub(crate) async fn save_review(
    State(app): State<App>,
    ValidJson(body): ValidJson<SaveReviewRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    if !is_valid_near_version_signal(&body.signal) {
        return Err(Error::bad_request(
            "signal must be content_hash, page_fingerprint, or source:<kind>",
        ));
    }
    if body.key.is_empty() || body.key.chars().any(char::is_control) {
        return Err(Error::bad_request(
            "key must be non-empty and free of control characters",
        ));
    }
    let decision = NearVersionReviewDecision::parse(&body.decision).ok_or_else(|| {
        Error::bad_request("decision must be one of keep_both, distinct_edition, or ignored")
    })?;
    let note = validate_sanitized_text(body.note.as_deref().unwrap_or(""), REVIEW_NOTE_LIMIT)
        .map_err(Error::bad_request)?;
    let mut seen_ids = HashSet::with_capacity(body.expected_members.len());
    for member in &body.expected_members {
        if !seen_ids.insert(member.id) {
            return Err(Error::bad_request(
                "expected_members must not contain duplicate archive IDs",
            ));
        }
    }

    let signal = body.signal;
    let key = body.key;
    let expected_members = body.expected_members;
    app.blocking(move |app| {
        let outcome = app.write(|w| {
            Ok(w.save_near_version_review(
                &signal,
                &key,
                decision,
                &expected_members,
                &note,
                MAX_BUCKET_MEMBERS,
            )?)
        })?;
        let data_version = app.db_version()?;
        match outcome {
            SaveNearVersionReviewOutcome::BucketNotFound => Err(Error::not_found()),
            SaveNearVersionReviewOutcome::Conflict { live_members } => Ok((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "near-version bucket members or image revisions changed; refresh before retrying",
                    "signal": signal,
                    "key": key,
                    "live_members": live_members,
                    "data_version": data_version,
                })),
            )),
            SaveNearVersionReviewOutcome::Saved(review) => Ok((
                StatusCode::OK,
                Json(json!({
                    "signal": review.signal,
                    "key": review.group_key,
                    "decision": review.decision,
                    "note": review.note,
                    "updated_at": review.updated_at,
                    "members": review.members,
                    "data_version": data_version,
                })),
            )),
        }
    })
    .await
}

pub(crate) async fn delete_review(
    State(app): State<App>,
    ValidQuery(query): ValidQuery<DeleteReviewQuery>,
    body: Bytes,
) -> Result<Json<Value>> {
    let (signal, key) = if !body.is_empty() {
        let parsed: DeleteReviewBody = serde_json::from_slice(&body)
            .map_err(|e| Error::bad_request(format!("invalid JSON body: {e}")))?;
        if let Some(ref q_signal) = query.signal
            && q_signal != &parsed.signal
        {
            return Err(Error::bad_request(
                "query signal conflicts with request body signal",
            ));
        }
        if let Some(ref q_key) = query.key
            && q_key != &parsed.key
        {
            return Err(Error::bad_request(
                "query key conflicts with request body key",
            ));
        }
        (parsed.signal, parsed.key)
    } else {
        match (query.signal, query.key) {
            (Some(signal), Some(key)) => (signal, key),
            _ => {
                return Err(Error::bad_request(
                    "signal and key are required in JSON body or query parameters",
                ));
            }
        }
    };
    if signal.is_empty()
        || signal.chars().any(char::is_control)
        || key.is_empty()
        || key.chars().any(char::is_control)
    {
        return Err(Error::bad_request(
            "signal and key must be non-empty and free of control characters",
        ));
    }

    app.blocking(move |app| {
        let deleted = app.write(|w| Ok(w.delete_near_version_review(&signal, &key)?))?;
        let data_version = app.db_version()?;
        Ok(Json(json!({
            "signal": signal,
            "key": key,
            "deleted": deleted,
            "data_version": data_version,
        })))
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
        translated_flags.insert(has_translated_tag(&archive.tags));
        min_pages = min_pages.min(archive.page_count);
        max_pages = max_pages.max(archive.page_count);

        members.push(NearVersionMember {
            id: archive.id,
            image_revision: archive.image_revision,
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
        review: bucket.review,
        edition_group_id: bucket.edition_group_id,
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
