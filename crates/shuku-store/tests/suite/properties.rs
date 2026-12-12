use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use shuku_index::{Index, Query, Sort};
use shuku_store::{Error, LrrTankoubon, Reader, ReaderPool, Store, open_connection};

use super::prop::{Rng, get, lrr_pending, metadata, pages, save, tag};

#[test]
fn prop_inv_s1_cross_table_path_exclusivity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s1.sqlite");
    let mut store = Store::open(&path).unwrap();
    let mut rng = Rng::new(0x5101);
    let (mut live, mut seq) = (Vec::new(), 0usize);

    for _ in 0..80 {
        match rng.usize(4) {
            0 => {
                seq += 1;
                let mut m = metadata(&format!("p/{seq}.cbz"));
                m.content_hash = Some(format!("h{}", rng.usize(6)));
                live.push(store.save_archive(None, &m, &pages()).unwrap());
            }
            1 if !live.is_empty() => {
                let id = *rng.pick(&live);
                seq += 1;
                let cp = format!("c/{seq}.cbz");
                store
                    .write(|w| w.record_copy(id, &cp, 100, Some(seq as i64)))
                    .unwrap();
                assert!(store.save_archive(None, &metadata(&cp), &pages()).is_err());
            }
            2 if !live.is_empty() => {
                let id = *rng.pick(&live);
                if let Some(book) = store.archive(id).unwrap()
                    && let Some((cp, mt, st)) = book.copies.first().cloned()
                {
                    store
                        .write(|w| w.set_primary_file(id, &cp, mt, st))
                        .unwrap();
                    assert!(store.write(|w| w.record_copy(id, &cp, mt, st)).is_err());
                }
            }
            3 if live.len() >= 2 => {
                let (keep, other) = (*rng.pick(&live), *rng.pick(&live));
                if keep != other
                    && let Some(h) = get(&store, keep).metadata.content_hash
                    && get(&store, other).metadata.content_hash.as_deref() == Some(&h)
                    && store
                        .write(|w| w.merge_copy(keep, other, &h, None, None, false))
                        .unwrap()
                {
                    live.retain(|&id| id != other);
                }
            }
            _ => {}
        }
    }
    let conn = open_connection(&path).unwrap();
    let sql = "SELECT count(*) FROM archive a JOIN archive_copy c ON a.path = c.path";
    assert_eq!(conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn prop_inv_s2_s3_savepoint_tag_cache_and_no_orphan_tags() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s3.sqlite");
    let mut store = Store::open(&path).unwrap();
    let mut rng = Rng::new(0x5303);
    let pool = [
        tag("artist", "Alice"),
        tag("artist", "Bob"),
        tag("language", "中文"),
        tag("", "Solo"),
        tag("series", "TankOnly"),
        tag("parody", "Älpha"),
    ];
    let archives: Vec<i64> = (0..8)
        .map(|i| save(&mut store, &format!("a{i}.cbz"), &pages()))
        .collect();
    let check_conn = open_connection(&path).unwrap();
    let orphan_sql = "SELECT count(*) FROM tag t
                      WHERE NOT EXISTS (SELECT 1 FROM archive_tag a WHERE a.tag_id = t.id)
                        AND NOT EXISTS (SELECT 1 FROM tankoubon_tag k WHERE k.tag_id = t.id)";

    for step in 0..100 {
        store
            .write(|w| {
                // 保存点回滚后外部再写同名标签不得命中失效缓存。
                let _ = w.savepoint(|w| {
                    let tmp = tag("ephemeral", &format!("tmp_{step}"));
                    w.add_tags(*rng.pick(&archives), &[tmp])?;
                    Err::<(), Error>(Error::ArchiveNotFound(0))
                })?;
                let id = *rng.pick(&archives);
                let tags: Vec<_> = (0..rng.usize(4)).map(|_| rng.pick(&pool).clone()).collect();
                match rng.usize(5) {
                    0 => w.replace_tags(id, &tags)?,
                    1 => w.add_tags(id, &tags)?,
                    2 => w.remove_tags(id, &tags)?,
                    3 => w.import_lrr_tankoubon(&LrrTankoubon {
                        lrr_id: format!("T_{}", rng.usize(3)),
                        name: "合集".into(),
                        summary: String::new(),
                        tags,
                        archives: vec![(id, 1)],
                    })?,
                    _ => {
                        let tmp =
                            w.save_archive(None, &metadata(&format!("del_{step}.cbz")), &[])?;
                        w.replace_tags(tmp, &tags)?;
                        w.delete_archive(tmp)?;
                    }
                }
                Ok::<_, Error>(())
            })
            .unwrap();
        let orphans: i64 = check_conn.query_row(orphan_sql, [], |r| r.get(0)).unwrap();
        assert_eq!(orphans, 0, "step {step} 遗留孤立标签");
    }
}

#[test]
fn prop_inv_s4_s7_concurrent_snapshots_and_pool_lifecycle_no_deadlock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s4.sqlite");
    let mut store = Store::open(&path).unwrap();
    let ok_pages = pages();
    let mut broken = ok_pages.clone();
    (broken[0].width, broken[0].height) = (0, 0);

    let ids = store
        .write(|w| {
            let cat = w.create_category("精选", "", false)?;
            let mut ids = Vec::new();
            for i in 0..6 {
                let mut m = metadata(&format!("s{i}.cbz"));
                m.content_hash = Some(format!("dup{}", i / 2));
                let ps = if i % 2 == 0 { &broken } else { &ok_pages };
                let id = w.save_archive(None, &m, ps)?;
                w.set_series(id, "dir/series", "测试系列", (i + 1) as f64)?;
                w.set_category_member(cat, id, true)?;
                ids.push(id);
            }
            Ok::<_, Error>(ids)
        })
        .unwrap();

    let pool = Arc::new(ReaderPool::new(&path));
    // 超过 MAX_IDLE (16) 的并发借出归还不得与 LIFECYCLE 死锁（INV-S7）。
    let borrows: Vec<_> = (0..24).map(|_| pool.get().unwrap()).collect();
    drop(borrows);

    let stop = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        for t in 0..4 {
            let (pool, stop, path, ids) = (&pool, &stop, &path, &ids);
            scope.spawn(move || {
                let mut rng = Rng::new(0x5400 + t);
                while !stop.load(Ordering::Relaxed) {
                    let r = pool.get().unwrap();
                    let id = *rng.pick(ids);
                    if let Some(s) = r.archive_series(id).unwrap() {
                        assert!(s.volumes.len() >= 2 && s.volumes.contains(&id));
                    }
                    let (bt, bl) = r.broken_archives(10).unwrap();
                    assert_eq!(bt as usize, bl.len());
                    assert!(bl.iter().all(|b| !b.pages.is_empty()));
                    let (dt, gs) = r.duplicates(10).unwrap();
                    assert_eq!(dt as usize, gs.len());
                    let _ = r.categories().unwrap();
                    if rng.usize(8) == 0 {
                        let _ = Reader::open(path).unwrap().has_archives().unwrap();
                    }
                }
            });
        }
        let mut rng = Rng::new(0x54ff);
        for round in 0..80 {
            let (id, missing, is_broken) = (*rng.pick(&ids), rng.bool(), rng.bool());
            store
                .write(|w| {
                    w.set_missing(id, missing)?;
                    let mut m = metadata(&format!("s{}.cbz", id - 1));
                    m.content_hash = (round % 3 != 0).then(|| format!("dup{}", (id - 1) / 2));
                    let ps = if is_broken { &broken } else { &ok_pages };
                    w.save_archive(Some(id), &m, ps)?;
                    Ok::<_, Error>(())
                })
                .unwrap();
        }
        stop.store(true, Ordering::Relaxed);
    });
}

fn save_hashed_copy(store: &mut Store, path: &str, count: usize) -> i64 {
    let mut m = metadata(path);
    m.content_hash = Some("same".into());
    store
        .save_archive(None, &m, &vec![pages().remove(0); count])
        .unwrap()
}

#[test]
fn prop_lrr_merge_preserves_only_manual_queue_entries() {
    for imported_target in [false, true] {
        for request_target in [false, true] {
            for request_source in [false, true] {
                let mut store = Store::open(":memory:").unwrap();
                let keep = save_hashed_copy(&mut store, "a.cbz", 2);
                let other = save_hashed_copy(&mut store, "b.cbz", 2);
                for (id, request) in [(keep, request_target), (other, request_source)] {
                    if request {
                        assert!(store.write(|w| w.request_metadata(id, "anilist")).unwrap());
                    }
                    store.write(|w| w.queue_metadata(id, "anilist")).unwrap();
                }
                let old = store
                    .next_queued_metadata_entry("anilist")
                    .unwrap()
                    .unwrap();
                let imported = if imported_target { keep } else { other };
                store
                    .import_lrr_archive(imported, &lrr_pending("lrr", None).archive)
                    .unwrap();
                // LRR 主书可自动接收副本；反向合并必须由用户指定。
                assert!(
                    store
                        .write(|w| w.merge_copy(keep, other, "same", None, None, imported_target))
                        .unwrap()
                );
                let queued = store.next_queued_metadata_entry("anilist").unwrap();
                if request_target {
                    assert_eq!(queued, Some(old));
                } else if request_source {
                    assert!(queued.is_some_and(|(id, v)| id == keep && v > old.1));
                    assert!(
                        !store
                            .write(|w| w.dequeue_metadata_version(keep, "anilist", old.1))
                            .unwrap()
                    );
                } else {
                    assert_eq!(queued, None);
                }
            }
        }
    }
}

#[test]
fn prop_merge_progress_is_bounded_by_the_retained_page_list() {
    // 同一文件可能在不同版本下生成过不同长度的页面清单。
    let mut store = Store::open(":memory:").unwrap();
    let mut n = 0;
    for target_len in [0, 1, 2, 5] {
        for source_len in [1, 3, 6] {
            for source_page in 0..source_len {
                for target_time in [None, Some(1), Some(2), Some(3)] {
                    n += 1;
                    let keep = save_hashed_copy(&mut store, &format!("{n}-a.cbz"), target_len);
                    let other = save_hashed_copy(&mut store, &format!("{n}-b.cbz"), source_len);
                    if let Some(t) = target_time {
                        store.write_progress(keep, 0, t).unwrap();
                    }
                    store.write_progress(other, source_page as u32, 2).unwrap();
                    assert!(
                        store
                            .write(|w| w.merge_copy(keep, other, "same", None, None, true))
                            .unwrap()
                    );
                    let actual = get(&store, keep).progress;
                    if target_len == 0 {
                        assert_eq!(actual, None);
                        continue;
                    }
                    let p = actual.unwrap();
                    let latest = target_time.is_some_and(|t| t >= 2);
                    let pos = if latest {
                        0
                    } else {
                        source_page.min(target_len - 1)
                    };
                    assert_eq!(
                        (p.page as usize, p.client_time),
                        (pos, target_time.unwrap_or(0).max(2))
                    );
                    assert_eq!(
                        p.finished,
                        (target_time.is_some() && target_len == 1)
                            || source_page + 1 == source_len
                            || source_page >= target_len
                    );
                }
            }
        }
    }
}

#[test]
fn prop_inv_s5_s6_s8_and_i5_invariants() {
    // INV-S5: NULL 指纹带多条副本不进入重复组，总数与返回长度一致。
    let mut store = Store::open(":memory:").unwrap();
    let null_id = save(&mut store, "null-main.cbz", &pages());
    let (mut m1, mut m2) = (metadata("dup1.cbz"), metadata("dup2.cbz"));
    (m1.content_hash, m2.content_hash) = (Some("same".into()), Some("same".into()));
    store
        .write(|w| {
            w.record_copy(null_id, "null-c1.cbz", 1, None)?;
            w.record_copy(null_id, "null-c2.cbz", 2, None)?;
            w.save_archive(None, &m1, &pages())?;
            w.save_archive(None, &m2, &pages())
        })
        .unwrap();
    for limit in [1, 10] {
        let (total, groups) = store.duplicates(limit).unwrap();
        assert_eq!((total, groups.len()), (1, 1));
        assert!(groups[0].iter().all(|f| f.content_hash == "same"));
    }

    // INV-S6: 随机页码（含 u32::MAX）、空归档、LRR 暂存与缩页更新下恒满足 0 <= page < page_count。
    let mut store = Store::open(":memory:").unwrap();
    let mut rng = Rng::new(0x5606);
    let mut archives: Vec<(i64, u32)> = [0usize, 1, 2, 5]
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let ps: Vec<_> = (0..c).map(|_| pages()[0].clone()).collect();
            (save(&mut store, &format!("b{i}.cbz"), &ps), c as u32)
        })
        .collect();
    let lrr_id = archives[2].0;
    let pending = lrr_pending(&"c".repeat(40), Some((u32::MAX, 1_000)));
    store
        .write(|w| {
            w.stage_lrr_pending("b2.cbz", &pending)?;
            w.apply_lrr_pending(lrr_id, "b2.cbz")
        })
        .unwrap();
    let p = get(&store, lrr_id).progress.unwrap();
    assert_eq!((p.page, p.finished), (1, true));
    for step in 0..100i64 {
        let idx = rng.usize(archives.len());
        let (id, count) = archives[idx];
        match rng.usize(4) {
            0 => {
                let raw = *rng.pick(&[0, 1, count, count.saturating_add(5), u32::MAX]);
                let ok = store.write_progress(id, raw, 2_000 + step * 10).unwrap();
                if count == 0 {
                    assert!(!ok);
                }
            }
            1 => store.set_finished(id, rng.bool()).unwrap(),
            2 => {
                let nc = *rng.pick(&[0usize, 1, 3]);
                let ps: Vec<_> = (0..nc).map(|_| pages()[0].clone()).collect();
                let m = metadata(&format!("b{idx}.cbz"));
                store.save_archive(Some(id), &m, &ps).unwrap();
                archives[idx].1 = nc as u32;
            }
            _ => {}
        }
        let progress = store.progress().unwrap();
        for &(aid, acount) in &archives {
            if let Some(p) = progress.get(&aid) {
                assert!(p.page < acount && p.page.checked_add(1).is_some());
            }
        }
    }

    // INV-S8: 页面指纹触发器失效与 CAS 保护。
    let mut store = Store::open(":memory:").unwrap();
    let mut m = metadata("fp.cbz");
    m.content_hash = Some("hash1".into());
    let id = store.save_archive(None, &m, &pages()).unwrap();
    let sig = [7u8; 32];
    assert_eq!(store.pending_page_fingerprints(0, 10).unwrap(), [id]);
    let book = get(&store, id);
    store
        .write(|w| w.record_page_fingerprint(&book, &sig, Some(42)))
        .unwrap();
    assert!(store.pending_page_fingerprints(0, 10).unwrap().is_empty());
    let (cnt, hits) = store.lookup_page_fingerprint(&sig).unwrap();
    assert_eq!((cnt, hits.len(), hits[0].id), (0, 1, id));
    m.content_hash = Some("hash2".into());
    store.save_archive(Some(id), &m, &pages()).unwrap();
    store
        .write(|w| w.record_page_fingerprint(&book, &sig, Some(99)))
        .unwrap();
    assert_eq!(store.lookup_page_fingerprint(&sig).unwrap(), (1, vec![]));

    // INV-I5: 同卷号按自然标题破平局，且 index_records 与 build_index 完全等价。
    let mut store = Store::open(":memory:").unwrap();
    let id_a = store
        .write(|w| {
            let mut ids = [0i64; 3];
            for (i, (p, t, v)) in [
                ("dir/B.cbz", "B.cbz", 20_000.0),
                ("dir/A.cbz", "A.cbz", 20_000.0),
                ("dir/C.cbz", "C.cbz", 20_001.0),
            ]
            .into_iter()
            .enumerate()
            {
                let mut m = metadata(p);
                m.title = t.into();
                ids[i] = w.save_archive(None, &m, &pages())?;
                w.set_series(ids[i], "dir", "系列", v)?;
            }
            Ok::<_, Error>(ids[1])
        })
        .unwrap();
    let lib = store.library().unwrap();
    let q = Query {
        sort: Sort::Title,
        collapse_series: true,
        ..Query::default()
    };
    assert_eq!(
        Index::build(lib.index_records())
            .unwrap()
            .search(&q)
            .unwrap()
            .ids,
        [id_a]
    );
    assert_eq!(lib.build_index().unwrap().search(&q).unwrap().ids, [id_a]);
}
