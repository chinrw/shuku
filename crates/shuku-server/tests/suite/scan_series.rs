use super::{Env, Fixture, arr, item_titles, restarted};
use axum::http::StatusCode as S;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    time::{Duration, SystemTime},
};

async fn issues_total(e: &Env, kind: &str) -> Value {
    e.j("/api/admin/issues").await[kind]["total"].clone()
}
async fn sg(e: &Env) -> Value {
    e.search("group=series").await
}
async fn sg_id(e: &Env) -> Value {
    sg(e).await["items"][0]["series"]["id"].clone()
}
fn add_xml_pages(f: &Fixture, path: &str, pages: usize, series: &str, num: u32) {
    f.archive_with_pages(path, pages);
    f.add_xml(
        path,
        &format!("<ComicInfo><Series>{series}</Series><Number>{num}</Number></ComicInfo>"),
    );
}
async fn boot_ci(f: Fixture) -> Env {
    let e = f.boot().await;
    e.set("metadata", json!({"comicinfo": {"auto": true}}))
        .await;
    e.scan().await;
    e
}

#[tokio::test]
async fn scan_directory_validation_and_mtime_changes() {
    let f = Fixture::new();
    f.archive("book.cbz", 80, 120);
    let mut cfg = f.config.clone();
    cfg.content_dir = cfg.content_dir.join("book.cbz");
    assert!(shuku_server::App::open(cfg).await.is_err() && !f.config.data_dir.exists());
    let e = f.boot_scan().await;
    e.set_mtime("book.cbz", 1_700_000_000);
    let r = e.scan().await;
    assert_eq!((r.updated, r.unchanged), (1, 0));

    let f2 = Fixture::new();
    let mut cfg2 = f2.config.clone();
    cfg2.data_dir = cfg2.content_dir.join("nested/data");
    assert!(shuku_server::App::open(cfg2.clone()).await.is_err() && !f2.p("nested").exists());
    cfg2.data_dir = f2.root.path().to_owned();
    assert!(shuku_server::App::open(cfg2).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn scan_unix_symlinks_and_unreadable_dirs() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let f = Fixture::new();
    f.archive("book.cbz", 80, 120);
    symlink(f.p("book.cbz"), f.p("alias.cbz")).unwrap();
    symlink(&f.config.content_dir, f.p("loop")).unwrap();
    let e = f.boot().await;
    assert_eq!(e.scan().await.added, 1);
    let (orig, held) = (e.indexed(), e.app.index());
    let away = e.root.path().join("away.cbz");
    fs::rename(e.p("book.cbz"), &away).unwrap();
    e.scan().await;
    let a2 = e.f.app().await;
    assert!(e.indexed().is_empty());
    assert!(
        a2.index()
            .search(&Default::default())
            .unwrap()
            .ids
            .is_empty()
    );
    drop(a2);
    fs::rename(&away, e.p("returned.cbz")).unwrap();
    assert_eq!(e.scan().await.moved, 1);
    assert_eq!(e.indexed(), orig);
    e.archive("second.cbz", 90, 130);
    e.scan().await;
    assert_eq!(held.search(&Default::default()).unwrap().total, 1);
    assert_eq!(e.indexed().len(), 2);

    let (e, _) = Env::scanned(&["book.cbz", "private/hidden.cbz"]).await;
    let private = e.p("private");
    let copy = e.root.path().join("copy.cbz");
    fs::copy(private.join("hidden.cbz"), &copy).unwrap();
    e.mv("private/hidden.cbz", "private/renamed.cbz");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o111)).unwrap();
    if fs::read_dir(&private).is_ok() {
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).unwrap();
    } else {
        fs::rename(&copy, e.p("copy.cbz")).unwrap();
        let r = e.app.scan().await;
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).unwrap();
        let r = r.unwrap();
        assert_eq!((r.added, r.moved, r.unchanged, r.failed), (1, 0, 1, 1));
        assert_eq!(e.indexed().len(), 3);
    }

    let (e, ids) = Env::scanned(&["book.cbz"]).await;
    let book = e.p("book.cbz");
    e.rm("book.cbz");
    symlink(&book, &book).unwrap();
    assert_eq!(e.scan().await.failed, 0);
    assert!(e.store().archive(ids[0]).unwrap().unwrap().missing);
    e.ds(&format!("/api/archives/{}", ids[0]), S::NO_CONTENT)
        .await;
    let content = &e.config.content_dir;
    fs::set_permissions(content, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(content).is_ok() {
        fs::set_permissions(content, fs::Permissions::from_mode(0o755)).unwrap();
    } else {
        let res = e.app.scan().await;
        fs::set_permissions(content, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(res.is_err());
    }
}

#[tokio::test]
async fn scan_missing_restore_and_dir_to_zip_move_preserve_progress() {
    let (e, ids) = Env::scanned(&["book.cbz", "kept.cbz"]).await;
    let (book, kept) = (ids[0], ids[1]);
    let mut store = e.store();
    store.write_progress(kept, 1, 100).unwrap();
    store.write_progress(book, 1, 200).unwrap();

    let away = e.root.path().join("away.cbz");
    fs::rename(e.p("book.cbz"), &away).unwrap();
    e.scan().await;
    chk!(e.book(book).await; "missing" => true, "progress.page" => 1);
    assert_eq!(e.j("/api/recent?limit=1").await["items"][0]["id"], kept);

    let kept_away = e.root.path().join("kept.cbz");
    fs::rename(e.p("kept.cbz"), &kept_away).unwrap();
    assert!(e.app.scan().await.is_err());
    assert_eq!(e.indexed(), [kept]);
    chk!(e.j("/api/admin/issues").await; "missing.total" => 1, "missing.items.0.id" => book);

    fs::rename(kept_away, e.p("kept.cbz")).unwrap();
    let meta = away.metadata().unwrap();
    let partial = File::create(e.p("book.cbz")).unwrap();
    partial.set_len(meta.len()).unwrap();
    partial.set_modified(meta.modified().unwrap()).unwrap();
    drop(partial);
    assert_eq!(e.scan().await.failed, 1);
    assert!(store.archive(book).unwrap().unwrap().missing);
    assert_eq!(e.indexed(), [kept]);
    e.rm("book.cbz");
    fs::rename(away, e.p("book.cbz")).unwrap();
    assert_eq!(e.scan().await.unchanged, 2);
    chk!(e.j("/api/recent?limit=1").await; "items.0.id" => book, "items.0.progress.page" => 1);

    let (e, ids) = Env::scanned(&["book.zip/book.zip"]).await;
    let id = ids[0];
    let mut store = e.store();
    // 2-page test archive (0..=1), last page is index 1 (INV-S6)
    store.write_progress(id, 1, 1000).unwrap();
    let cat = e.create_cat(json!({"name": "收藏"})).await;
    e.call(
        "PUT",
        &format!("/api/categories/{cat}/archives/{id}"),
        S::NO_CONTENT,
    )
    .await;
    let moved = e.root.path().join("moved.zip");
    fs::rename(e.p("book.zip/book.zip"), &moved).unwrap();
    fs::remove_dir(e.p("book.zip")).unwrap();
    fs::rename(moved, e.p("book.zip")).unwrap();
    let r = e.scan().await;
    assert_eq!((r.added, r.moved, r.failed), (0, 1, 0));
    assert_eq!(e.indexed(), [id]);
    let a = e.arch("book.zip");
    assert_eq!(a.metadata.path, "book.zip");
    assert_eq!(a.progress.unwrap().page, 1);
    assert_eq!(store.archive_categories(id).unwrap(), [cat]);
}

#[tokio::test]
async fn scan_nested_edits_lrr_mtime_and_hidden() {
    let f = Fixture::new();
    f.archive("nested/漫画 2.cbz", 800, 1200);
    f.write_raw("unsupported.rar", b"Rar!test");
    f.write_raw("broken.cbz", b"PK\x03\x04broken");
    let e = f.boot().await;
    assert!(e.indexed().is_empty());
    let r = e.scan().await;
    assert_eq!((r.added, r.skipped, r.failed), (1, 1, 1));
    let id = e.indexed()[0];
    let mut store = e.store();
    let orig = store.archive(id).unwrap().unwrap();
    assert_eq!(orig.metadata.title, "漫画 2");
    assert_eq!(
        (orig.page_count, orig.metadata.content_hash.is_none()),
        (2, true)
    );
    let pages = store.pages(id).unwrap();
    assert_eq!(pages[0].entry_name, "2.png");
    assert_eq!((pages[0].width, pages[0].height), (800, 1200));

    e.set_tags(id, &[("artist", "某某")]);
    store.write_progress(id, 1, 2000).unwrap();
    let mut meta = orig.metadata.clone();
    (meta.title, meta.summary) = ("人工标题".into(), "保留摘要".into());
    store.save_archive(Some(id), &meta, &pages).unwrap();
    let u = e.scan().await;
    assert_eq!((u.added, u.updated, u.unchanged), (0, 0, 1));

    e.mv("nested/漫画 2.cbz", "renamed.cbz");
    let m = e.scan().await;
    assert_eq!((m.added, m.moved), (0, 1));
    assert_eq!(e.find("renamed.cbz"), Some(id));
    e.archive("renamed.cbz", 900, 1300);
    assert_eq!(e.scan().await.updated, 1);
    let a = e.arch("renamed.cbz");
    assert_eq!(a.metadata.title, "人工标题");
    assert_eq!(a.metadata.summary, "保留摘要");
    assert_eq!(a.tags[0].value, "某某");
    assert_eq!(a.progress.unwrap().page, 1);
    assert_ne!(a.metadata.quick_hash, orig.metadata.quick_hash);
    assert_eq!(store.pages(id).unwrap()[0].width, 900);
    e.cp("renamed.cbz", "copy.cbz");
    assert_eq!(e.scan().await.added, 1);
    assert_eq!(restarted(e).await.indexed().len(), 2);

    let f = Fixture::new();
    f.archive("sub/staged.cbz", 80, 120);
    f.archive("plain.cbz", 80, 120);
    let (lrr_id, t) = ("a".repeat(40), [("artist", "Alpha")]);
    let da = Some(1_600_000_000);
    f.stage_lrr(
        "sub/staged.cbz",
        &lrr_id,
        "LRR 的标题",
        &t,
        da,
        Some((1, 1_700_000_000_000)),
    );
    let e = f.boot().await;
    assert_eq!(e.scan().await.added, 2);
    let staged = e.id("sub/staged.cbz");
    let a = e.arch("sub/staged.cbz");
    assert_eq!(a.metadata.title, "LRR 的标题");
    assert_eq!(
        (a.metadata.date_added, a.metadata.is_new),
        (1_600_000_000, false)
    );
    assert_eq!(a.progress.unwrap().page, 1);
    assert_eq!(e.store().lrr_pending_count().unwrap(), 0);
    assert_eq!(e.arch("plain.cbz").metadata.title, "plain");
    let q = shuku_index::parse_query("artist:alpha").unwrap().query;
    assert_eq!(e.app.index().search(&q).unwrap().ids, [staged]);

    let f = Fixture::new();
    f.archive("book.cbz", 80, 120);
    f.archive(".partial/download.cbz", 80, 120);
    let png = f.archive("sub/.hidden.cbz", 80, 120);
    f.folder(".partial/pictures", &[("1.png", &png)]);
    let e = f.boot().await;
    let r = e.scan().await;
    assert_eq!((r.added, r.failed, r.skipped), (1, 0, 0));
    let sh = e.set("scan", json!({"scan_hidden": true})).await;
    chk!(sh; "watch" => true, "scan_hidden" => true, "scan_interval_hours" => 0, "extra_skip" => [], "series_from_top_dir" => false);
    let r = e.scan().await;
    assert_eq!((r.added, r.unchanged), (3, 1));
    let sc2 = json!({"scan_hidden": false, "scan_interval_hours": 24});
    e.set("scan", sc2).await;
    e.cp(".partial/download.cbz", "copy.cbz");
    e.folder("pictures", &[("1.png", &png)]);
    let r = e.scan().await;
    assert_eq!((r.added, r.moved), (2, 0));
    assert!(e.find(".partial/download.cbz").is_some() && e.find(".partial/pictures").is_some());
    chk!(restarted(e).await.j("/api/admin/settings/scan").await; "watch" => true, "scan_hidden" => false, "scan_interval_hours" => 24, "extra_skip" => [], "series_from_top_dir" => false);

    let f = Fixture::new();
    f.archive("old.cbz", 80, 120);
    f.archive("future.cbz", 80, 120);
    f.set_mtime("old.cbz", 1_500_000_000);
    f.set_mtime("future.cbz", 4_000_000_000);
    let e = f.boot_scan().await;
    assert_eq!(e.arch("old.cbz").metadata.date_added, 1_500_000_000);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!((now - 60..=now).contains(&e.arch("future.cbz").metadata.date_added));
}

#[tokio::test]
async fn scan_loose_folders_image_named_zips_and_extra_skip() {
    let f = Fixture::new();
    let png = f.archive("zipped.cbz", 30, 40);
    let files = [
        ("10.png", png.as_slice()),
        ("2.png", &png),
        ("notes.txt", "不是页面".as_bytes()),
    ];
    f.folder("books/Mr.Smith", &files);
    f.write_raw("loose.png", &png);
    let e = f.boot().await;
    let r = e.scan().await;
    assert_eq!((r.added, r.skipped, r.failed), (2, 2, 0));
    let store = e.store();
    let id = e.id("books/Mr.Smith");
    let (archive, pages) = store.archive_with_pages(id).unwrap().unwrap();
    assert_eq!(archive.metadata.title, "Mr.Smith");
    let names: Vec<_> = pages.iter().map(|p| p.entry_name.as_str()).collect();
    assert_eq!(names, ["2.png", "10.png"]);
    assert_eq!((pages[0].width, pages[0].height), (30, 40));
    let p1 = e.pages(id).await["pages"][1]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(e.gs(&p1, S::OK).await.bytes, png);
    assert_eq!((e.scan().await.unchanged, e.hash().await.hashed), (2, 2));

    let book = e.p("books/Mr.Smith");
    e.mv("books/Mr.Smith/10.png", "books/Mr.Smith/20.png");
    let dir = File::open(&book).unwrap();
    let bump = |s| {
        dir.set_modified(SystemTime::now() + Duration::from_secs(s))
            .unwrap()
    };
    bump(5);
    assert_eq!(e.scan().await.updated, 1);
    let ps = store.pages(id).unwrap();
    let renamed: Vec<_> = ps.iter().map(|p| p.entry_name.as_str()).collect();
    assert_eq!(renamed, ["2.png", "20.png"]);
    fs::write(book.join("11.png"), &png).unwrap();
    bump(10);
    assert_eq!(e.scan().await.updated, 1);
    e.mv("books/Mr.Smith", "books/Mr. Smith");
    assert_eq!(e.scan().await.moved, 1);
    assert_eq!(e.find("books/Mr. Smith"), Some(id));
    for name in ["2.png", "20.png", "11.png"] {
        e.rm(&format!("books/Mr. Smith/{name}"));
    }
    e.scan().await;
    assert_eq!(
        e.j("/api/admin/issues").await["missing"]["items"][0]["id"],
        id
    );

    let f = Fixture::new();
    f.archive("book.cbz", 30, 40);
    f.mv("book.cbz", "sub/cover.jpg");
    let png = f.archive("other.cbz", 30, 40);
    f.folder("only-hidden", &[(".1.png", &png)]);
    let e = f.boot().await;
    e.set("scan", json!({"scan_hidden": true})).await;
    assert_eq!(e.scan().await.added, 2);
    assert_eq!(e.arch("sub/cover.jpg").page_count, 2);
    assert!(e.find("sub").is_none() && e.find("only-hidden").is_none());

    let f = Fixture::new();
    let png = f.archive("keep.cbz", 30, 40);
    f.archive("@eaDir/thumb.cbz", 30, 40);
    f.archive("downloads/book.zip.part", 30, 40);
    f.write_raw("readme.txt", "说明".as_bytes());
    f.write_raw("movie.mp4", "视频".as_bytes());
    f.cp("keep.cbz", "renamed.bin");
    f.folder("pictures", &[("1.png", &png)]);
    let e = f.boot().await;
    e.set("scan", json!({"extra_skip": ["@eadir", "*.part"]}))
        .await;
    let r = e.scan().await;
    assert_eq!((r.added, r.skipped, r.failed), (2, 3, 0));
    assert_eq!(issues_total(&e, "failed").await, 0);
    e.set("scan", json!({"extra_skip": ["pictures"]})).await;
    e.scan().await;
    assert_eq!(issues_total(&e, "missing").await, 0);

    let f = Fixture::new();
    let png = f.archive("zip.cbz", 30, 40);
    f.mv("zip.cbz", ".book.jpg");
    f.folder("pictures", &[("001.jpg", &png), ("cover.jpg", &png)]);
    let e = f.boot().await;
    let skip_b = json!({"scan_hidden": true, "extra_skip": ["cover.jpg", "*.jpg"]});
    e.set("scan", skip_b).await;
    let r = e.scan().await;
    assert_eq!((r.added, r.failed), (2, 0));
    assert!(e.find(".book.jpg").is_some());
    assert_eq!(e.arch("pictures").page_count, 2);
    e.scan().await;
    assert_eq!(issues_total(&e, "missing").await, 0);
    let zip = e.id(".book.jpg");
    e.mv(".book.jpg", "book.cbz");
    assert_eq!(e.scan().await.moved, 1);
    assert_eq!(e.find("book.cbz"), Some(zip));

    let f = Fixture::new();
    let png = Fixture::png_bytes(30, 40);
    f.folder("cover.jpg", &[("1.png", &png)]);
    let e = f.boot_scan().await;
    let id = e.id("cover.jpg");
    e.set("scan", json!({"extra_skip": ["cover.jpg"]})).await;
    e.mv("cover.jpg", "other");
    let r = e.scan().await;
    assert_eq!((r.added, r.moved), (1, 0));
    assert_eq!(e.find("cover.jpg"), Some(id));
    assert_eq!(issues_total(&e, "missing").await, 0);
}

#[tokio::test]
async fn series_grouping_navigation_decimals_and_missing_volumes() {
    let f = Fixture::new();
    let png = f.archive("单本.cbz", 3, 4);
    for vol in ["VOL_1", "VOL_2", "VOL_10"] {
        f.folder(&format!("漫画/朱丽叶/{vol}"), &[("001.png", &png)]);
    }
    for name in [
        "散本/08/术士 第2卷.zip",
        "散本/08/术士 第1卷.zip",
        "散本/08/[作者] 故事 Vol.2.zip",
    ] {
        f.archive_with_pages(name, 1);
    }
    let e = f.boot().await;
    assert_eq!(
        (
            e.scan().await.added,
            e.search("").await["total"].as_u64().unwrap()
        ),
        (7, 7)
    );
    let grouped = sg(&e).await;
    assert_eq!(grouped["total"], 4);
    assert_eq!(
        item_titles(&grouped),
        ["[作者] 故事 Vol.2", "单本", "术士 第1卷", "朱丽叶 第1卷"]
    );
    let items = arr(&grouped, "items");
    assert_eq!(items[0]["series"], Value::Null);
    let juliet = &items[3]["series"];
    chk!(juliet; "name" => "朱丽叶", "volume" => 1, "volumes" => 3, "unit" => "volume");
    assert_eq!(
        e.titles("group=series&q=%E7%AC%AC2%E5%8D%B7").await,
        ["术士 第2卷", "朱丽叶 第2卷"]
    );
    let series = e.j(&format!("/api/series/{}", juliet["id"])).await;
    chk!(series; "name" => "朱丽叶", "unit" => "volume");
    assert_eq!(
        item_titles(&series),
        ["朱丽叶 第1卷", "朱丽叶 第2卷", "朱丽叶 第10卷"]
    );
    let vols: Vec<_> = arr(&series, "items")
        .iter()
        .map(|i| i["id"].as_i64().unwrap())
        .collect();
    chk!(e.book(vols[1]).await; "series.previous" => (vols[0]), "series.next" => (vols[2]), "series.unit" => "volume");
    assert_eq!(e.book(vols[2]).await["series"]["next"], Value::Null);
    assert_eq!(
        e.book(items[0]["id"].as_i64().unwrap()).await["series"],
        Value::Null
    );
    e.gs("/api/series/999", S::NOT_FOUND).await;
    e.gs("/api/search?group=author", S::BAD_REQUEST).await;

    let (e, _) =
        Env::scanned_pages(&[("作品/01.zip", 1), ("作品/02.zip", 2), ("作品/03.zip", 3)]).await;
    e.rm("作品/02.zip");
    e.scan().await;
    let first = sg(&e).await["items"][0].clone();
    chk!(first; "series.volumes" => 2, "series.unit" => null);
    let vols = e.j(&format!("/api/series/{}", first["series"]["id"])).await;
    assert_eq!(item_titles(&vols), ["作品 01", "作品 03"]);
    let fid = first["id"].as_i64().unwrap();
    assert_eq!(e.book(fid).await["series"]["next"], vols["items"][1]["id"]);
    e.rm("作品/03.zip");
    e.scan().await;
    assert!(e.book(fid).await["series"].is_null() && sg(&e).await["items"][0]["series"].is_null());

    let f = Fixture::new();
    f.archive_with_pages("作品/VOL_1.zip", 1);
    f.archive_with_pages("作品/VOL_2.zip", 1);
    let e = f.boot().await;
    let rx = json!({"filename": {"auto": true, "regex": "^(?<artist>[A-Z]+) \\d+$"}});
    e.set("metadata", rx).await;
    e.scan().await;
    let page = e.search("").await;
    assert_eq!(item_titles(&page), ["作品 第1卷", "作品 第2卷"]);
    let d = e.book(page["items"][0]["id"].as_i64().unwrap()).await;
    assert_eq!(
        d["tags"],
        json!([{"namespace": "artist", "values": ["VOL"]}])
    );

    let f = Fixture::new();
    for (i, name) in [
        "番外1",
        "第11話",
        "第10.2話",
        "番外",
        "第10話_試看",
        "第01話",
    ]
    .iter()
    .enumerate()
    {
        f.archive_with_pages(&format!("影之实力者/{name}.zip"), i + 1);
    }
    let e = f.boot_scan().await;
    let grouped = sg(&e).await;
    assert_eq!(grouped["total"], 1);
    let first = &grouped["items"][0]["series"];
    chk!(first; "volume" => 1, "unit" => "chapter");
    let exp = [
        "影之实力者 第01話",
        "影之实力者 第10話_試看",
        "影之实力者 第10.2話",
        "影之实力者 第11話",
        "影之实力者 番外",
        "影之实力者 番外1",
    ];
    let ch_series = e.j(&format!("/api/series/{}", first["id"])).await;
    assert_eq!(ch_series["unit"], "chapter");
    assert_eq!(item_titles(&ch_series), exp);
    let vol = &e.search("q=10.2").await["items"][0]["series"]["volume"];
    assert_eq!(*vol, json!(10.2));
}

#[tokio::test]
async fn series_units_for_chapters_unnumbered_mixed_and_preexisting_db() {
    let f = Fixture::new();
    let png = Fixture::png_bytes(4, 6);
    for n in 1..=11 {
        f.folder(&format!("新作品/第{n:02}话"), &[("001.png", &png)]);
    }
    for n in 1..=3 {
        f.folder(&format!("姐姐作品/{n:04}_1.姐姐{n}"), &[("001.png", &png)]);
    }
    for name in ["VOL_1", "VOL_2", "第15话", "第16话"] {
        f.folder(&format!("混排作品/{name}"), &[("001.png", &png)]);
    }
    let e = f.boot().await;
    e.set("scan", json!({"series_from_top_dir": true})).await;
    e.scan().await;

    let grouped = sg(&e).await;
    assert_eq!(grouped["total"], 3);
    let by_name = |name: &str| {
        arr(&grouped, "items")
            .iter()
            .find(|i| i["series"]["name"] == name)
            .unwrap()
            .clone()
    };
    let chapters = by_name("新作品");
    let unnumbered = by_name("姐姐作品");
    let mixed = by_name("混排作品");
    chk!(chapters; "series.volumes" => 11, "series.unit" => "chapter");
    chk!(unnumbered; "series.volumes" => 3, "series.unit" => null);
    chk!(mixed; "series.volumes" => 4, "series.unit" => null);
    assert_eq!(
        e.j(&format!("/api/series/{}", chapters["series"]["id"]))
            .await["unit"],
        "chapter"
    );
    assert_eq!(
        e.j(&format!("/api/series/{}", unnumbered["series"]["id"]))
            .await["unit"],
        Value::Null
    );
    assert_eq!(
        e.book(chapters["id"].as_i64().unwrap()).await["series"]["unit"],
        "chapter"
    );
    assert_eq!(
        e.book(unnumbered["id"].as_i64().unwrap()).await["series"]["unit"],
        Value::Null
    );

    // 模拟已入库旧库（未重扫，直接按既有 SQLite 行加载快照），应直接区分话、卷和未知项。
    let pre = Env::new().await;
    pre.sql_batch(
        "BEGIN;
         INSERT INTO series(id,name,key) VALUES
           (10,'老话作','老话作'),
           (11,'老卷作','老卷作'),
           (12,'老杂作','老杂作');
         INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,series_id,volume) VALUES
           (1,'老话作/第01话','老话作 第01话','',1,1,'q',2,1,0,10,1),
           (2,'老话作/第02话','老话作 第02话','',1,1,'q',2,1,0,10,2),
           (3,'老卷作/VOL_1','老卷作 第1卷','',1,1,'q',2,1,0,11,1),
           (4,'老卷作/VOL_2','老卷作 第2卷','',1,1,'q',2,1,0,11,2),
           (5,'老杂作/0001_1.姐姐1','老杂作 0001_1.姐姐1','',1,1,'q',2,1,0,12,20000),
           (6,'老杂作/0002_2.姐姐2','老杂作 0002_2.姐姐2','',1,1,'q',2,1,0,12,20000);
         COMMIT;",
    );
    let pre = restarted(pre).await;
    assert_eq!(pre.j("/api/series/10").await["unit"], "chapter");
    assert_eq!(pre.j("/api/series/11").await["unit"], "volume");
    assert_eq!(pre.j("/api/series/12").await["unit"], Value::Null);
    assert_eq!(pre.book(1).await["series"]["unit"], "chapter");
    assert_eq!(pre.book(3).await["series"]["unit"], "volume");
    assert_eq!(pre.book(5).await["series"]["unit"], Value::Null);
}

#[tokio::test]
async fn unassigned_extras_reuse_the_index_until_a_main_volume_arrives() {
    let (e, _) = Env::scanned(&["作品/番外.cbz", "作品/特典.cbz"]).await;
    let index = e.app.index();
    assert_eq!(e.scan().await.unchanged, 2);
    assert!(std::sync::Arc::ptr_eq(&index, &e.app.index()));

    e.archive_with_pages("作品/01.cbz", 1);
    assert_eq!(e.scan().await.added, 1);
    assert!(!std::sync::Arc::ptr_eq(&index, &e.app.index()));
    chk!(sg(&e).await; "total" => 1, "items.0.series.volumes" => 3);
}

#[tokio::test]
async fn series_moves_keys_and_regrouping() {
    let (e, _) = Env::scanned_pages(&[("漫画/作品/01.zip", 1), ("漫画/作品/02.zip", 2)]).await;
    e.mv("漫画/作品", "已整理/作品");
    assert_eq!(e.scan().await.moved, 2);
    e.archive_with_pages("已整理/作品/03.zip", 3);
    assert_eq!(e.scan().await.added, 1);
    let grouped = sg(&e).await;
    chk!(grouped; "total" => 1, "items.0.series.volumes" => 3);
    let sid = &grouped["items"][0]["series"]["id"];
    assert_eq!(e.s_titles(sid).await, ["作品 01", "作品 02", "作品 03"]);

    let f = Fixture::new();
    for v in 1..=65 {
        f.archive(&format!("作品/{v:03}.zip"), v, 2);
    }
    let e = f.boot_scan().await;
    let id = sg_id(&e).await;
    e.mv("作品", "新位置");
    e.archive("新位置/000.zip", 66, 2);
    let r = e.scan().await;
    assert_eq!((r.added, r.moved), (1, 65));
    chk!(sg(&e).await; "total" => 1, "items.0.series.id" => id, "items.0.series.volumes" => 66);

    let (e, _) =
        Env::scanned_pages(&[("作品/01.zip", 1), ("作品/02.zip", 2), ("作品/03.zip", 3)]).await;
    let id = sg_id(&e).await;
    let away = e.root.path().join("away");
    fs::rename(e.p("作品"), &away).unwrap();
    for folder in ["A", "B"] {
        fs::create_dir(e.p(folder)).unwrap();
    }
    fs::rename(away.join("01.zip"), e.p("A/01.zip")).unwrap();
    assert_eq!(e.scan().await.moved, 1);
    fs::rename(away.join("02.zip"), e.p("A/02.zip")).unwrap();
    fs::rename(away.join("03.zip"), e.p("B/03.zip")).unwrap();
    assert_eq!(e.scan().await.moved, 2);
    e.archive_with_pages("作品/04.zip", 4);
    e.scan().await;
    let exp = ["作品 01", "作品 02", "作品 03", "作品 04"];
    assert_eq!(e.s_titles(&id).await, exp);

    let (e, _) = Env::scanned_pages(&[("作品/01.zip", 1), ("作品/02.zip", 2)]).await;
    let orig = sg_id(&e).await;
    e.mv("作品/01.zip", "暂存/01.zip");
    assert_eq!(e.scan().await.moved, 1);
    e.archive_with_pages("作品/03.zip", 3);
    e.scan().await;
    let exp = ["作品 01", "作品 02", "作品 03"];
    assert_eq!(e.s_titles(&orig).await, exp);
    for name in ["02.zip", "03.zip"] {
        e.mv(&format!("作品/{name}"), &format!("暂存/{name}"));
    }
    assert_eq!(e.scan().await.moved, 2);
    e.archive_with_pages("暂存/04.zip", 4);
    e.scan().await;
    assert_eq!(e.s_titles(&orig).await.len(), 4);

    let (e, _) = Env::scanned_pages(&[("作品/01.zip", 1), ("作品/02.zip", 2)]).await;
    e.sql_batch(
        "UPDATE archive SET series_id = NULL, volume = NULL, title = '01' WHERE path = '作品/01.zip';
         UPDATE archive SET series_id = NULL, volume = NULL, title = '改过的标题' WHERE path = '作品/02.zip'; DELETE FROM series;",
    );
    e.refresh().await;
    assert_eq!(sg(&e).await["total"], 2);
    assert_eq!(e.scan().await.unchanged, 2);
    let grouped = sg(&e).await;
    assert_eq!(grouped["total"], 1);
    let sid = &grouped["items"][0]["series"]["id"];
    assert_eq!(e.s_titles(sid).await, ["作品 01", "改过的标题"]);

    let f = Fixture::new();
    for path in [
        ".hidden/作品/01.zip",
        ".hidden/作品/02.zip",
        "公开/01.zip",
        "公开/02.zip",
    ] {
        f.archive_with_pages(path, 1 + path.len() % 3);
    }
    let e = f.boot().await;
    e.set("scan", json!({"scan_hidden": true})).await;
    e.scan().await;
    e.sql_batch(
        "UPDATE archive SET series_id = NULL, volume = NULL,
            title = replace(replace(path, rtrim(path, replace(path, '/', '')), ''), '.zip', '');
         UPDATE archive SET lrr_id = 'lrr' WHERE path = '公开/01.zip'; DELETE FROM series;",
    );
    e.set("scan", json!({"scan_hidden": false})).await;
    e.scan().await;
    let exp = [
        (".hidden/作品/01.zip".into(), "01".into(), false),
        (".hidden/作品/02.zip".into(), "02".into(), false),
        ("公开/01.zip".into(), "01".into(), true),
        ("公开/02.zip".into(), "公开 02".into(), true),
    ];
    assert_eq!(e.archive_series_rows(), exp);

    let f = Fixture::new();
    let png = f.archive("根目录.zip", 3, 4);
    for (p, n) in [
        ("作品/VOL_1.zip", 1),
        ("作品/VOL_2.zip", 2),
        ("作品/特装版.zip", 3),
    ] {
        f.archive_with_pages(p, n);
    }
    f.folder("单本", &[("001.png", &png)]);
    let e = f.boot_scan().await;
    assert_eq!(sg(&e).await["total"], 4);
    let sid = e.search("q=%E7%AC%AC1%E5%8D%B7").await["items"][0]["series"]["id"].clone();
    e.set("scan", json!({"series_from_top_dir": true})).await;
    e.scan().await;
    let grouped = sg(&e).await;
    assert_eq!(item_titles(&grouped), ["作品 第1卷", "单本", "根目录"]);
    assert_eq!(grouped["items"][0]["series"]["id"], sid);
    let exp = ["作品 第1卷", "作品 第2卷", "作品 特装版"];
    assert_eq!(e.s_titles(&sid).await, exp);
    for item in &arr(&grouped, "items")[1..] {
        assert_eq!(item["series"], Value::Null);
    }

    let (e, _) = Env::scanned_pages(&[("[作者]/番外.zip", 1), ("[作者]/外传.zip", 2)]).await;
    assert_eq!(e.titles("group=series").await, ["外传", "番外"]);
    e.archive_with_pages("[作者]/01.zip", 3);
    e.scan().await;
    let grouped = sg(&e).await;
    assert_eq!(grouped["total"], 1);
    let t = e.s_titles(&grouped["items"][0]["series"]["id"]).await;
    assert_eq!(t, ["[作者] 01", "[作者] 外传", "[作者] 番外"]);
}

#[tokio::test]
async fn series_comicinfo_and_lrr_precedence() {
    let f = Fixture::new();
    for (path, num, pages) in [("a/one.zip", 2, 1), ("b/two.zip", 1, 2)] {
        add_xml_pages(&f, path, pages, "Some Work", num);
    }
    let e = boot_ci(f).await;
    let grouped = sg(&e).await;
    chk!(grouped; "total" => 1, "items.0.series.name" => "Some Work", "items.0.series.unit" => null);
    assert_eq!(
        e.s_titles(&grouped["items"][0]["series"]["id"]).await,
        ["two", "one"]
    );

    let f = Fixture::new();
    for (path, num) in [("旧/01.zip", 1), ("旧/02.zip", 2)] {
        add_xml_pages(&f, path, num as usize, "Some Work", num);
    }
    let e = boot_ci(f).await;
    e.mv("旧", "新");
    assert_eq!(e.scan().await.moved, 2);
    add_xml_pages(&e, "别处/03.zip", 3, "Some Work", 3);
    e.scan().await;
    chk!(sg(&e).await; "total" => 1, "items.0.series.volumes" => 3);

    let (e, _) = Env::scanned_pages(&[("作品/01.zip", 1), ("作品/02.zip", 2)]).await;
    e.set("metadata", json!({"comicinfo": {"auto": true}}))
        .await;
    add_xml_pages(&e, "作品/03.zip", 3, "作品", 3);
    for (path, pages, num) in [("另一部/第01卷.zip", 4, 5), ("另一部/第02卷.zip", 5, 6)] {
        add_xml_pages(&e, path, pages, "另一部", num);
    }
    e.scan().await;
    let grouped = sg(&e).await;
    assert_eq!(grouped["total"], 2);
    chk!(grouped; "items.0.series.name" => "作品", "items.0.series.volumes" => 3, "items.1.series.name" => "另一部", "items.1.series.volumes" => 2);
    assert_eq!(
        e.s_titles(&grouped["items"][1]["series"]["id"]).await,
        ["第01卷", "第02卷"]
    );

    let f = Fixture::new();
    for (path, num) in [("作品/01.zip", 1), ("作品/02.zip", 2)] {
        add_xml_pages(&f, path, num as usize, "Some Work", num);
        f.stage_lrr(
            path,
            &path.repeat(4),
            &format!("LRR {path}"),
            &[],
            None,
            None,
        );
    }
    let e = boot_ci(f).await;
    chk!(sg(&e).await; "total" => 1, "items.0.series.name" => "作品", "items.0.title" => "LRR 作品/01.zip");
}
