use super::prop::{get, metadata, pages, save, store_with_two, tag};
use shuku_store::{Error, LrrTankoubon, Store, open_connection};
use std::time::{SystemTime, UNIX_EPOCH};

fn tag_names(s: &Store) -> Vec<String> {
    let lib = s.library().unwrap();
    lib.tags.into_iter().map(|e| e.full).collect()
}

#[test]
fn lists_file_identity_and_library_listing_with_sorted_tags_and_progress() {
    let mut s = Store::open(":memory:").unwrap();
    assert!(s.scan_entries().unwrap().is_empty());
    let first = save(&mut s, "one.cbz", &pages());
    let mut m2 = metadata("two.cbz");
    m2.title = "第二本".into();
    m2.is_new = false;
    m2.source_url = Some("https://example.org/2".into());
    let second = s.save_archive(None, &m2, &[]).unwrap();

    let es = s.scan_entries().unwrap();
    assert_eq!(es.len(), 2);
    assert_eq!(
        (es[0].id, es[0].path.as_str(), es[0].file_size),
        (first, "one.cbz", 1000)
    );
    assert_eq!(
        (es[0].mtime, es[0].quick_hash.as_str(), es[1].id),
        (1_700_000_001, "quick", second)
    );

    s.write_progress(first, 1, 1234).unwrap();
    let t1 = [tag("language", "中文"), tag("Artist", "Alpha")];
    s.replace_tags(first, &t1).unwrap();
    s.replace_tags(second, &[tag("artist", "beta")]).unwrap();

    let lib = s.library().unwrap();
    let got: Vec<_> = lib
        .tags
        .iter()
        .map(|e| (e.tag.clone(), e.full.as_str()))
        .collect();
    let exp = [
        (tag("Artist", "Alpha"), "artist:alpha"),
        (tag("artist", "beta"), "artist:beta"),
        (tag("language", "中文"), "language:中文"),
    ];
    assert_eq!(got, exp);
    let ids: Vec<_> = lib.archives.iter().map(|a| a.id).collect();
    assert_eq!(ids, [first, second]);
    let (one, two) = (&lib.archives[0], &lib.archives[1]);
    assert_eq!(
        (one.title.as_str(), one.page_count, one.is_new),
        ("漫画 10", 2, true)
    );
    assert_eq!(
        (
            one.quick_hash.as_str(),
            one.date_added,
            one.source_url.as_deref()
        ),
        ("quick", 1_700_000_000, None)
    );
    assert_eq!(one.tags, [0, 2]);
    assert_eq!(
        (two.title.as_str(), two.page_count, two.is_new),
        ("第二本", 0, false)
    );
    assert_eq!(
        (two.source_url.as_deref(), two.tags.as_slice()),
        (Some("https://example.org/2"), &[1][..])
    );
    assert_eq!(lib.progress.get(&first), get(&s, first).progress.as_ref());
    assert_eq!(lib.progress.len(), 1);
    assert_eq!(s.progress().unwrap(), lib.progress);
}

#[test]
fn progress_timestamp_ordering_and_manual_finished_behave_as_specified() {
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    let mut s = Store::open(&path).unwrap();
    let id = save(&mut s, "one.cbz", &pages());
    assert!(get(&s, id).progress.is_none());
    let before = now();
    assert!(s.write_progress(id, 1, 2_000).unwrap());
    let orig = get(&s, id).progress.unwrap();
    assert_eq!((orig.page, orig.client_time), (1, 2_000));
    assert!((before..=now()).contains(&orig.updated_at));

    let mut other = Store::open(&path).unwrap();
    assert!(!other.write_progress(id, 0, 1_999).unwrap());
    assert!(!other.write_progress(id, 0, 2_000).unwrap());
    assert_eq!(get(&s, id).progress, Some(orig));
    assert!(other.write_progress(id, 0, 2_001).unwrap());
    let latest = get(&s, id).progress.unwrap();
    assert_eq!((latest.page, latest.client_time), (0, 2_001));
    assert!(!s.write_progress(id, 1, 2_000).unwrap());

    s.save_archive(Some(id), &metadata("moved.cbz"), &pages())
        .unwrap();
    s.replace_tags(id, &[tag("", "read")]).unwrap();
    assert_eq!(get(&s, id).progress, Some(latest.clone()));
    let nf = s.write_progress(id + 1, 0, 3_000);
    assert!(matches!(nf, Err(Error::ArchiveNotFound(_))));
    drop(s);
    assert_eq!(get(&Store::open(&path).unwrap(), id).progress, Some(latest));

    let mut mem = Store::open(":memory:").unwrap();
    let u = save(&mut mem, "u.cbz", &pages());
    let r = save(&mut mem, "r.cbz", &pages());
    let e = save(&mut mem, "e.cbz", &[]);
    mem.set_finished(u, true).unwrap();
    let m = get(&mem, u).progress.unwrap();
    assert_eq!((m.page, m.finished), (1, true));
    mem.write_progress(r, 0, 5_000).unwrap();
    mem.set_finished(r, true).unwrap();
    let m = get(&mem, r).progress.unwrap();
    assert_eq!((m.page, m.client_time, m.finished), (0, 5_000, true));
    assert!(!mem.write_progress(r, 1, 4_000).unwrap());
    mem.set_finished(r, false).unwrap();
    let c = get(&mem, r).progress.unwrap();
    assert_eq!((c.page, c.client_time, c.finished), (0, 5_000, false));
    // INV-S6: 空归档不写非法进度行。
    mem.set_finished(e, true).unwrap();
    assert!(get(&mem, e).progress.is_none());
    assert!(!mem.write_progress(e, 0, 1_000).unwrap());
    let nf = mem.set_finished(r + 100, true);
    assert!(matches!(nf, Err(Error::ArchiveNotFound(_))));
}

#[test]
fn saves_updates_and_preserves_atomicity_without_reusing_deleted_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    let mut s = Store::open(&path).unwrap();
    let orig = metadata("作者/原名.cbz");
    let ops = pages();
    let id = s.save_archive(None, &orig, &ops).unwrap();
    let a = get(&s, id);
    assert_eq!((a.id, a.page_count), (id, 2));
    assert_eq!(a.metadata, orig);
    assert!(a.tags.is_empty() && a.progress.is_none());
    assert_eq!(s.pages(id).unwrap(), ops);
    assert_eq!(s.find_by_path(&orig.path).unwrap(), Some(id));
    assert!(s.archive(id + 1).unwrap().is_none());
    assert!(s.pages(id + 1).unwrap().is_empty());
    assert_eq!(s.find_by_path("missing.cbz").unwrap(), None);
    drop(s);

    let mut s = Store::open(&path).unwrap();
    assert_eq!(get(&s, id), a);
    let mut changed = metadata("改名.zip");
    changed.title = "新标题".into();
    changed.summary = String::new();
    changed.file_size = 4321;
    changed.mtime = 1_700_000_100;
    changed.quick_hash = "new-quick".into();
    changed.content_hash = Some("full".into());
    changed.date_added = 123;
    changed.source_url = Some("https://example.com/book".into());
    changed.is_new = false;
    changed.lrr_id = Some("legacy-id".into());
    let repl = vec![ops[1].clone()];
    assert_eq!(s.save_archive(Some(id), &changed, &repl).unwrap(), id);
    assert_eq!(s.find_by_path(&orig.path).unwrap(), None);
    assert_eq!(s.find_by_path(&changed.path).unwrap(), Some(id));
    let up = get(&s, id);
    assert_eq!((up.metadata, up.page_count), (changed.clone(), 1));
    assert_eq!(s.pages(id).unwrap(), repl);

    s.save_archive(Some(id), &orig, &ops).unwrap();
    let sql = "CREATE TRIGGER r1 BEFORE INSERT ON page_list WHEN length(NEW.pages)>200 BEGIN SELECT RAISE(ABORT,'f'); END;
               CREATE TRIGGER r2 BEFORE UPDATE ON page_list WHEN length(NEW.pages)>200 BEGIN SELECT RAISE(ABORT,'f'); END;";
    open_connection(&path).unwrap().execute_batch(sql).unwrap();
    let mut big = pages();
    big[1].entry_name = "长".repeat(100);
    assert!(s.save_archive(Some(id), &changed, &big).is_err());
    assert_eq!(get(&s, id).metadata, orig);
    assert_eq!(s.pages(id).unwrap(), ops);
    assert_eq!(s.find_by_path(&changed.path).unwrap(), None);
    assert!(s.save_archive(None, &changed, &big).is_err());
    assert_eq!(s.find_by_path(&changed.path).unwrap(), None);

    assert!(s.save_archive(None, &orig, &[]).is_err());
    let second = s.save_archive(None, &changed, &[]).unwrap();
    assert!(s.save_archive(Some(id), &changed, &[]).is_err());
    assert_eq!(s.pages(id).unwrap(), ops);
    let nf = s.save_archive(Some(second + 10), &metadata("m.cbz"), &[]);
    assert!(matches!(nf, Err(Error::ArchiveNotFound(m)) if m == second + 10));
    let conn = open_connection(&path).unwrap();
    conn.execute("DELETE FROM archive WHERE id=?1", [second])
        .unwrap();
    let nf = s.save_archive(Some(second), &changed, &[]);
    assert!(matches!(nf, Err(Error::ArchiveNotFound(m)) if m == second));
    assert!(s.save_archive(None, &changed, &[]).unwrap() > second);
}

#[test]
fn content_hashes_and_archive_edits() {
    let mut s = Store::open(":memory:").unwrap();
    let mut hashed = metadata("hashed.cbz");
    hashed.content_hash = Some("done".into());
    s.save_archive(None, &hashed, &[]).unwrap();
    let ids = [
        save(&mut s, "a.cbz", &[]),
        save(&mut s, "b.cbz", &[]),
        save(&mut s, "c.cbz", &[]),
    ];
    assert_eq!(s.unhashed_count().unwrap(), 3);
    let first = s.missing_content_hashes(0, 2).unwrap();
    let rest = s.missing_content_hashes(first[1].id, 2).unwrap();
    assert_eq!(first.iter().map(|e| e.id).collect::<Vec<_>>(), ids[..2]);
    assert_eq!(rest.iter().map(|e| e.id).collect::<Vec<_>>(), ids[2..]);

    let mut changed = metadata("b.cbz");
    changed.mtime += 1;
    s.save_archive(Some(ids[1]), &changed, &[]).unwrap();
    assert!(s.set_content_hash(&first[0], "hash-a").unwrap());
    assert!(!s.set_content_hash(&first[1], "hash-b").unwrap());
    s.write(|w| w.set_copy_stamp(ids[2], Some(123))).unwrap();
    assert!(!s.set_content_hash(&rest[0], "hash-c").unwrap());
    assert!(!s.set_content_hash(&first[0], "again").unwrap());
    assert_eq!(s.unhashed_count().unwrap(), 2);
    assert_eq!(
        get(&s, ids[0]).metadata.content_hash.as_deref(),
        Some("hash-a")
    );
    assert_eq!(get(&s, ids[1]).metadata.content_hash, None);

    s.write(|w| w.edit_archive(ids[0], Some("新标题"), None))
        .unwrap();
    let a = get(&s, ids[0]);
    assert_eq!(
        (a.metadata.title.as_str(), a.metadata.summary.as_str()),
        ("新标题", "测试摘要")
    );
    s.write(|w| w.edit_archive(ids[0], None, Some(""))).unwrap();
    assert_eq!(get(&s, ids[0]).metadata.summary, "");
    let miss = s.write(|w| w.edit_archive(9999, Some("x"), None));
    assert!(matches!(miss, Err(Error::ArchiveNotFound(_))));
}

#[test]
fn tag_normalization_atomicity_renaming_pruning_and_deletion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shuku.sqlite");
    let mut s = Store::open(&path).unwrap();
    let one = save(&mut s, "one.cbz", &pages());
    let two = save(&mut s, "two.cbz", &[]);

    let init = [
        tag("Artist", "ÄLPHA"),
        tag("artist", "älpha"),
        tag("", "独立"),
    ];
    s.replace_tags(one, &init).unwrap();
    let orig = vec![tag("Artist", "ÄLPHA"), tag("", "独立")];
    assert_eq!(get(&s, one).tags, orig);
    s.replace_tags(two, &[tag("ARTIST", "ÄLPHA")]).unwrap();
    assert_eq!(get(&s, two).tags, [tag("Artist", "ÄLPHA")]);

    let conn = open_connection(&path).unwrap();
    let trig = "CREATE TRIGGER r BEFORE INSERT ON tag WHEN NEW.full='reject' BEGIN SELECT RAISE(ABORT,'f'); END;";
    conn.execute_batch(trig).unwrap();
    let bad = [tag("", "temporary"), tag("", "reject")];
    assert!(s.replace_tags(one, &bad).is_err());
    assert_eq!(get(&s, one).tags, orig);
    let q = "SELECT count(*) FROM tag WHERE full='temporary'";
    assert_eq!(conn.query_row(q, [], |r| r.get::<_, i64>(0)).unwrap(), 0);

    s.write(|w| {
        w.add_tags(one, &[tag("artist", "älpha"), tag("language", "中文")])?;
        w.remove_tags(one, &[tag("", "独立"), tag("", "absent")])
    })
    .unwrap();
    assert_eq!(
        get(&s, one).tags,
        [tag("Artist", "ÄLPHA"), tag("language", "中文")]
    );
    assert_eq!(tag_names(&s), ["artist:älpha", "language:中文"]);
    s.write(|w| w.remove_tags(one, &[tag("artist", "älpha")]))
        .unwrap();
    assert_eq!(tag_names(&s), ["artist:älpha", "language:中文"]);
    s.replace_tags(two, &[]).unwrap();
    assert_eq!(tag_names(&s), ["language:中文"]);
    let nf = s.write(|w| w.add_tags(two + 9, &[tag("", "x")]));
    assert!(matches!(nf, Err(Error::ArchiveNotFound(_))));
    let nf = s.replace_tags(two + 9, &[tag("", "x")]);
    assert!(matches!(nf, Err(Error::ArchiveNotFound(_))));

    s.replace_tags(one, &[tag("artist", "alpha"), tag("artist", "alfa")])
        .unwrap();
    s.replace_tags(two, &[tag("artist", "alfa")]).unwrap();
    let mut tank = LrrTankoubon {
        lrr_id: "TANK_1".into(),
        name: "合集".into(),
        summary: String::new(),
        tags: vec![tag("artist", "alfa"), tag("series", "orphan")],
        archives: vec![],
    };
    s.import_lrr_tankoubon(&tank).unwrap();
    let uses = s
        .write(|w| w.rename_tag(&tag("artist", "ALFA"), &tag("artist", "alpha")))
        .unwrap();
    assert_eq!(uses, 2);
    assert_eq!(get(&s, one).tags, [tag("artist", "alpha")]);
    assert_eq!(get(&s, two).tags, [tag("artist", "alpha")]);
    let nf = s.write(|w| w.rename_tag(&tag("artist", "alfa"), &tag("artist", "x")));
    assert!(matches!(nf, Err(Error::TagNotFound(n)) if n == "artist:alfa"));
    s.write(|w| {
        w.rename_tag(&tag("artist", "alpha"), &tag("series", "Bar"))?;
        w.rename_tag(&tag("series", "bar"), &tag("series", "BAR"))
    })
    .unwrap();
    assert_eq!(get(&s, one).tags, [tag("series", "BAR")]);

    // INV-S3: 更新 Tankoubon 清空标签后，独有标签必须清理。
    tank.tags.clear();
    s.import_lrr_tankoubon(&tank).unwrap();
    assert_eq!(tag_names(&s), ["series:bar"]);

    s.replace_tags(one, &[tag("artist", "shared"), tag("", "only")])
        .unwrap();
    s.replace_tags(two, &[tag("artist", "shared")]).unwrap();
    s.write_progress(one, 1, 1000).unwrap();
    let cat = s
        .write(|w| {
            let c = w.create_category("收藏", "", false)?;
            w.set_category_member(c, one, true)?;
            w.set_category_member(c, two, true)?;
            Ok::<_, Error>(c)
        })
        .unwrap();
    s.write(|w| w.delete_archive(one)).unwrap();
    assert!(s.archive(one).unwrap().is_none());
    assert!(s.archive_with_pages(one).unwrap().is_none());
    assert_eq!(s.find_by_path("one.cbz").unwrap(), None);
    assert!(!s.progress().unwrap().contains_key(&one));
    let cats = s.categories().unwrap();
    assert_eq!((cats[0].id, cats[0].archives.as_slice()), (cat, &[two][..]));
    assert_eq!(tag_names(&s), ["artist:shared"]);
    let nf = s.write(|w| w.delete_archive(one));
    assert!(matches!(nf, Err(Error::ArchiveNotFound(_))));
    assert!(save(&mut s, "one.cbz", &pages()) > two);
}

#[test]
fn categories_and_metadata_queue_and_candidates() {
    let (mut s, one, two) = store_with_two();
    let (fav, dyn_c) = s
        .write(|w| {
            let a = w.create_category("收藏", "", false)?;
            let b = w.create_category("作者", "artist:某某", false)?;
            Ok::<_, Error>((a, b))
        })
        .unwrap();
    let added = s
        .write(|w| {
            let a = w.set_category_member(fav, two, true)?;
            let b = w.set_category_member(fav, one, true)?;
            let c = w.set_category_member(fav, one, true)?;
            Ok::<_, Error>([a, b, c])
        })
        .unwrap();
    assert_eq!(added, [true, true, false]);
    assert_eq!(s.archive_categories(one).unwrap(), [fav]);
    let fav_c = s
        .categories()
        .unwrap()
        .into_iter()
        .find(|c| c.id == fav)
        .unwrap();
    assert_eq!(fav_c.archives, [one, two]);
    let rem = s
        .write(|w| {
            let a = w.set_category_member(fav, one, false)?;
            let b = w.set_category_member(fav, one, false)?;
            Ok::<_, Error>([a, b])
        })
        .unwrap();
    assert_eq!(rem, [true, false]);
    assert!(s.archive_categories(one).unwrap().is_empty());
    let e = s.write(|w| w.set_category_member(dyn_c, one, true));
    assert!(matches!(e, Err(Error::DynamicCategory(id)) if id == dyn_c));
    let e = s.write(|w| w.set_category_member(fav, one + 100, true));
    assert!(matches!(e, Err(Error::ArchiveNotFound(_))));
    let e = s.write(|w| w.set_category_member(dyn_c + 100, one, true));
    assert!(matches!(e, Err(Error::CategoryNotFound(_))));

    s.write(|w| {
        w.set_category_member(fav, one, true)?;
        w.update_category(fav, Some("最爱"), None, Some(true))?;
        w.update_category(dyn_c, None, Some("artist:别人"), None)
    })
    .unwrap();
    let cats = s.categories().unwrap();
    let sum: Vec<_> = cats
        .iter()
        .map(|c| (c.id, c.name.as_str(), c.search.as_str(), c.pinned))
        .collect();
    assert_eq!(
        sum,
        [
            (fav, "最爱", "", true),
            (dyn_c, "作者", "artist:别人", false)
        ]
    );
    for (id, q) in [(fav, "artist:某某"), (dyn_c, "")] {
        let e = s.write(|w| w.update_category(id, None, Some(q), None));
        assert!(matches!(e, Err(Error::CategoryKindChange(_))));
    }
    let e = s.write(|w| w.update_category(dyn_c + 100, Some("x"), None, None));
    assert!(matches!(e, Err(Error::CategoryNotFound(_))));
    s.write(|w| w.delete_category(fav)).unwrap();
    assert!(s.archive_categories(one).unwrap().is_empty());
    assert!(s.archive(one).unwrap().is_some());
    let e = s.write(|w| w.delete_category(fav));
    assert!(matches!(e, Err(Error::CategoryNotFound(_))));

    s.write(|w| {
        w.queue_metadata(two, "ehentai")?;
        w.queue_metadata(one, "ehentai")?;
        w.queue_metadata(two, "ehentai")?;
        w.queue_metadata(two, "bangumi")
    })
    .unwrap();
    assert!(s.write(|w| w.queue_metadata(999, "ehentai")).is_err());
    assert_eq!(
        s.metadata_queue_counts().unwrap(),
        [("bangumi".into(), 1), ("ehentai".into(), 2)]
    );
    assert_eq!(s.next_queued_metadata("ehentai").unwrap(), Some(one));
    assert_eq!(s.next_queued_metadata("bangumi").unwrap(), Some(two));
    assert_eq!(s.next_queued_metadata("anilist").unwrap(), None);
    let q = s.metadata_queue(None, Some((two, "bangumi")), 10).unwrap();
    assert_eq!(q, [(two, "ehentai".into())]);
    assert_eq!(
        s.metadata_queue(Some("ehentai"), None, 1).unwrap(),
        [(one, "ehentai".into())]
    );
    let deq = s
        .write(|w| {
            Ok::<_, Error>([
                w.dequeue_metadata(one, "ehentai")?,
                w.dequeue_metadata(one, "ehentai")?,
            ])
        })
        .unwrap();
    assert_eq!(deq, [true, false]);
    assert_eq!(
        s.write(|w| w.clear_metadata_queue(Some("ehentai")))
            .unwrap(),
        1
    );
    assert_eq!(s.write(|w| w.clear_metadata_queue(None)).unwrap(), 1);
    assert!(s.metadata_queue_counts().unwrap().is_empty());

    // 清空再入队分配更大的单调版本号，旧版本号条件出队不得误删新入队记录。
    s.write(|w| w.queue_metadata(one, "ehentai")).unwrap();
    let (qid, v1) = s.next_queued_metadata_entry("ehentai").unwrap().unwrap();
    assert_eq!(qid, one);
    s.write(|w| {
        w.clear_metadata_queue(Some("ehentai"))?;
        w.queue_metadata(one, "ehentai")
    })
    .unwrap();
    let (_, v2) = s.next_queued_metadata_entry("ehentai").unwrap().unwrap();
    assert!(v2 > v1);
    assert!(
        !s.write(|w| w.dequeue_metadata_version(one, "ehentai", v1))
            .unwrap()
    );
    assert_eq!(
        s.next_queued_metadata_entry("ehentai").unwrap(),
        Some((one, v2))
    );
    assert!(
        s.write(|w| w.dequeue_metadata_version(one, "ehentai", v2))
            .unwrap()
    );
    assert!(s.metadata_queue_counts().unwrap().is_empty());

    s.write(|w| {
        w.save_metadata_candidate(one, "bangumi", r#"{"tags":[]}"#, 10)?;
        w.save_metadata_candidate(two, "anilist", "{}", 20)?;
        w.save_metadata_candidate(one, "bangumi", r#"{"title":"a"}"#, 30)
    })
    .unwrap();
    let saved = s.metadata_candidate(one, "bangumi").unwrap().unwrap();
    assert_eq!(
        (saved.found.as_str(), saved.fetched_at),
        (r#"{"title":"a"}"#, 30)
    );
    assert_eq!(
        s.metadata_candidate_counts().unwrap(),
        [("anilist".into(), 1), ("bangumi".into(), 1)]
    );
    let listed = s
        .metadata_candidates(None, Some((one, "bangumi")), 10)
        .unwrap();
    assert_eq!((listed.len(), listed[0].archive_id), (1, two));
    let upd = s
        .write(|w| {
            let a = w.update_metadata_candidate(one, "bangumi", r#"{"title":"b"}"#)?;
            let b = w.update_metadata_candidate(one, "anilist", "{}")?;
            Ok::<_, Error>([a, b])
        })
        .unwrap();
    assert_eq!(upd, [true, false]);
    let taken = s
        .write(|w| w.take_metadata_candidate(one, "bangumi"))
        .unwrap()
        .unwrap();
    assert_eq!(
        (taken.found.as_str(), taken.fetched_at),
        (r#"{"title":"b"}"#, 30)
    );
    assert_eq!(
        s.write(|w| w.take_metadata_candidate(one, "bangumi"))
            .unwrap(),
        None
    );
}
