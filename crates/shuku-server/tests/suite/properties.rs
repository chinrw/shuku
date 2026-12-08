use super::{Env, Fixture, item_ids, prop, tag};
use axum::http::StatusCode as S;
use serde_json::json;
use shuku_archive::{content_hash, quick_hash};
use std::{
    fs::{self, File},
    time::{Duration, UNIX_EPOCH},
};
use zip::CompressionMethod;

#[tokio::test]
async fn prop_progress_bounds_and_lrr_move_preservation() {
    let f = Fixture::new();
    f.write_raw(
        "empty.zip",
        b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
    );
    f.archive_with_pages("three.cbz", 3);
    let e = f.boot().await;
    e.scan().await;
    let (empty_id, three_id) = (e.id("empty.zip"), e.id("three.cbz"));
    let (u_fin, u_prog) = (
        format!("/api/archives/{empty_id}/finished"),
        format!("/api/archives/{three_id}/progress"),
    );
    let mut store = e.store();
    let (mut rng, mut ts) = (prop::Rng::from_env(), 100_i64);
    for _ in 0..24 {
        ts += rng.range(1, 50);
        let raw = rng.usize(10) as u32;
        assert!(!store.write_progress(empty_id, raw, ts).unwrap());
        assert!(store.write_progress(three_id, raw, ts).unwrap());
        let p3 = store.archive(three_id).unwrap().unwrap().progress.unwrap();
        assert!(p3.page < 3);
        e.ms("PUT", &u_fin, json!({"finished": rng.bool()}), S::OK)
            .await;
        assert!(store.archive(empty_id).unwrap().unwrap().progress.is_none());
        let bad = json!({"page": 3 + rng.usize(5), "client_time": ts + 1});
        e.ms("PUT", &u_prog, bad, S::BAD_REQUEST).await;
    }

    let (e, ids) = Env::scanned(&["a/book.cbz"]).await;
    let id = ids[0];
    let mut store = e.store();
    let mut meta = store.archive(id).unwrap().unwrap().metadata;
    (meta.title, meta.summary) = ("人工修改标题".into(), "人工简介".into());
    store
        .save_archive(Some(id), &meta, &store.pages(id).unwrap())
        .unwrap();
    e.set_tags(id, &[("artist", "real")]);
    let (x40, t_fake) = ("x".repeat(40), &[("artist", "fake")]);
    e.stage_lrr("b/book.cbz", &x40, "不该覆盖", t_fake, Some(123), None);
    e.mv("a/book.cbz", "b/book.cbz");
    let r = e.scan().await;
    assert_eq!((r.added, r.moved), (0, 1));
    let after = store.archive(id).unwrap().unwrap();
    assert_eq!(after.metadata.title, "人工修改标题");
    assert_eq!(after.metadata.summary, "人工简介");
    assert_eq!(after.tags, vec![tag("artist", "real")]);
}

#[tokio::test]
async fn prop_emptied_folder_zero_zip_webtoon_and_metadata_invariants() {
    for leave_txt in [false, true] {
        let f = Fixture::new();
        let png = Fixture::png_bytes(16, 24);
        f.folder("folder_book", &[("01.png", &png)]);
        if leave_txt {
            f.write_raw("folder_book/readme.txt", b"keep");
        }
        let e = f.boot_scan().await;
        let id = e.id("folder_book");
        e.rm("folder_book/01.png");
        e.scan().await;
        assert_eq!(e.book(id).await["missing"], true);
        assert_eq!(
            e.j("/api/admin/issues").await["missing"]["items"][0]["id"],
            id
        );
        let del = e
            .ok("POST", "/api/admin/missing/delete", json!({"ids": [id]}))
            .await;
        assert_eq!(del["deleted"], json!([id]));
        e.gs(&format!("/api/archives/{id}"), S::NOT_FOUND).await;
    }

    let f = Fixture::new();
    let empty: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    f.write_raw("a.zip", empty);
    f.write_raw("b.zip", empty);
    let e = f.boot().await;
    e.scan().await;
    e.sql_batch("UPDATE archive SET auto_copy=0");
    e.hash().await;
    let (a, b) = (e.id("a.zip"), e.id("b.zip"));
    let hash = content_hash(e.p("a.zip")).unwrap();
    assert_eq!(
        quick_hash(e.p("a.zip")).unwrap(),
        quick_hash(e.p("b.zip")).unwrap()
    );
    let merge = json!({"keep": a, "others": [b], "hash": hash});
    e.ms("POST", "/api/admin/duplicates/merge", merge, S::OK)
        .await;
    assert_eq!(
        e.gs(&format!("/api/archives/{a}/file"), S::OK).await.bytes,
        empty
    );

    let f = Fixture::new();
    let tall = Fixture::png_bytes(1, 70_000);
    f.zip("tall.cbz", CompressionMethod::Stored, &[("1.png", &tall)]);
    f.zip(
        "broken.cbz",
        CompressionMethod::Stored,
        &[("1.jpg", &[0_u8; 256])],
    );
    let e = f.boot().await;
    e.scan().await;
    let (tall_id, broken_id) = (e.id("tall.cbz"), e.id("broken.cbz"));
    let cover = e.book(tall_id).await["cover_url"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = e.g(&cover).await;
    assert!(
        matches!(r.status, S::OK | S::UNPROCESSABLE_ENTITY),
        "{} {}",
        r.status,
        r.text()
    );
    let bp = e.page0_url(broken_id).await;
    e.gh(&bp, &[("if-none-match", "*")])
        .await
        .is(S::UNPROCESSABLE_ENTITY);

    let (e, ids) = Env::scanned(&["a.cbz", "b.cbz"]).await;
    let c1 = e.create_cat(json!({"name": "后建未置顶"})).await;
    let c2 = e
        .create_cat(json!({"name": "先置顶", "pinned": true}))
        .await;
    for cid in [c1, c2] {
        let u = format!("/api/categories/{cid}/archives/{}", ids[0]);
        e.call("PUT", &u, S::NO_CONTENT).await;
    }
    e.refresh().await;
    let items = e.search("").await["items"].clone();
    let item0 = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == ids[0])
        .unwrap();
    assert_eq!(item0["categories"], e.book(ids[0]).await["categories"]);
    let st = e
        .ok(
            "PUT",
            "/api/saved-tags",
            json!({"tag": "  Artist : Alpha  "}),
        )
        .await;
    assert_eq!(st["tags"], json!(["artist:alpha"]));

    let f = Fixture::new();
    let png = Fixture::png_bytes(16, 16);
    let dirty = b"<ComicInfo><Title>Valid Title</Title><Penciller>Good Artist</Penciller><Web>https://a.org/1 https://b.org/2</Web></ComicInfo>";
    f.zip(
        "book.cbz",
        CompressionMethod::Stored,
        &[("1.png", &png), ("ComicInfo.xml", dirty)],
    );
    let e = f.boot().await;
    e.set("metadata", json!({"comicinfo": {"auto": true}}))
        .await;
    e.scan().await;
    let id = e.id("book.cbz");
    chk!(e.book(id).await; "title" => "Valid Title", "tags" => [{"namespace": "artist", "values": ["Good Artist"]}]);
    let (_, token) = e.app.create_device_token("agent").unwrap();
    let bearer = format!("Bearer {token}");
    let call_cand = |provider: &str| json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "get_metadata_candidate", "arguments": {"id": id, "provider": provider}}});
    for bad in ["", "  ", "../x", "a/b"] {
        let reply = e
            .req(
                "POST",
                "/mcp",
                Some(call_cand(bad)),
                &[("authorization", &bearer)],
            )
            .await
            .expect_json(S::OK);
        assert_eq!(reply["error"]["code"], -32602, "provider={bad:?}: {reply}");
    }
    let unk = e
        .req(
            "POST",
            "/mcp",
            Some(call_cand("unknown")),
            &[("authorization", &bearer)],
        )
        .await
        .expect_json(S::OK);
    assert_eq!(unk["result"]["isError"], true, "{unk}");

    let e = Env::new().await;
    e.set("metadata", json!({"translation": {"enabled": true}}))
        .await;
    let fixed = UNIX_EPOCH + Duration::from_secs(1);
    let db = e.config.data_dir.join("db.text.json");
    let write_db = |entries: &str| {
        fs::write(&db, entries).unwrap();
        File::open(&db).unwrap().set_modified(fixed).unwrap();
    };
    write_db(
        r#"{"data":[{"namespace":"female","frontMatters":{"name":"女性"},"data":{"a":{"name":"甲"}}}]}"#,
    );
    assert_eq!(
        e.j("/api/admin/metadata").await["translation"]["entries"],
        1
    );
    write_db(
        r#"{"data":[{"namespace":"female","frontMatters":{"name":"女性"},"data":{"a":{"name":"甲"},"bb":{"name":"乙"}}}]}"#,
    );
    assert_eq!(
        e.j("/api/admin/metadata").await["translation"]["entries"],
        2
    );
}

async fn check_series_non_empty(rng: &mut prop::Rng) {
    let f = Fixture::new();
    let punct: String = (0..=rng.usize(4))
        .map(|_| *rng.pick(&['.', '-', '_', ' ']))
        .collect();
    let vol = rng.pick(&["Vol.1", "Vol.2", "第1卷", "01", "02"]);
    let name = format!("dir/{punct}{vol}.cbz");
    f.archive_with_pages(&name, 1);
    f.archive_with_pages("dir/other Vol.9.cbz", 1);
    let e = f.boot().await;
    e.scan().await;
    for s in e.series_names() {
        assert!(!s.trim().is_empty(), "empty series name for {name}");
    }
}

async fn check_csrf(e: &Env, rng: &mut prop::Rng) {
    let sfs = *rng.pick(&[
        None,
        Some("same-origin"),
        Some("cross-site"),
        Some("same-site"),
    ]);
    let host = *rng.pick(&[
        "Library:3002",
        "library:3002",
        "localhost:443",
        "library:80",
    ]);
    let origins = [
        None,
        Some("http://library:3002"),
        Some("http://LIBRARY:3002"),
        Some("https://localhost"),
        Some("http://library"),
        Some("http://evil.example"),
    ];
    let origin = *rng.pick(&origins);
    let mut h = vec![("host", host)];
    if let Some(s) = sfs {
        h.push(("sec-fetch-site", s));
    }
    if let Some(o) = origin {
        h.push(("origin", o));
    }
    let ok_sfs = matches!(sfs, None | Some("same-origin"));
    let ok_org = origin.is_none_or(|o| {
        let (scheme, rest) = o.split_once("://").unwrap();
        let def = if scheme == "https" { "443" } else { "80" };
        let (oh, op) = rest.split_once(':').unwrap_or((rest, def));
        let (hh, hp) = host.split_once(':').unwrap_or((host, "80"));
        oh.eq_ignore_ascii_case(hh) && op == hp
    });
    let exp = if ok_sfs && ok_org {
        S::OK
    } else {
        S::FORBIDDEN
    };
    e.req("POST", "/api/admin/refresh", None, &h).await.is(exp);
}

async fn check_keyset_pagination(rng: &mut prop::Rng) {
    let (e, ids) = Env::scanned(&["a.cbz", "b.cbz", "c.cbz", "d.cbz"]).await;
    let mut expected = Vec::new();
    e.store()
        .write(|w| {
            for &id in &ids {
                for &p in &["anilist", "bangumi", "ehentai"] {
                    if rng.bool() {
                        expected.push((id, p.to_string()));
                        w.queue_metadata(id, p)?;
                        w.save_metadata_candidate(id, p, r#"{"tags":[]}"#, 1000)?;
                    }
                }
            }
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();
    expected.sort();
    if let Some(&(first_id, _)) = expected.first() {
        let u = format!("/api/metadata/queue?after={first_id}&after_provider=&limit=2");
        for item in e.j(&u).await["items"].as_array().unwrap() {
            assert!(item["id"].as_i64().unwrap() > first_id);
        }
    }
    let (limit, mut seen, mut cursor) = (1 + rng.usize(3), Vec::new(), None::<(i64, String)>);
    loop {
        let uri = match &cursor {
            None => format!("/api/metadata/candidates?limit={limit}"),
            Some((a, p)) => {
                format!("/api/metadata/candidates?limit={limit}&after={a}&after_provider={p}")
            }
        };
        let page = e.j(&uri).await;
        let items = page["items"].as_array().unwrap();
        let pair = |i: &serde_json::Value| {
            (
                i["id"].as_i64().unwrap(),
                i["provider"].as_str().unwrap().to_owned(),
            )
        };
        seen.extend(items.iter().map(pair));
        if page["more"] == true {
            assert!(!items.is_empty());
            cursor = Some(pair(items.last().unwrap()));
        } else {
            break;
        }
    }
    assert_eq!(seen, expected);
}

async fn check_after_vs_offset(e: &Env, rng: &mut prop::Rng) {
    let sort = *rng.pick(&["title", "pages", "date", "ns:even"]);
    let (order, limit) = (*rng.pick(&["asc", "desc"]), 1 + rng.usize(3));
    let (mut by_off, mut offset) = (Vec::new(), 0);
    loop {
        let q = format!("sort={sort}&order={order}&limit={limit}&offset={offset}");
        let batch = item_ids(&e.search(&q).await);
        if batch.is_empty() {
            break;
        }
        offset += batch.len();
        by_off.extend(batch);
    }
    let (mut by_after, mut after) = (Vec::new(), None::<i64>);
    loop {
        let base = format!("sort={sort}&order={order}&limit={limit}");
        let q = after.map_or_else(|| base.clone(), |a| format!("{base}&after={a}"));
        let page = e.search(&q).await;
        by_after.extend(item_ids(&page));
        match page["next_after"].as_i64() {
            Some(n) => after = Some(n),
            None => break,
        }
    }
    assert_eq!(by_off, by_after, "sort={sort} order={order} limit={limit}");
}

#[test]
fn prop_randomized_invariants() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    prop::check("series_non_empty", 12, |rng, _| {
        rt.block_on(check_series_non_empty(rng))
    });

    let e = rt.block_on(Env::new());
    prop::check("csrf_and_hosts", 20, |rng, _| {
        rt.block_on(check_csrf(&e, rng))
    });
    rt.block_on(async {
        e.set("server", json!({"allowed_hosts": ["books.example.ts.net"]}))
            .await;
        e.gh("/api/search", &[("host", "[notdot].evil.com")])
            .await
            .is(S::MISDIRECTED_REQUEST);
        for bad in ["bad\thost", "bad\nhost", "[bad]"] {
            let b = json!({"allowed_hosts": [bad]});
            e.ms("PUT", "/api/admin/settings/server", b, S::BAD_REQUEST)
                .await;
        }
    });

    prop::check("keyset_pagination", 6, |rng, _| {
        rt.block_on(check_keyset_pagination(rng))
    });

    let (e, ids) = rt.block_on(Env::scanned(&["a.cbz", "b.cbz", "c.cbz", "d.cbz"]));
    for (i, &id) in ids.iter().enumerate() {
        let even = format!("v_{i}");
        let mut tags = vec![("artist", "=LOVE"), ("other", "<3")];
        if i % 2 == 0 {
            tags.push(("even", even.as_str()));
        }
        e.set_tags(id, &tags);
    }
    rt.block_on(async {
        e.refresh().await;
        for q in ["q=artist:%5C%3DLOVE%24", "q=other:%5C%3C3%24"] {
            assert_eq!(e.search(q).await["total"], 4, "{q}");
        }
    });
    prop::check("after_vs_offset", 8, |rng, _| {
        rt.block_on(check_after_vs_offset(&e, rng))
    });
    prop::check("download_if_range_and_disposition", 6, |rng, _| {
        rt.block_on(check_download_if_range(rng))
    });
    prop::check("thumbnail_bounds_and_broken", 8, |rng, _| {
        rt.block_on(check_thumbnail_bounds(rng))
    });
    prop::check("series_multi_batch_moves", 6, |rng, _| {
        rt.block_on(check_series_moves(rng))
    });
    prop::check("tag_normalization_dedup", 10, |rng, _| {
        rt.block_on(check_tag_norm(rng))
    });
    rt.block_on(check_concurrent_saved_tags());
}

async fn check_download_if_range(rng: &mut prop::Rng) {
    let name = *rng.pick(&["第1卷.cbz", "漫画 \"A\"\\B.cbz", "Vol 01 [テスト].cbz"]);
    let (f, len) = (Fixture::new(), 64 + rng.usize(64));
    let mut raw: Vec<u8> = (0..len).map(|_| rng.range(0, 255) as u8).collect();
    f.zip(name, CompressionMethod::Stored, &[("1.png", &raw)]);
    f.set_mtime(name, 1_700_000_000);
    let e = f.boot_scan().await;
    let a = std::fs::read(e.p(name)).unwrap();
    let u = format!("/api/archives/{}/file", e.id(name));
    let r = e.gs(&u, S::OK).await;
    let cd = r.headers["content-disposition"].to_str().unwrap();
    let fb = cd
        .split("filename=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert!(
        fb.is_ascii() && !fb.contains('\\') && cd.contains("filename*=UTF-8''") && r.bytes == a
    );
    let lm = r.headers["last-modified"].to_str().unwrap().to_owned();
    let p = e
        .gh(&u, &[("range", "bytes=4-15"), ("if-range", &lm)])
        .await
        .is(S::PARTIAL_CONTENT);
    assert_eq!(p.bytes, a[4..16]);
    raw[rng.usize(len)] ^= 0xff;
    e.zip(name, CompressionMethod::Stored, &[("1.png", &raw)]);
    e.set_mtime(name, 1_700_000_002);
    let b = std::fs::read(e.p(name)).unwrap();
    let stale = e
        .gh(&u, &[("range", "bytes=4-15"), ("if-range", &lm)])
        .await
        .is(S::OK);
    assert_eq!(stale.bytes, b);
}

async fn check_thumbnail_bounds(rng: &mut prop::Rng) {
    let &(sw, sh, broken) = rng.pick(&[
        (20, 30, false),
        (600, 900, false),
        (1, 70_000, false),
        (16, 16, true),
    ]);
    let f = Fixture::new();
    if broken {
        f.zip(
            "b.cbz",
            CompressionMethod::Stored,
            &[("1.jpg", &[0_u8; 128])],
        );
    } else {
        f.archive("b.cbz", sw, sh);
    }
    let e = f.boot_scan().await;
    let (item, w) = (
        e.search("").await["items"][0].clone(),
        *rng.pick(&[0, 400, 720, 1080, 2160, 3000]),
    );
    let cov = e.g(item["cover_url"].as_str().unwrap()).await;
    if broken {
        assert_eq!(cov.status, S::UNPROCESSABLE_ENTITY);
    } else if sh <= u16::MAX as u32 {
        assert_eq!(cov.status, S::OK);
        let (cw, ch) =
            image::GenericImageView::dimensions(&image::load_from_memory(&cov.bytes).unwrap());
        assert_eq!(cw, sw.min(500));
        assert!(ch <= u16::MAX as u32);
    } else {
        assert!(matches!(cov.status, S::OK | S::UNPROCESSABLE_ENTITY));
    }
    let u = format!("{}&w={w}", e.page0_url(item["id"].as_i64().unwrap()).await);
    let r = e.g(&u).await;
    if ![720, 1080, 1440, 2160].contains(&w) {
        assert_eq!(r.status, S::BAD_REQUEST);
    } else if broken || sh > u16::MAX as u32 {
        assert!(matches!(r.status, S::OK | S::UNPROCESSABLE_ENTITY));
    } else {
        assert_eq!(r.status, S::OK);
    }
}

async fn check_series_moves(rng: &mut prop::Rng) {
    let (e, _) =
        Env::scanned_pages(&[("作品/01.zip", 1), ("作品/02.zip", 2), ("作品/03.zip", 3)]).await;
    let sid = e.search("group=series").await["items"][0]["series"]["id"].clone();
    let (mut live, mut series_dir, mut next_v) = (
        vec![
            "作品/01.zip".to_owned(),
            "作品/02.zip".into(),
            "作品/03.zip".into(),
        ],
        "作品".to_owned(),
        4,
    );
    for _ in 0..5 {
        if rng.bool() && !live.is_empty() {
            let i = rng.usize(live.len());
            let dir = *rng.pick(&["新A", "新B", "作品"]);
            let dst = format!("{dir}/{}", live[i].rsplit('/').next().unwrap());
            e.mv(&live[i], &dst);
            live[i] = dst;
        } else {
            let p = format!("{series_dir}/{next_v:02}.zip");
            e.archive_with_pages(&p, next_v);
            live.push(p);
            next_v += 1;
        }
        if let Some(first) = live.first().and_then(|p| p.rsplit_once('/').map(|x| x.0))
            && live
                .iter()
                .all(|p| p.rsplit_once('/').map(|x| x.0) == Some(first))
        {
            series_dir = first.to_owned();
        }
        e.scan().await;
        let g = e.search("group=series").await;
        assert_eq!(g["total"], 1);
        assert_eq!(g["items"][0]["series"]["id"], sid);
        assert_eq!(g["items"][0]["series"]["volumes"], live.len());
    }
}

async fn check_tag_norm(rng: &mut prop::Rng) {
    let (e, ids) = Env::scanned(&["a.cbz"]).await;
    let pool = [
        " Artist : Alpha ",
        "artist:alpha",
        "GENRE:Action",
        " genre : action ",
        " Solo ",
        "solo",
    ];
    let mut picked = Vec::new();
    for _ in 0..4 {
        picked.push(*rng.pick(&pool));
    }
    let mut exp = std::collections::BTreeSet::new();
    for raw in &picked {
        let (ns, val) = raw.split_once(':').unwrap_or(("", raw));
        exp.insert(format!(
            "{}:{}",
            ns.trim().to_lowercase(),
            val.trim().to_lowercase()
        ));
    }
    let d = e
        .patch(
            &format!("/api/archives/{}", ids[0]),
            json!({"tags": picked}),
        )
        .await;
    let mut keys = Vec::new();
    for g in d["tags"].as_array().unwrap() {
        let ns = g["namespace"].as_str().unwrap();
        assert_eq!(ns, ns.trim());
        for v in g["values"].as_array().unwrap() {
            let s = v.as_str().unwrap();
            assert_eq!(s, s.trim());
            keys.push(format!("{}:{}", ns.to_lowercase(), s.to_lowercase()));
        }
    }
    let uniq: std::collections::BTreeSet<_> = keys.iter().cloned().collect();
    assert_eq!((keys.len(), uniq), (exp.len(), exp));
}

async fn check_concurrent_saved_tags() {
    let e = Env::new().await;
    let tasks: Vec<_> = (0..6)
        .map(|i| {
            let (r, body) = (
                e.router.clone(),
                json!({"tag": format!("  Artist : T{i}  ")}).to_string(),
            );
            let req = axum::http::Request::builder()
                .method("PUT")
                .uri("/api/saved-tags")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body))
                .unwrap();
            tokio::spawn(async move { tower::ServiceExt::oneshot(r, req).await.unwrap().status() })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap(), S::OK);
    }
    let tags = e.j("/api/saved-tags").await["tags"]
        .as_array()
        .unwrap()
        .clone();
    let exp: Vec<_> = (0..6).map(|i| json!(format!("artist:t{i}"))).collect();
    let mut sorted = tags.clone();
    sorted.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    assert_eq!((tags.len(), sorted), (6, exp));
}
