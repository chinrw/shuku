//! Indexed near-version candidate grouping, DB-level classification, and revision-bound review
//! persistence.

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::{
    Archive, Error, Reader, Result, SQL_IN_CHUNK, Tag, Writer, exec, query_chunks, query_one,
    query_opt, query_vec,
    reader::{ReadTx, read_archive},
    source::now_ms,
};

/// DB-level classification for a near-version candidate group (computed without disk I/O).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NearVersionClassification {
    IdenticalFile,
    RepackedSamePages,
    DifferentTranslation,
    SuspectedRevision,
    UncertainSameSource,
}

impl NearVersionClassification {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "identical_file" => Some(Self::IdenticalFile),
            "repacked_same_pages" => Some(Self::RepackedSamePages),
            "different_translation" => Some(Self::DifferentTranslation),
            "suspected_revision" => Some(Self::SuspectedRevision),
            "uncertain_same_source" => Some(Self::UncertainSameSource),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IdenticalFile => "identical_file",
            Self::RepackedSamePages => "repacked_same_pages",
            Self::DifferentTranslation => "different_translation",
            Self::SuspectedRevision => "suspected_revision",
            Self::UncertainSameSource => "uncertain_same_source",
        }
    }
}

/// Persisted review decision for a near-version group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NearVersionReviewDecision {
    KeepBoth,
    DistinctEdition,
    Ignored,
}

impl NearVersionReviewDecision {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "keep_both" => Some(Self::KeepBoth),
            "distinct_edition" => Some(Self::DistinctEdition),
            "ignored" => Some(Self::Ignored),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KeepBoth => "keep_both",
            Self::DistinctEdition => "distinct_edition",
            Self::Ignored => "ignored",
        }
    }
}

/// Exact member identity and image revision bound to a near-version review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NearVersionMemberRev {
    pub id: i64,
    pub image_revision: i64,
}

/// Stored row in `near_version_reviews`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NearVersionReview {
    pub signal: String,
    pub group_key: String,
    pub decision: NearVersionReviewDecision,
    pub members: Vec<NearVersionMemberRev>,
    pub members_json: String,
    pub note: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Review state projected onto a live near-version group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NearVersionReviewStatus {
    pub decision: NearVersionReviewDecision,
    pub note: String,
    pub updated_at: i64,
    pub stale: bool,
}

#[derive(Debug, Clone)]
pub struct NearVersionBucket {
    pub signal: String,
    pub key: String,
    pub members: Vec<(Archive, Option<Vec<u8>>)>,
    pub review: Option<NearVersionReviewStatus>,
    pub edition_group_id: Option<i64>,
}

/// Paginated near-version bucket query result from a single WAL snapshot.
#[derive(Debug, Clone)]
pub struct NearVersionPage {
    pub data_version: i64,
    pub total: u64,
    pub reviewed_hidden: u64,
    pub buckets: Vec<NearVersionBucket>,
}

/// Atomic result of `Writer::save_near_version_review`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveNearVersionReviewOutcome {
    Saved(NearVersionReview),
    BucketNotFound,
    Conflict {
        live_members: Vec<NearVersionMemberRev>,
    },
}

/// Validate a near-version grouping signal name (`content_hash`, `page_fingerprint`, or `source:<kind>`).
pub fn is_valid_near_version_signal(signal: &str) -> bool {
    if matches!(signal, "content_hash" | "page_fingerprint") {
        return true;
    }
    signal.strip_prefix("source:").is_some_and(|kind| {
        !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// Canonical sorted JSON array for `near_version_reviews.members_json`.
pub fn canonical_near_version_members_json(members: &[NearVersionMemberRev]) -> String {
    let mut sorted = members.to_vec();
    sorted.sort_unstable();
    serde_json::to_string(&sorted).expect("Vec<NearVersionMemberRev> always serializes")
}

/// Extract canonical language names from `language:` / `语言:` tags, falling back to title keywords.
pub fn extract_languages(tags: &[Tag], title: &str) -> Vec<String> {
    let mut langs = BTreeSet::new();
    for tag in tags {
        if is_language_namespace(&tag.namespace) {
            let v = tag.value.trim().to_ascii_lowercase();
            if let Some(lang) = classify_language_tag_value(&v) {
                langs.insert(lang);
            }
        }
    }
    if langs.is_empty() {
        insert_title_languages(title, &mut langs);
    }
    langs.into_iter().collect()
}

/// Whether the archive carries a `language:translated` / `语言:已翻译` marker tag.
pub fn has_translated_tag(tags: &[Tag]) -> bool {
    tags.iter().any(|t| {
        is_language_namespace(&t.namespace)
            && is_translated_marker(&t.value.trim().to_ascii_lowercase())
    })
}

fn is_language_namespace(namespace: &str) -> bool {
    matches!(namespace.to_ascii_lowercase().as_str(), "language" | "语言")
}

fn is_translated_marker(trimmed_lower_value: &str) -> bool {
    matches!(trimmed_lower_value, "translated" | "已翻译")
}

fn classify_language_tag_value(trimmed_lower_value: &str) -> Option<String> {
    if matches!(
        trimmed_lower_value,
        "" | "translated" | "rewrite" | "已翻译" | "改写"
    ) {
        return None;
    }
    Some(canonical_lang(trimmed_lower_value))
}

fn insert_title_languages(title: &str, langs: &mut BTreeSet<String>) {
    let lower = title.to_lowercase();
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

fn classify_hydrated_members(members: &[(Archive, Option<Vec<u8>>)]) -> NearVersionClassification {
    let mut first_ch: Option<&str> = None;
    let mut all_same_file = !members.is_empty();
    let mut first_pf: Option<&[u8]> = None;
    let mut all_same_pages = !members.is_empty();
    let mut distinct_langs: BTreeSet<String> = BTreeSet::new();
    let mut translated_flags: BTreeSet<bool> = BTreeSet::new();
    let mut min_pages = u32::MAX;
    let mut max_pages = 0u32;

    for (archive, pf) in members {
        match archive.metadata.content_hash.as_deref() {
            Some(ch) => match first_ch {
                None => first_ch = Some(ch),
                Some(prev) if prev != ch => all_same_file = false,
                Some(_) => {}
            },
            None => all_same_file = false,
        }
        match pf.as_deref() {
            Some(bytes) => match first_pf {
                None => first_pf = Some(bytes),
                Some(prev) if prev != bytes => all_same_pages = false,
                Some(_) => {}
            },
            None => all_same_pages = false,
        }
        for l in extract_languages(&archive.tags, &archive.metadata.title) {
            distinct_langs.insert(l);
        }
        translated_flags.insert(has_translated_tag(&archive.tags));
        min_pages = min_pages.min(archive.page_count);
        max_pages = max_pages.max(archive.page_count);
    }

    if all_same_file {
        NearVersionClassification::IdenticalFile
    } else if all_same_pages {
        NearVersionClassification::RepackedSamePages
    } else if distinct_langs.len() > 1 || translated_flags.len() > 1 {
        NearVersionClassification::DifferentTranslation
    } else if max_pages > 0 && max_pages.saturating_sub(min_pages) <= (max_pages / 5).max(4) {
        NearVersionClassification::SuspectedRevision
    } else {
        NearVersionClassification::UncertainSameSource
    }
}

struct LiteArchive {
    image_revision: i64,
    content_hash: Option<String>,
    page_fingerprint: Option<Vec<u8>>,
    page_count: u32,
    title: String,
    langs: BTreeSet<String>,
    has_translated_tag: bool,
}

fn classify_lite_bucket(
    ids: &[i64],
    meta: &HashMap<i64, LiteArchive>,
    need_lang_and_pages: bool,
) -> Option<NearVersionClassification> {
    let mut count = 0usize;
    let mut first_ch: Option<&str> = None;
    let mut all_same_file = true;
    let mut first_pf: Option<&[u8]> = None;
    let mut all_same_pages = true;

    for id in ids {
        let Some(a) = meta.get(id) else { continue };
        count += 1;
        match a.content_hash.as_deref() {
            Some(ch) => match first_ch {
                None => first_ch = Some(ch),
                Some(prev) if prev != ch => all_same_file = false,
                Some(_) => {}
            },
            None => all_same_file = false,
        }
        match a.page_fingerprint.as_deref() {
            Some(bytes) => match first_pf {
                None => first_pf = Some(bytes),
                Some(prev) if prev != bytes => all_same_pages = false,
                Some(_) => {}
            },
            None => all_same_pages = false,
        }
    }
    if count <= 1 {
        return None;
    }
    if all_same_file {
        return Some(NearVersionClassification::IdenticalFile);
    }
    if all_same_pages {
        return Some(NearVersionClassification::RepackedSamePages);
    }
    if !need_lang_and_pages {
        // Callers filtering strictly for IdenticalFile or RepackedSamePages do not load tags/titles.
        return Some(NearVersionClassification::UncertainSameSource);
    }

    let mut distinct_langs: BTreeSet<&str> = BTreeSet::new();
    let mut translated_flags: BTreeSet<bool> = BTreeSet::new();
    let mut min_pages = u32::MAX;
    let mut max_pages = 0u32;
    for id in ids {
        let Some(a) = meta.get(id) else { continue };
        for l in &a.langs {
            distinct_langs.insert(l.as_str());
        }
        translated_flags.insert(a.has_translated_tag);
        min_pages = min_pages.min(a.page_count);
        max_pages = max_pages.max(a.page_count);
    }

    if distinct_langs.len() > 1 || translated_flags.len() > 1 {
        Some(NearVersionClassification::DifferentTranslation)
    } else if max_pages > 0 && max_pages.saturating_sub(min_pages) <= (max_pages / 5).max(4) {
        Some(NearVersionClassification::SuspectedRevision)
    } else {
        Some(NearVersionClassification::UncertainSameSource)
    }
}

fn parse_review_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<NearVersionReview> {
    let signal: String = r.get(0)?;
    let group_key: String = r.get(1)?;
    let decision_raw: String = r.get(2)?;
    let members_json: String = r.get(3)?;
    let note: String = r.get(4)?;
    let created_at: i64 = r.get(5)?;
    let updated_at: i64 = r.get(6)?;
    let decision = NearVersionReviewDecision::parse(&decision_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            format!("invalid near_version_reviews.decision: {decision_raw}").into(),
        )
    })?;
    // Fail closed as stale if stored JSON was externally corrupted instead of crashing reads.
    let mut members: Vec<NearVersionMemberRev> =
        serde_json::from_str(&members_json).unwrap_or_default();
    members.sort_unstable();
    Ok(NearVersionReview {
        signal,
        group_key,
        decision,
        members,
        members_json,
        note,
        created_at,
        updated_at,
    })
}

fn load_review(
    conn: &Connection,
    signal: &str,
    group_key: &str,
) -> Result<Option<NearVersionReview>> {
    query_opt(
        conn,
        "SELECT signal, group_key, decision, members_json, note, created_at, updated_at
         FROM near_version_reviews WHERE signal = ?1 AND group_key = ?2",
        params![signal, group_key],
        parse_review_row,
    )
}

fn load_all_reviews(conn: &Connection) -> Result<HashMap<(String, String), NearVersionReview>> {
    let rows = query_vec(
        conn,
        "SELECT signal, group_key, decision, members_json, note, created_at, updated_at
         FROM near_version_reviews",
        [],
        parse_review_row,
    )?;
    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        map.insert((row.signal.clone(), row.group_key.clone()), row);
    }
    Ok(map)
}

fn review_status(
    review: &NearVersionReview,
    live_members: &[NearVersionMemberRev],
) -> NearVersionReviewStatus {
    NearVersionReviewStatus {
        decision: review.decision,
        note: review.note.clone(),
        updated_at: review.updated_at,
        stale: review.members.as_slice() != live_members,
    }
}

fn live_revs_from_members(members: &[(Archive, Option<Vec<u8>>)]) -> Vec<NearVersionMemberRev> {
    let mut revs: Vec<NearVersionMemberRev> = members
        .iter()
        .map(|(a, _)| NearVersionMemberRev {
            id: a.id,
            image_revision: a.image_revision,
        })
        .collect();
    revs.sort_unstable();
    revs
}

/// Return `Some(group_id)` if all `>= 2` live members belong to the exact same edition group.
fn shared_edition_group_id(
    ids: impl IntoIterator<Item = i64>,
    edition_members: &HashMap<i64, i64>,
) -> Option<i64> {
    let mut iter = ids.into_iter();
    let first = *edition_members.get(&iter.next()?)?;
    let mut count = 1usize;
    for id in iter {
        if edition_members.get(&id) != Some(&first) {
            return None;
        }
        count += 1;
    }
    (count >= 2).then_some(first)
}

/// Collect `(signal, key)` buckets that contain at least one edition-grouped archive so
/// `near_version_page` never runs member lookups on ungrouped buckets.
fn load_edition_candidate_keys(
    tx: &Connection,
    include_ch: bool,
    include_pf: bool,
    include_src: bool,
) -> Result<HashSet<(String, String)>> {
    let mut keys = HashSet::new();
    if include_ch {
        let rows = query_vec(
            tx,
            "SELECT DISTINCT a.content_hash
             FROM edition_group_member m
             CROSS JOIN archive a ON a.id = m.archive_id
             WHERE a.content_hash IS NOT NULL",
            [],
            |r| r.get::<_, String>(0),
        )?;
        for hash in rows {
            keys.insert(("content_hash".to_owned(), hash));
        }
    }
    if include_pf {
        let rows = query_vec(
            tx,
            "SELECT DISTINCT a.page_fingerprint
             FROM edition_group_member m
             CROSS JOIN archive a ON a.id = m.archive_id
             WHERE a.missing = 0 AND a.page_fingerprint IS NOT NULL",
            [],
            |r| r.get::<_, Vec<u8>>(0),
        )?;
        for fp in rows {
            keys.insert(("page_fingerprint".to_owned(), bytes_hex(&fp)));
        }
    }
    if include_src {
        let rows = query_vec(
            tx,
            "SELECT DISTINCT s.kind, s.key
             FROM edition_group_member m
             CROSS JOIN archive_source_index s ON s.archive_id = m.archive_id",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )?;
        for (kind, key) in rows {
            keys.insert((format!("source:{kind}"), key));
        }
    }
    Ok(keys)
}

/// Resolve the live sorted `(id, image_revision)` member list for one `(signal, group_key)` bucket
/// using indexed lookups only. Returns fewer than 2 entries when the bucket does not exist.
pub(crate) fn resolve_bucket_member_revs(
    conn: &Connection,
    signal: &str,
    group_key: &str,
    max_members: usize,
) -> Result<Vec<NearVersionMemberRev>> {
    if group_key.is_empty() || max_members == 0 {
        return Ok(Vec::new());
    }
    let rows = match signal {
        "content_hash" => query_vec(
            conn,
            "SELECT id, image_revision FROM archive
             WHERE content_hash = ?1
             ORDER BY id LIMIT ?2",
            params![group_key, max_members as i64],
            |r| {
                Ok(NearVersionMemberRev {
                    id: r.get(0)?,
                    image_revision: r.get(1)?,
                })
            },
        )?,
        "page_fingerprint" => {
            if !is_lower_hex(group_key) {
                return Ok(Vec::new());
            }
            let Some(bytes) = hex_bytes(group_key) else {
                return Ok(Vec::new());
            };
            if bytes.is_empty() {
                return Ok(Vec::new());
            }
            let distinct_ch: i64 = query_one(
                conn,
                "SELECT count(DISTINCT coalesce(content_hash, '')) FROM archive
                 WHERE missing = 0 AND page_fingerprint = ?1",
                [&bytes],
                |r| r.get(0),
            )?;
            if distinct_ch <= 1 {
                return Ok(Vec::new());
            }
            query_vec(
                conn,
                "SELECT id, image_revision FROM archive
                 WHERE missing = 0 AND page_fingerprint = ?1
                 ORDER BY id LIMIT ?2",
                params![bytes, max_members as i64],
                |r| {
                    Ok(NearVersionMemberRev {
                        id: r.get(0)?,
                        image_revision: r.get(1)?,
                    })
                },
            )?
        }
        other => {
            let Some(kind) = other.strip_prefix("source:").filter(|k| !k.is_empty()) else {
                return Ok(Vec::new());
            };
            query_vec(
                conn,
                "SELECT a.id, a.image_revision
                 FROM (
                     SELECT DISTINCT archive_id
                     FROM archive_source_index
                     WHERE kind = ?1 AND key = ?2
                     ORDER BY archive_id
                     LIMIT ?3
                 ) s
                 JOIN archive a ON a.id = s.archive_id
                 ORDER BY a.id",
                params![kind, group_key, max_members as i64],
                |r| {
                    Ok(NearVersionMemberRev {
                        id: r.get(0)?,
                        image_revision: r.get(1)?,
                    })
                },
            )?
        }
    };
    Ok(rows)
}

fn hydrate_members(conn: &Connection, ids: &[i64]) -> Result<Vec<(Archive, Option<Vec<u8>>)>> {
    let mut members = Vec::with_capacity(ids.len());
    for &id in ids {
        if let Some(archive) = read_archive(conn, id)? {
            let page_fp: Option<Vec<u8>> = query_opt(
                conn,
                "SELECT page_fingerprint FROM archive WHERE id = ?1",
                [id],
                |r| r.get(0),
            )?
            .flatten();
            members.push((archive, page_fp));
        }
    }
    Ok(members)
}

fn stream_multi_archive_source_buckets(
    conn: &Connection,
    max_members: usize,
) -> Result<Vec<(String, String, Vec<i64>)>> {
    // Primary key of `archive_source_index` is `(kind, key, archive_id, origin)` (WITHOUT ROWID),
    // so this streams in PK order with zero temp sorting and deduplicates `origin` in-line.
    let mut stmt = conn.prepare_cached(
        "SELECT kind, key, archive_id FROM archive_source_index ORDER BY kind, key, archive_id",
    )?;
    let mut rows = stmt.query([])?;
    let mut buckets: Vec<(String, String, Vec<i64>)> = Vec::new();
    let mut cur_kind = String::new();
    let mut cur_key = String::new();
    let mut cur_ids: Vec<i64> = Vec::new();
    let mut has_cur = false;

    while let Some(row) = rows.next()? {
        let kind: &str = row.get_ref(0)?.as_str().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?;
        let key: &str = row.get_ref(1)?.as_str().map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
        })?;
        let archive_id: i64 = row.get(2)?;
        if has_cur && kind == cur_kind && key == cur_key {
            if cur_ids.last() != Some(&archive_id) && cur_ids.len() < max_members {
                cur_ids.push(archive_id);
            }
        } else {
            if has_cur && cur_ids.len() > 1 {
                buckets.push((
                    std::mem::take(&mut cur_kind),
                    std::mem::take(&mut cur_key),
                    std::mem::take(&mut cur_ids),
                ));
            }
            cur_kind.clear();
            cur_kind.push_str(kind);
            cur_key.clear();
            cur_key.push_str(key);
            cur_ids.clear();
            if max_members > 0 {
                cur_ids.push(archive_id);
            }
            has_cur = true;
        }
    }
    if has_cur && cur_ids.len() > 1 {
        buckets.push((cur_kind, cur_key, cur_ids));
    }
    Ok(buckets)
}

fn load_lite_archives(
    conn: &Connection,
    buckets: &[(String, String, Vec<i64>)],
    need_lang_and_pages: bool,
) -> Result<HashMap<i64, LiteArchive>> {
    const ARCHIVE_TAG_SCAN_THRESHOLD: usize = 8_192;

    let mut unique_ids: Vec<i64> = Vec::new();
    for (_, _, ids) in buckets {
        unique_ids.extend_from_slice(ids);
    }
    unique_ids.sort_unstable();
    unique_ids.dedup();

    let mut map = HashMap::with_capacity(unique_ids.len());
    if unique_ids.is_empty() {
        return Ok(map);
    }

    if need_lang_and_pages {
        query_chunks(
            conn,
            &unique_ids,
            SQL_IN_CHUNK,
            |placeholders| {
                format!(
                    "SELECT id, image_revision, content_hash, page_fingerprint, page_count, title
                     FROM archive WHERE id IN ({placeholders})"
                )
            },
            |r| {
                let id: i64 = r.get(0)?;
                map.insert(
                    id,
                    LiteArchive {
                        image_revision: r.get(1)?,
                        content_hash: r.get(2)?,
                        page_fingerprint: r.get(3)?,
                        page_count: r.get(4)?,
                        title: r.get(5)?,
                        langs: BTreeSet::new(),
                        has_translated_tag: false,
                    },
                );
                Ok(())
            },
        )?;

        // Indexed range scan on `tag.full` (UNIQUE) loads only `language:` and `语言:` tags.
        let lang_tags = query_vec(
            conn,
            "SELECT id, namespace, value FROM tag
             WHERE (full >= 'language:' AND full < 'language;')
                OR (full >= '语言:' AND full < '语言;')",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )?;
        let mut lang_by_tag_id: HashMap<i64, (bool, Option<String>)> = HashMap::new();
        for (tag_id, namespace, value) in lang_tags {
            if !is_language_namespace(&namespace) {
                continue;
            }
            let lower = value.trim().to_ascii_lowercase();
            let translated = is_translated_marker(&lower);
            let lang = classify_language_tag_value(&lower);
            if translated || lang.is_some() {
                lang_by_tag_id.insert(tag_id, (translated, lang));
            }
        }

        if !lang_by_tag_id.is_empty() {
            if unique_ids.len() <= ARCHIVE_TAG_SCAN_THRESHOLD {
                // Targeted covering-index lookup (`archive_tag_by_archive`) for small/moderate
                // bucket sets avoids scanning library-wide `language:japanese` postings.
                query_chunks(
                    conn,
                    &unique_ids,
                    SQL_IN_CHUNK,
                    |placeholders| {
                        format!(
                            "SELECT archive_id, tag_id FROM archive_tag
                             WHERE archive_id IN ({placeholders})"
                        )
                    },
                    |r| {
                        let archive_id: i64 = r.get(0)?;
                        let tag_id: i64 = r.get(1)?;
                        if let Some((translated, lang)) = lang_by_tag_id.get(&tag_id)
                            && let Some(entry) = map.get_mut(&archive_id)
                        {
                            if *translated {
                                entry.has_translated_tag = true;
                            }
                            if let Some(l) = lang {
                                entry.langs.insert(l.clone());
                            }
                        }
                        Ok(())
                    },
                )?;
            } else {
                let mut at_stmt =
                    conn.prepare_cached("SELECT archive_id FROM archive_tag WHERE tag_id = ?1")?;
                for (&tag_id, (translated, lang)) in &lang_by_tag_id {
                    let mut rows = at_stmt.query([tag_id])?;
                    while let Some(row) = rows.next()? {
                        let archive_id: i64 = row.get(0)?;
                        if let Some(entry) = map.get_mut(&archive_id) {
                            if *translated {
                                entry.has_translated_tag = true;
                            }
                            if let Some(l) = lang {
                                entry.langs.insert(l.clone());
                            }
                        }
                    }
                }
            }
        }

        for entry in map.values_mut() {
            if entry.langs.is_empty() {
                insert_title_languages(&entry.title, &mut entry.langs);
            }
        }
    } else {
        query_chunks(
            conn,
            &unique_ids,
            SQL_IN_CHUNK,
            |placeholders| {
                format!(
                    "SELECT id, image_revision, content_hash, page_fingerprint
                     FROM archive WHERE id IN ({placeholders})"
                )
            },
            |r| {
                let id: i64 = r.get(0)?;
                map.insert(
                    id,
                    LiteArchive {
                        image_revision: r.get(1)?,
                        content_hash: r.get(2)?,
                        page_fingerprint: r.get(3)?,
                        page_count: 0,
                        title: String::new(),
                        langs: BTreeSet::new(),
                        has_translated_tag: false,
                    },
                );
                Ok(())
            },
        )?;
    }
    Ok(map)
}

impl Reader {
    /// Fetch one stored near-version review by `(signal, group_key)`.
    pub fn near_version_review(
        &self,
        signal: &str,
        group_key: &str,
    ) -> Result<Option<NearVersionReview>> {
        load_review(&self.connection, signal, group_key)
    }

    /// Fetch all stored near-version reviews ordered by `(signal, group_key)`.
    pub fn near_version_reviews(&self) -> Result<Vec<NearVersionReview>> {
        query_vec(
            &self.connection,
            "SELECT signal, group_key, decision, members_json, note, created_at, updated_at
             FROM near_version_reviews ORDER BY signal, group_key",
            [],
            parse_review_row,
        )
    }

    /// Resolve the live sorted `(id, image_revision)` members for a single bucket via indexed lookup.
    pub fn near_version_bucket_members(
        &self,
        signal: &str,
        group_key: &str,
        max_members: usize,
    ) -> Result<Vec<NearVersionMemberRev>> {
        ReadTx::run(&self.connection, |tx| {
            resolve_bucket_member_revs(tx, signal, group_key, max_members)
        })
    }

    /// Backward-compatible wrapper returning all candidate buckets without review hiding or
    /// classification filtering.
    pub fn near_version_buckets(
        &self,
        archive_id: Option<i64>,
        offset: usize,
        limit: usize,
        max_members: usize,
    ) -> Result<(i64, u64, Vec<NearVersionBucket>)> {
        let page = self.near_version_page(archive_id, None, true, offset, limit, max_members)?;
        Ok((page.data_version, page.total, page.buckets))
    }

    /// Bounded, indexed candidate buckets for near-version detection with optional DB-level
    /// `classification` filtering and revision-bound review hiding (`include_reviewed`), all
    /// executed inside one WAL snapshot (INV-S4).
    pub fn near_version_page(
        &self,
        archive_id: Option<i64>,
        classification: Option<NearVersionClassification>,
        include_reviewed: bool,
        offset: usize,
        limit: usize,
        max_members: usize,
    ) -> Result<NearVersionPage> {
        ReadTx::run(&self.connection, |tx| {
            if let Some(target_id) = archive_id {
                return near_version_page_for_archive(
                    tx,
                    target_id,
                    classification,
                    include_reviewed,
                    offset,
                    limit,
                    max_members,
                );
            }

            let reviews = load_all_reviews(tx)?;
            let edition_members = crate::editions::load_edition_group_member_map(tx)?;
            let mut visible_keys: Vec<(String, String, Vec<i64>)> = Vec::new();
            let mut reviewed_hidden: u64 = 0;

            let include_ch = matches!(
                classification,
                None | Some(NearVersionClassification::IdenticalFile)
            );
            let include_pf = matches!(
                classification,
                None | Some(NearVersionClassification::RepackedSamePages)
            );
            let edition_candidates = if !include_reviewed && !edition_members.is_empty() {
                load_edition_candidate_keys(tx, include_ch, include_pf, classification.is_none())?
            } else {
                HashSet::new()
            };

            // 1. `content_hash` buckets (always `IdenticalFile`).
            if include_ch {
                let ch_keys = query_vec(
                    tx,
                    "SELECT content_hash FROM archive WHERE content_hash IS NOT NULL
                     GROUP BY content_hash HAVING count(*) > 1 ORDER BY content_hash",
                    [],
                    |r| r.get::<_, String>(0),
                )?;
                for hash in ch_keys {
                    let signal = "content_hash".to_owned();
                    if !include_reviewed {
                        let lookup = (signal.clone(), hash.clone());
                        let rev = reviews.get(&lookup);
                        let check_editions = edition_candidates.contains(&lookup);
                        if rev.is_some() || check_editions {
                            let live = resolve_bucket_member_revs(tx, &signal, &hash, max_members)?;
                            if live.len() <= 1 {
                                continue;
                            }
                            let review_active = rev.is_some_and(|r| r.members == live);
                            let edition_resolved = check_editions
                                && shared_edition_group_id(
                                    live.iter().map(|m| m.id),
                                    &edition_members,
                                )
                                .is_some();
                            if review_active || edition_resolved {
                                reviewed_hidden += 1;
                                continue;
                            }
                        }
                    }
                    visible_keys.push((signal, hash, Vec::new()));
                }
            }

            // 2. `page_fingerprint` buckets with >1 distinct `content_hash` (always `RepackedSamePages`).
            // Materialize duplicate fingerprints via covering index `archive_by_pages` first, then
            // filter distinct `content_hash` in one SQL query without N+1 round-trips.
            if include_pf {
                let pf_candidates = query_vec(
                    tx,
                    "WITH dup_pf AS MATERIALIZED (
                         SELECT page_fingerprint FROM archive
                         WHERE missing = 0 AND page_fingerprint IS NOT NULL
                         GROUP BY page_fingerprint HAVING count(*) > 1
                     )
                     SELECT a.page_fingerprint
                     FROM dup_pf
                     CROSS JOIN archive a ON a.page_fingerprint = dup_pf.page_fingerprint AND a.missing = 0
                     GROUP BY a.page_fingerprint
                     HAVING count(DISTINCT coalesce(a.content_hash, '')) > 1
                     ORDER BY a.page_fingerprint",
                    [],
                    |r| r.get::<_, Vec<u8>>(0),
                )?;
                for fp in pf_candidates {
                    let signal = "page_fingerprint".to_owned();
                    let key = bytes_hex(&fp);
                    if !include_reviewed {
                        let lookup = (signal.clone(), key.clone());
                        let rev = reviews.get(&lookup);
                        let check_editions = edition_candidates.contains(&lookup);
                        if rev.is_some() || check_editions {
                            let live = query_vec(
                                tx,
                                "SELECT id, image_revision FROM archive
                                 WHERE missing = 0 AND page_fingerprint = ?1
                                 ORDER BY id LIMIT ?2",
                                params![&fp, max_members as i64],
                                |r| {
                                    Ok(NearVersionMemberRev {
                                        id: r.get(0)?,
                                        image_revision: r.get(1)?,
                                    })
                                },
                            )?;
                            if live.len() <= 1 {
                                continue;
                            }
                            let review_active = rev.is_some_and(|r| r.members == live);
                            let edition_resolved = check_editions
                                && shared_edition_group_id(
                                    live.iter().map(|m| m.id),
                                    &edition_members,
                                )
                                .is_some();
                            if review_active || edition_resolved {
                                reviewed_hidden += 1;
                                continue;
                            }
                        }
                    }
                    visible_keys.push((signal, key, Vec::new()));
                }
            }

            // 3. `source:*` buckets.
            match classification {
                None => {
                    let src_keys = query_vec(
                        tx,
                        "SELECT kind, key FROM archive_source_index
                         GROUP BY kind, key HAVING count(DISTINCT archive_id) > 1
                         ORDER BY kind, key",
                        [],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                    )?;
                    for (kind, key) in src_keys {
                        let signal = format!("source:{kind}");
                        if !include_reviewed {
                            let lookup = (signal.clone(), key.clone());
                            let rev = reviews.get(&lookup);
                            let check_editions = edition_candidates.contains(&lookup);
                            if rev.is_some() || check_editions {
                                let live =
                                    resolve_bucket_member_revs(tx, &signal, &key, max_members)?;
                                if live.len() <= 1 {
                                    continue;
                                }
                                let review_active = rev.is_some_and(|r| r.members == live);
                                let edition_resolved = check_editions
                                    && shared_edition_group_id(
                                        live.iter().map(|m| m.id),
                                        &edition_members,
                                    )
                                    .is_some();
                                if review_active || edition_resolved {
                                    reviewed_hidden += 1;
                                    continue;
                                }
                            }
                        }
                        visible_keys.push((signal, key, Vec::new()));
                    }
                }
                Some(target_cls) => {
                    let src_buckets = stream_multi_archive_source_buckets(tx, max_members)?;
                    if !src_buckets.is_empty() {
                        let need_lang_and_pages = !matches!(
                            target_cls,
                            NearVersionClassification::IdenticalFile
                                | NearVersionClassification::RepackedSamePages
                        );
                        let lite = load_lite_archives(tx, &src_buckets, need_lang_and_pages)?;
                        for (kind, key, ids) in src_buckets {
                            if classify_lite_bucket(&ids, &lite, need_lang_and_pages)
                                != Some(target_cls)
                            {
                                continue;
                            }
                            let signal = format!("source:{kind}");
                            if !include_reviewed {
                                let rev = reviews.get(&(signal.clone(), key.clone()));
                                let edition_resolved = !edition_members.is_empty()
                                    && shared_edition_group_id(
                                        ids.iter().copied().filter(|id| lite.contains_key(id)),
                                        &edition_members,
                                    )
                                    .is_some();
                                if rev.is_some() || edition_resolved {
                                    let live: Vec<NearVersionMemberRev> = ids
                                        .iter()
                                        .filter_map(|id| {
                                            lite.get(id).map(|a| NearVersionMemberRev {
                                                id: *id,
                                                image_revision: a.image_revision,
                                            })
                                        })
                                        .collect();
                                    if live.len() <= 1 {
                                        continue;
                                    }
                                    let review_active = rev.is_some_and(|r| r.members == live);
                                    if review_active || edition_resolved {
                                        reviewed_hidden += 1;
                                        continue;
                                    }
                                }
                            }
                            visible_keys.push((signal, key, ids));
                        }
                    }
                }
            }

            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;
            let total = visible_keys.len() as u64;
            let page_slice: Vec<_> = visible_keys.into_iter().skip(offset).take(limit).collect();
            let mut buckets = Vec::with_capacity(page_slice.len());
            for (signal, key, mut ids) in page_slice {
                if ids.is_empty() {
                    ids = match signal.as_str() {
                        "content_hash" => query_vec(
                            tx,
                            "SELECT id FROM archive WHERE content_hash = ?1 ORDER BY id LIMIT ?2",
                            params![key, max_members as i64],
                            |r| r.get::<_, i64>(0),
                        )?,
                        "page_fingerprint" => {
                            let bytes = hex_bytes(&key).unwrap_or_default();
                            query_vec(
                                tx,
                                "SELECT id FROM archive WHERE missing = 0 AND page_fingerprint = ?1 ORDER BY id LIMIT ?2",
                                params![bytes, max_members as i64],
                                |r| r.get::<_, i64>(0),
                            )?
                        }
                        other => {
                            let kind = other.strip_prefix("source:").unwrap_or(other);
                            query_vec(
                                tx,
                                "SELECT DISTINCT archive_id FROM archive_source_index
                                 WHERE kind = ?1 AND key = ?2 ORDER BY archive_id LIMIT ?3",
                                params![kind, key, max_members as i64],
                                |r| r.get::<_, i64>(0),
                            )?
                        }
                    };
                }
                let members = hydrate_members(tx, &ids)?;
                if members.len() > 1 {
                    let live = live_revs_from_members(&members);
                    let review = reviews
                        .get(&(signal.clone(), key.clone()))
                        .map(|rev| review_status(rev, &live));
                    let edition_group_id = if edition_members.is_empty() {
                        None
                    } else {
                        shared_edition_group_id(members.iter().map(|(a, _)| a.id), &edition_members)
                    };
                    buckets.push(NearVersionBucket {
                        signal,
                        key,
                        members,
                        review,
                        edition_group_id,
                    });
                }
            }
            Ok(NearVersionPage {
                data_version,
                total,
                reviewed_hidden,
                buckets,
            })
        })
    }
}

fn near_version_page_for_archive(
    tx: &Connection,
    target_id: i64,
    classification: Option<NearVersionClassification>,
    include_reviewed: bool,
    offset: usize,
    limit: usize,
    max_members: usize,
) -> Result<NearVersionPage> {
    let Some((ch, pf, missing)) = query_opt(
        tx,
        "SELECT content_hash, page_fingerprint, missing FROM archive WHERE id = ?1",
        [target_id],
        |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<Vec<u8>>>(1)?,
                r.get::<_, bool>(2)?,
            ))
        },
    )?
    else {
        return Err(Error::ArchiveNotFound(target_id));
    };

    let mut raw_keys: Vec<(String, String, Vec<i64>)> = Vec::new();
    if let Some(hash) = ch {
        let ids = query_vec(
            tx,
            "SELECT id FROM archive WHERE content_hash = ?1
             ORDER BY id LIMIT ?2",
            params![hash, max_members as i64],
            |r| r.get::<_, i64>(0),
        )?;
        if ids.len() > 1 {
            raw_keys.push(("content_hash".into(), hash, ids));
        }
    }
    if !missing && let Some(fp) = pf {
        let distinct_ch: i64 = query_one(
            tx,
            "SELECT count(DISTINCT coalesce(content_hash, '')) FROM archive
             WHERE missing = 0 AND page_fingerprint = ?1",
            [&fp],
            |r| r.get(0),
        )?;
        if distinct_ch > 1 {
            let ids = query_vec(
                tx,
                "SELECT id FROM archive
                 WHERE missing = 0 AND page_fingerprint = ?1
                 ORDER BY id LIMIT ?2",
                params![fp, max_members as i64],
                |r| r.get::<_, i64>(0),
            )?;
            if ids.len() > 1 {
                let key = bytes_hex(&fp);
                raw_keys.push(("page_fingerprint".into(), key, ids));
            }
        }
    }
    let src_keys = query_vec(
        tx,
        "SELECT DISTINCT kind, key FROM archive_source_index WHERE archive_id = ?1 ORDER BY kind, key",
        [target_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    for (kind, key) in src_keys {
        let ids = query_vec(
            tx,
            "SELECT DISTINCT archive_id FROM archive_source_index
             WHERE kind = ?1 AND key = ?2
             ORDER BY archive_id LIMIT ?3",
            params![kind, key, max_members as i64],
            |r| r.get::<_, i64>(0),
        )?;
        if ids.len() > 1 {
            raw_keys.push((format!("source:{kind}"), key, ids));
        }
    }

    let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;
    let edition_members = crate::editions::load_edition_group_member_map(tx)?;
    let mut matched: Vec<NearVersionBucket> = Vec::with_capacity(raw_keys.len());
    let mut reviewed_hidden: u64 = 0;

    for (signal, key, ids) in raw_keys {
        let members = hydrate_members(tx, &ids)?;
        if members.len() <= 1 {
            continue;
        }
        if let Some(target_cls) = classification
            && classify_hydrated_members(&members) != target_cls
        {
            continue;
        }
        let live = live_revs_from_members(&members);
        let review = load_review(tx, &signal, &key)?.map(|rev| review_status(&rev, &live));
        let edition_group_id = if edition_members.is_empty() {
            None
        } else {
            shared_edition_group_id(members.iter().map(|(a, _)| a.id), &edition_members)
        };
        if !include_reviewed
            && (review.as_ref().is_some_and(|r| !r.stale) || edition_group_id.is_some())
        {
            reviewed_hidden += 1;
            continue;
        }
        matched.push(NearVersionBucket {
            signal,
            key,
            members,
            review,
            edition_group_id,
        });
    }

    let total = matched.len() as u64;
    let buckets = matched.into_iter().skip(offset).take(limit).collect();
    Ok(NearVersionPage {
        data_version,
        total,
        reviewed_hidden,
        buckets,
    })
}

impl Writer<'_> {
    /// Atomically verify the live bucket's exact `(id, image_revision)` member set and upsert a
    /// revision-bound review decision inside the active write transaction.
    pub fn save_near_version_review(
        &mut self,
        signal: &str,
        group_key: &str,
        decision: NearVersionReviewDecision,
        expected_members: &[NearVersionMemberRev],
        note: &str,
        max_members: usize,
    ) -> Result<SaveNearVersionReviewOutcome> {
        let live_members =
            resolve_bucket_member_revs(self.connection, signal, group_key, max_members)?;
        if live_members.len() < 2 {
            return Ok(SaveNearVersionReviewOutcome::BucketNotFound);
        }
        let mut expected = expected_members.to_vec();
        expected.sort_unstable();
        if expected != live_members {
            return Ok(SaveNearVersionReviewOutcome::Conflict { live_members });
        }

        let members_json = canonical_near_version_members_json(&live_members);
        let now = now_ms();
        exec(
            self.connection,
            "INSERT INTO near_version_reviews
                 (signal, group_key, decision, members_json, note, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(signal, group_key) DO UPDATE SET
                 decision = excluded.decision,
                 members_json = excluded.members_json,
                 note = excluded.note,
                 updated_at = excluded.updated_at",
            params![
                signal,
                group_key,
                decision.as_str(),
                &members_json,
                note,
                now
            ],
        )?;
        let created_at: i64 = query_one(
            self.connection,
            "SELECT created_at FROM near_version_reviews WHERE signal = ?1 AND group_key = ?2",
            params![signal, group_key],
            |r| r.get(0),
        )?;
        Ok(SaveNearVersionReviewOutcome::Saved(NearVersionReview {
            signal: signal.to_owned(),
            group_key: group_key.to_owned(),
            decision,
            members: live_members,
            members_json,
            note: note.to_owned(),
            created_at,
            updated_at: now,
        }))
    }

    /// Delete a stored near-version review by `(signal, group_key)`. Returns `true` if a row existed.
    pub fn delete_near_version_review(&mut self, signal: &str, group_key: &str) -> Result<bool> {
        let removed = exec(
            self.connection,
            "DELETE FROM near_version_reviews WHERE signal = ?1 AND group_key = ?2",
            params![signal, group_key],
        )?;
        Ok(removed > 0)
    }
}

fn bytes_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn is_lower_hex(s: &str) -> bool {
    !s.is_empty()
        && s.len().is_multiple_of(2)
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        out.push(u8::from_str_radix(&hex[i..i + 2], 16).ok()?);
    }
    Some(out)
}
