use super::prop::{lrr_pending, metadata, pages, save};
use shuku_store::{Error, Reader, ReaderPool, Store, open_connection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[test]
fn refuses_unmigrated_db_and_pooled_readers_ignore_uncommitted_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch("CREATE TABLE unrelated (x)").unwrap();
    let err = Reader::open(&path);
    assert!(matches!(err, Err(Error::VersionMismatch { found: 0, .. })));

    let mut store = Store::open(&path).unwrap();
    Reader::open(&path).unwrap();
    let pool = ReaderPool::new(&path);
    let first = save(&mut store, "one.cbz", &pages());
    {
        let (one, two) = (pool.get().unwrap(), pool.get().unwrap());
        assert_eq!(one.pages(first).unwrap(), pages());
        let (archive, listed) = one.archive_with_pages(first).unwrap().unwrap();
        assert_eq!((archive.id, listed), (first, pages()));
        assert!(one.archive_with_pages(first + 1).unwrap().is_none());
        assert_eq!(two.find_by_path("one.cbz").unwrap(), Some(first));
    }

    let writer = open_connection(&path).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE archive SET title = '未提交'")
        .unwrap();
    let reader = pool.get().unwrap();
    assert_eq!(
        reader.archive(first).unwrap().unwrap().metadata.title,
        "漫画 10"
    );
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(
        reader.archive(first).unwrap().unwrap().metadata.title,
        "未提交"
    );
}

#[test]
fn savepoints_and_manual_checkpoints_respect_readers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    let mut store = Store::open(&path).unwrap();
    store.disable_auto_checkpoint().unwrap();

    let (kept, missing) = store
        .write(|w| {
            let kept = w.save_archive(None, &metadata("kept.cbz"), &pages())?;
            let miss = w.savepoint(|w| {
                w.save_archive(None, &metadata("undone.cbz"), &[])?;
                w.write_progress(i64::MAX, 0, 1)
            })?;
            Ok::<_, Error>((kept, miss))
        })
        .unwrap();
    assert!(matches!(missing, Err(Error::ArchiveNotFound(i64::MAX))));
    assert_eq!(store.find_by_path("kept.cbz").unwrap(), Some(kept));
    assert_eq!(store.find_by_path("undone.cbz").unwrap(), None);

    let failed: Result<(), Error> = store.write(|w| {
        w.save_archive(None, &metadata("rolled-back.cbz"), &[])?;
        Err(Error::ArchiveNotFound(0))
    });
    assert!(failed.is_err());
    assert_eq!(store.find_by_path("rolled-back.cbz").unwrap(), None);

    let old_read = open_connection(&path).unwrap();
    old_read
        .execute_batch("BEGIN; SELECT count(*) FROM archive;")
        .unwrap();
    save(&mut store, "two.cbz", &pages());
    assert!(!store.checkpoint().unwrap());
    old_read.execute_batch("COMMIT").unwrap();
    assert!(store.checkpoint().unwrap());
}

static CHECKPOINTER_WAITING: AtomicBool = AtomicBool::new(false);
static CHECKPOINTER_RELEASED: AtomicBool = AtomicBool::new(false);

fn hold_checkpoint_lock(calls: i32) -> bool {
    CHECKPOINTER_WAITING.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(5));
    !CHECKPOINTER_RELEASED.load(Ordering::SeqCst) && calls < 2000
}

#[test]
fn a_checkpoint_blocked_by_another_checkpointer_is_not_complete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    let mut store = Store::open(&path).unwrap();
    store.disable_auto_checkpoint().unwrap();
    save(&mut store, "one.cbz", &pages());
    let old_read = open_connection(&path).unwrap();
    old_read
        .execute_batch("BEGIN; SELECT count(*) FROM archive;")
        .unwrap();
    save(&mut store, "two.cbz", &pages());
    let ckpt = std::thread::spawn({
        let path = path.clone();
        move || {
            let mut conn = open_connection(&path).unwrap();
            conn.busy_handler(Some(hold_checkpoint_lock)).unwrap();
            conn.query_row("PRAGMA wal_checkpoint(FULL)", [], |r| r.get::<_, i64>(0))
                .unwrap()
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !CHECKPOINTER_WAITING.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "FULL checkpoint 没有进入忙等");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!store.checkpoint().unwrap());
    CHECKPOINTER_RELEASED.store(true, Ordering::SeqCst);
    ckpt.join().unwrap();
    old_read.execute_batch("COMMIT").unwrap();
    assert!(store.checkpoint().unwrap());
}

#[test]
fn stats_duplicates_broken_and_settings() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path().join("shuku.sqlite")).unwrap();
    let empty = store.stats().unwrap();
    assert_eq!((empty.archives, empty.pages, empty.bytes), (0, 0, 0));

    let add = |s: &mut Store, p: &str, h: Option<&str>, lrr: bool, ps: &[shuku_store::Page]| {
        let mut m = metadata(p);
        m.content_hash = h.map(Into::into);
        m.lrr_id = lrr.then(|| "a".repeat(40));
        s.save_archive(None, &m, ps).unwrap()
    };
    let mut wb = pages();
    (wb[1].width, wb[1].height) = (0, 0);
    let a = add(&mut store, "y/a.cbz", Some("aaa"), true, &wb);
    let a2 = add(&mut store, "x/a.cbz", Some("aaa"), false, &pages()[..1]);
    let b2 = add(&mut store, "z/b.cbz", Some("bbb"), false, &pages());
    let b1 = add(&mut store, "b.cbz", Some("bbb"), false, &pages());
    for (p, h) in [
        ("unique.cbz", Some("ccc")),
        ("p.cbz", None),
        ("q.cbz", None),
    ] {
        add(&mut store, p, h, false, &pages());
    }
    store.write_progress(a, 1, 1000).unwrap();
    let pending = lrr_pending(&"b".repeat(40), None);
    store
        .write(|w| w.stage_lrr_pending("later.cbz", &pending))
        .unwrap();

    let st = store.stats().unwrap();
    assert_eq!(
        (st.archives, st.pages, st.bytes, st.hashed),
        (7, 13, 7000, 5)
    );
    assert_eq!(
        (st.lrr_imported, st.with_progress, st.lrr_pending),
        (1, 1, 1)
    );
    assert_eq!(
        (st.with_broken_pages, st.categories, st.tankoubons),
        (1, 0, 0)
    );

    let (btotal, broken) = store.broken_archives(10).unwrap();
    assert_eq!(
        (btotal, broken[0].id, broken[0].path.as_str()),
        (1, a, "y/a.cbz")
    );
    assert_eq!(broken[0].pages, ["10.jpg"]);
    let mut fixed = metadata("y/a.cbz");
    fixed.content_hash = Some("aaa".into());
    store.save_archive(Some(a), &fixed, &pages()).unwrap();
    assert_eq!(store.broken_archives(10).unwrap().0, 0);

    let ids = |gs: &[Vec<shuku_store::DuplicateFile>]| -> Vec<Vec<i64>> {
        gs.iter()
            .map(|g| g.iter().map(|f| f.id).collect())
            .collect()
    };
    let (total, groups) = store.duplicates(10).unwrap();
    assert_eq!(total, 2);
    assert_eq!(ids(&groups), [vec![a2, a], vec![b1, b2]]);
    assert_eq!(
        (groups[0][0].path.as_str(), groups[0][0].file_size),
        ("x/a.cbz", 1000)
    );
    let (t1, g1) = store.duplicates(1).unwrap();
    assert_eq!((t1, ids(&g1)), (2, vec![vec![a2, a]]));

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Scan {
        hidden: bool,
        hours: u32,
    }
    assert_eq!(store.setting::<Scan>("scan").unwrap(), None);
    let scan = Scan {
        hidden: true,
        hours: 24,
    };
    store
        .write(|w| {
            w.set_setting(
                "scan",
                &Scan {
                    hidden: false,
                    hours: 1,
                },
            )?;
            w.set_setting("scan", &scan)?;
            w.set_setting("other", &"x")
        })
        .unwrap();
    assert_eq!(store.setting::<Scan>("scan").unwrap(), Some(scan));
    let bad = store.setting::<u32>("other");
    assert!(matches!(bad, Err(Error::Setting { key, .. }) if key == "other"));
    store.write(|w| w.delete_setting("other")).unwrap();
    assert_eq!(store.setting::<String>("other").unwrap(), None);
}

#[test]
fn archive_detail_loads_all_five_substructures_atomically() {
    use shuku_store::CreateEditionGroupOutcome;
    use std::collections::HashMap;

    let mut store = Store::open(":memory:").unwrap();
    let (a, b, c, cat) = store
        .write(|w| {
            let mut ma = metadata("detail_a.cbz");
            ma.source_url = Some("https://e-hentai.org/g/12345/aaaaaaaaaa/".into());
            let a = w.save_archive(None, &ma, &pages())?;
            let b = w.save_archive(None, &metadata("detail_b.cbz"), &pages())?;
            let c = w.save_archive(None, &metadata("detail_c.cbz"), &pages())?;

            let cat = w.create_category("Favorites", "", false)?;
            w.set_category_member(cat, a, true)?;
            w.set_series(a, "detail-series", "Detail Series", 1.0)?;
            w.set_series(b, "detail-series", "Detail Series", 2.0)?;
            let CreateEditionGroupOutcome::Saved(_) = w.create_or_merge_edition_group(
                &[a, c],
                Some(a),
                &HashMap::from([(a, "JP".into()), (c, "CN".into())]),
                None,
            )?
            else {
                panic!("expected Saved edition group");
            };
            Ok::<_, Error>((a, b, c, cat))
        })
        .unwrap();

    let detail = store.archive_detail(a).unwrap().unwrap();
    assert_eq!(detail.archive.id, a);
    assert_eq!(detail.categories, vec![cat]);
    assert_eq!(detail.source_snapshot.archive_id, a);
    assert_eq!(detail.source_snapshot.sources.len(), 1);
    assert_eq!(
        detail.source_snapshot.source_url.as_deref(),
        Some("https://e-hentai.org/g/12345/aaaaaaaaaa/")
    );
    let eg = detail.edition_group.as_ref().unwrap();
    assert_eq!(eg.primary_id, a);
    assert_eq!(
        eg.members.iter().map(|m| m.archive.id).collect::<Vec<_>>(),
        vec![a, c]
    );
    let series = detail.series.as_ref().unwrap();
    assert_eq!(series.name, "Detail Series");
    assert_eq!(series.volumes, vec![a, b]);

    assert!(store.archive_detail(999_999).unwrap().is_none());
}

#[test]
fn file_summaries_chunks_over_500_ids_cleanly() {
    let mut store = Store::open(":memory:").unwrap();
    let ids = store
        .write(|w| {
            let mut out = Vec::with_capacity(520);
            for i in 0..520 {
                out.push(w.save_archive(None, &metadata(&format!("chunk_{i:04}.cbz")), &[])?);
            }
            Ok::<_, Error>(out)
        })
        .unwrap();

    let summaries = store.file_summaries(&ids).unwrap();
    assert_eq!(summaries.len(), 520);
    for &id in &ids {
        assert!(summaries.contains_key(&(id, 0)));
    }
}
