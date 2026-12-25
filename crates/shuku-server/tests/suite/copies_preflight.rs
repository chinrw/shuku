use super::{Env, Fixture, restarted};
use axum::http::StatusCode as S;
use serde_json::{Value, json};
use std::fs::{self, File};
use zip::CompressionMethod;

#[tokio::test]
async fn duplicate_download_survives_losing_either_path_without_waiting_for_a_scan() {
    let f = Fixture::new();
    let png = f.archive("first.zip", 17, 31);
    let e = f.boot_scan().await;
    e.hash().await;
    let id = e.id("first.zip");
    let bytes = fs::read(e.p("first.zip")).unwrap();
    e.cp("first.zip", "second.cbz");
    e.set_mtime("second.cbz", 1_605_000_000);
    e.scan().await;
    let old = e.id("second.cbz");
    e.hash().await;
    assert_eq!(e.find("second.cbz"), Some(id));

    let e = restarted(e).await;
    assert_eq!(e.search("").await["total"], 1);
    let uri = format!("/api/archives/{id}");
    let redir_u = format!("/api/archives/{old}/pages");
    let redir = e.gs(&redir_u, S::TEMPORARY_REDIRECT).await;
    assert_eq!(redir.headers["location"], format!("{uri}/pages"));
    let head_redir = e
        .req("HEAD", &format!("/api/archives/{old}/file"), None, &[])
        .await;
    assert_eq!(head_redir.status, S::TEMPORARY_REDIRECT);
    assert_eq!(head_redir.headers["location"], format!("{uri}/file"));
    e.ds(&format!("{uri}?file=true"), S::CONFLICT).await;
    assert_eq!(e.j(&uri).await["files"].as_array().unwrap().len(), 2);

    e.rm("first.zip");
    assert_eq!(e.j(&uri).await["path"], "second.cbz");
    assert_eq!(e.gs(&e.page0_url(id).await, S::OK).await.bytes, png);
    assert_eq!(e.g(&format!("{uri}/file")).await.bytes, bytes);
    e.ds(&uri, S::CONFLICT).await;
    e.scan().await;
    assert_eq!(e.j("/api/admin/issues").await["missing"]["total"], 0);

    e.write_raw("first.zip", &bytes);
    e.scan().await;
    assert_eq!(e.search("").await["total"], 1);
    let del2 = format!("{uri}?file=true&path=second.cbz");
    e.ds(&del2, S::NO_CONTENT).await;
    assert!(!e.p("second.cbz").exists() && fs::read(e.p("first.zip")).unwrap() == bytes);
    assert_eq!(e.search("").await["items"][0]["id"], id);
}

#[tokio::test]
async fn returning_copy_hard_link_and_changed_primary() {
    let f = Fixture::new();
    f.archive("a.zip", 5, 7);
    f.cp("a.zip", "b.zip");
    f.archive("kept.zip", 3, 4);
    let e = f.boot_scan().await;
    e.hash().await;
    let mut store = e.store();
    let id = e.id("a.zip");
    assert_eq!(e.find("b.zip"), Some(id));
    store.write_progress(id, 1, 200).unwrap();

    e.rm("a.zip");
    let away = e.root.path().join("away.zip");
    fs::rename(e.p("b.zip"), &away).unwrap();
    e.scan().await;
    assert!(store.archive(id).unwrap().unwrap().missing);

    e.write_raw("a.zip", b"unfinished");
    fs::rename(away, e.p("b.zip")).unwrap();
    e.set("scan", json!({"extra_skip": ["b.zip"]})).await;
    assert_eq!(e.scan().await.failed, 1);
    assert!(store.archive(id).unwrap().unwrap().missing);

    e.set("scan", json!({"extra_skip": []})).await;
    assert_eq!(e.scan().await.failed, 1);
    let book = store.archive(id).unwrap().unwrap();
    assert!(!book.missing && book.metadata.path == "b.zip" && book.progress.unwrap().page == 1);
    let fu = format!("/api/archives/{id}/file");
    assert_eq!(
        e.gs(&fu, S::OK).await.bytes,
        fs::read(e.p("b.zip")).unwrap()
    );

    // 硬链接删除其中之一立即可读 + 主文件变动拆分出新 ID
    let (e2, _) = Env::scanned(&["a.zip"]).await;
    fs::hard_link(e2.p("a.zip"), e2.p("b.zip")).unwrap();
    e2.scan().await;
    e2.hash().await;
    let id2 = e2.search("").await["items"][0]["id"].as_i64().unwrap();
    e2.rm("a.zip");
    let fu2 = format!("/api/archives/{id2}/file");
    assert_eq!(
        e2.gs(&fu2, S::OK).await.bytes,
        fs::read(e2.p("b.zip")).unwrap()
    );

    let (e3, _) = Env::scanned(&["a.zip"]).await;
    e3.cp("a.zip", "b.zip");
    e3.scan().await;
    e3.hash().await;
    let id3 = e3.id("a.zip");
    e3.archive_with_pages("a.zip", 5);
    e3.scan().await;
    assert_ne!(e3.find("a.zip"), Some(id3));
    assert_eq!(e3.find("b.zip"), Some(id3));
    assert_eq!(e3.store().archive(id3).unwrap().unwrap().page_count, 2);
    assert_eq!(e3.search("").await["total"], 2);
}

#[tokio::test]
async fn manual_merge_and_equal_quick_hash_safety() {
    let f = Fixture::new();
    f.archive("a.zip", 12, 34);
    f.cp("a.zip", "b.zip");
    f.archive("different.zip", 20, 40);
    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy=0");
    e.hash().await;
    let mut store = e.store();
    let (a, b, other) = (e.id("a.zip"), e.id("b.zip"), e.id("different.zip"));
    store.write_progress(a, 1, 100).unwrap();
    store.write_progress(b, 0, 200).unwrap();
    let cat = e.create_cat(json!({"name": "收藏"})).await;
    e.call(
        "PUT",
        &format!("/api/categories/{cat}/archives/{b}"),
        S::NO_CONTENT,
    )
    .await;
    assert_eq!(e.search("").await["total"], 3);
    let hash = shuku_archive::content_hash(e.p("a.zip")).unwrap();
    let mu = "/api/admin/duplicates/merge";
    for (expected, ids) in [("stale", vec![b]), (hash.as_str(), vec![b, other])] {
        let body = json!({"keep": a, "others": ids, "hash": expected});
        e.ms("POST", mu, body, S::CONFLICT).await;
        assert!(store.archive(b).unwrap().is_some());
    }
    let ok_b = json!({"keep": a, "others": [b], "hash": hash});
    e.ms("POST", mu, ok_b, S::OK).await;
    assert_eq!(store.archive_categories(a).unwrap(), [cat]);
    let p = store.archive(a).unwrap().unwrap().progress.unwrap();
    assert_eq!((p.page, p.finished), (0, true));
    assert_eq!(e.search("").await["total"], 2);
    // 归并前已经打开的阅读器仍用旧 ID 上报。增量必须发布在保留的 ID 上。
    e.put(
        &format!("/api/archives/{b}/progress"),
        json!({"page":1, "client_time":300}),
    )
    .await;
    chk!(e.j("/api/recent").await; "items.0.id" => a, "items.0.progress.page" => 1);

    let f2 = Fixture::new();
    let png = f2.archive("kept.zip", 12, 24);
    let (first, second) = (f2.p("a.zip"), f2.p("b.zip"));
    let pad = vec![0; 96 * 1024];
    f2.zip(
        "a.zip",
        CompressionMethod::Stored,
        &[("left.bin", &pad), ("page.png", &png), ("right.bin", &pad)],
    );

    let original = fs::read(&first).unwrap();
    let mut bytes = original.clone();
    let pos = bytes
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"PK\x03\x04")
        .nth(1)
        .unwrap()
        .0;
    bytes[pos + 10] ^= 1;
    fs::write(&second, &bytes).unwrap();
    assert_eq!(
        shuku_archive::quick_hash(&first).unwrap(),
        shuku_archive::quick_hash(&second).unwrap()
    );
    assert_ne!(
        shuku_archive::content_hash(&first).unwrap(),
        shuku_archive::content_hash(&second).unwrap()
    );

    let e2 = f2.boot_scan().await;
    e2.hash().await;
    let (a2, b2) = (e2.id("a.zip"), e2.id("b.zip"));
    assert_ne!(a2, b2);
    e2.rm("a.zip");
    e2.mv("b.zip", "returned.zip");
    e2.scan().await;
    assert_eq!(e2.find("returned.zip"), Some(b2));
    assert!(e2.store().archive(a2).unwrap().unwrap().missing);

    e2.cp("returned.zip", "copy.zip");
    e2.scan().await;
    e2.hash().await;
    assert_eq!(e2.find("copy.zip"), Some(b2));
    let returned = e2.p("returned.zip");
    let mtime = returned.metadata().unwrap().modified().unwrap();
    fs::write(&returned, original).unwrap();
    let fh = File::options().write(true).open(&returned).unwrap();
    fh.set_modified(mtime).unwrap();
    assert_eq!(
        e2.gs(&format!("/api/archives/{b2}/file"), S::OK)
            .await
            .bytes,
        bytes
    );
    e2.scan().await;
    assert_eq!(
        (e2.find("copy.zip"), e2.find("returned.zip")),
        (Some(b2), Some(a2))
    );
}

const CHECK: &str = "/api/archives/check-duplicate";
const A: &str = "6c63cc5063ac82d8bbc925f9a31adf3a87f1510c021e0fde51854d60484b5019";
const B: &str = "4495c163ec0c65f1326b768135003cc49f436e67d59c98ac8011e6d59c9f19b9";
const C: &str = "94a8b9bb4c1cac547867f3001b67be5909d733614d1b784402efccbf52906d06";

async fn check_dup(e: &Env, hashes: &[&str]) -> Value {
    e.post(CHECK, json!({"page_sha256": hashes})).await
}

#[cfg(unix)]
#[tokio::test]
async fn deleting_either_hard_link_keeps_the_survivor_readable_and_indexed() {
    let page = Fixture::gif_bytes([0, 0, 0]);
    for (remove, keep) in [("a.cbz", "b.cbz"), ("b.cbz", "a.cbz")] {
        let f = Fixture::new();
        f.zip("a.cbz", CompressionMethod::Stored, &[("1.gif", &page)]);
        fs::hard_link(f.p("a.cbz"), f.p("b.cbz")).unwrap();
        fs::hard_link(f.p("a.cbz"), f.p("c.cbz")).unwrap();
        let e = f.boot_scan().await;
        e.hash().await;
        let id = e.id(keep);
        assert_eq!(e.find(remove), Some(id));
        let url = e.page0_url(id).await;
        for (path, primary) in [("c.cbz", "a.cbz"), (remove, keep)] {
            e.ds(
                &format!("/api/archives/{id}?file=true&path={path}"),
                S::NO_CONTENT,
            )
            .await;
            assert!(!e.p(path).exists());
            assert_eq!(e.find(path), None);
            let book = e.arch(primary);
            assert!(
                book.file_paths()
                    .all(|(_, _, stamp)| stamp == book.copy_stamp)
            );
            assert_eq!(e.gs(&url, S::OK).await.bytes, page);
            assert_eq!(
                check_dup(&e, &[A]).await,
                json!({"status": "duplicate", "matches": [{"id": id, "path": primary}], "pending_archives": 0})
            );
        }
        assert_eq!(e.scan().await.unchanged, 1);
    }
}

#[tokio::test]
async fn preflight_multiset_coverage_and_validation() {
    let f = Fixture::new();
    let (a, b) = (
        Fixture::gif_bytes([0, 0, 0]),
        Fixture::gif_bytes([255, 0, 0]),
    );
    f.zip(
        "old.cbz",
        CompressionMethod::Stored,
        &[
            ("1.gif", &a),
            ("2.gif", &b),
            ("3.gif", &a),
            ("ComicInfo.xml", b"<old/>"),
        ],
    );
    let other = [
        ("new/x.gif", b.as_slice()),
        ("notes.json", b"{}"),
        ("new/y.gif", &a),
        ("new/z.gif", &a),
        ("__MACOSX/._old.gif", &b),
    ];
    f.zip("other.zip", CompressionMethod::Deflated, &other);
    f.folder(
        "loose",
        &[("one.gif", &b), ("two.gif", &a), ("three.gif", &a)],
    );

    let e = f.boot().await;
    assert_eq!(
        check_dup(&e, &[A, A, B]).await["coverage"]["reason"],
        "scan_not_started"
    );
    e.scan().await;
    let pending = json!({"status": "unknown", "matches": [], "pending_archives": 3, "coverage": {"reason": "pending_fingerprints"}});
    assert_eq!(check_dup(&e, &[A, A, B]).await, pending);
    e.hash().await;

    let res = check_dup(&e, &[B, &A.to_uppercase(), A]).await;
    assert_eq!(res["status"], "duplicate");
    for name in ["loose", "old.cbz", "other.zip"] {
        assert!(
            res["matches"]
                .as_array()
                .unwrap()
                .contains(&json!({"id": e.id(name), "path": name}))
        );
    }
    let no_dup = json!({"status": "no_duplicate", "matches": [], "pending_archives": 0});
    for pages in [&[A, B][..], &[A, A, B, B], &[A, B, B], &[A, A, C]] {
        assert_eq!(check_dup(&e, pages).await, no_dup);
    }
    assert_eq!(e.store().stats().unwrap().archives, 3);
    let e = restarted(e).await;
    e.scan().await;
    assert_eq!(check_dup(&e, &[A, A, B]).await, res);

    // 坏文件、坏扫描目录、消失副本及参数校验
    let bad = [
        json!({"page_sha256": []}),
        json!({"page_sha256": ["short"]}),
        json!({"page_sha256": ["z".repeat(64)]}),
        json!({"content_hash": A}),
    ];
    e.bad_bodies("POST", CHECK, &bad).await;

    let f2 = Fixture::new();
    f2.zip("first.zip", CompressionMethod::Stored, &[("1.gif", &a)]);
    let e2 = f2.boot_scan().await;
    e2.hash().await;
    e2.zip("second.zip", CompressionMethod::Stored, &[("2.gif", &b)]);
    e2.scan().await;
    chk!(check_dup(&e2, &[A]).await; "status" => "unknown", "matches.0.path" => "first.zip", "pending_archives" => 1);
    let pend1 = json!({"status": "unknown", "matches": [], "pending_archives": 1, "coverage": {"reason": "pending_fingerprints"}});
    assert_eq!(check_dup(&e2, &[B]).await, pend1);
    e2.hash().await;
    assert_eq!(check_dup(&e2, &[B]).await["status"], "duplicate");
    e2.zip(
        "first.zip",
        CompressionMethod::Stored,
        &[("1.gif", &a), ("2.gif", &b)],
    );
    e2.scan().await;
    assert_eq!(check_dup(&e2, &[A]).await["status"], "unknown");
    e2.hash().await;
    assert_eq!(check_dup(&e2, &[A]).await["status"], "no_duplicate");
    assert_eq!(check_dup(&e2, &[A, B]).await["status"], "duplicate");
    e2.write_raw("broken.zip", b"PK\x03\x04");
    e2.write_raw("wrong-format.zip", b"not a zip");
    assert_eq!(e2.scan().await.failed, 2);
    let fail_cov = json!({"status": "unknown", "matches": [], "pending_archives": 0, "coverage": {"reason": "archive_format_failures", "failed_archives": 2}});
    assert_eq!(check_dup(&e2, &[C]).await, fail_cov);
    fs::rename(
        &e2.config.content_dir,
        e2.config.content_dir.with_extension("moved"),
    )
    .unwrap();
    assert!(e2.app.scan().await.is_err());
    chk!(
        check_dup(&e2, &[A]).await;
        "status" => "unknown",
        "coverage.reason" => "scan_failed"
    );

    // 坏页不建指纹索引 & 消失命中报告 changed
    let f3 = Fixture::new();
    let path = f3.p("book.zip");
    Fixture::zip_at(&path, CompressionMethod::Stored, &[("page.gif", &a)]);
    let mut bytes = fs::read(&path).unwrap();
    let off = bytes.windows(a.len()).position(|w| w == a).unwrap();
    bytes[off + a.len() - 1] ^= 1;
    fs::write(&path, bytes).unwrap();
    let e3 = f3.boot().await;
    assert_eq!(e3.scan().await.failed, 0);
    let mut store = e3.store();
    let entry = store.scan_entries().unwrap().pop().unwrap();
    store
        .set_content_hash(&entry, &shuku_archive::content_hash(&path).unwrap())
        .unwrap();
    assert_eq!(e3.hash().await.hashed, 0);
    assert_eq!(check_dup(&e3, &[A]).await, pend1);
    Fixture::zip_at(
        &path,
        CompressionMethod::Deflated,
        &[("renamed.gif", &a), ("ComicInfo.xml", b"<fixed/>")],
    );
    e3.scan().await;
    let cur = store.scan_entries().unwrap().pop().unwrap();
    store
        .set_content_hash(&cur, &shuku_archive::content_hash(&path).unwrap())
        .unwrap();
    assert_eq!(e3.hash().await.hashed, 0);
    assert_eq!(check_dup(&e3, &[A]).await["status"], "duplicate");

    let f4 = Fixture::new();
    f4.zip("a.zip", CompressionMethod::Stored, &[("page.gif", &a)]);
    f4.cp("a.zip", "b.zip");
    let e4 = f4.boot_scan().await;
    e4.hash().await;
    let r4 = check_dup(&e4, &[A]).await;
    assert_eq!(r4["matches"].as_array().unwrap().len(), 1);
    let id = &r4["matches"][0]["id"];
    e4.rm("a.zip");
    assert_eq!(
        check_dup(&e4, &[A]).await,
        json!({"status": "duplicate", "matches": [{"id": id, "path": "b.zip"}], "pending_archives": 0})
    );
    e4.rm("b.zip");
    chk!(check_dup(&e4, &[A]).await; "status" => "unknown", "coverage.reason" => "indexed_match_changed");
}
