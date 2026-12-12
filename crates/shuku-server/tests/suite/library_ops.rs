use super::{Env, Fixture, arr, item_ids, restarted};
use axum::http::StatusCode as S;
use serde_json::json as v;

#[tokio::test]
async fn category_crud_and_flags() {
    let (e, all) = Env::scanned(&["a.cbz", "b.cbz"]).await;
    let fav = e.create_cat(v!({"name": "  收藏  "})).await;
    let member = format!("/api/categories/{fav}/archives/{}", all[1]);
    for _ in 0..2 {
        e.call("PUT", &member, S::NO_CONTENT).await;
    }
    chk!(e.j("/api/categories").await; "categories" => [{"id": fav, "name": "收藏", "pinned": false, "dynamic": false, "count": 1, "bookmark": true, "duplicates": false}]);
    assert_eq!(e.ids(&format!("category={fav}")).await, [all[1]]);
    assert_eq!(e.book(all[1]).await["categories"], v!([fav]));
    e.ds(&member, S::NO_CONTENT).await;
    assert!(e.ids(&format!("category={fav}")).await.is_empty());
    assert_eq!(e.book(all[1]).await["categories"], v!([]));

    let dyn_id = e
        .create_cat(v!({"name": "作者", "search": "artist:alpha"}))
        .await;
    let u = format!("/api/categories/{fav}");
    let p_fav = v!({"name": "最爱", "pinned": true});
    e.ms("PATCH", &u, p_fav, S::NO_CONTENT).await;
    let cats = e.j("/api/categories").await;
    let names: Vec<_> = arr(&cats, "categories")
        .iter()
        .map(|c| (c["name"].clone(), c["pinned"].clone()))
        .collect();
    assert_eq!(names, [(v!("最爱"), v!(true)), (v!("作者"), v!(false))]);
    e.ds(&u, S::NO_CONTENT).await;
    e.ds(&u, S::NOT_FOUND).await;
    assert_eq!(arr(&e.j("/api/categories").await, "categories").len(), 1);
    let dm = format!("/api/categories/{dyn_id}/archives/{}", all[0]);
    e.call("PUT", &dm, S::BAD_REQUEST).await;

    let bad_c = [
        v!({"name": "   "}),
        v!({"name": "字".repeat(101)}),
        v!({"name": "坏语句", "search": "pages:!=20"}),
        v!({"search": "artist:alpha"}),
    ];
    e.bad_bodies("POST", "/api/categories", &bad_c).await;
    let fav2 = e.create_cat(v!({"name": "收藏"})).await;
    let f2u = format!("/api/categories/{fav2}");
    let ps = v!({"search": "artist:alpha"});
    e.ms("PATCH", &f2u, ps, S::BAD_REQUEST).await;
    for (c, a) in [(fav2, all[0] + 100), (fav2 + 100, all[0])] {
        let nf = format!("/api/categories/{c}/archives/{a}");
        e.call("PUT", &nf, S::NOT_FOUND).await;
    }
    let m2 = format!("/api/categories/{fav2}/archives/{}", all[0]);
    e.cross("PUT", &m2, None).await;
    assert!(e.ids(&format!("category={fav2}")).await.is_empty());

    let (e2, _) = Env::scanned(&["a.cbz"]).await;
    for body in [
        v!({"name": "Favorites", "search": "artist:alpha"}),
        v!({"name": "favorites"}),
        v!({"name": "收藏"}),
        v!({"name": "DuplicateArchives"}),
        v!({"name": "DuplicateArchives", "search": "artist:alpha"}),
        v!({"name": "其他"}),
    ] {
        e2.ms("POST", "/api/categories", body, S::CREATED).await;
    }
    let list2 = e2.j("/api/categories").await;
    let cats = arr(&list2, "categories");
    let flag = |name: &str| {
        let c = cats.iter().find(|x| x["name"] == name).unwrap();
        (
            c["bookmark"].as_bool().unwrap(),
            c["duplicates"].as_bool().unwrap(),
        )
    };
    for (name, exp) in [
        ("Favorites", (false, false)),
        ("favorites", (true, false)),
        ("收藏", (false, false)),
        ("DuplicateArchives", (false, true)),
        ("其他", (false, false)),
    ] {
        assert_eq!(flag(name), exp, "{name}");
    }
    let dups = cats
        .iter()
        .filter(|c| c["name"] == "DuplicateArchives" && c["duplicates"] == true)
        .count();
    assert_eq!(dups, 1);
    let e3 = Env::new().await;
    let bm = v!({"name": "🔖 Favorites"});
    e3.ms("POST", "/api/categories", bm, S::CREATED).await;
    assert_eq!(
        e3.j("/api/categories").await["categories"][0]["bookmark"],
        true
    );
}

#[tokio::test]
async fn saved_tags_and_tag_filtering() {
    let e = Env::new().await;
    let st_u = "/api/saved-tags";
    assert_eq!(e.j(st_u).await, v!({"tags": []}));
    for bad in ["   ".to_owned(), "字".repeat(201)] {
        e.ms("PUT", st_u, v!({"tag": bad}), S::BAD_REQUEST).await;
    }
    e.cross("PUT", st_u, Some(v!({"tag": "a"}))).await;
    e.put(st_u, v!({"tag": " Artist:Alpha "})).await;
    e.put(st_u, v!({"tag": "long hair"})).await;
    let add = e.put(st_u, v!({"tag": "artist:alpha"})).await;
    assert_eq!(add, v!({"tags": ["artist:alpha", "long hair"]}));
    e.ok("DELETE", st_u, v!({"tag": "missing"})).await;
    let del = e.ok("DELETE", st_u, v!({"tag": "ARTIST:alpha"})).await;
    assert_eq!(del, v!({"tags": ["long hair"]}));
    let e = restarted(e).await;
    assert_eq!(e.j(st_u).await, v!({"tags": ["long hair"]}));

    let (e2, ids) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz"]).await;
    e2.set_tags(ids[0], &[("artist", "alpha"), ("", "long hair")]);
    e2.set_tags(ids[1], &[("artist", "alpha"), ("", "very long hair")]);
    e2.set_tags(ids[2], &[("", "long hair")]);
    e2.refresh().await;
    assert_eq!(e2.titles("tag=long%20hair").await, ["a", "c"]);
    assert_eq!(e2.titles("tag=Long%20Hair&tag=artist:alpha").await, ["a"]);
    let rnd = e2.j("/api/random?tag=artist:alpha&tag=long%20hair").await;
    assert_eq!(rnd["id"], e2.search("q=a").await["items"][0]["id"]);
}

#[tokio::test]
async fn batch_edits_and_atomic_validation() {
    let (e, ids) = Env::scanned_pages(&[("a.cbz", 3), ("b.cbz", 3), ("c.cbz", 1)]).await;
    let fav = e.create_cat(v!({"name": "收藏"})).await;
    let b1 = v!({"ids": [ids[0], ids[1], ids[0]], "add_tags": ["artist:x", "todo"], "add_to_category": fav});
    assert_eq!(e.post("/api/batch", b1).await, v!({"archives": 2}));
    assert_eq!(e.titles(&format!("category={fav}")).await, ["a", "b"]);
    e.refresh().await;
    assert_eq!(e.titles("q=artist:x$").await, ["a", "b"]);

    let b2 = v!({"search": {"q": "todo$", "category": fav}, "remove_tags": ["todo"], "remove_from_category": fav});
    assert_eq!(e.post("/api/batch", b2).await, v!({"archives": 2}));
    e.refresh().await;
    assert!(
        e.titles("q=todo$").await.is_empty()
            && e.titles(&format!("category={fav}")).await.is_empty()
    );
    assert_eq!(e.titles("q=artist:x$").await, ["a", "b"]);

    let revision = e.j("/api/categories").await["reading_revision"]
        .as_i64()
        .unwrap();
    let f_t = v!({"ids": [ids[0], ids[1]], "finished": true, "add_to_category": fav});
    assert_eq!(e.post("/api/batch", f_t).await, v!({"archives": 2}));
    assert_eq!(e.search("filter=finished").await["total"], 2);
    let mixed = e.search(&format!("filter=finished&category={fav}")).await;
    assert_eq!(mixed["total"], 2);
    assert_eq!(mixed["reading_revision"], revision + 1);
    assert_eq!(e.j("/api/categories").await["new_count"], 1);
    assert_eq!(
        e.j("/api/recent").await["items"].as_array().unwrap().len(),
        2
    );
    e.post("/api/batch", v!({"ids": [ids[0]], "finished": false}))
        .await;
    assert_eq!(e.search("filter=finished").await["total"], 1);
    // 一笔批量事务后半段失败，前半段的增量也不能发布。
    let before = e.j("/api/categories").await;
    e.ms(
        "POST",
        "/api/batch",
        v!({"ids": [ids[2], 999], "finished": true}),
        S::NOT_FOUND,
    )
    .await;
    assert_eq!(e.j("/api/categories").await, before);
    assert_eq!(e.ids("filter=unread").await, [ids[2]]);

    let id = ids[0];
    for body in [
        v!({"ids": [id, id + 100], "add_tags": ["y"]}),
        v!({"ids": [], "add_to_category": 999_999}),
        v!({"search": {"q": "nothing matches"}, "remove_from_category": 999_999}),
        v!({"ids": [id], "add_tags": ["y"], "add_to_category": 999_999}),
    ] {
        e.ms("POST", "/api/batch", body, S::NOT_FOUND).await;
    }
    let dyn_id = e
        .create_cat(v!({"name": "动态", "search": "artist:a"}))
        .await;
    let bd = v!({"ids": [], "add_to_category": dyn_id});
    e.ms("POST", "/api/batch", bd, S::BAD_REQUEST).await;
    e.refresh().await;
    assert!(e.titles("q=y$").await.is_empty());
    let bad_b = [
        v!({"add_tags": ["y"]}),
        v!({"ids": [id], "search": {"q": ""}, "add_tags": ["y"]}),
        v!({"ids": [id]}),
        v!({"ids": [id], "add_tags": ["a,b"]}),
        v!({"ids": [id], "add_tags": ["y"], "extra": 1}),
        v!({"search": {"filter": "bogus"}, "add_tags": ["y"]}),
    ];
    e.bad_bodies("POST", "/api/batch", &bad_b).await;
    let bc = Some(v!({"ids": [id], "add_tags": ["y"]}));
    e.cross("POST", "/api/batch", bc).await;
}

#[tokio::test]
async fn editing_and_tag_rename() {
    let (e, all) = Env::scanned(&["a.cbz", "b.cbz"]).await;
    let u = format!("/api/archives/{}", all[0]);
    let p1 = v!({"title": "  新标题 ", "summary": "第一行\n第二行", "source_url": "exhentai.org/g/1/abc", "tags": ["artist: 某某 ", "language:chinese", "单独", "Artist:某某"]});
    let d = e.patch(&u, p1).await;
    chk!(d; "title" => "新标题", "summary" => "第一行\n第二行", "source_url" => "exhentai.org/g/1/abc",
        "tags" => [{"namespace": "", "values": ["单独"]}, {"namespace": "artist", "values": ["某某"]}, {"namespace": "language", "values": ["chinese"]}]);
    assert_eq!(e.j(&u).await, d);

    let p2 = v!({"source_url": "", "add_tags": ["female:glasses"], "remove_tags": ["单独"]});
    let d = e.patch(&u, p2).await;
    chk!(d; "title" => "新标题", "source_url" => null,
        "tags" => [{"namespace": "artist", "values": ["某某"]}, {"namespace": "female", "values": ["glasses"]}, {"namespace": "language", "values": ["chinese"]}]);

    e.refresh().await;
    let found = e.search("q=female:glasses$").await;
    assert_eq!(item_ids(&found), [all[0]]);
    assert_eq!(found["items"][0]["title"], "新标题");
    assert_eq!(e.j("/api/tags?prefix=单").await["tags"], v!([]));

    let before = e.j(&u).await;
    let bad_p = [
        v!({"title": "  "}),
        v!({"title": "x".repeat(1001)}),
        v!({"tags": ["a,b"]}),
        v!({"tags": ["artist:a\nb"]}),
        v!({"tags": ["artist:"]}),
        v!({"tags": ["ok"], "add_tags": ["x"]}),
        v!({"source_url": "has space"}),
        v!({"title": "ok", "tags": ["ok", "  "]}),
        v!({"unknown": 1}),
    ];
    e.bad_bodies("PATCH", &u, &bad_p).await;
    assert_eq!(e.j(&u).await, before);
    let nf_u = format!("/api/archives/{}", all[1] + 100);
    e.ms("PATCH", &nf_u, v!({"title": "x"}), S::NOT_FOUND).await;
    e.cross("PATCH", &u, Some(v!({"title": "x"}))).await;

    for (id, t) in [(all[0], "artist:alfa"), (all[1], "artist:alpha")] {
        let pu = format!("/api/archives/{id}");
        e.ms("PATCH", &pu, v!({"tags": [t]}), S::OK).await;
    }
    let ru = "/api/admin/tags/rename";
    let r_ok = e
        .post(ru, v!({"from": "artist:Alfa", "to": "artist:alpha"}))
        .await;
    assert_eq!(r_ok, v!({"archives": 1}));
    assert_eq!(e.ids("q=artist:alpha$").await, e.ids("").await);
    chk!(e.j("/api/tags?prefix=artist:").await; "tags" => [{"tag": "artist:alpha", "count": 2}]);
    let r_nf = v!({"from": "artist:alfa", "to": "artist:x"});
    e.ms("POST", ru, r_nf, S::NOT_FOUND).await;
}

#[tokio::test]
async fn deleting_records_bulk_missing_and_file_safety() {
    let (e, all) = Env::scanned(&["a.cbz", "b.cbz"]).await;
    let (a, b) = (all[0], all[1]);
    let u = format!("/api/archives/{a}");
    chk!(e.j(&u).await; "path" => "a.cbz", "missing" => false);
    e.ds(&u, S::CONFLICT).await;
    e.rm("a.cbz");
    assert_eq!(e.j(&u).await["missing"], true);
    e.ds(&u, S::NO_CONTENT).await;
    e.gs(&u, S::NOT_FOUND).await;
    e.ds(&u, S::NOT_FOUND).await;
    assert_eq!(e.ids("").await, [b]);

    // 整库看起来未挂载时（内容目录空）拒绝删记录
    e.rm("b.cbz");
    e.ds(&format!("/api/archives/{b}"), S::CONFLICT).await;
    assert_eq!(e.book(b).await["missing"], true);

    // 批量删除失踪记录
    let (e2, all2) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz"]).await;
    for name in ["a.cbz", "b.cbz"] {
        e2.rm(name);
    }
    e2.scan().await;
    assert_eq!(e2.j("/api/admin/issues").await["missing"]["total"], 2);
    let nf_id = all2[2] + 100;
    let del_b = v!({"ids": [all2[0], all2[1], all2[0], all2[2], nf_id]});
    let del_r = e2.post("/api/admin/missing/delete", del_b).await;
    chk!(del_r; "deleted" => [all2[0], all2[1], all2[0]], "present" => [all2[2]], "not_found" => [nf_id]);
    assert_eq!(
        e2.j("/api/admin/issues").await["missing"],
        v!({"total": 0, "items": []})
    );
    assert_eq!(
        e2.j("/api/admin/status").await["scan"]["issues"]["missing"],
        0
    );
    e2.refresh().await;
    assert_eq!(e2.ids("").await, [all2[2]]);

    // 原目录变为同名文件时记录为失踪且 ?file=true 不删新文件
    for suffix in ["", "?file=true"] {
        let (ex, ax) = Env::scanned(&["book.zip/book.zip"]).await;
        let ux = format!("/api/archives/{}", ax[0]);
        ex.rm("book.zip/book.zip");
        std::fs::remove_dir(ex.p("book.zip")).unwrap();
        ex.archive("book.zip", 10, 20);
        assert_eq!(ex.j(&ux).await["missing"], true);
        let original = std::fs::read(ex.p("book.zip")).unwrap();
        ex.ds(&format!("{ux}{suffix}"), S::NO_CONTENT).await;
        assert_eq!(std::fs::read(ex.p("book.zip")).unwrap(), original);
        ex.refresh().await;
        assert_eq!(ex.search("").await["total"], 0);
    }

    // 删除带文件 & 修改过/未挂载拒绝删除
    let (e3, all3) = Env::scanned(&["a.cbz", "b.cbz"]).await;
    let base = format!("/api/archives/{}", all3[0]);
    let bf = format!("{base}?file=true");
    assert_eq!(e3.j(&base).await["deletable"], true);
    e3.ds(&bf, S::NO_CONTENT).await;
    assert!(!e3.p("a.cbz").exists());
    e3.gs(&base, S::NOT_FOUND).await;
    e3.ds(&bf, S::NOT_FOUND).await;
    e3.scan().await;
    assert_eq!(e3.ids("").await, [all3[1]]);
    assert_eq!(e3.j("/api/admin/issues").await["missing"]["total"], 0);

    let (e4, all4) = Env::scanned(&["a.cbz", "b.cbz"]).await;
    let file = e4.p("a.cbz");
    let mut bytes = std::fs::read(&file).unwrap();
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    e4.archive_with_pages("a.cbz", 5);
    let u4 = format!("/api/archives/{}?file=true", all4[0]);
    e4.ds(&u4, S::CONFLICT).await;
    assert!(file.exists());
    *bytes.last_mut().unwrap() ^= 0xff;
    std::fs::write(&file, &bytes).unwrap();
    let fh = std::fs::File::options().write(true).open(&file).unwrap();
    fh.set_modified(modified).unwrap();
    e4.ds(&u4, S::CONFLICT).await;
    assert!(file.exists());
    e4.rm("a.cbz");
    e4.rm("b.cbz");
    let df = format!("/api/archives/{}?file=true", all4[1]);
    e4.ds(&df, S::CONFLICT).await;
    assert_eq!(e4.book(all4[1]).await["id"], all4[1]);
}

#[tokio::test]
async fn deleting_folder_books() {
    let f = Fixture::new();
    let png = Fixture::png_bytes(30, 40);
    let files = [
        ("1.png", png.as_slice()),
        ("2.png", &png),
        ("notes.txt", b"keep"),
        ("inner/1.png", &png),
    ];
    f.folder("book", &files);
    let e = f.boot_scan().await;
    let book = e.p("book");
    let staging = book.join(".shuku-deleting");
    std::fs::create_dir(&staging).unwrap();
    let u = format!("/api/archives/{}?file=true", e.id("book"));
    e.ds(&u, S::CONFLICT).await;
    assert!(book.join("1.png").exists() && book.join("2.png").exists());
    std::fs::remove_dir(&staging).unwrap();
    e.scan().await;
    e.ds(&u, S::NO_CONTENT).await;
    assert!(!staging.exists() && !book.join("1.png").exists() && !book.join("2.png").exists());
    assert!(book.join("notes.txt").exists() && book.join("inner/1.png").exists());
    e.scan().await;
    let left = e.ids("").await;
    assert_eq!(left.len(), 1);
    assert_eq!(e.book(left[0]).await["path"], "book/inner");

    let f2 = Fixture::new();
    f2.folder("book", &[("1.png", &png), ("notes.txt", b"keep")]);
    let e2 = f2.boot_scan().await;
    let df2 = format!("/api/archives/{}?file=true", e2.id("book"));
    e2.rm("book/1.png");
    e2.ds(&df2, S::NO_CONTENT).await;
    assert!(e2.p("book/notes.txt").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn unix_symlink_and_readonly_delete_guards() {
    use std::os::unix::fs::PermissionsExt;
    let (e, _) = Env::scanned(&["sub/a.cbz", "b.cbz"]).await;
    let sub = e.p("sub");
    let outside = e.root.path().join("outside");
    std::fs::rename(&sub, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &sub).unwrap();
    let df = format!("/api/archives/{}?file=true", e.id("sub/a.cbz"));
    e.ds(&df, S::CONFLICT).await;
    assert!(outside.join("a.cbz").exists());

    let (e2, all) = Env::scanned(&["sub/a.cbz"]).await;
    let sub2 = e2.p("sub");
    std::fs::set_permissions(&sub2, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(sub2.join("probe"), b"").is_ok() {
        return;
    }
    let a = all[0];
    let base = format!("/api/archives/{a}");
    assert_eq!(e2.j(&base).await["deletable"], false);
    let df = format!("{base}?file=true");
    let err = e2.ds(&df, S::CONFLICT).await.parse_json();
    std::fs::set_permissions(&sub2, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(err["error"].as_str().unwrap().contains("只读"), "{err}");
    assert!(sub2.join("a.cbz").exists());
    assert_eq!(e2.j(&base).await["id"], a);

    // 文件夹内图片无读权限时绝不标失踪，且单删与批量 delete_missing 均拒删
    let f3 = Fixture::new();
    f3.folder("perm", &[("1.png", &Fixture::png_bytes(10, 10))]);
    let e3 = f3.boot_scan().await;
    let pid = e3.id("perm");
    let img = e3.p("perm/1.png");
    std::fs::set_permissions(&img, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&img).is_ok() {
        std::fs::set_permissions(&img, std::fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }
    e3.scan().await;
    let book_err = e3.book(pid).await;
    let del_single = e3.ds(&format!("/api/archives/{pid}"), S::CONFLICT).await;
    let del_batch = e3
        .post("/api/admin/missing/delete", v!({"ids": [pid]}))
        .await;
    let issues = e3.j("/api/admin/issues").await;
    std::fs::set_permissions(&img, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(book_err["missing"], false);
    assert!(del_single.parse_json()["error"].is_string());
    chk!(del_batch; "deleted" => [], "present" => [pid]);
    assert_eq!(issues["missing"]["total"], 0);
    assert_eq!(e3.book(pid).await["id"], pid);
}
