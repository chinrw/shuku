use super::{Env, Fixture, arr, restarted};
use axum::http::StatusCode as S;
use serde_json::{Value, json as v};
use std::fs;

const COMICINFO: &str = "<?xml version=\"1.0\"?>\n<ComicInfo><Title>Info Title</Title><Penciller>Info Artist</Penciller>\n<Genre>romance</Genre><Web>https://example.org/book/1</Web></ComicInfo>";

fn archive_with_comicinfo(f: &Fixture, name: &str, xml: &str) {
    f.archive(name, 4, 6);
    f.add_xml(name, xml);
}

fn tag_names(detail: &Value) -> Vec<String> {
    arr(detail, "tags")
        .iter()
        .flat_map(|g| {
            let ns = g["namespace"].as_str().unwrap();
            arr(g, "values")
                .iter()
                .map(move |val| format!("{ns}:{}", val.as_str().unwrap()))
        })
        .collect()
}

#[tokio::test]
async fn settings_merge_patches_reject_unknown_keys_and_hide_cookies() {
    let e = Env::new().await;
    let mu = "/api/admin/settings/metadata";
    chk!(e.j(mu).await; "filename.auto" => false, "replace_title" => true);
    let patch =
        v!({"filename": {"auto": true}, "ehentai": {"cookies": {"ipb_pass_hash": "secret"}}});
    let saved = e.set("metadata", patch).await;
    chk!(saved; "filename.auto" => true, "filename.regex" => "", "ehentai.cookies_set.ipb_pass_hash" => true);
    assert!(!saved.to_string().contains("secret"));

    let b0 = v!({"filename": {"atuo": true}});
    let b1 = v!({"filename": {"regex": "(unclosed"}});
    let b2 = v!({"translation": {"path": "/etc/passwd"}});
    let b3 = v!({"anilist": {"min_tag_rank": 101}});
    let b4 = v!({"anilist": {"min_tag_rank": 256}});
    let b5 = v!({"bangumi": {"tag_limit": 101}});
    e.bad_bodies(
        "PUT",
        mu,
        &[b0, b1, b2, b3, b4, b5, v!({"replace_title": "yes"})],
    )
    .await;

    let e = restarted(e).await;
    assert_eq!(e.j(mu).await["filename"]["auto"], true);
    let clr = v!({"ehentai": {"cookies": {"ipb_pass_hash": ""}}});
    assert_eq!(
        e.set("metadata", clr).await["ehentai"]["cookies_set"]["ipb_pass_hash"],
        false
    );
    e.cross("PUT", mu, Some(v!({"filename": {"auto": false}})))
        .await;
}

#[tokio::test]
async fn automatic_and_lrr_scan_metadata_and_queue() {
    let f = Fixture::new();
    archive_with_comicinfo(
        &f,
        "(C99) [Circle (Artist)] Book Title [Chinese].cbz",
        COMICINFO,
    );
    let e = f.boot().await;
    let all_auto =
        v!({"filename": {"auto": true}, "comicinfo": {"auto": true}, "ehentai": {"auto": true}});
    e.set("metadata", all_auto.clone()).await;
    e.scan().await;

    let detail = e
        .book(e.search("").await["items"][0]["id"].as_i64().unwrap())
        .await;
    chk!(detail; "title" => "Info Title", "source_url" => "https://example.org/book/1");
    let names = tag_names(&detail);
    for exp in [
        ":romance",
        "artist:Artist",
        "artist:Info Artist",
        "event:C99",
        "group:Circle",
        "language:Chinese",
    ] {
        assert!(names.contains(&exp.to_owned()), "{names:?}");
    }
    assert_eq!(
        e.j("/api/admin/metadata").await["providers"]["ehentai"]["queued"],
        1
    );
    assert_eq!(
        e.ds("/api/admin/metadata/queue", S::OK).await.parse_json()["removed"],
        1
    );
    e.scan().await;
    assert_eq!(
        e.j("/api/admin/metadata").await["providers"]["ehentai"]["queued"],
        0
    );

    // 全部关闭时不提取，LRR 暂存保留原信息并跳过队列
    let f2 = Fixture::new();
    archive_with_comicinfo(&f2, "[Artist] Title.cbz", COMICINFO);
    let e2 = f2.boot_scan().await;
    let d2 = e2.book(e2.id("[Artist] Title.cbz")).await;
    assert_eq!(d2["title"], "[Artist] Title");
    assert!(tag_names(&d2).is_empty());
    assert_eq!(
        e2.j("/api/admin/metadata").await["providers"]["ehentai"]["queued"],
        0
    );

    let f3 = Fixture::new();
    archive_with_comicinfo(&f3, "[Artist] Staged.cbz", COMICINFO);
    let a40 = "a".repeat(40);
    f3.stage_lrr("[Artist] Staged.cbz", &a40, "LRR 的标题", &[], None, None);
    let e3 = f3.boot().await;
    e3.set("metadata", all_auto).await;
    e3.scan().await;
    let d3 = e3.book(e3.id("[Artist] Staged.cbz")).await;
    assert_eq!(d3["title"], "LRR 的标题");
    assert!(tag_names(&d3).is_empty());
    assert_eq!(
        e3.j("/api/admin/metadata").await["providers"]["ehentai"]["queued"],
        0
    );
}

#[tokio::test]
async fn lrr_copy_merge_only_transfers_explicit_metadata_requests() {
    let f = Fixture::new();
    f.archive("a.cbz", 4, 6);
    f.stage_lrr("a.cbz", &"a".repeat(40), "LRR 标题", &[], None, None);
    let e = f.boot().await;
    e.set(
        "metadata",
        v!({"ehentai":{"auto":true}, "bangumi":{"auto":true}}),
    )
    .await;
    e.scan().await;
    let keep = e.id("a.cbz");
    let mut store = e.store();
    assert!(store.metadata_queue_counts().unwrap().is_empty());
    e.cp("a.cbz", "b.cbz");
    e.scan().await;
    let other = e.id("b.cbz");
    let next = |p| store.next_queued_metadata_entry(p).unwrap();
    let auto = next("ehentai").unwrap();
    let explicit = next("bangumi").unwrap();
    assert_eq!((auto.0, explicit.0), (other, other));
    // 手动重复入队，不增加任务或改变在途版本。
    e.post(
        "/api/metadata/queue",
        v!({"provider":"bangumi","ids":[other]}),
    )
    .await;
    assert_eq!(next("bangumi"), Some(explicit));
    e.hash().await;
    assert_eq!(e.find("b.cbz"), Some(keep));
    assert_eq!(next("ehentai"), None);
    let (id, version) = next("bangumi").unwrap();
    assert_eq!(id, keep);
    assert!(version > explicit.1);
    for (provider, (_, stale)) in [("ehentai", auto), ("bangumi", explicit)] {
        assert!(
            !store
                .write(|w| w.dequeue_metadata_version(other, provider, stale))
                .unwrap()
        );
    }
    assert_eq!(
        store.archive(keep).unwrap().unwrap().metadata.title,
        "LRR 标题"
    );
}

#[tokio::test]
async fn manual_apply_preview_and_translation_db() {
    let f = Fixture::new();
    archive_with_comicinfo(&f, "[Artist] Title.cbz", COMICINFO);
    f.archive("plain.cbz", 4, 6);
    let e = f.boot_scan().await;
    let (with_info, plain) = (e.id("[Artist] Title.cbz"), e.id("plain.cbz"));
    e.set("metadata", v!({"replace_title": false})).await;

    let uri = format!("/api/archives/{with_info}/metadata");
    chk!(e.post(&uri, v!({"provider": "filename"})).await; "title" => null, "tags" => [{"namespace": "artist", "value": "Artist"}]);
    assert_eq!(
        e.post(&uri, v!({"provider": "comicinfo"})).await["source_url"],
        "https://example.org/book/1"
    );
    let detail = e.book(with_info).await;
    assert_eq!(detail["title"], "[Artist] Title");
    assert_eq!(
        tag_names(&detail),
        [":romance", "artist:Artist", "artist:Info Artist"]
    );
    for apply in [false, true] {
        let res = e
            .post(&uri, v!({"provider": "comicinfo", "apply": apply}))
            .await;
        assert_eq!(res["tags"], v!([]));
    }

    let pu = format!("/api/archives/{plain}/metadata");
    e.ms(
        "POST",
        &pu,
        v!({"provider": "comicinfo"}),
        S::UNPROCESSABLE_ENTITY,
    )
    .await;
    let bad_u = v!({"provider": "filename", "url": "https://e-hentai.org/g/1/a/"});
    e.ms("POST", &pu, bad_u, S::BAD_REQUEST).await;
    e.ms("POST", &pu, v!({"provider": "nhentai"}), S::BAD_REQUEST)
        .await;
    let p_fn = v!({"provider": "filename"});
    e.ms("POST", "/api/archives/999/metadata", p_fn, S::NOT_FOUND)
        .await;

    // 预览不写入，且已有 summary/source_url 时留空
    let (ep, _) = Env::scanned(&["[Artist] Preview.cbz"]).await;
    let pid = ep.id("[Artist] Preview.cbz");
    let pu = format!("/api/archives/{pid}/metadata");
    let prev = ep
        .post(&pu, v!({"provider": "filename", "apply": false}))
        .await;
    chk!(prev; "title" => "Preview", "tags" => [{"namespace": "artist", "value": "Artist"}]);
    let pd = ep.book(pid).await;
    assert_eq!(pd["title"], "[Artist] Preview");
    assert!(tag_names(&pd).is_empty());

    let f2 = Fixture::new();
    archive_with_comicinfo(&f2, "book.cbz", COMICINFO);
    let e2 = f2.boot_scan().await;
    let bid = e2.id("book.cbz");
    let bu = format!("/api/archives/{bid}/metadata");
    let prev2 = e2
        .post(&bu, v!({"provider": "comicinfo", "apply": false}))
        .await;
    assert_eq!(prev2["source_url"], "https://example.org/book/1");
    let patch = v!({"summary": "已有的简介", "source_url": "https://example.org/other"});
    e2.patch(&format!("/api/archives/{bid}"), patch).await;
    let after = e2
        .post(&bu, v!({"provider": "comicinfo", "apply": false}))
        .await;
    chk!(after; "summary" => null, "source_url" => null, "title" => "Info Title");

    // E-Hentai 在无翻译库时提前 500
    e2.set("metadata", v!({"translation": {"enabled": true}}))
        .await;
    assert!(
        e2.j("/api/admin/metadata").await["translation"]["error"]
            .as_str()
            .unwrap()
            .contains("db.text.json")
    );
    let eh_b = v!({"provider": "ehentai", "url": "https://e-hentai.org/g/1/abc/"});
    let err = e2
        .ms("POST", &bu, eh_b, S::INTERNAL_SERVER_ERROR)
        .await
        .parse_json();
    assert!(err["error"].as_str().unwrap().contains("翻译数据库"));
    let tr = r#"{"data":[{"namespace":"female","frontMatters":{"name":"女性"},"data":{"x":{"name":"叉"}}}]}"#;
    fs::write(e2.config.data_dir.join("db.text.json"), tr).unwrap();
    assert_eq!(
        e2.j("/api/admin/metadata").await["translation"]["entries"],
        1
    );
}

#[tokio::test]
async fn online_queue_and_candidates_lifecycle() {
    let (e, ids) = Env::scanned(&["葬送的芙莉莲 第01卷.cbz"]).await;
    let id = ids[0];
    let qu = "/api/metadata/queue";
    let qr = e
        .post(qu, v!({"provider": "bangumi", "ids": [id, 999]}))
        .await;
    assert_eq!(qr, v!({"queued": [id], "not_found": [999]}));
    let bad_q = [
        v!({"provider": "filename", "ids": [id]}),
        v!({"provider": "bangumi", "ids": []}),
    ];
    e.bad_bodies("POST", qu, &bad_q).await;
    chk!(e.j(qu).await; "counts" => {"bangumi": 1}, "items" => [{"id": id, "provider": "bangumi", "title": "葬送的芙莉莲 第01卷"}]);
    assert_eq!(e.j(&format!("{qu}?after={id}")).await["items"], v!([]));
    chk!(e.j("/api/admin/metadata").await; "providers.bangumi.queued" => 1, "providers.anilist.queued" => 0);
    assert_eq!(
        e.ds(&format!("{qu}?provider=bangumi"), S::OK)
            .await
            .parse_json()["removed"],
        1
    );

    // 清空再入队推进版本：旧在途版本无法消费新入队条目，仅新版本能出队
    e.post(qu, v!({"provider": "bangumi", "ids": [id]})).await;
    let (_, v1) = e
        .store()
        .next_queued_metadata_entry("bangumi")
        .unwrap()
        .unwrap();
    assert_eq!(
        e.ds(&format!("{qu}?provider=bangumi"), S::OK)
            .await
            .parse_json()["removed"],
        1
    );
    e.post(qu, v!({"provider": "bangumi", "ids": [id]})).await;
    let (_, v2) = e
        .store()
        .next_queued_metadata_entry("bangumi")
        .unwrap()
        .unwrap();
    assert!(v2 > v1);
    assert!(
        !e.store()
            .write(|w| w.dequeue_metadata_version(id, "bangumi", v1))
            .unwrap()
    );
    chk!(e.j(qu).await; "counts" => {"bangumi": 1});
    assert!(
        e.store()
            .write(|w| w.dequeue_metadata_version(id, "bangumi", v2))
            .unwrap()
    );
    assert_eq!(e.j(qu).await["counts"], v!({}));

    e.store().write(|w| {
        let anilist = r#"{"tags": [{"namespace": "series", "value": "Sousou no Frieren"}, {"namespace": "", "value": "Magic"}], "summary": "The adventure is over.", "source_url": "https://anilist.co/manga/118586", "needs_review": true, "match_info": {"confidence": "needs_review", "candidate_url": "https://anilist.co/manga/118586", "reason": "manual check", "candidates": [{"url": "https://anilist.co/manga/118586", "qualified": true, "signals": {"from_cover": false, "from_title": true, "title": "exact", "creator": "unknown", "volume": "unknown", "pages": "unknown", "language": "unknown", "scanlator": "unknown", "score": 80}}]}}"#;
        w.save_metadata_candidate(id, "anilist", anilist, 1_700_000_000_000)?;
        w.save_metadata_candidate(id, "bangumi", r#"{"tags": []}"#, 1_700_000_000_001)
    }).unwrap();

    let cand_list = e.j("/api/metadata/candidates?provider=anilist").await;
    chk!(cand_list; "items.0.id" => id,
        "items.0.archive.title" => "葬送的芙莉莲 第01卷",
        "items.0.archive.path" => "葬送的芙莉莲 第01卷.cbz",
        "items.0.archive.page_count" => 2,
        "items.0.archive.image_revision" => 0,
        "items.0.archive.source_version" => 0,
        "items.0.archive.source_conflict" => false,
        "items.0.archive.source_placeholder" => null,
        "items.0.needs_review" => true,
        "items.0.match_info.confidence" => "needs_review",
        "items.0.match_info.candidates.0.url" => "https://anilist.co/manga/118586",
        "items.0.found.summary" => "The adventure is over.",
        "more" => false);

    let uri = format!("/api/metadata/candidates/{id}/anilist");
    let bad_c = [
        v!({"tags": [{"namespace": "", "value": "a, b"}]}),
        v!({"tagz": []}),
    ];
    e.bad_bodies("PUT", &uri, &bad_c).await;
    let put_c = v!({"tags": [{"namespace": "series", "value": "葬送的芙莉莲"}, {"namespace": "", "value": "魔法"}, {"namespace": "GENRE", "value": "Épique"}, {"namespace": "", "value": "魔法"}], "summary": "冒险结束了。", "source_url": "https://anilist.co/manga/118586"});
    e.ms("PUT", &uri, put_c, S::NO_CONTENT).await;
    // PUT updates `found` while preserving `needs_review` and `match_info` (including `candidates`).
    let after_put = e.j(&uri).await;
    chk!(after_put;
        "found.summary" => "冒险结束了。",
        "needs_review" => true,
        "match_info.confidence" => "needs_review",
        "match_info.reason" => "manual check",
        "match_info.candidates.0.url" => "https://anilist.co/manga/118586",
        "archive.path" => "葬送的芙莉莲 第01卷.cbz");

    // `save_candidate` validation: rejected with `apply: true` and with local providers.
    let meta_url = format!("/api/archives/{id}/metadata");
    e.bad_bodies(
        "POST",
        &meta_url,
        &[
            v!({"provider": "ehentai", "apply": true, "save_candidate": true}),
            v!({"provider": "filename", "apply": false, "save_candidate": true}),
            v!({"provider": "comicinfo", "apply": false, "save_candidate": true}),
        ],
    )
    .await;

    e.patch(
        &format!("/api/archives/{id}"),
        v!({"add_tags": ["genre:épique"]}),
    )
    .await;
    let app = e.post(&format!("{uri}/approve"), Value::Null).await;
    chk!(app; "summary" => "冒险结束了。", "tags" => [{"namespace": "series", "value": "葬送的芙莉莲"}, {"namespace": "", "value": "魔法"}]);
    let detail = e.book(id).await;
    chk!(detail; "summary" => "冒险结束了。", "source_url" => "https://anilist.co/manga/118586");
    assert_eq!(
        tag_names(&detail),
        [":魔法", "genre:épique", "series:葬送的芙莉莲"]
    );
    e.gs(&uri, S::NOT_FOUND).await;

    let bangumi = format!("/api/metadata/candidates/{id}/bangumi");
    e.ds(&bangumi, S::NO_CONTENT).await;
    e.ds(&bangumi, S::NOT_FOUND).await;
    e.gs(
        &format!("/api/metadata/candidates/{id}/filename"),
        S::BAD_REQUEST,
    )
    .await;
}

#[tokio::test]
async fn ehentai_rate_limit_settings_quota_persistence_and_queue_wait() {
    let f = Fixture::new();
    f.archive("Book A.cbz", 4, 6);
    let e = f.boot_scan().await;
    let id = e.id("Book A.cbz");
    let mu = "/api/admin/settings/metadata";

    // Defaults protect ExHentai out of the box.
    chk!(e.j(mu).await;
        "ehentai.request_interval_secs" => 10,
        "ehentai.quota_window_minutes" => 60,
        "ehentai.quota_max_books" => 30);

    // Out-of-range rate limit / quota patches return 400.
    e.bad_bodies(
        "PUT",
        mu,
        &[
            v!({"ehentai": {"request_interval_secs": 0}}),
            v!({"ehentai": {"request_interval_secs": 1}}),
            v!({"ehentai": {"request_interval_secs": 301}}),
            v!({"ehentai": {"quota_window_minutes": 0}}),
            v!({"ehentai": {"quota_window_minutes": 10081}}),
            v!({"ehentai": {"quota_max_books": 10001}}),
        ],
    )
    .await;

    let saved = e
        .set(
            "metadata",
            v!({"ehentai": {
                "request_interval_secs": 15,
                "quota_window_minutes": 30,
                "quota_max_books": 2
            }}),
        )
        .await;
    chk!(saved;
        "ehentai.request_interval_secs" => 15,
        "ehentai.quota_window_minutes" => 30,
        "ehentai.quota_max_books" => 2);

    // Seed two recent E-Hentai timestamps in SQLite and restart to verify persistence across restarts.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    e.store()
        .write(|w| {
            w.set_setting(
                "ehentai_quota_history",
                &vec![now_ms - 60_000, now_ms - 10_000],
            )
        })
        .unwrap();

    let e = restarted(e).await;
    chk!(e.j(mu).await;
        "ehentai.request_interval_secs" => 15,
        "ehentai.quota_window_minutes" => 30,
        "ehentai.quota_max_books" => 2);

    let st = e.j("/api/admin/metadata").await;
    chk!(st;
        "providers.ehentai.quota.used" => 2,
        "providers.ehentai.quota.limit" => 2,
        "providers.ehentai.quota.window_minutes" => 30);
    assert!(st["providers"]["ehentai"]["quota"]["reset_at"].is_i64());
    assert!(st["providers"]["bangumi"].get("quota").is_none());

    // Manual lookup returns HTTP 429 when the rolling book quota is full, without hitting the network.
    let r = e
        .ms(
            "POST",
            &format!("/api/archives/{id}/metadata"),
            v!({"provider": "ehentai", "apply": false}),
            S::TOO_MANY_REQUESTS,
        )
        .await
        .parse_json();
    assert!(
        r["error"].as_str().unwrap_or("").contains("2/2"),
        "expected quota details in 429 error: {r}"
    );

    // Invalid explicit URL still fails validation with 400 before checking quota.
    e.ms(
        "POST",
        &format!("/api/archives/{id}/metadata"),
        v!({"provider": "ehentai", "url": "https://example.org/g/1/a", "apply": false}),
        S::BAD_REQUEST,
    )
    .await;

    // Background worker keeps queued items waiting cleanly without failing or pausing while quota is full.
    e.post(
        "/api/metadata/queue",
        v!({"provider": "ehentai", "ids": [id]}),
    )
    .await;
    e.app.spawn_metadata_worker();
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let st_q = e.j("/api/admin/metadata").await;
    chk!(st_q;
        "providers.ehentai.queued" => 1,
        "providers.ehentai.failed" => 0,
        "providers.ehentai.done" => 0,
        "providers.ehentai.current" => null,
        "providers.ehentai.paused" => null);
    assert!(st_q["providers"]["ehentai"]["quota"]["reset_at"].is_i64());

    // Raising or disabling the quota immediately clears `reset_at`.
    e.ds("/api/metadata/queue?provider=ehentai", S::OK).await;
    e.set("metadata", v!({"ehentai": {"quota_max_books": 0}}))
        .await;
    let st_unlimited = e.j("/api/admin/metadata").await;
    chk!(st_unlimited;
        "providers.ehentai.quota.used" => 2,
        "providers.ehentai.quota.limit" => 0,
        "providers.ehentai.quota.reset_at" => null);
}

const TRANSLATION_TEST_DB: &str = r#"{"head":{},"version":7,"data":[
    {"namespace":"female","frontMatters":{"name":"女性"},"data":{"big breasts":{"name":"巨乳"},"glasses":{"name":"眼镜"}}},
    {"namespace":"male","frontMatters":{"name":"男性"},"data":{"sole male":{"name":"唯一男性"}}},
    {"namespace":"artist","frontMatters":{"name":"艺术家"},"data":{"info artist":{"name":"测试画师"}}},
    {"namespace":"group","frontMatters":{"name":"团队"},"data":{"circle":{"name":"测试社团"}}},
    {"namespace":"language","frontMatters":{"name":"语言"},"data":{"chinese":{"name":"汉语"},"translated":{"name":"翻译"}}},
    {"namespace":"parody","frontMatters":{"name":"原作"},"data":{"original":{"name":"原创"},"wake up girls":{"name":"Wake Up, Girls!"}}},
    {"namespace":"other","frontMatters":{"name":"其他"},"data":{"ai generated":{"name":"AI生成"},"full color":{"name":"全彩"}}},
    {"namespace":"reclass","frontMatters":{"name":"重新分类"},"data":{"doujinshi":{"name":"同人志"},"artistcg":{"name":"画师CG"},"cosplay":{"name":"Cosplay"}}}
]}"#;

#[tokio::test]
async fn scan_and_local_apply_auto_translate_tags_when_enabled() {
    let xml = "<?xml version=\"1.0\"?>\n<ComicInfo><Title>Info Title</Title><Penciller>Info Artist</Penciller>\
        <Genre>female:big breasts, other:ai generated, 其他:full color, 重新分类:artist cg, parody:wake up girls, romance</Genre>\
        <LanguageISO>chinese</LanguageISO></ComicInfo>";

    // 1. Disabled by default: tags remain untranslated.
    let f_off = Fixture::new();
    archive_with_comicinfo(&f_off, "(C99) [Circle (Artist)] Book [Chinese].cbz", xml);
    let e_off = f_off.boot().await;
    fs::write(
        e_off.config.data_dir.join("db.text.json"),
        TRANSLATION_TEST_DB,
    )
    .unwrap();
    e_off
        .set(
            "metadata",
            v!({"filename": {"auto": true}, "comicinfo": {"auto": true}}),
        )
        .await;
    e_off.scan().await;
    let tags_off = tag_names(
        &e_off
            .book(e_off.id("(C99) [Circle (Artist)] Book [Chinese].cbz"))
            .await,
    );
    assert!(
        tags_off.contains(&"female:big breasts".to_owned()),
        "{tags_off:?}"
    );
    assert!(
        tags_off.contains(&"language:Chinese".to_owned()),
        "{tags_off:?}"
    );
    assert!(!tags_off.contains(&"女性:巨乳".to_owned()), "{tags_off:?}");

    // 2. Enabled: scan auto-translates both ComicInfo & filename tags and deduplicates them.
    let f_on = Fixture::new();
    archive_with_comicinfo(&f_on, "(C99) [Circle (Artist)] Book [Chinese].cbz", xml);
    let e_on = f_on.boot().await;
    fs::write(
        e_on.config.data_dir.join("db.text.json"),
        TRANSLATION_TEST_DB,
    )
    .unwrap();
    e_on.set(
        "metadata",
        v!({
            "filename": {"auto": true},
            "comicinfo": {"auto": true},
            "translation": {"enabled": true}
        }),
    )
    .await;
    e_on.scan().await;
    let id = e_on.id("(C99) [Circle (Artist)] Book [Chinese].cbz");
    let tags_on = tag_names(&e_on.book(id).await);
    for exp in [
        ":romance",
        "event:C99",
        "女性:巨乳",
        "其他:AI生成",
        "其他:全彩",
        "重新分类:画师CG",
        "语言:汉语",
        "艺术家:测试画师",
        "艺术家:Artist",
        "团队:测试社团",
        // Comma-containing dict value falls back to namespace-only translation instead of dropping.
        "原作:wake up girls",
    ] {
        assert!(
            tags_on.contains(&exp.to_owned()),
            "missing {exp} in {tags_on:?}"
        );
    }
    assert!(
        !tags_on.iter().any(|t| t.starts_with("female:")),
        "{tags_on:?}"
    );
    assert!(
        !tags_on.iter().any(|t| t.starts_with("language:")),
        "{tags_on:?}"
    );

    // 3. Scan never fails hard when translation is enabled but db.text.json is missing.
    let f_missing = Fixture::new();
    archive_with_comicinfo(&f_missing, "missing_db.cbz", xml);
    let e_missing = f_missing.boot().await;
    e_missing
        .set(
            "metadata",
            v!({"comicinfo": {"auto": true}, "translation": {"enabled": true}}),
        )
        .await;
    assert_eq!(e_missing.scan().await.added, 1);
    let missing_tags = tag_names(&e_missing.book(e_missing.id("missing_db.cbz")).await);
    assert!(
        missing_tags.contains(&"female:big breasts".to_owned()),
        "{missing_tags:?}"
    );

    // 4. Manual preview & apply for local providers (`comicinfo`, `filename`) also auto-translate.
    let f_man = Fixture::new();
    archive_with_comicinfo(&f_man, "[Circle (Info Artist)] Manual [Chinese].cbz", xml);
    let e_man = f_man.boot_scan().await;
    fs::write(
        e_man.config.data_dir.join("db.text.json"),
        TRANSLATION_TEST_DB,
    )
    .unwrap();
    e_man
        .set("metadata", v!({"translation": {"enabled": true}}))
        .await;
    let mid = e_man.id("[Circle (Info Artist)] Manual [Chinese].cbz");
    let uri = format!("/api/archives/{mid}/metadata");
    let preview = e_man
        .post(&uri, v!({"provider": "comicinfo", "apply": false}))
        .await;
    let prev_tags: Vec<String> = arr(&preview, "tags")
        .iter()
        .map(|t| {
            format!(
                "{}:{}",
                t["namespace"].as_str().unwrap(),
                t["value"].as_str().unwrap()
            )
        })
        .collect();
    assert!(prev_tags.contains(&"女性:巨乳".to_owned()), "{prev_tags:?}");
    assert!(
        prev_tags.contains(&"其他:AI生成".to_owned()),
        "{prev_tags:?}"
    );
    assert!(
        prev_tags.contains(&"重新分类:画师CG".to_owned()),
        "{prev_tags:?}"
    );

    let applied = e_man
        .post(&uri, v!({"provider": "filename", "apply": true}))
        .await;
    let app_tags: Vec<String> = arr(&applied, "tags")
        .iter()
        .map(|t| {
            format!(
                "{}:{}",
                t["namespace"].as_str().unwrap(),
                t["value"].as_str().unwrap()
            )
        })
        .collect();
    assert!(
        app_tags.contains(&"团队:测试社团".to_owned()),
        "{app_tags:?}"
    );
    assert!(
        app_tags.contains(&"艺术家:测试画师".to_owned()),
        "{app_tags:?}"
    );
    assert!(app_tags.contains(&"语言:汉语".to_owned()), "{app_tags:?}");
}

#[tokio::test]
async fn remote_translation_url_validation_and_atomic_mock_updates() {
    use shuku_metadata::translate::{FetchOutcome, RemoteFetch};
    use std::sync::{Arc, Mutex};

    let e = Env::new().await;
    let mu = "/api/admin/settings/metadata";
    let upd = "/api/admin/metadata/translation/update";

    // Default settings include official URL and auto_update=true.
    let default_url = shuku_metadata::translate::DEFAULT_URL;
    let initial = e.j(mu).await;
    chk!(initial;
        "translation.enabled" => false,
        "translation.auto_update" => true,
        "translation.url" => default_url
    );

    // Reject non-HTTPS & SSRF URLs.
    e.bad_bodies(
        "PUT",
        mu,
        &[
            v!({"translation": {"url": "http://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json"}}),
            v!({"translation": {"url": "file:///etc/passwd"}}),
            v!({"translation": {"url": "https://127.0.0.1/db.text.json"}}),
            v!({"translation": {"url": "https://localhost/db.text.json"}}),
            v!({"translation": {"url": "https://192.168.0.231/db.text.json"}}),
            v!({"translation": {"url": "https://169.254.169.254/latest/meta-data/"}}),
            v!({"translation": {"url": "https://100.64.0.1/db.text.json"}}),
            v!({"translation": {"url": "https://[::1]/db.text.json"}}),
            v!({"translation": {"url": "https://internal-host/db.text.json"}}),
        ],
    )
    .await;

    // Empty URL is allowed (manual/local-only mode) and causes POST /update to return 400.
    chk!(e.set("metadata", v!({"translation": {"url": ""}})).await; "translation.url" => "");
    e.call("POST", upd, S::BAD_REQUEST).await;

    // Cross-site POST to /update is rejected with 403.
    e.cross("POST", upd, None).await;

    // Configure a valid HTTPS URL and seed an initial working db.text.json.
    let v1 = r#"{"data":[{"namespace":"female","frontMatters":{"name":"女性"},"data":{"glasses":{"name":"眼镜"}}}]}"#;
    let v2 = TRANSLATION_TEST_DB;
    fs::write(e.config.data_dir.join("db.text.json"), v1).unwrap();
    e.set(
        "metadata",
        v!({"translation": {"enabled": true, "url": "https://example.org/db.text.json", "auto_update": true}}),
    )
    .await;
    chk!(e.j("/api/admin/metadata").await;
        "translation.enabled" => true,
        "translation.entries" => 1,
        "translation.url" => "https://example.org/db.text.json",
        "translation.auto_update" => true,
        "translation.last_update_error" => null
    );
    assert!(e.j("/api/admin/metadata").await["translation"]["updated_at"].is_i64());

    // Scripted mock fetcher:
    // 1. Corrupt JSON -> 502, preserves v1 on disk, records last_update_error.
    // 2. Empty `{"data":[]}` -> 502, preserves v1 on disk.
    // 3. Valid v2 JSON -> 200, atomically replaces file, clears error, immediately updates cache.
    // 4. 304 NotModified (verifies ETag was sent!) -> 200 with updated=false, preserves v2.
    let seen_etags: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let replies: Arc<Mutex<Vec<shuku_metadata::Result<FetchOutcome>>>> =
        Arc::new(Mutex::new(vec![
            Ok(FetchOutcome::NotModified),
            Ok(FetchOutcome::Downloaded(RemoteFetch {
                bytes: v2.as_bytes().to_vec(),
                etag: Some("\"etag-v2\"".into()),
                last_modified: Some("Tue, 22 Dec 2026 14:16:23 GMT".into()),
            })),
            Ok(FetchOutcome::Downloaded(RemoteFetch {
                bytes: br#"{"data":[]}"#.to_vec(),
                etag: None,
                last_modified: None,
            })),
            Ok(FetchOutcome::Downloaded(RemoteFetch {
                bytes: b"not valid json".to_vec(),
                etag: None,
                last_modified: None,
            })),
        ]));
    let seen_clone = seen_etags.clone();
    e.app
        .set_translation_fetcher(Some(Arc::new(move |_url, etag, _lm| {
            seen_clone.lock().unwrap().push(etag);
            let next = replies.lock().unwrap().pop().expect("unexpected fetch");
            Box::pin(async move { next })
        })));

    // 1. Corrupt JSON fails closed and preserves v1.
    e.call("POST", upd, S::BAD_GATEWAY).await;
    assert_eq!(
        fs::read_to_string(e.config.data_dir.join("db.text.json")).unwrap(),
        v1
    );
    let st_err = e.j("/api/admin/metadata").await;
    assert_eq!(st_err["translation"]["entries"], 1);
    assert!(st_err["translation"]["last_update_error"].is_string());

    // 2. Empty DB fails closed and preserves v1.
    e.call("POST", upd, S::BAD_GATEWAY).await;
    assert_eq!(
        fs::read_to_string(e.config.data_dir.join("db.text.json")).unwrap(),
        v1
    );

    // 3. Valid v2 replaces atomically and refreshes cache immediately.
    let v2_len = v2.len();
    let r_v2 = e.call("POST", upd, S::OK).await.parse_json();
    chk!(r_v2;
        "updated" => true,
        "entries" => 14,
        "size_bytes" => v2_len,
        "source_url" => "https://example.org/db.text.json"
    );
    assert!(r_v2["updated_at"].is_i64());
    assert_eq!(
        fs::read_to_string(e.config.data_dir.join("db.text.json")).unwrap(),
        v2
    );
    chk!(e.j("/api/admin/metadata").await;
        "translation.entries" => 14,
        "translation.last_update_error" => null
    );

    // 4. 304 NotModified sends saved ETag and reports updated=false.
    let r_304 = e.call("POST", upd, S::OK).await.parse_json();
    chk!(r_304;
        "updated" => false,
        "entries" => 14,
        "size_bytes" => v2_len,
        "source_url" => "https://example.org/db.text.json"
    );
    assert_eq!(
        seen_etags
            .lock()
            .unwrap()
            .last()
            .cloned()
            .flatten()
            .as_deref(),
        Some("\"etag-v2\"")
    );

    // Backward-compatibility: legacy SQLite setting `{"translation": {"enabled": true}}` loads defaults.
    e.store()
        .write(|w| w.set_setting("metadata", &v!({"translation": {"enabled": true}})))
        .unwrap();
    let e = restarted(e).await;
    chk!(e.j(mu).await;
        "translation.enabled" => true,
        "translation.auto_update" => true,
        "translation.url" => default_url
    );
}

#[tokio::test]
async fn batch_apply_tag_translation_dry_run_merge_and_idempotency() {
    let (e, ids) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz"]).await;
    let (a, b, c) = (ids[0], ids[1], ids[2]);
    let apply_uri = "/api/admin/metadata/translation/apply";

    // Disabled -> 400.
    e.ms("POST", apply_uri, v!({"dry_run": true}), S::BAD_REQUEST)
        .await;
    // Cross-site -> 403.
    e.cross("POST", apply_uri, Some(v!({"dry_run": true})))
        .await;

    // Enabled without db.text.json -> 503.
    e.set("metadata", v!({"translation": {"enabled": true}}))
        .await;
    e.ms(
        "POST",
        apply_uri,
        v!({"dry_run": true}),
        S::SERVICE_UNAVAILABLE,
    )
    .await;

    fs::write(e.config.data_dir.join("db.text.json"), TRANSLATION_TEST_DB).unwrap();

    // Seed mixed legacy tags including:
    // - Archive `a`: BOTH `female:big breasts` and `女性:巨乳` (merge collision!),
    //   Chinese namespace with English values `其他:ai generated` and `重新分类:artist cg`,
    //   and non-EH tags that must stay untouched.
    // - Archive `b`: `female:big breasts`, `male:sole male`, `parody:wake up girls` (comma fallback).
    // - Archive `c`: already translated tags only.
    e.set_tags(
        a,
        &[
            ("female", "big breasts"),
            ("女性", "巨乳"),
            ("其他", "ai generated"),
            ("重新分类", "artist cg"),
            ("source", "https://exhentai.org/g/1/a/"),
            ("18comic_id", "999"),
            ("event", "C100"),
            ("", "rawtag"),
        ],
    );
    e.set_tags(
        b,
        &[
            ("female", "big breasts"),
            ("male", "sole male"),
            ("parody", "wake up girls"),
            ("重新分类", "cosplay"),
        ],
    );
    e.set_tags(c, &[("女性", "巨乳"), ("来源", "jm")]);
    e.refresh().await;

    // Dry run reports exact counts & samples without modifying DB.
    let dry = e.post(apply_uri, v!({"dry_run": true})).await;
    chk!(dry;
        "dry_run" => true,
        "tags_matched" => 6,
        "archives_affected" => 2,
        "tags_merged" => 1
    );
    let sample = arr(&dry, "sample");
    assert_eq!(sample[0]["from"], "female:big breasts");
    assert_eq!(sample[0]["to"], "女性:巨乳");
    assert_eq!(sample[0]["count"], 2);
    assert!(
        tag_names(&e.book(a).await).contains(&"female:big breasts".to_owned()),
        "dry_run must not mutate tags"
    );

    // Live apply commits atomically and refreshes search index immediately.
    let live = e.post(apply_uri, v!({"dry_run": false})).await;
    chk!(live;
        "dry_run" => false,
        "tags_matched" => 6,
        "archives_affected" => 2,
        "tags_merged" => 1
    );
    assert_eq!(live["sample"], dry["sample"]);

    assert_eq!(
        tag_names(&e.book(a).await),
        [
            ":rawtag",
            "18comic_id:999",
            "event:C100",
            "source:https://exhentai.org/g/1/a/",
            "其他:AI生成",
            "女性:巨乳",
            "重新分类:画师CG",
        ]
    );
    assert_eq!(
        tag_names(&e.book(b).await),
        [
            "原作:wake up girls",
            "女性:巨乳",
            "男性:唯一男性",
            "重新分类:Cosplay",
        ]
    );
    assert_eq!(tag_names(&e.book(c).await), ["女性:巨乳", "来源:jm"]);

    // Search index / tag suggestion API immediately reflects merged counts with zero `female:` tags.
    assert_eq!(arr(&e.j("/api/tags?prefix=female:").await, "tags").len(), 0);
    let zh_female = e.j("/api/tags?prefix=%E5%A5%B3%E6%80%A7:").await;
    chk!(zh_female; "tags.0.tag" => "女性:巨乳", "tags.0.count" => 3);

    // Strictly idempotent second run.
    let second = e.post(apply_uri, v!({"dry_run": true})).await;
    chk!(second;
        "dry_run" => true,
        "tags_matched" => 0,
        "archives_affected" => 0,
        "tags_merged" => 0,
        "sample" => []
    );
    let second_live = e.call("POST", apply_uri, S::OK).await.parse_json();
    chk!(second_live;
        "dry_run" => false,
        "tags_matched" => 0,
        "archives_affected" => 0,
        "tags_merged" => 0,
        "sample" => []
    );
}
