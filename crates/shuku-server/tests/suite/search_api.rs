use super::{Env, Fixture, arr, encode_q, item_ids, item_titles, prop};
use axum::http::StatusCode as S;
use serde_json::{Value, json as v};
use shuku_store::LrrCategory;
use std::time::Duration;

#[tokio::test]
async fn serves_static_assets_and_spa_routes_but_never_api_fallbacks() {
    let e = Env::new().await;
    let ims = [("if-modified-since", "Thu, 01 Jan 2099 00:00:00 GMT")];
    for uri in ["/", "/index.html", "/reader/42", "/missing.js", "/apix"] {
        let r = e.gh(uri, &ims).await.is(S::OK);
        assert_eq!(r.headers["content-type"], "text/html");
        assert_eq!(r.headers["cache-control"], "no-store");
        assert_eq!(r.bytes, "<html>书库</html>".as_bytes());
    }
    assert_eq!(e.g("/app.js").await.bytes, b"const shuku = true;");
    e.gs("/_app/immutable/entry/obsolete.js", S::NOT_FOUND)
        .await;
    for uri in ["/api", "/api/", "/api/does-not-exist"] {
        let r = e.gs(uri, S::NOT_FOUND).await;
        assert_eq!(r.headers["content-type"], "application/json");
        assert!(r.parse_json()["error"].is_string());
    }
    let mna = e.call("POST", "/api/search", S::METHOD_NOT_ALLOWED).await;
    assert!(mna.parse_json()["error"].is_string());
    std::fs::write(e.root.path().join("secret.txt"), "private").unwrap();
    assert_ne!(e.g("/%2e%2e/secret.txt").await.bytes, b"private");
}

#[tokio::test]
async fn progress_and_finished_contracts() {
    async fn put_p(e: &Env, u: &str, p: u32, ct: i64, lp: Option<i64>) -> Value {
        let b = lp.map_or_else(
            || v!({"page": p, "client_time": ct}),
            |l| v!({"page": p, "client_time": ct, "last_page_time": l}),
        );
        e.put(u, b).await
    }
    let (e, ids) = Env::scanned(&["book.cbz"]).await;
    let (id, u) = (ids[0], format!("/api/archives/{}/progress", ids[0]));
    for (p, t, acc, ep, et) in [
        (1, 2000, true, 1, 2000),
        (0, 1999, false, 1, 2000),
        (0, 2000, false, 1, 2000),
        (0, 2001, true, 0, 2001),
    ] {
        let got = put_p(&e, &u, p, t, None).await;
        chk!(got; "accepted" => acc, "progress" => {"page": ep, "client_time": et, "finished": true});
    }
    let b0 = v!({"page": 2, "client_time": 3000});
    let b1 = v!({"page": -1, "client_time": 3000});
    let b2 = v!({"page": 0, "client_time": 3000, "last_page_time": 3001});
    e.bad_bodies("PUT", &u, &[b0, b1, b2, v!({"page": 0})])
        .await;
    let cur = v!({"page": 0, "client_time": 2001, "finished": true});
    assert_eq!(e.book(id).await["progress"], cur);
    assert_eq!(e.search("").await["items"][0]["progress"], cur);
    e.refresh().await;
    assert_eq!(e.search("").await["items"][0]["progress"], cur);
    let nf = v!({"page": 0, "client_time": 1});
    e.ms("PUT", "/api/archives/999999/progress", nf, S::NOT_FOUND)
        .await;

    // 合并的末页上报不覆盖后续手动取消已读，且可手动切换已读
    let fin_u = format!("/api/archives/{id}/finished");
    e.put(&fin_u, v!({"finished": false})).await;
    for ct in [150, 200] {
        chk!(put_p(&e, &u, 0, ct, Some(100)).await; "accepted" => false, "progress" => {"page": 0, "client_time": 2001, "finished": false});
    }

    let (e2, ids2) = Env::scanned(&["book.cbz"]).await;
    let (u2, f2) = (
        format!("/api/archives/{}/progress", ids2[0]),
        format!("/api/archives/{}/finished", ids2[0]),
    );
    chk!(put_p(&e2, &u2, 0, 200, Some(100)).await; "progress" => {"page": 0, "client_time": 200, "finished": true});
    e2.put(&f2, v!({"finished": false})).await;
    chk!(put_p(&e2, &u2, 0, 150, Some(100)).await; "accepted" => false, "progress" => {"page": 0, "client_time": 200, "finished": false});
    chk!(put_p(&e2, &u2, 0, 300, Some(100)).await; "accepted" => true, "progress" => {"page": 0, "client_time": 300, "finished": false});
    chk!(put_p(&e2, &u2, 0, 400, Some(350)).await; "progress.finished" => true);

    let (e3, ids3) = Env::scanned(&["book.cbz"]).await;
    let f3 = format!("/api/archives/{}/finished", ids3[0]);
    for fin in [true, false] {
        chk!(e3.put(&f3, v!({"finished": fin})).await; "progress.page" => 1, "progress.finished" => fin);
    }
    e3.ms("PUT", &f3, v!({}), S::BAD_REQUEST).await;
    let nf_f = v!({"finished": true});
    e3.ms("PUT", "/api/archives/999999/finished", nf_f, S::NOT_FOUND)
        .await;
}

#[tokio::test]
async fn committed_progress_is_immediate_and_the_timer_still_reconciles() {
    let (e, ids) = Env::scanned(&["book.cbz"]).await;
    let index = e.app.index();
    let u = format!("/api/archives/{}/progress", ids[0]);
    e.put(&u, v!({"page": 1, "client_time": 1000})).await;
    assert_eq!(e.j("/api/categories").await["new_count"], 0);
    assert_eq!(e.j("/api/recent").await["items"][0]["progress"]["page"], 1);
    assert_eq!(e.search("filter=finished").await["total"], 1);
    // 模拟另一个写连接更正进度，等原上报触发的后台校准，不手动 refresh。
    e.store().write_progress(ids[0], 0, 2000).unwrap();
    // 写队列有独立线程。等更正落库后再让虚拟时间快进，否则校准可能在更正前就跑完。
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    loop {
        let p = e.search("").await["items"][0]["progress"].clone();
        if p["client_time"] == 2000 {
            assert_eq!(p, v!({"page": 0, "client_time": 2000, "finished": true}));
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert!(std::sync::Arc::ptr_eq(&index, &e.app.index()));
}

#[tokio::test]
async fn reading_changes_wake_waiters_and_catch_up_late_subscribers() {
    let (e, ids) = Env::scanned(&["book.cbz"]).await;
    let id = ids[0];
    let first = e.search("").await["reading_revision"].as_i64().unwrap();
    assert_eq!(e.j("/api/recent").await["reading_revision"], first);
    assert_eq!(e.j("/api/categories").await["reading_revision"], first);
    let listen = |since| format!("/api/reading/changes?since={since}");
    let put = format!("/api/archives/{id}/progress");
    let wait = listen(first);
    let (a, b, saved) = tokio::join!(
        biased;
        e.g(&wait),
        e.g(&wait),
        e.put(&put, v!({"page":0, "client_time":100})),
    );
    assert_eq!(saved["accepted"], true);
    assert_eq!(a.headers["cache-control"], "no-store");
    let update = a.expect_json(S::OK);
    assert_eq!(b.expect_json(S::OK), update);
    assert_eq!(update, v!({"reading_revision":first+1, "patch":null}));
    assert_eq!(e.j(&wait).await, update);

    let saved = e.put(&put, v!({"page":1, "client_time":200})).await;
    let patch = e.j(&listen(first + 1)).await;
    assert_eq!(
        patch,
        v!({"reading_revision":first+2, "patch":{"id":id,"progress":saved["progress"], "filters_changed":true}})
    );
    // 隐藏期间跨了两次提交，最后一条补丁不足以恢复中间的榜单变化。
    assert_eq!(
        e.j(&wait).await,
        v!({"reading_revision":first+2, "patch":null})
    );
    assert_eq!(
        e.put(&put, v!({"page":0, "client_time":150})).await["accepted"],
        false
    );
    assert_eq!(e.search("").await["reading_revision"], first + 2);
    e.gs("/api/reading/changes", S::BAD_REQUEST).await;
}

#[tokio::test(start_paused = true)]
async fn idle_reading_changes_time_out_without_data_and_stop_does_not_wait() {
    let e = Env::new().await;
    let rev = e.j("/api/categories").await["reading_revision"].clone();
    let wait = format!("/api/reading/changes?since={rev}");
    let start = tokio::time::Instant::now();
    let idle = e.gs(&wait, S::NO_CONTENT).await;
    assert!(idle.bytes.is_empty());
    assert_eq!(idle.headers["cache-control"], "no-store");
    assert_eq!(start.elapsed(), Duration::from_secs(25));
    let start = tokio::time::Instant::now();
    tokio::join!(biased; e.gs(&wait, S::NO_CONTENT), async { e.app.stop() });
    assert_eq!(start.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn incremental_read_sets_match_a_fresh_snapshot_after_each_batch() {
    async fn view(e: &Env) -> Value {
        let counts = e.j("/api/categories").await;
        let recent = e.j("/api/recent?limit=100").await;
        let recent_grouped = e.j("/api/recent?limit=100&group=series").await;
        let search_grouped = e.j("/api/search?limit=200&group=series").await;
        let mut sets = Vec::new();
        for filter in ["new", "unread", "reading", "finished", "unfinished"] {
            sets.push(e.ids(&format!("filter={filter}&limit=200")).await);
        }
        v!([
            counts["new_count"],
            counts["categories"],
            recent["items"],
            recent_grouped["items"],
            search_grouped["items"],
            sets
        ])
    }
    let e = Env::new().await;
    let mut rng = prop::Rng::from_env();
    // 同分片、时间相同、缺失、多话系列、榜外首次标记，以及不改变页码的反复取消和恢复。
    let mut sql = String::from("BEGIN;");
    for s in 1..=8 {
        sql.push_str(&format!(
            "INSERT INTO series(id,name,key) VALUES({s},'系列{s}','s{s}');"
        ));
    }
    let mut ids = Vec::new();
    for i in 0..160 {
        let id = i * 256 + 1;
        ids.push(id);
        let (sid, vol) = if i < 64 {
            (format!("{}", i / 8 + 1), format!("{}", i % 8 + 1))
        } else {
            ("NULL".into(), "NULL".into())
        };
        sql.push_str(&format!(
            "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,missing,series_id,volume)
             VALUES({id},'{id}.cbz','book','',1,1,'q',{},1,{},{},{sid},{vol});",
            2+i%2, rng.bool(), i%17==0
        ));
        if i < 120 {
            sql.push_str(&format!("INSERT INTO progress(archive_id,page,client_time,updated_at,finished) VALUES({id},{},10,1,{});", i%2, rng.bool()));
        }
    }
    e.sql_batch(&(sql + "COMMIT;"));
    e.refresh().await;
    for q in [
        "read:0",
        "read:>=2",
        "pages:3,-read:0,read:<3",
        "pages:2,-read:1",
    ] {
        e.create_cat(v!({"name": q, "search":q})).await;
    }
    for turn in 0..20 {
        let batch: Vec<_> = (0..rng.range(1, 18)).map(|_| *rng.pick(&ids)).collect();
        e.post("/api/batch", v!({"ids":batch, "finished":rng.bool()}))
            .await;
        let delta = view(&e).await;
        e.refresh().await;
        assert_eq!(delta, view(&e).await, "batch {turn}");
    }
}

#[tokio::test]
async fn concurrent_progress_reports_commit_together_and_fail_one_by_one() {
    let names: Vec<_> = (0..8).map(|n| format!("{n}.cbz")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let (e, ids) = Env::scanned(&refs).await;
    let r = e.router.clone();
    let tasks: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(n, &id)| {
            let router = r.clone();
            let b = v!({"page": if n == 3 { 5 } else { 1 }, "client_time": 1000}).to_string();
            let req = axum::http::Request::builder()
                .method("PUT")
                .uri(format!("/api/archives/{id}/progress"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(b))
                .unwrap();
            tokio::spawn(async move {
                tower::ServiceExt::oneshot(router, req)
                    .await
                    .unwrap()
                    .status()
            })
        })
        .collect();
    for (n, t) in tasks.into_iter().enumerate() {
        let exp = if n == 3 { S::BAD_REQUEST } else { S::OK };
        assert_eq!(t.await.unwrap(), exp, "{n}");
    }
    let store = e.store();
    assert_eq!(e.search("filter=finished").await["total"], 7);
    assert_eq!(e.j("/api/categories").await["new_count"], 1);
    let mut expected = ids.clone();
    expected.remove(3);
    expected.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(item_ids(&e.j("/api/recent").await), expected);
    for (n, id) in ids.iter().enumerate() {
        let got = store
            .archive(*id)
            .unwrap()
            .unwrap()
            .progress
            .map(|p| p.page);
        assert_eq!(got, (n != 3).then_some(1));
    }
}

#[tokio::test]
async fn search_paginates_and_returns_details_pages_and_query_errors() {
    let f = Fixture::new();
    for title in ["漫画 10", "漫画 2", "other"] {
        f.archive(&format!("{title}.cbz"), 80, 120);
    }
    let e = f.boot_scan().await;
    let mut store = e.store();
    let id = e.id("漫画 2.cbz");
    e.set_tags(id, &[("artist", "乙"), ("", "独立标签"), ("artist", "甲")]);
    let mut meta = store.archive(id).unwrap().unwrap().metadata;
    (meta.summary, meta.date_added, meta.source_url) =
        ("摘要".into(), 1, Some("https://example.org/book".into()));
    let pages = store.pages(id).unwrap();
    store.save_archive(Some(id), &meta, &pages).unwrap();
    e.scan().await;

    let first = e.search("q=%E6%BC%AB%E7%94%BB&limit=1").await;
    let exp_tags = v!([{"namespace": "", "values": ["独立标签"]}, {"namespace": "artist", "values": ["乙", "甲"]}]);
    chk!(first; "total" => 2, "degraded" => false, "next_after" => id, "items.0.title" => "漫画 2",
        "items.0.progress" => null, "items.0.page_count" => 2, "items.0.is_new" => true, "items.0.date_added" => 1,
        "items.0.source_url" => "https://example.org/book", "items.0.tags" => exp_tags);

    let q2 = format!("q=%E6%BC%AB%E7%94%BB&limit=1&after={id}");
    let second = e.search(&q2).await;
    chk!(second; "items.0.title" => "漫画 10", "next_after" => null);
    let by_off = e.search("q=%E6%BC%AB%E7%94%BB&limit=1&offset=1").await;
    chk!(by_off; "items" => (second["items"]), "next_after" => (second["next_after"]));
    assert_eq!(e.search("q=artist:*").await["total"], 1);
    assert_eq!(e.search("q=o*er").await["degraded"], true);
    assert_eq!(e.search("sort=date").await["items"][2]["id"], id);
    assert_eq!(e.search("q=absent").await["items"], v!([]));

    let detail = e.book(id).await;
    let cov = first["items"][0]["cover_url"].clone();
    chk!(detail; "summary" => "摘要", "date_added" => 1, "source_url" => "https://example.org/book", "tags" => exp_tags, "cover_url" => cov);

    let pages = e.pages(id).await;
    assert_eq!(arr(&pages, "pages").len(), 2);
    assert!(pages["pages"][0]["size"].as_u64().unwrap() > 0);
    // 尚未补算完整指纹，重新写入清单后列表、详情和页面应使用相同的新版本。
    let version = format!("{}.1", meta.quick_hash);
    assert_eq!(cov, format!("/api/archives/{id}/thumbnail?v={version}"));
    let u0 = format!("/api/archives/{id}/pages/0?v={version}");
    let u1 = format!("/api/archives/{id}/pages/1/thumbnail?v={version}");
    chk!(pages; "pages.0.width" => 80, "pages.0.height" => 120, "pages.0.url" => u0, "pages.1.thumbnail_url" => u1);

    let bad = [
        "/api/search?limit=0",
        "/api/search?limit=201",
        "/api/search?limit=oops",
        "/api/search?after=999999",
        "/api/search?sort=bad",
        "/api/search?q=pages:!%3D20",
        "/api/search?q=-a*b",
        "/api/archives/invalid",
    ];
    e.check_gets(&bad, S::BAD_REQUEST).await;
    let nf = [
        "/api",
        "/api/missing",
        "/api/archives/999999",
        "/api/archives/999999/pages",
        "/api/archives/999999/file",
    ];
    e.check_gets(&nf, S::NOT_FOUND).await;
}

#[tokio::test]
async fn facets_tags_escaped_wildcards_and_similar() {
    let (e, ids) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz"]).await;
    e.set_tags(ids[0], &[("artist", "Alpha"), ("language", "chinese")]);
    e.set_tags(ids[1], &[("artist", "Alpha"), ("language", "japanese")]);
    e.set_tags(ids[2], &[("artist", "albert"), ("language", "chinese")]);
    e.scan().await;

    chk!(e.j("/api/facets?q=language:chinese$").await; "tags" => [{"tag": "language:chinese", "count": 2}, {"tag": "artist:albert", "count": 1}, {"tag": "artist:alpha", "count": 1}]);
    chk!(e.j("/api/facets?limit=1").await; "tags" => [{"tag": "artist:alpha", "count": 2}]);
    chk!(e.j("/api/tags?prefix=Al").await; "tags" => [{"tag": "artist:alpha", "count": 2}, {"tag": "artist:albert", "count": 1}]);
    chk!(e.j("/api/tags?prefix=").await; "tags" => []);
    let bad = [
        "/api/facets?limit=0",
        "/api/facets?limit=101",
        "/api/facets?q=pages:!%3D20",
        "/api/tags",
        "/api/tags?prefix=a&limit=0",
    ];
    e.check_gets(&bad, S::BAD_REQUEST).await;

    // 通配符转义与相似推荐
    let (e2, ids2) = Env::scanned(&["a.cbz", "b.cbz"]).await;
    e2.set_tags(ids2[0], &[("artist", "foo_bar")]);
    e2.set_tags(ids2[1], &[("artist", "fooxbar")]);
    e2.scan().await;
    chk!(e2.search("q=%22artist%3Afoo%5C_bar%22").await; "total" => 1, "degraded" => false, "items.0.id" => (ids2[0]));
    let exc = e2.search("q=-%22artist%3Afoo%5C_bar%22").await;
    assert_eq!(exc["total"], 1);
    assert_ne!(exc["items"][0]["id"], ids2[0]);
    chk!(e2.search("q=%22artist%3Afoo_bar%22").await; "total" => 2, "degraded" => true);

    let (e3, ids3) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz", "d.cbz"]).await;
    let (a, b, cid, d) = (ids3[0], ids3[1], ids3[2], ids3[3]);
    e3.set_tags(a, &[("artist", "alpha"), ("female", "glasses")]);
    e3.set_tags(b, &[("artist", "alpha")]);
    e3.set_tags(cid, &[("female", "glasses")]);
    e3.set_tags(d, &[("female", "ponytail")]);
    e3.refresh().await;
    let sim = e3.j(&format!("/api/archives/{a}/similar")).await;
    assert!(sim["items"][0]["cover_url"].is_string());
    assert_eq!(item_ids(&sim), [b, cid]);
    let s1 = e3.j(&format!("/api/archives/{a}/similar?limit=1")).await;
    assert_eq!(item_ids(&s1), [b]);
    assert_eq!(e3.j("/api/archives/999/similar").await, v!({"items": []}));
    for sfx in ["?limit=0", "?limit=101"] {
        let u = format!("/api/archives/{a}/similar{sfx}");
        e3.gs(&u, S::BAD_REQUEST).await;
    }
    e3.gs("/api/archives/x/similar", S::BAD_REQUEST).await;
}

#[tokio::test]
async fn recent_and_new_counts_match_visible_archives_after_refresh() {
    let e = Env::new().await;
    let mut rng = prop::Rng::from_env();
    // 稀疏的归档 ID、失踪记录、时间相同的进度，以及超过最近阅读上限的书库。
    for n in [0, 1, 99, 100, 101, 250, 500] {
        let mut sql = String::from("BEGIN; DELETE FROM archive;");
        let mut recent = Vec::new();
        let mut new_count = 0;
        for i in 1..=n {
            let id = i * 7;
            let missing = n > 101 && rng.usize(5) == 0;
            let marked = rng.bool();
            sql.push_str(&format!(
                "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,missing)
                 VALUES({id},'{id}.cbz','书','',1,1,'q',2,1,{marked},{missing});"
            ));
            if n <= 101 || rng.bool() {
                let time = rng.range(1, 10);
                sql.push_str(&format!("INSERT INTO progress(archive_id,page,client_time,updated_at) VALUES({id},0,{time},1);"));
                if !missing {
                    recent.push((time, id));
                }
            } else if !missing && marked {
                new_count += 1;
            }
        }
        sql.push_str("COMMIT;");
        e.sql_batch(&sql);
        e.refresh().await;
        recent.sort_unstable_by(|a, b| b.cmp(a));
        for limit in [1, 20, 100] {
            let items = e.j(&format!("/api/recent?limit={limit}")).await;
            let expected: Vec<_> = recent.iter().take(limit).map(|&(_, id)| id).collect();
            assert_eq!(item_ids(&items), expected);
        }
        assert_eq!(e.j("/api/categories").await["new_count"], new_count);
        assert_eq!(
            e.j("/api/search?filter=new&limit=1").await["total"],
            new_count
        );
    }
}

#[tokio::test]
async fn recent_categories_webtoons_and_allowed_hosts() {
    let (e, ids) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz", "unread.cbz"]).await;
    let (a, b, cid) = (ids[0], ids[1], ids[2]);
    assert_eq!(e.j("/api/recent").await["items"], v!([]));
    for (id, p, t) in [(a, 1, 2000), (b, 0, 3000), (cid, 1, 1000)] {
        e.store().write_progress(id, p, t).unwrap();
    }
    e.refresh().await;
    let all = e.j("/api/recent").await;
    assert_eq!(item_ids(&all), [b, a, cid]);
    chk!(all; "items.0.progress" => {"page": 0, "client_time": 3000, "finished": false});
    assert!(all["items"][0]["cover_url"].is_string());
    assert_eq!(item_ids(&e.j("/api/recent?limit=2").await), [b, a]);
    for u in [
        "/api/recent?limit=0",
        "/api/recent?limit=101",
        "/api/recent?limit=x",
        "/api/recent?group=bad",
    ] {
        e.gs(u, S::BAD_REQUEST).await;
    }

    // 分类置顶排序与动态分类过滤
    let (e2, ids2) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz"]).await;
    let (a, b, cid) = (ids2[0], ids2[1], ids2[2]);
    e2.set_tags(cid, &[("artist", "alpha")]);
    for (lrr_id, name, search, pinned, archives) in [
        ("SET_1", "收藏", "", false, vec![a, b]),
        ("SET_2", "动态", "artist:alpha", true, vec![]),
        ("SET_3", "空的", "", true, vec![]),
    ] {
        let c = LrrCategory {
            lrr_id: lrr_id.into(),
            name: name.into(),
            search: search.into(),
            pinned,
            archives,
        };
        e2.store().import_lrr_category(&c).unwrap();
    }
    e2.refresh().await;
    let listed = e2.j("/api/categories").await;
    let cats = arr(&listed, "categories");
    let got: Vec<_> = cats
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap(),
                c["pinned"].as_bool().unwrap(),
                c["dynamic"].as_bool().unwrap(),
                c["count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("动态", true, true, 1),
            ("空的", true, false, 0),
            ("收藏", false, false, 2)
        ]
    );
    let cat_id = |n: &str| {
        cats.iter().find(|x| x["name"] == n).unwrap()["id"]
            .as_i64()
            .unwrap()
    };
    let (fav, dyn_id) = (cat_id("收藏"), cat_id("动态"));
    assert_eq!(e2.ids(&format!("category={fav}")).await, [a, b]);
    assert!(
        e2.ids(&format!("category={fav}&q=artist:alpha"))
            .await
            .is_empty()
    );
    assert_eq!(e2.ids(&format!("category={dyn_id}")).await, [cid]);
    let df = e2.j(&format!("/api/facets?category={dyn_id}")).await;
    chk!(df; "tags" => [{"tag": "artist:alpha", "count": 1}]);
    e2.gs("/api/search?category=999999", S::BAD_REQUEST).await;
    e2.gs("/api/facets?category=999999", S::BAD_REQUEST).await;

    // 条漫检测与域名白名单
    let f = Fixture::new();
    f.archive("strip.cbz", 80, 400);
    f.archive("manga.cbz", 80, 120);
    let e3 = f.boot_scan().await;
    for (detect, exp) in [(true, [true, false]), (false, [false, false])] {
        e3.set("server", v!({ "detect_webtoons": detect })).await;
        let items = e3.search("").await;
        let id_of = |t: &str| {
            arr(&items, "items")
                .iter()
                .find(|i| i["title"] == t)
                .unwrap()["id"]
                .as_i64()
                .unwrap()
        };
        let w0 = e3.pages(id_of("strip")).await["webtoon"].as_bool().unwrap();
        let w1 = e3.pages(id_of("manga")).await["webtoon"].as_bool().unwrap();
        assert_eq!([w0, w1], exp);
    }
    let b = v!({"detect_webtoons": true, "allowed_hosts": ["books.example.ts.net"]});
    let srv = e3.set("server", b).await;
    assert_eq!(
        srv,
        v!({"name": "", "detect_webtoons": true, "allowed_hosts": ["books.example.ts.net"], "upscale_cache_max_mb": 2048, "upscale_mode": "gpu"})
    );
    for host in ["evil.example", "evil.example:3002"] {
        for uri in ["/api/search", "/", "/api/admin/status"] {
            let r = e3
                .gh(uri, &[("host", host)])
                .await
                .is(S::MISDIRECTED_REQUEST);
            if uri != "/" {
                assert!(r.parse_json()["error"].is_string());
            }
        }
    }
    for host in [
        "192.168.1.20:3002",
        "media-lxc:3002",
        "books.example.ts.net",
    ] {
        e3.gh("/api/search", &[("host", host)]).await.is(S::OK);
    }
}

/// a：2 页、读完、有标签、新；b：4 页、读到第 1 页、不新；c：1 页、没读过、新。
async fn filter_library() -> Env {
    let (e, ids) = Env::scanned_pages(&[("a.cbz", 2), ("b.cbz", 4), ("c.cbz", 1)]).await;
    e.set_tags(ids[0], &[("artist", "alpha")]);
    let mut store = e.store();
    store.write_progress(ids[0], 1, 1_000).unwrap();
    store.write_progress(ids[1], 0, 1_000).unwrap();
    e.sql_exec_i64("UPDATE archive SET is_new = 0 WHERE id = ?1", ids[1]);
    e.refresh().await;
    e
}

#[tokio::test]
async fn filters_conditions_and_dynamic_categories() {
    let e = filter_library().await;
    for (q, exp) in [
        ("pages:>2", vec!["b"]),
        ("pages:<=2", vec!["a", "c"]),
        ("-pages:2", vec!["b", "c"]),
        ("read:0", vec!["c"]),
        ("read:>0", vec!["a", "b"]),
        ("read:1", vec!["b"]),
        ("-read:1", vec!["a", "c"]),
        ("read:>=2", vec!["a"]),
        ("read:<2", vec!["b", "c"]),
        ("-read:<2", vec!["a"]),
        ("artist:alpha, read:>0", vec!["a"]),
    ] {
        assert_eq!(e.titles(&format!("q={}", encode_q(q))).await, exp, "{q}");
    }
    e.gs("/api/search?q=pages:!%3D2", S::BAD_REQUEST).await;

    for (filter, exp) in [
        ("new", vec!["c"]),
        ("unread", vec!["c"]),
        ("reading", vec!["b"]),
        ("finished", vec!["a"]),
        ("untagged", vec!["b", "c"]),
        ("new,untagged", vec!["c"]),
        ("reading, untagged", vec!["b"]),
        ("finished,untagged", vec![]),
        ("unfinished", vec!["b", "c"]),
        ("new,unfinished", vec!["c"]),
        ("", vec!["a", "b", "c"]),
    ] {
        assert_eq!(
            e.titles(&format!("filter={}", encode_q(filter))).await,
            exp,
            "{filter}"
        );
    }
    chk!(e.j("/api/facets?filter=finished").await; "tags" => [{"tag": "artist:alpha", "count": 1}]);
    e.gs("/api/search?filter=bogus", S::BAD_REQUEST).await;

    let id = e
        .create_cat(v!({"name": "没读过", "search": "read:0"}))
        .await;
    assert_eq!(e.j("/api/categories").await["categories"][0]["count"], 1);
    assert_eq!(e.titles(&format!("category={id}")).await, ["c"]);

    e.store().write_progress(e.id("a.cbz"), 0, 2_000).unwrap();
    let e = super::restarted(e).await;
    for (filter, exp) in [
        ("finished", vec!["a"]),
        ("unfinished", vec!["b", "c"]),
        ("reading", vec!["a", "b"]),
    ] {
        assert_eq!(e.titles(&format!("filter={filter}")).await, exp, "{filter}");
    }
}

#[tokio::test]
async fn missing_source_filters_visible_archives_before_paging_and_grouping() {
    let e = Env::new().await;
    e.sql_batch(
        "INSERT INTO series(id,name,key) VALUES(1,'Books','books');
         INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,
                             date_added,is_new,missing,series_id,volume,source_url) VALUES
           (1,'a.cbz','a','',1,1,'a',2,50,1,0,1,1,'example.org/a'),
           (2,'b.cbz','b','',1,1,'b',2,30,1,0,1,2,NULL),
           (3,'c.cbz','c','',1,1,'c',2,40,1,0,1,3,''),
           (4,'d.cbz','d','',1,1,'d',1,20,0,0,NULL,NULL,' \t'),
           (5,'e.cbz','e','',1,1,'e',1,60,1,1,NULL,NULL,NULL);",
    );
    e.set_tags(2, &[("source", "legacy")]);
    e.refresh().await;

    let q = "filter=missing_source&sort=date";
    let first = e.search(&format!("{q}&limit=1")).await;
    chk!(first; "total" => 3, "items.0.id" => 3, "next_after" => 3);
    let rest = e.search(&format!("{q}&after=3")).await;
    chk!(rest; "total" => 3, "next_after" => null);
    assert_eq!(item_ids(&rest), [2, 4]);
    assert_eq!(e.ids(&format!("{q}&offset=1")).await, [2, 4]);
    assert_eq!(e.ids(&format!("{q}&order=asc")).await, [4, 2, 3]);
    let grouped = e.search(&format!("{q}&group=series")).await;
    assert_eq!(grouped["total"], 2);
    assert_eq!(item_ids(&grouped), [2, 4]);

    assert_eq!(e.ids("filter=untagged").await, [1, 3, 4]);
    assert_eq!(e.ids("filter=missing_source,untagged").await, [3, 4]);
    assert_eq!(e.ids("filter=missing_source&tag=source:legacy").await, [2]);
    let cat = e
        .create_cat(v!({"name":"Two pages", "search":"pages:2"}))
        .await;
    assert_eq!(e.ids(&format!("{q}&category={cat}")).await, [3, 2]);
    assert!(e.ids(&format!("{q}&q=pages:3")).await.is_empty());
}

#[tokio::test]
async fn search_includes_catalog_files_only_for_the_requested_page() {
    let e = Env::new().await;
    // No source files exist on disk. Search order differs from primary key order.
    e.sql_batch(
        "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,
                             date_added,is_new,source_url) VALUES
           (7,'old.cbz','Old','',123,1,'a',2,10,0,NULL),
           (9,'album','Photos','',321,1,'b',2,20,0,NULL),
           (11,'sub/原稿.zip','Edited title','',5000000000,1,'c',2,30,0,NULL),
           (13,'other.cbz','Other','',45,1,'d',2,40,0,'example.org');
         INSERT INTO archive_copy(archive_id,path,mtime) VALUES
           (11,'copy1.cbz',1),(11,'copy2.cbz',1);",
    );
    e.refresh().await;
    let q = "filter=missing_source&sort=date&limit=2";
    let plain = e.search(q).await;
    assert_eq!(plain, e.search(&format!("{q}&include_files=false")).await);
    for item in arr(&plain, "items") {
        for name in ["path", "file_size", "copy_count"] {
            assert!(item.get(name).is_none());
        }
    }

    let q = format!("{q}&include_files=true");
    let page = e.search(&q).await;
    chk!(page; "total" => 3, "next_after" => 9,
        "items.0.id" => 11, "items.0.title" => "Edited title", "items.0.path" => "sub/原稿.zip",
        "items.0.file_size" => 5000000000_u64, "items.0.copy_count" => 2,
        "items.1.id" => 9, "items.1.path" => "album", "items.1.file_size" => 321,
        "items.1.copy_count" => 0);
    let last = e.search(&format!("{q}&after=9")).await;
    chk!(last; "total" => 3, "next_after" => null, "items.0.id" => 7, "items.0.path" => "old.cbz");
    assert!(e.ids(&format!("{q}&after=7")).await.is_empty());

    // The index still has the old hits while SQLite has a newer catalog.
    e.sql_batch(
        "UPDATE archive SET missing=1 WHERE id=11;
         UPDATE archive SET path='replacement.cbz', image_revision=image_revision+1 WHERE id=9;",
    );
    assert_eq!(e.search(&q).await, plain);
    let all = e.search("include_files=true&sort=date").await;
    assert_eq!(item_ids(&all), [13, 11, 9, 7]);
    chk!(all; "items.0.path" => "other.cbz", "items.3.path" => "old.cbz");
    e.sql_batch("UPDATE archive SET rescan_required=1 WHERE id=7;");
    assert_eq!(
        e.search(&format!("{q}&after=9")).await,
        e.search("filter=missing_source&sort=date&after=9").await
    );
}

async fn paginate_titles(e: &Env, uri: &str) -> Vec<String> {
    let (mut out, mut after) = (Vec::new(), None::<i64>);
    loop {
        let q = after.map_or_else(
            || format!("{uri}&limit=1"),
            |a| format!("{uri}&limit=1&after={a}"),
        );
        let page = e.j(&q).await;
        out.extend(item_titles(&page));
        match page["next_after"].as_i64() {
            Some(n) => after = Some(n),
            None => return out,
        }
    }
}

#[tokio::test]
async fn sorts_and_random_endpoint() {
    let (e, ids) = Env::scanned_pages(&[("a.cbz", 2), ("b.cbz", 4), ("c.cbz", 1)]).await;
    e.set_tags(ids[0], &[("artist", "beta")]);
    e.set_tags(ids[2], &[("artist", "alpha")]);
    e.refresh().await;
    for (params, exp) in [
        ("sort=title", ["a", "b", "c"]),
        ("sort=title&order=desc", ["c", "b", "a"]),
        ("sort=pages", ["c", "a", "b"]),
        ("sort=pages&order=desc", ["b", "a", "c"]),
        ("sort=ns:artist", ["c", "a", "b"]),
        ("sort=ns:Artist&order=desc", ["b", "a", "c"]),
        ("sort=ns:missing", ["a", "b", "c"]),
    ] {
        let u = format!("/api/search?{params}");
        assert_eq!(paginate_titles(&e, &u).await, exp, "{params}");
    }
    let newest = paginate_titles(&e, "/api/search?sort=date").await;
    let mut oldest = paginate_titles(&e, "/api/search?sort=date&order=asc").await;
    oldest.reverse();
    assert_eq!(newest, oldest);
    let desc = paginate_titles(&e, "/api/search?sort=date&order=desc").await;
    assert_eq!(desc, newest);
    for params in ["sort=size", "sort=ns:", "sort=ns:%20", "order=up"] {
        e.gs(&format!("/api/search?{params}"), S::BAD_REQUEST).await;
    }

    for _ in 0..5 {
        assert_eq!(e.j("/api/random?q=artist:alpha").await["id"], ids[2]);
    }
    let any = e.j("/api/random").await["id"].as_i64().unwrap();
    assert_eq!(e.book(any).await["id"], any);
    e.gs("/api/random?q=artist:nobody", S::NOT_FOUND).await;
    e.gs("/api/random?filter=bogus", S::BAD_REQUEST).await;
}

#[tokio::test]
async fn recent_group_series_dedups_before_truncation_and_follows_resume_rules() {
    // 1) 单部作品读过 110 话（超过 LIST_LIMIT=100），再早读过 5 本单本；按系列合并绝不能先截断再去重。
    let e = Env::new().await;
    let mut sql =
        String::from("BEGIN; INSERT INTO series(id,name,key) VALUES (1,'长篇连载','长篇连载');");
    for ch in 1..=110 {
        sql.push_str(&format!(
            "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,series_id,volume)
             VALUES({ch},'长篇连载/第{ch:03}话','长篇连载 第{ch:03}话','',1,1,'q',3,1,0,1,{ch});
             INSERT INTO progress(archive_id,page,client_time,updated_at,finished)
             VALUES({ch},1,{},1,0);",
            1000 + ch
        ));
    }
    for solo in 1..=5 {
        let id = 200 + solo;
        sql.push_str(&format!(
            "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
             VALUES({id},'单本{solo}.cbz','单本{solo}','',1,1,'q',3,1,0);
             INSERT INTO progress(archive_id,page,client_time,updated_at,finished)
             VALUES({id},1,{},1,0);",
            solo * 100
        ));
    }
    sql.push_str("COMMIT;");
    e.sql_batch(&sql);
    e.refresh().await;

    let raw = e.j("/api/recent?limit=20").await;
    assert_eq!(arr(&raw, "items").len(), 20);
    assert_eq!(raw["items"][0]["id"], 110);
    assert_eq!(raw["items"][19]["id"], 91);

    let grouped = e.j("/api/recent?limit=20&group=series").await;
    assert_eq!(item_ids(&grouped), [110, 205, 204, 203, 202, 201]);
    chk!(grouped["items"][0]; "series.name" => "长篇连载", "series.unit" => "chapter");
    assert!(grouped["items"][0].get("resume").is_none());

    // 2) 还原 11 话作品续读规则及跨话 reading_changes 同步。
    let f = Fixture::new();
    for n in 1..=11 {
        f.archive_with_pages(&format!("新作品/第{n:02}话.cbz"), 3);
    }
    f.archive_with_pages("独立同人.cbz", 3);
    let e2 = f.boot_scan().await;
    let ch = |n: usize| e2.id(&format!("新作品/第{n:02}话.cbz"));
    let solo = e2.id("独立同人.cbz");

    // 读完第 1/2 话，第 3 话看到第 2 页（下标 1，未读完）；此前读过独立同人。
    e2.put(
        &format!("/api/archives/{solo}/progress"),
        v!({"page": 1, "client_time": 500}),
    )
    .await;
    e2.put(
        &format!("/api/archives/{}/progress", ch(1)),
        v!({"page": 2, "client_time": 1000}),
    )
    .await;
    e2.put(
        &format!("/api/archives/{}/progress", ch(2)),
        v!({"page": 2, "client_time": 2000}),
    )
    .await;
    e2.put(
        &format!("/api/archives/{}/progress", ch(3)),
        v!({"page": 0, "client_time": 3000}),
    )
    .await;

    let g = e2.j("/api/recent?group=series").await;
    assert_eq!(item_ids(&g), [ch(3), solo]);
    chk!(g["items"][0]; "series.name" => "新作品", "series.unit" => "chapter", "progress.page" => 0);
    assert!(g["items"][0].get("resume").is_none());
    assert_eq!(
        item_ids(&e2.j("/api/recent").await),
        [ch(3), ch(2), ch(1), solo]
    );

    // 第 3 话翻到第 2 页（仍未读完）：单本补丁，不触发整表重载。
    let rev = g["reading_revision"].as_i64().unwrap();
    e2.put(
        &format!("/api/archives/{}/progress", ch(3)),
        v!({"page": 1, "client_time": 3001}),
    )
    .await;
    let p1 = e2.j(&format!("/api/reading/changes?since={rev}")).await;
    chk!(p1; "patch.id" => (ch(3)), "patch.progress.page" => 1);
    let rev = p1["reading_revision"].as_i64().unwrap();

    // 第 3 话翻到末页（读完）：resume 切到第 4 话，reading_changes 必须发 patch: null 触发刷新！
    e2.put(
        &format!("/api/archives/{}/progress", ch(3)),
        v!({"page": 2, "client_time": 3002}),
    )
    .await;
    let p2 = e2.j(&format!("/api/reading/changes?since={rev}")).await;
    assert_eq!(p2["patch"], Value::Null);
    let g2 = e2.j("/api/recent?group=series").await;
    assert_eq!(item_ids(&g2), [ch(3), solo]);
    chk!(g2["items"][0]; "resume.id" => (ch(4)), "resume.title" => "新作品 第04话", "resume.progress" => null);

    // 末页手动取消读完：留在第 3 话，不跳过。
    let rev = g2["reading_revision"].as_i64().unwrap();
    e2.put(
        &format!("/api/archives/{}/finished", ch(3)),
        v!({"finished": false}),
    )
    .await;
    assert_eq!(
        e2.j(&format!("/api/reading/changes?since={rev}")).await["patch"],
        Value::Null
    );
    assert!(
        e2.j("/api/recent?group=series").await["items"][0]
            .get("resume")
            .is_none()
    );

    // 重新标读完恢复到第 4 话，再重读第 1 话前页：最近阅读切回第 1 话原页且不跳过。
    e2.put(
        &format!("/api/archives/{}/finished", ch(3)),
        v!({"finished": true}),
    )
    .await;
    e2.put(
        &format!("/api/archives/{}/progress", ch(1)),
        v!({"page": 0, "client_time": 4000}),
    )
    .await;
    let g3 = e2.j("/api/recent?group=series").await;
    assert_eq!(item_ids(&g3), [ch(1), solo]);
    chk!(g3["items"][0]; "progress.page" => 0, "progress.finished" => true);
    assert!(g3["items"][0].get("resume").is_none());

    // 读完最后一话（第 11 话）：无下一话，留在第 11 话。
    e2.put(
        &format!("/api/archives/{}/progress", ch(11)),
        v!({"page": 2, "client_time": 5000}),
    )
    .await;
    let g4 = e2.j("/api/recent?group=series").await;
    assert_eq!(item_ids(&g4), [ch(11), solo]);
    assert!(g4["items"][0].get("resume").is_none());
}

#[tokio::test]
async fn search_group_series_populates_resume_and_tracks_changes() {
    let f = Fixture::new();
    for n in 1..=4 {
        f.archive_with_pages(&format!("连载作品/第{n:02}话.cbz"), 3);
    }
    f.archive_with_pages("单行本.cbz", 3);
    let e = f.boot_scan().await;
    let ch = |n: usize| e.id(&format!("连载作品/第{n:02}话.cbz"));
    let solo = e.id("单行本.cbz");

    let series_item = |resp: &Value| {
        arr(resp, "items")
            .iter()
            .find(|i| i["series"]["name"] == "连载作品")
            .cloned()
            .unwrap()
    };
    let solo_item = |resp: &Value| {
        arr(resp, "items")
            .iter()
            .find(|i| i["id"] == solo)
            .cloned()
            .unwrap()
    };

    // 1) All unread: representative is ch(1) which equals resume target, so resume is omitted.
    let s0 = e.search("group=series").await;
    let item0 = series_item(&s0);
    assert_eq!(item0["id"], ch(1));
    assert!(item0.get("resume").is_none());
    assert!(solo_item(&s0).get("resume").is_none());

    // Filtered search matching only ch(2) still resolves whole-series resume target to ch(1).
    let filtered_unread = e
        .search(&format!("group=series&q={}", encode_q("第02话")))
        .await;
    assert_eq!(arr(&filtered_unread, "items").len(), 1);
    let f_item = &filtered_unread["items"][0];
    assert_eq!(f_item["id"], ch(2));
    chk!(f_item;
        "resume.id" => (ch(1)),
        "resume.title" => "连载作品 第01话",
        "resume.page_count" => 3,
        "resume.progress" => null,
        "resume.cover_url" => (item0["cover_url"])
    );

    // 2) Reading ch(1) partway: target stays ch(1) == item.id, so resume stays omitted.
    e.put(
        &format!("/api/archives/{}/progress", ch(1)),
        v!({"page": 1, "client_time": 1000}),
    )
    .await;
    let s1 = e.search("group=series").await;
    let item1 = series_item(&s1);
    assert_eq!(item1["id"], ch(1));
    chk!(item1; "progress.page" => 1, "progress.finished" => false);
    assert!(item1.get("resume").is_none());

    // 3) Finish ch(1) at last page: resume advances to ch(2).
    e.put(
        &format!("/api/archives/{}/progress", ch(1)),
        v!({"page": 2, "client_time": 1001}),
    )
    .await;
    let s2 = e.search("group=series").await;
    let item2 = series_item(&s2);
    assert_eq!(item2["id"], ch(1));
    chk!(item2;
        "resume.id" => (ch(2)),
        "resume.title" => "连载作品 第02话",
        "resume.page_count" => 3,
        "resume.progress" => null
    );
    assert!(item2["resume"]["cover_url"].is_string());

    // When a filtered search returns ch(2) itself and resume target is ch(2), resume is omitted.
    let filtered_exact = e
        .search(&format!("group=series&q={}", encode_q("第02话")))
        .await;
    assert_eq!(filtered_exact["items"][0]["id"], ch(2));
    assert!(filtered_exact["items"][0].get("resume").is_none());

    // 4) Reading ch(2) partway: resume points to ch(2) with its progress.
    e.put(
        &format!("/api/archives/{}/progress", ch(2)),
        v!({"page": 1, "client_time": 2000}),
    )
    .await;
    let s3 = e.search("group=series").await;
    let item3 = series_item(&s3);
    assert_eq!(item3["id"], ch(1));
    chk!(item3;
        "resume.id" => (ch(2)),
        "resume.progress" => {"page": 1, "client_time": 2000, "finished": false}
    );

    // Without group=series, resume is always omitted on every item.
    let flat = e.search("").await;
    assert_eq!(arr(&flat, "items").len(), 5);
    for item in arr(&flat, "items") {
        assert!(item.get("resume").is_none());
    }

    // 5) Finish ch(2) at last page: resume advances to ch(3) and reading_changes emits patch: null.
    let rev = s3["reading_revision"].as_i64().unwrap();
    e.put(
        &format!("/api/archives/{}/progress", ch(2)),
        v!({"page": 2, "client_time": 2001}),
    )
    .await;
    assert_eq!(
        e.j(&format!("/api/reading/changes?since={rev}")).await["patch"],
        Value::Null
    );
    let s4 = e.search("group=series").await;
    chk!(series_item(&s4); "resume.id" => (ch(3)), "resume.progress" => null);

    // 6) Manually unmark finished at ch(2) last page: stays on ch(2).
    let rev = s4["reading_revision"].as_i64().unwrap();
    e.put(
        &format!("/api/archives/{}/finished", ch(2)),
        v!({"finished": false}),
    )
    .await;
    assert_eq!(
        e.j(&format!("/api/reading/changes?since={rev}")).await["patch"],
        Value::Null
    );
    let s5 = e.search("group=series").await;
    chk!(series_item(&s5);
        "resume.id" => (ch(2)),
        "resume.progress" => {"page": 2, "client_time": 2001, "finished": false}
    );

    // 7) Re-mark ch(2) finished (advances to ch(3)), then re-read ch(2) page 0: stays on ch(2).
    e.put(
        &format!("/api/archives/{}/finished", ch(2)),
        v!({"finished": true}),
    )
    .await;
    let s6 = e.search("group=series").await;
    chk!(series_item(&s6); "resume.id" => (ch(3)));
    let rev = s6["reading_revision"].as_i64().unwrap();
    e.put(
        &format!("/api/archives/{}/progress", ch(2)),
        v!({"page": 0, "client_time": 2002}),
    )
    .await;
    assert_eq!(
        e.j(&format!("/api/reading/changes?since={rev}")).await["patch"],
        Value::Null
    );
    let s7 = e.search("group=series").await;
    chk!(series_item(&s7);
        "resume.id" => (ch(2)),
        "resume.progress" => {"page": 0, "client_time": 2002, "finished": true}
    );

    // 8) Equal client_time tie-break: larger archive_id wins (matching nextVolume).
    e.put(
        &format!("/api/archives/{}/progress", ch(3)),
        v!({"page": 1, "client_time": 2002}),
    )
    .await;
    let tie_winner = ch(2).max(ch(3));
    let s8 = e.search("group=series").await;
    chk!(series_item(&s8); "resume.id" => tie_winner);

    // 9) Finish final chapter ch(4): stays on ch(4).
    e.put(
        &format!("/api/archives/{}/progress", ch(4)),
        v!({"page": 2, "client_time": 3000}),
    )
    .await;
    let s9 = e.search("group=series").await;
    chk!(series_item(&s9);
        "resume.id" => (ch(4)),
        "resume.progress" => {"page": 2, "client_time": 3000, "finished": true}
    );

    // 10) Re-read ch(1) earlier page: target returns to ch(1) == item.id, so resume is omitted.
    e.put(
        &format!("/api/archives/{}/progress", ch(1)),
        v!({"page": 0, "client_time": 4000}),
    )
    .await;
    let s10 = e.search("group=series").await;
    let item10 = series_item(&s10);
    assert_eq!(item10["id"], ch(1));
    chk!(item10; "progress" => {"page": 0, "client_time": 4000, "finished": true});
    assert!(item10.get("resume").is_none());

    // 11) Series outside top-100 recent_grouped: switching resume target still invalidates patch.
    let e2 = Env::new().await;
    let mut sql =
        String::from("BEGIN; INSERT INTO series(id,name,key) VALUES (1,'冷门系列','冷门系列');");
    for ch_no in 1..=3 {
        sql.push_str(&format!(
            "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,series_id,volume)
             VALUES({ch_no},'冷门系列/第{ch_no:02}话.cbz','冷门系列 第{ch_no:02}话','',1,1,'q',3,1,0,1,{ch_no});"
        ));
    }
    for n in 1..=105 {
        let id = 100 + n;
        sql.push_str(&format!(
            "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
             VALUES({id},'热门{n}.cbz','热门{n}','',1,1,'q',3,1,0);
             INSERT INTO progress(archive_id,page,client_time,updated_at,finished)
             VALUES({id},0,{},1,0);",
            10_000 + n
        ));
    }
    sql.push_str("COMMIT;");
    e2.sql_batch(&sql);
    e2.refresh().await;

    let q_cold = format!("group=series&q={}", encode_q("冷门系列"));
    let cold0 = e2.search(&q_cold).await;
    assert_eq!(cold0["items"][0]["id"], 1);
    assert!(cold0["items"][0].get("resume").is_none());
    let rev = cold0["reading_revision"].as_i64().unwrap();

    // Older than all 105 recent entries, so recent/recent_grouped/new_count stay unchanged,
    // yet the series resume target changes from 1 to 2 -> patch must be null.
    e2.put(
        "/api/archives/2/progress",
        v!({"page": 0, "client_time": 500}),
    )
    .await;
    let c1 = e2.j(&format!("/api/reading/changes?since={rev}")).await;
    assert_eq!(c1["patch"], Value::Null);
    let cold1 = e2.search(&q_cold).await;
    chk!(cold1["items"][0]; "id" => 1, "resume.id" => 2, "resume.progress.page" => 0);

    // Turning a page inside ch(2) without changing the resume target emits an in-place patch.
    let rev = cold1["reading_revision"].as_i64().unwrap();
    e2.put(
        "/api/archives/2/progress",
        v!({"page": 1, "client_time": 501}),
    )
    .await;
    let c2 = e2.j(&format!("/api/reading/changes?since={rev}")).await;
    chk!(c2; "patch.id" => 2, "patch.progress.page" => 1);

    // Finishing ch(2) advances target from 2 to 3 -> patch must be null again.
    let rev = c2["reading_revision"].as_i64().unwrap();
    e2.put(
        "/api/archives/2/progress",
        v!({"page": 2, "client_time": 502}),
    )
    .await;
    let c3 = e2.j(&format!("/api/reading/changes?since={rev}")).await;
    assert_eq!(c3["patch"], Value::Null);
    let cold2 = e2.search(&q_cold).await;
    chk!(cold2["items"][0]; "id" => 1, "resume.id" => 3, "resume.progress" => null);
}
