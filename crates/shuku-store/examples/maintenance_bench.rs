//! Synthetic 138,000-book maintenance benchmark: measures indexed GID/URL/path batch lookup,
//! `EXPLAIN QUERY PLAN`, >500-group stable duplicates pagination, and bounded near-version grouping.

use shuku_store::{ArchiveMetadata, DuplicatesCursor, Store, Tag, open_connection};
use std::{collections::BTreeSet, time::Instant};

const TOTAL_BOOKS: usize = 138_000;
const DISTINCT_GIDS: usize = 110_559;
const DUP_GROUPS: usize = 650;

fn main() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("bench-138k.sqlite");
    let t_build = Instant::now();
    let mut store = Store::open(&path).expect("open");

    // Populate 138,000 books in batched transactions to mirror the ~138k library scale.
    let mut created = 0usize;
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
                    let meta = ArchiveMetadata {
                        path: format!("sub{:03}/book_{i:06}.cbz", i % 200),
                        title: format!("Book {i}"),
                        summary: String::new(),
                        file_size: 10_000 + (i as u64 % 5000),
                        mtime: 1_700_000_000 + (i as i64 % 1000),
                        quick_hash: format!("q{i:06}"),
                        content_hash: hash,
                        date_added: 1_700_000_000,
                        source_url: (i % 5 != 0)
                            .then(|| format!("https://exhentai.org/g/{gid}/abcdef0123/")),
                        is_new: false,
                        lrr_id: None,
                    };
                    let id = w.save_archive(None, &meta, &[])?;
                    if i % 5 == 0 && i < DISTINCT_GIDS {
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

    // 1. Verify EXPLAIN QUERY PLAN for indexed lookup paths.
    let conn = open_connection(&path).expect("reopen");
    println!("=== Synthetic 138k Maintenance Benchmark ===");
    println!(
        "books={TOTAL_BOOKS}, distinct_gids={DISTINCT_GIDS}, dup_groups={}, seed_s={seed_s:.2}",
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
    ] {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let plans: Vec<String> = stmt
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        println!("plan[{label}]: {}", plans.join(" | "));
    }

    // 2. Single-item vs 500-item batch lookup timings (raw index query vs full lookup_sources).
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

    // 3. Paginate all 700 duplicate groups (>500) in pages of 200, verifying 0 duplicates / 0 missing.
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

    // 4. Bounded near-version buckets on 138k books (single book + paginated page).
    let t_nv1 = Instant::now();
    let (_, nv1_total, nv1_buckets) = store.near_version_buckets(Some(1), 0, 20, 24).unwrap();
    let nv1_us = t_nv1.elapsed().as_micros();

    let t_nvp = Instant::now();
    let (_, nvp_total, nvp_buckets) = store.near_version_buckets(None, 0, 20, 24).unwrap();
    let nvp_ms = t_nvp.elapsed().as_secs_f64() * 1000.0;
    println!(
        "near_versions_single: {nv1_us} us (total={nv1_total}, buckets={}) | near_versions_page20: {nvp_ms:.2} ms (total={nvp_total}, buckets={})",
        nv1_buckets.len(),
        nvp_buckets.len()
    );
}
