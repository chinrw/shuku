use super::{Env, Fixture, arr, capture_logs, restarted};
use axum::http::StatusCode as S;
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{Read, Write},
    net::TcpStream,
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
use zip::CompressionMethod;

async fn poll_status(
    e: &Env,
    what: &str,
    timeout: Duration,
    mut p: impl FnMut(&Value) -> bool,
) -> Value {
    let started = Instant::now();
    loop {
        let s = e.j("/api/admin/status").await;
        if p(&s) {
            return s;
        }
        assert!(started.elapsed() < timeout, "{what}: {s}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
async fn scan_ts(e: &Env) -> Value {
    e.j("/api/admin/status").await["scan"]["started_at"].clone()
}
async fn wait_scan_after(e: &Env, what: &str, prev: &Value, extra: fn(&Value) -> bool) -> Value {
    let f =
        |s: &Value| s["scan"]["started_at"] != *prev && s["scan"]["running"] == false && extra(s);
    poll_status(e, what, Duration::from_secs(10), f).await["scan"].clone()
}

#[tokio::test]
async fn status_issues_logs_namespaces_and_cache() {
    capture_logs();
    let f = Fixture::new();
    f.write_raw("notes.txt", "不是归档".as_bytes());
    f.archive("a.cbz", 10, 20);
    f.archive("gone.cbz", 10, 20);
    let e = f.boot_scan().await;
    let (a, gone) = (e.id("a.cbz"), e.id("gone.cbz"));
    e.store().write_progress(a, 0, 1).unwrap();
    e.set_tags(a, &[("artist", "x"), ("Artist", "y"), ("", "solo")]);
    e.set_tags(gone, &[("artist", "x")]);
    e.refresh().await;

    let cache = e.config.data_dir.join("cache/images");
    fs::create_dir_all(&cache).unwrap();
    for (n, len) in [("a.jpg", 100), ("b.jpg", 50), (".tmpAbC123", 10)] {
        fs::write(cache.join(n), vec![0_u8; len]).unwrap();
    }
    let s = e.j("/api/admin/status").await;
    assert!(
        s["server"]["started_at"].as_i64().unwrap() > 0
            && s["storage"]["database_bytes"].as_u64().unwrap() > 0
    );
    chk!(s; "server.version" => (env!("CARGO_PKG_VERSION")), "library.archives" => 2, "library.pages" => 4,
        "library.with_progress" => 1, "library.read_last_week" => 0, "library.lrr_pending" => 0,
        "snapshot.archives" => 2, "library.tags" => 3, "library.namespaces" => 2, "scan.running" => false,
        "scan.total" => 2, "scan.processed" => 2, "scan.report.added" => 2, "scan.error" => null,
        "storage.cache_files" => 2, "storage.cache_bytes" => 150);
    chk!(e.j("/api/admin/namespaces").await; "namespaces" => [{"namespace": "artist", "tags": 2, "uses": 3}, {"namespace": "", "tags": 1, "uses": 1}]);

    e.rm("gone.cbz");
    e.write_raw("broken.cbz", b"PK\x03\x04 not really a zip");
    let r = e.scan().await;
    assert_eq!((r.failed, r.skipped), (1, 1));
    let issues = e.j("/api/admin/issues").await;
    chk!(issues; "scanning" => false, "failed.total" => 1, "unreadable.total" => 0,
        "failed.items.0.path" => "broken.cbz", "missing.items" => [{"id": gone, "path": "gone.cbz", "title": "gone"}]);
    assert!(issues["failed"]["items"][0]["error"].is_string() && issues.get("skipped").is_none());
    let st = e.j("/api/admin/status").await;
    assert_eq!(st["scan"]["issues"]["missing"], 1);

    let logs = e.j("/api/admin/logs?level=warn").await;
    assert_eq!(logs["started_at"], st["server"]["started_at"]);
    let entries = arr(&logs, "entries");
    let failure = entries
        .iter()
        .find(|x| x["message"].as_str().unwrap().contains("broken.cbz"))
        .expect("日志");
    let msg = failure["message"].as_str().unwrap();
    assert!(failure["level"] == "warn" && msg.starts_with("扫描文件失败"));
    let last = entries.last().unwrap()["seq"].as_u64().unwrap();
    let newer = e
        .j(&format!("/api/admin/logs?level=warn&after={last}"))
        .await;
    assert!(
        arr(&newer, "entries")
            .iter()
            .all(|x| x["seq"].as_u64().unwrap() > last)
    );

    // 清空缓存保留临时文件；参数校验与同源保护
    assert_eq!(
        e.ds("/api/admin/cache", S::OK).await.parse_json(),
        json!({"removed_files": 2, "removed_bytes": 150})
    );
    assert!(cache.is_dir() && cache.join(".tmpAbC123").is_file());
    assert_eq!(e.j("/api/admin/status").await["storage"]["cache_files"], 0);

    let bad_u = [
        "/api/admin/duplicates?limit=0",
        "/api/admin/duplicates?limit=501",
        "/api/admin/logs?level=debug",
        "/api/admin/logs?limit=0",
        "/api/admin/logs?after=-1",
    ];
    e.check_gets(&bad_u, S::BAD_REQUEST).await;
    let blocked = [
        [("sec-fetch-site", "cross-site")].as_slice(),
        &[("sec-fetch-site", "same-site")],
        &[("origin", "http://evil.example"), ("host", "library:3002")],
    ];
    for h in blocked {
        e.req("POST", "/api/admin/refresh", None, h)
            .await
            .is(S::FORBIDDEN);
        e.req("DELETE", "/api/admin/cache", None, h)
            .await
            .is(S::FORBIDDEN);
    }
    let ok_h = [
        [("sec-fetch-site", "same-origin")].as_slice(),
        &[("origin", "http://library:3002"), ("host", "library:3002")],
        &[],
    ];
    for h in ok_h {
        e.req("POST", "/api/admin/refresh", None, h).await.is(S::OK);
    }
    e.gh("/api/admin/status", &[("sec-fetch-site", "cross-site")])
        .await
        .is(S::OK);

    // 外部 Store::open 直接提交写事务时，DbStamp 仍通过 data_version 失效 StatsCache 并驱动 scan 重建快照
    let s0 = e.j("/api/admin/status").await;
    let (base_prog, base_tags) = (
        s0["library"]["with_progress"].as_u64().unwrap(),
        s0["library"]["tags"].as_u64().unwrap(),
    );
    assert!(e.ids("q=artist:ext$").await.is_empty());
    e.store().write_progress(gone, 0, 2).unwrap();
    e.store()
        .write(|w| {
            w.add_tags(
                a,
                &[shuku_store::Tag {
                    namespace: "artist".into(),
                    value: "ext".into(),
                }],
            )
        })
        .unwrap();
    assert_eq!(
        e.j("/api/admin/status").await["library"]["with_progress"],
        base_prog + 1
    );
    e.scan().await;
    assert_eq!(e.ids("q=artist:ext$").await, [a]);
    assert_eq!(
        e.j("/api/admin/status").await["library"]["tags"],
        base_tags + 1
    );
}

#[tokio::test]
async fn triggered_scan_duplicates_and_broken_pages() {
    let e = Env::new().await;
    e.archive("new.cbz", 10, 20);
    e.call("POST", "/api/admin/scan", S::ACCEPTED).await;
    let idle = poll_status(&e, "补算", Duration::from_secs(10), |s| {
        s["hash"]["finished_at"].is_i64()
    })
    .await;
    chk!(idle; "scan.report.added" => 1, "hash.report.hashed" => 1, "library.hashed" => 1);
    assert_eq!(e.search("").await["total"], 1);
    e.call("POST", "/api/admin/hash", S::ACCEPTED).await;
    let done = poll_status(&e, "hash", Duration::from_secs(10), |s| {
        s["scan"]["running"] == false && s["hash"]["running"] == false
    })
    .await;
    assert_eq!(done["hash"]["total"], 0);

    // 重复分组
    let f = Fixture::new();
    f.archive("one.cbz", 10, 20);
    f.cp("one.cbz", "copy.cbz");
    f.archive("other.cbz", 30, 20);
    let e2 = f.boot_scan().await;
    e2.hash().await;
    let dups = e2.j("/api/admin/duplicates").await;
    assert_eq!(dups["total"], 1);
    let paths: Vec<_> = arr(&dups["groups"][0], "files")
        .iter()
        .map(|x| x["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["copy.cbz", "one.cbz"]);

    // 坏页归档 & 文件夹缩略图
    let f3 = Fixture::new();
    let good = f3.archive("good.cbz", 10, 20);
    f3.zip(
        "bad-page.cbz",
        CompressionMethod::Stored,
        &[("01.jpg", &[0_u8; 4096]), ("02.png", &good)],
    );
    let png = Fixture::png_bytes(30, 40);
    f3.folder("pictures", &[("1.png", b""), ("2.png", &png)]);
    let e3 = f3.boot().await;
    let r = e3.scan().await;
    assert_eq!((r.added, r.failed), (3, 0));

    let issues = e3.j("/api/admin/issues").await;
    assert_eq!(issues["broken"]["total"], 2);
    let bad = arr(&issues["broken"], "items")
        .iter()
        .find(|x| x["path"] == "bad-page.cbz")
        .unwrap();
    assert_eq!(bad["pages"], json!(["01.jpg"]));
    assert_eq!(
        e3.j("/api/admin/status").await["scan"]["issues"]["broken"],
        2
    );
    let id = bad["id"].as_i64().unwrap();
    let pages = e3.pages(id).await;
    chk!(pages; "pages.0.broken" => true, "pages.1.broken" => false);
    assert!(
        pages["pages"][0]["width"].as_u64().unwrap() > 0
            && pages["pages"][0]["height"].as_u64().unwrap() > 0
    );
    e3.gs(
        pages["pages"][0]["url"].as_str().unwrap(),
        S::UNPROCESSABLE_ENTITY,
    )
    .await;
    let cover = e3.book(id).await["cover_url"].as_str().unwrap().to_owned();
    assert_eq!(
        e3.gs(&cover, S::OK).await.headers["content-type"],
        "image/jpeg"
    );

    let pid = e3.id("pictures");
    let pp = e3.pages(pid).await;
    e3.gs(
        pp["pages"][0]["thumbnail_url"].as_str().unwrap(),
        S::UNPROCESSABLE_ENTITY,
    )
    .await;
    e3.gs(pp["pages"][1]["thumbnail_url"].as_str().unwrap(), S::OK)
        .await;
    e3.gs(
        &format!("/api/archives/{pid}/file"),
        S::UNPROCESSABLE_ENTITY,
    )
    .await;
}

fn rename_table(e: &Env, from: &str, to: &str) {
    e.sql_batch(&format!("ALTER TABLE {from} RENAME TO {to}"));
}
async fn wait_paused(mut done: impl AsyncFnMut() -> bool) {
    let started = tokio::time::Instant::now();
    while !done().await {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "一分钟内没有刷新"
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn refresh_retries_after_failed_reads_and_rebuilds() {
    let (e, ids) = Env::scanned(&["book.cbz"]).await;
    tokio::time::sleep(Duration::from_secs(15)).await;
    tokio::time::resume();
    let started = tokio::time::Instant::now();
    let pu = format!("/api/archives/{}/progress", ids[0]);
    e.put(&pu, json!({"page": 1, "client_time": 1000})).await;
    // 已提交的增量不依赖校准；模拟外部更正后第一次校准读库失败。
    e.store().write_progress(ids[0], 0, 2000).unwrap();
    rename_table(&e, "progress", "progress_hidden");
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(15)).await;
    assert_eq!(
        e.search("").await["items"][0]["progress"]["client_time"],
        1000
    );
    rename_table(&e, "progress_hidden", "progress");
    wait_paused(async || e.search("").await["items"][0]["progress"]["client_time"] == 2000).await;
    assert!(started.elapsed() >= Duration::from_secs(20));

    let e2 = Env::new().await;
    e2.archive("book.cbz", 10, 20);
    rename_table(&e2, "archive_tag", "archive_tag_hidden");
    assert!(e2.app.scan().await.is_err());
    assert_eq!(e2.indexed().len(), 0);
    tokio::time::sleep(Duration::from_secs(15)).await;
    assert_eq!(e2.indexed().len(), 0);
    rename_table(&e2, "archive_tag_hidden", "archive_tag");
    wait_paused(async || e2.indexed().len() == 1).await;
    assert_eq!(e2.search("").await["items"][0]["title"], "book");
}

#[tokio::test]
async fn watcher_hash_worker_and_settings_file() {
    use std::os::unix::fs::PermissionsExt;
    const QUIET: Duration = Duration::from_millis(50);
    const NO_SCAN_WAIT: Duration = Duration::from_millis(180);
    let f = Fixture::new();
    f.archive_with_pages("a.cbz", 2);
    let outside = f.root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, f.p("link")).unwrap();
    let locked = f.p(".locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let e = f.boot_scan().await;
    let watcher = e.app.watch_content(QUIET, Duration::from_secs(2)).unwrap();
    let first = scan_ts(&e).await;

    e.archive_with_pages("sub/b.cbz", 3);
    let s1 = wait_scan_after(&e, "新文件入库", &first, |_| true).await;
    assert_eq!(s1["report"]["added"], 1);
    assert_eq!(e.search("").await["total"], 2);

    e.archive_with_pages("sub/c.cbz", 1);
    let s2 = wait_scan_after(&e, "新子目录", &s1["started_at"], |_| true).await;
    assert_eq!(s2["report"]["added"], 1);

    for rel in [None, Some(".partial/x.cbz")] {
        if let Some(p) = rel {
            e.archive_with_pages(p, 1);
        }
        tokio::time::sleep(NO_SCAN_WAIT).await;
        assert_eq!(scan_ts(&e).await, s2["started_at"]);
    }

    e.rm("a.cbz");
    wait_scan_after(&e, "失踪", &s2["started_at"], |s| {
        s["scan"]["issues"]["missing"] == 1
    })
    .await;

    let linked = scan_ts(&e).await;
    fs::write(outside.join("x.cbz"), b"not a zip").unwrap();
    tokio::time::sleep(NO_SCAN_WAIT).await;
    assert_eq!(scan_ts(&e).await, linked);

    drop(watcher);
    e.archive_with_pages("d.cbz", 1);
    tokio::time::sleep(NO_SCAN_WAIT).await;
    assert_eq!(scan_ts(&e).await, linked);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    // 后台 hash 校验与停止
    let (eh, _) = Env::scanned(&["kept.cbz", "changed.cbz", "gone.cbz"]).await;
    eh.set_mtime("changed.cbz", 1_700_000_000);
    eh.rm("gone.cbz");
    let r = eh.hash().await;
    assert_eq!((r.hashed, r.skipped, r.failed), (1, 2, 0));
    let kept_hash = shuku_archive::content_hash(eh.p("kept.cbz")).unwrap();
    assert_eq!(eh.arch("kept.cbz").metadata.content_hash, Some(kept_hash));
    assert!(eh.arch("changed.cbz").metadata.content_hash.is_none());
    assert!(eh.arch("gone.cbz").metadata.content_hash.is_none());
    eh.scan().await;
    let r = eh.hash().await;
    assert_eq!((r.hashed, r.skipped, r.failed), (1, 1, 0));
    assert!(eh.arch("changed.cbz").metadata.content_hash.is_some());

    let (es, _) = Env::scanned(&["book.cbz"]).await;
    let path = es.p("book.cbz");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes.iter_mut().take(8).for_each(|b| *b = !*b);
    fs::write(&path, &bytes).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let r = es.hash().await;
    assert_eq!((r.hashed, r.skipped, r.failed), (0, 1, 0));
    assert_eq!(es.arch("book.cbz").metadata.content_hash, None);
    es.app.stop();
    let r = es.hash().await;
    assert_eq!((r.hashed, r.skipped, r.failed), (0, 0, 0));

    // settings file 覆盖与持久化
    let ec = Env::new().await;
    let sc = json!({"scan_hidden": true, "scan_interval_hours": 6});
    ec.set("scan", sc).await;
    let ec = restarted(ec).await;
    let file = ec.root.path().join("settings.json");
    let cfg = json!({"scan": {"scan_interval_hours": 24, "series_from_top_dir": true, "extra_skip": ["@eaDir"]}, "server": {"name": "漫画", "detect_webtoons": false, "allowed_hosts": ["nas.example.ts.net"]}});
    fs::write(&file, cfg.to_string()).unwrap();
    ec.app.apply_settings_file(&file).unwrap();
    chk!(ec.j("/api/admin/settings/scan").await; "watch" => true, "scan_hidden" => true, "scan_interval_hours" => 24, "extra_skip" => ["@eaDir"], "series_from_top_dir" => true);
    chk!(ec.j("/api/admin/settings/server").await; "name" => "漫画", "detect_webtoons" => false, "allowed_hosts" => ["nas.example.ts.net"]);
    let ec = restarted(ec).await;
    assert_eq!(
        ec.j("/api/admin/settings/scan").await["scan_interval_hours"],
        24
    );
    for invalid in [
        json!({"scan": {"content_dir": "/"}}),
        json!({"scan": {"scan_interval_hours": 100000}}),
        json!({"auth": {"require_token": false}}),
    ] {
        fs::write(&file, invalid.to_string()).unwrap();
        assert!(ec.app.apply_settings_file(&file).is_err(), "{invalid}");
    }
    let missing = ec.root.path().join("missing.json");
    assert!(ec.app.apply_settings_file(&missing).is_err());
}

fn shuku_cmd() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_shuku"));
    let vars = [
        "SHUKU_CONTENT_DIR",
        "SHUKU_DATA_DIR",
        "SHUKU_WEB_DIR",
        "SHUKU_LISTEN",
        "SHUKU_SETTINGS",
        "SHUKU_UPSCALE_BIN",
        "SHUKU_UPSCALE_GPU",
        "SHUKU_UPSCALE_TILE",
        "SHUKU_UPSCALE_MAX_EDGE",
        "SHUKU_UPSCALE_MODEL",
        "SHUKU_UPSCALE_MODELS_DIR",
    ];
    for name in vars {
        cmd.env_remove(name);
    }
    cmd
}
fn run_shuku(f: &Fixture, args: &[&str]) -> Output {
    let c = &f.config;
    shuku_cmd()
        .args(args)
        .env("SHUKU_CONTENT_DIR", &c.content_dir)
        .env("SHUKU_DATA_DIR", &c.data_dir)
        .output()
        .unwrap()
}

#[test]
fn cli_scan_server_and_tokens() {
    let f = Fixture::new();
    f.archive("book.cbz", 40, 60);
    let out = shuku_cmd()
        .args(["scan", "--content-dir"])
        .arg(&f.config.content_dir)
        .env("SHUKU_CONTENT_DIR", f.root.path().join("wrong"))
        .env("SHUKU_DATA_DIR", &f.config.data_dir)
        .output()
        .unwrap();
    let logs = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{logs}");
    assert!(
        logs.contains("快照构建完成") && logs.contains("elapsed_ms=") && logs.contains("count=1")
    );
    assert!(f.find("book.cbz").is_some());
    assert!(!shuku_cmd().arg("scan").output().unwrap().status.success());

    f.write_raw("broken.cbz", b"PK\x03\x04broken");
    let out = run_shuku(&f, &["scan"]);
    assert!(
        !out.status.success()
            && String::from_utf8(out.stderr)
                .unwrap()
                .contains("broken.cbz")
    );
    let help = shuku_cmd().arg("--help").output().unwrap();
    let help_s = String::from_utf8(help.stdout).unwrap();
    assert!(
        help.status.success() && help_s.contains("0.0.0.0:3002") && help_s.contains("web/build")
    );

    struct Running(Child);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn http_get(addr: &str, path: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        resp
    }

    let f2 = Fixture::new();
    f2.archive("book.cbz", 40, 60);
    let log_path = f2.root.path().join("server.log");
    let log = File::create(&log_path).unwrap();
    let mut scmd = shuku_cmd();
    scmd.env("SHUKU_CONTENT_DIR", &f2.config.content_dir)
        .env("SHUKU_DATA_DIR", &f2.config.data_dir)
        .env("SHUKU_WEB_DIR", &f2.config.web_dir)
        .env("SHUKU_LISTEN", "127.0.0.1:0");
    let out_log = Stdio::from(log.try_clone().unwrap());
    let mut child = Running(
        scmd.stdout(out_log)
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    let address = loop {
        let l = fs::read_to_string(&log_path).unwrap();
        if let Some(a) = l
            .split("listen=")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
        {
            break a.to_string();
        }
        assert!(
            child.0.try_wait().unwrap().is_none() && start.elapsed() < Duration::from_secs(15),
            "{l}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    loop {
        let resp = http_get(&address, "/api/search");
        if resp.contains("\"total\":1") {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(15), "{resp}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(http_get(&address, "/reader/1").contains("<html>书库</html>"));

    let f3 = Fixture::new();
    let out = run_shuku(&f3, &["token", "create", "命令行"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let token = String::from_utf8(out.stdout).unwrap();
    assert!(
        token.trim().starts_with("shuku_") && token.trim().len() == 70,
        "{token}"
    );
    let list = run_shuku(&f3, &["token", "list"]);
    let list_stdout = String::from_utf8(list.stdout).unwrap();
    assert!(list_stdout.contains("命令行\t从未使用"), "{list_stdout}");

    // INV-V9: CLI `shuku token revoke <id>` revokes the created token and rejects missing IDs.
    let token_id = list_stdout
        .lines()
        .next()
        .unwrap()
        .split('\t')
        .next()
        .unwrap()
        .trim()
        .to_owned();
    let revoke = run_shuku(&f3, &["token", "revoke", &token_id]);
    assert!(
        revoke.status.success(),
        "{}",
        String::from_utf8_lossy(&revoke.stderr)
    );
    let list_after = run_shuku(&f3, &["token", "list"]);
    assert!(
        String::from_utf8(list_after.stdout)
            .unwrap()
            .trim()
            .is_empty()
    );
    let revoke_missing = run_shuku(&f3, &["token", "revoke", &token_id]);
    assert!(!revoke_missing.status.success());
}
