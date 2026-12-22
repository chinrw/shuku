//! Synthetic 138,000-book maintenance & multi-source benchmark: measures indexed GID/URL/path
//! batch lookup, migration-019 & migration-020 `EXPLAIN QUERY PLAN`, 138k `library()` load,
//! `source_review_page`, `source_migration_preview`, >500-group duplicates pagination, and
//! bounded near-version grouping.

use shuku_store::{
    ArchiveMetadata, DuplicatesCursor, NearVersionClassification, NearVersionMemberRev,
    NearVersionReviewDecision, SourceReviewAction, SourceReviewFilter, SourceRole, SourceStatus,
    Store, Tag, open_connection,
};
use std::{collections::BTreeSet, time::Instant};

const TOTAL_BOOKS: usize = 138_000;
const DISTINCT_GIDS: usize = 110_559;
const DUP_GROUPS: usize = 650;
const MULTI_SOURCE_CONFLICTS: usize = 282;
const PLACEHOLDER_BOOKS: usize = 120;
const REVIEWED_BOOKS: usize = 50;

fn main() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("bench-138k.sqlite");
    let t_build = Instant::now();
    let mut store = Store::open(&path).expect("open");

    // Populate 138,000 books in batched transactions to mirror the ~138k library scale,
    // including 282 multi-source conflicts, 120 `nogalleryinehentai` placeholders, and 50 reviewed books.
    let mut created = 0usize;
    let mut review_targets: Vec<i64> = Vec::with_capacity(REVIEWED_BOOKS);
    while created < TOTAL_BOOKS {
        let batch_end = (created + 5_000).min(TOTAL_BOOKS);
        store
            .write(|w| {
                for i in created..batch_end {
                    let gid = (i % DISTINCT_GIDS) + 100_000;
                    let hash = if i < DUP_GROUPS * 2 {
                        Some(format!("dup_hash_{:05}", i / 2))
                    } else {
                        Some(format!("uniq_hash_{i:06}"))
                    };
                    let is_placeholder = (20_000..20_000 + PLACEHOLDER_BOOKS * 10).contains(&i)
                        && (i - 20_000) % 10 == 0;
                    let source_url = if is_placeholder {
                        Some("nogalleryinehentai".into())
                    } else if i % 5 != 0 || i < MULTI_SOURCE_CONFLICTS + REVIEWED_BOOKS {
                        Some(format!("https://exhentai.org/g/{gid}/abcdef0123/"))
                    } else {
                        None
                    };
                    let meta = ArchiveMetadata {
                        path: format!("sub{:03}/book_{i:06}.cbz", i % 200),
                        title: format!("Book {i}"),
                        summary: String::new(),
                        file_size: 10_000 + (i as u64 % 5000),
                        mtime: 1_700_000_000 + (i as i64 % 1000),
                        quick_hash: format!("q{i:06}"),
                        content_hash: hash,
                        date_added: 1_700_000_000,
                        source_url,
                        is_new: false,
                        lrr_id: None,
                    };
                    let id = w.save_archive(None, &meta, &[])?;
                    if is_placeholder {
                        w.add_tags(
                            id,
                            &[Tag {
                                namespace: "source".into(),
                                value: format!("example.org/gallery/{i}"),
                            }],
                        )?;
                    } else if i < MULTI_SOURCE_CONFLICTS + REVIEWED_BOOKS {
                        w.add_tags(
                            id,
                            &[Tag {
                                namespace: "source".into(),
                                value: format!(
                                    "https://exhentai.org/g/{}/1122334455/",
                                    gid + 500_000
                                ),
                            }],
                        )?;
                        if i < REVIEWED_BOOKS {
                            review_targets.push(id);
                        }
                    } else if i % 5 == 0 && i < DISTINCT_GIDS {
                        w.add_tags(
                            id,
                            &[Tag {
                                namespace: "gid".into(),
                                value: gid.to_string(),
                            }],
                        )?;
                    }
                    if (DUP_GROUPS * 2..DUP_GROUPS * 2 + 50).contains(&i) {
                        w.record_copy(id, &format!("copies/copy_{i:06}.cbz"), 1_700_000_000, None)?;
                    }
                }
                Ok::<_, shuku_store::Error>(())
            })
            .expect("seed batch");
        created = batch_end;
    }
    // Apply human review decisions on 50 multi-source books (confirmed current + confirmed historical/rejected).
    store
        .write(|w| {
            for (idx, &aid) in review_targets.iter().enumerate() {
                let srcs = w.archive_sources(aid)?;
                let primary = srcs.iter().find(|s| s.is_primary).unwrap().id;
                let secondary = srcs.iter().find(|s| !s.is_primary).unwrap().id;
                let (r1, _) = w.apply_source_review(
                    aid,
                    0,
                    1,
                    &SourceReviewAction::UpdateSource {
                        source_id: primary,
                        role: Some(SourceRole::CurrentVersion),
                        status: Some(SourceStatus::Confirmed),
                        set_primary: Some(true),
                        demote_existing_primary_role: None,
                        demote_existing_primary_status: None,
                        note: None,
                        evidence_summary: None,
                    },
                )?;
                let (role, status) = if idx % 5 == 0 {
                    (None, Some(SourceStatus::Rejected))
                } else {
                    (
                        Some(SourceRole::OtherTranslation),
                        Some(SourceStatus::Confirmed),
                    )
                };
                w.apply_source_review(
                    aid,
                    0,
                    r1.after.source_version,
                    &SourceReviewAction::UpdateSource {
                        source_id: secondary,
                        role,
                        status,
                        set_primary: Some(false),
                        demote_existing_primary_role: None,
                        demote_existing_primary_status: None,
                        note: None,
                        evidence_summary: None,
                    },
                )?;
            }
            Ok::<_, shuku_store::Error>(())
        })
        .expect("seed reviews");
    // Seed page_fingerprint on all 138k rows (including 10 repacked-same-page pairs) so the
    // covering-index plan of `near_version_buckets` is exercised at full scale.
    {
        let conn = open_connection(&path).expect("seed fp");
        conn.execute_batch(
            "BEGIN;
             UPDATE archive SET page_fingerprint = unhex(printf('%064x', CASE
                 WHEN id BETWEEN 1351 AND 1370 THEN (id - 1351) / 2 + 1
                 ELSE id + 1000000
             END));
             COMMIT;",
        )
        .expect("seed page_fingerprint");
    }
    let seed_s = t_build.elapsed().as_secs_f64();

    // 1. Verify EXPLAIN QUERY PLAN for migration-019 & migration-020 indexed lookup paths.
    let conn = open_connection(&path).expect("reopen");
    println!("=== Synthetic 138k Maintenance & Multi-Source Benchmark ===");
    println!(
        "books={TOTAL_BOOKS}, distinct_gids={DISTINCT_GIDS}, dup_groups={}, multi_conflicts={MULTI_SOURCE_CONFLICTS}, placeholders={PLACEHOLDER_BOOKS}, reviewed={REVIEWED_BOOKS}, seed_s={seed_s:.2}",
        DUP_GROUPS + 50
    );
    for (label, sql) in [
        (
            "gid_lookup",
            "SELECT key, archive_id, origin FROM archive_source_index WHERE kind='eh_gid' AND key IN ('100001','100002')",
        ),
        (
            "url_lookup",
            "SELECT key, archive_id, origin FROM archive_source_index WHERE kind='url' AND key IN ('https://e-hentai.org/g/100001/abcdef0123/')",
        ),
        (
            "path_primary",
            "SELECT path, id FROM archive WHERE path IN ('sub001/book_000001.cbz')",
        ),
        (
            "path_copy",
            "SELECT path, archive_id FROM archive_copy WHERE path IN ('copies/copy_001300.cbz')",
        ),
        (
            "dup_hashes",
            "SELECT content_hash FROM archive WHERE content_hash IS NOT NULL GROUP BY content_hash HAVING count(*) > 1",
        ),
        (
            "near_pf_cover",
            "SELECT page_fingerprint FROM archive WHERE missing = 0 AND page_fingerprint IS NOT NULL GROUP BY page_fingerprint HAVING count(*) > 1",
        ),
        (
            "m020_source_by_archive",
            "SELECT id, site, kind, canonical_key FROM archive_source WHERE archive_id IN (1, 2)",
        ),
        (
            "m020_source_needs_review",
            "SELECT DISTINCT archive_id FROM archive_source WHERE status = 'unverified' AND is_primary = 0 AND archive_id > 0 ORDER BY archive_id",
        ),
        (
            "m020_source_reviewed_status",
            "SELECT DISTINCT archive_id FROM archive_source WHERE status != 'unverified' AND status = 'confirmed' AND archive_id > 0 ORDER BY archive_id",
        ),
        (
            "m020_source_confirmed_rev",
            "SELECT DISTINCT s.archive_id FROM archive_source s JOIN archive a ON a.id = s.archive_id WHERE s.status = 'confirmed' AND s.linked_image_revision IS NOT NULL AND s.linked_image_revision != a.image_revision AND s.archive_id > 0 ORDER BY s.archive_id",
        ),
        (
            "m020_source_confirmed_conflicts",
            "SELECT DISTINCT s.archive_id FROM archive_source s WHERE s.status != 'unverified' AND s.status = 'confirmed' AND s.archive_id > 0 AND EXISTS (SELECT 1 FROM archive_source o WHERE o.archive_id = s.archive_id AND o.id != s.id AND o.status != 'rejected' AND (o.status = 'unverified' OR (s.role = 'current_version' AND o.role = 'current_version' AND o.site = s.site))) ORDER BY s.archive_id",
        ),
        (
            "m020_source_placeholders",
            "SELECT id FROM archive WHERE lower(trim(source_url)) = 'nogalleryinehentai' AND id > 0 ORDER BY id",
        ),
        (
            "m020_evidence_by_source",
            "SELECT id, kind FROM archive_source_evidence WHERE source_id IN (1, 2)",
        ),
        (
            "m021_near_source_stream",
            "SELECT kind, key, archive_id FROM archive_source_index ORDER BY kind, key, archive_id",
        ),
        (
            "m021_near_lang_tags",
            "SELECT id, namespace, value FROM tag WHERE (full >= 'language:' AND full < 'language;') OR (full >= '语言:' AND full < '语言;')",
        ),
        (
            "m021_near_review_pk",
            "SELECT signal, group_key, decision, members_json, note, created_at, updated_at FROM near_version_reviews WHERE signal = 'source:eh_gid' AND group_key = '100001'",
        ),
    ] {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plans: Vec<String> = stmt
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        println!("plan[{label}]: {}", plans.join(" | "));
    }

    // 2. Full 138k default `library()` snapshot load (must stay lean — no source_records/evidence join).
    let t_lib = Instant::now();
    let lib = store.library().unwrap();
    let lib_ms = t_lib.elapsed().as_secs_f64() * 1000.0;
    println!(
        "library_138k: {lib_ms:.2} ms (archives={}, tags={})",
        lib.archives.len(),
        lib.tags.len()
    );

    // 3. Single-item vs 500-item batch lookup timings (raw index query vs full lookup_sources).
    let gids_1 = vec!["100042".to_owned()];
    let gids_500: Vec<String> = (0..500).map(|i| (100_000 + i * 200).to_string()).collect();
    let urls_100: Vec<String> = (0..100)
        .map(|i| format!("https://e-hentai.org/g/{}/abcdef0123/", 100_000 + i * 100))
        .collect();
    let paths_100: Vec<String> = (0..100)
        .map(|i| format!("sub{:03}/book_{i:06}.cbz", i % 200))
        .collect();

    // Raw SQL index-only timing for 500 GIDs.
    let placeholders = vec!["?"; gids_500.len()].join(",");
    let raw_sql = format!(
        "SELECT key, archive_id, origin FROM archive_source_index WHERE kind='eh_gid' AND key IN ({placeholders})"
    );
    let t_raw = Instant::now();
    let raw_hits: usize = {
        let mut stmt = conn.prepare(&raw_sql).unwrap();
        stmt.query_map(rusqlite::params_from_iter(gids_500.iter()), |_| Ok(()))
            .unwrap()
            .count()
    };
    let raw_500_us = t_raw.elapsed().as_micros();

    let t1 = Instant::now();
    let r1 = store.lookup_sources(&gids_1, &[], &[]).unwrap();
    let single_us = t1.elapsed().as_micros();

    let t500 = Instant::now();
    let r500 = store.lookup_sources(&gids_500, &[], &[]).unwrap();
    let batch500_us = t500.elapsed().as_micros();

    let tmix = Instant::now();
    let rmix = store
        .lookup_sources(&gids_500[..100], &urls_100, &paths_100)
        .unwrap();
    let mixed300_us = tmix.elapsed().as_micros();

    println!(
        "lookup_1_gid: {single_us} us (matches={}) | raw_sql_500_gids: {raw_500_us} us (rows={raw_hits}) | lookup_500_gids: {batch500_us} us (archives={}) | lookup_mixed_300: {mixed300_us} us (archives={})",
        r1.archives.len(),
        r500.archives.len(),
        rmix.archives.len()
    );

    // 4. Multi-source review pagination & read-only migration preview at 138k scale.
    let t_nr = Instant::now();
    let page_nr = store
        .source_review_page(SourceReviewFilter::NeedsReview, 0, 50)
        .unwrap();
    let nr_ms = t_nr.elapsed().as_secs_f64() * 1000.0;

    let t_ph = Instant::now();
    let page_ph = store
        .source_review_page(SourceReviewFilter::Placeholders, 0, 50)
        .unwrap();
    let ph_ms = t_ph.elapsed().as_secs_f64() * 1000.0;

    let t_cf = Instant::now();
    let page_cf = store
        .source_review_page(SourceReviewFilter::Conflicts, 0, 50)
        .unwrap();
    let cf_ms = t_cf.elapsed().as_secs_f64() * 1000.0;

    let t_mp = Instant::now();
    let mig_prev = store.source_migration_preview(50).unwrap();
    let mp_ms = t_mp.elapsed().as_secs_f64() * 1000.0;

    println!(
        "source_review_page[needs_review]: {nr_ms:.2} ms (items={}, more={}, unverified_leads={}) | [placeholders]: {ph_ms:.2} ms (items={}, total_ph={}) | [conflicts]: {cf_ms:.2} ms (items={}, more={})",
        page_nr.items.len(),
        page_nr.more,
        page_nr.counts.unverified_leads,
        page_ph.items.len(),
        page_ph.counts.placeholders,
        page_cf.items.len(),
        page_cf.more
    );
    println!(
        "source_migration_preview: {mp_ms:.2} ms (primary={}, multi={}, placeholders={}, unverified_leads={}, confirmed={}, rejected={}, conflicts={}, samples={})",
        mig_prev.with_primary_source,
        mig_prev.with_multiple_sources,
        mig_prev.with_placeholder_source,
        mig_prev.with_unverified_leads,
        mig_prev.with_confirmed_sources,
        mig_prev.with_rejected_sources,
        mig_prev.with_conflicts,
        mig_prev.conflict_samples.len()
    );

    // 5. Paginate all 700 duplicate groups (>500) in pages of 200, verifying 0 duplicates / 0 missing.
    let t_dup = Instant::now();
    let mut cursor: Option<String> = None;
    let mut seen = BTreeSet::new();
    let mut pages = 0usize;
    loop {
        let cur = cursor.as_deref().and_then(DuplicatesCursor::decode);
        let p = store.duplicates_page(200, cur.as_ref()).unwrap();
        pages += 1;
        for g in p.groups {
            assert!(seen.insert(g.content_hash));
        }
        if !p.more {
            break;
        }
        cursor = p.next_cursor;
    }
    let dup_ms = t_dup.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(seen.len(), DUP_GROUPS + 50);
    println!(
        "duplicates_pagination: total={}, pages={pages}, unique_seen={}, elapsed_ms={dup_ms:.2}",
        DUP_GROUPS + 50,
        seen.len()
    );

    // 6. Bounded near-version buckets on 138k books (single book, paginated page, reviews, and classification filters).
    let t_nv1 = Instant::now();
    let (_, nv1_total, nv1_buckets) = store.near_version_buckets(Some(1), 0, 20, 24).unwrap();
    let nv1_us = t_nv1.elapsed().as_micros();

    let t_nvp = Instant::now();
    let (_, nvp_total, nvp_buckets) = store.near_version_buckets(None, 0, 20, 24).unwrap();
    let nvp_ms = t_nvp.elapsed().as_secs_f64() * 1000.0;

    // Persist 50 revision-bound near-version reviews across the first 50 buckets.
    let first50 = store
        .near_version_page(None, None, true, 0, 50, 24)
        .unwrap();
    store
        .write(|w| {
            for b in &first50.buckets {
                let revs: Vec<NearVersionMemberRev> = b
                    .members
                    .iter()
                    .map(|(a, _)| NearVersionMemberRev {
                        id: a.id,
                        image_revision: a.image_revision,
                    })
                    .collect();
                w.save_near_version_review(
                    &b.signal,
                    &b.key,
                    NearVersionReviewDecision::KeepBoth,
                    &revs,
                    "bench",
                    24,
                )?;
            }
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    let t_nv_unrev = Instant::now();
    let p_unrev = store
        .near_version_page(None, None, false, 0, 20, 24)
        .unwrap();
    let nv_unrev_ms = t_nv_unrev.elapsed().as_secs_f64() * 1000.0;

    let t_nv_rp = Instant::now();
    let p_rp = store
        .near_version_page(
            None,
            Some(NearVersionClassification::RepackedSamePages),
            false,
            0,
            20,
            24,
        )
        .unwrap();
    let nv_rp_ms = t_nv_rp.elapsed().as_secs_f64() * 1000.0;

    let t_nv_tr = Instant::now();
    let p_tr = store
        .near_version_page(
            None,
            Some(NearVersionClassification::DifferentTranslation),
            false,
            0,
            20,
            24,
        )
        .unwrap();
    let nv_tr_ms = t_nv_tr.elapsed().as_secs_f64() * 1000.0;

    println!(
        "near_versions_single: {nv1_us} us (total={nv1_total}, buckets={}) | near_versions_page20: {nvp_ms:.2} ms (total={nvp_total}, buckets={})",
        nv1_buckets.len(),
        nvp_buckets.len()
    );
    println!(
        "near_versions_unreviewed50: {nv_unrev_ms:.2} ms (total={}, hidden={}) | filter[repacked_same_pages]: {nv_rp_ms:.2} ms (total={}, hidden={}) | filter[different_translation]: {nv_tr_ms:.2} ms (total={}, hidden={})",
        p_unrev.total,
        p_unrev.reviewed_hidden,
        p_rp.total,
        p_rp.reviewed_hidden,
        p_tr.total,
        p_tr.reviewed_hidden
    );
}
