use super::{Env, Fixture, arr};
use axum::http::StatusCode as S;
use serde_json::{Value, json};
use std::fs;
use zip::CompressionMethod;

#[tokio::test]
async fn p1_exact_batch_source_lookup_and_coverage_contracts() {
    let f = Fixture::new();
    f.archive("v1.cbz", 10, 20);
    f.archive("v2.cbz", 14, 24);
    f.archive("other.cbz", 18, 28);
    f.archive("gone.cbz", 22, 32);

    // Before first scan: absence reports status="unknown" with scan_not_started coverage.
    let e = f.boot().await;
    let pre = e
        .post("/api/archives/lookup", json!({"gids": ["12345"]}))
        .await;
    assert_eq!(pre["coverage"]["reason"], "scan_not_started");
    assert_eq!(pre["gids"][0]["status"], "unknown");
    assert_eq!(pre["gids"][0]["matches"], json!([]));

    e.scan().await;
    e.hash().await;
    // Add an identical copy after v1.cbz is indexed so v1.cbz stays primary and copies/v1-copy.cbz merges as copy.
    e.cp("v1.cbz", "copies/v1-copy.cbz");
    e.scan().await;
    e.hash().await;
    let (v1, v2, other, gone) = (
        e.id("v1.cbz"),
        e.id("v2.cbz"),
        e.id("other.cbz"),
        e.id("gone.cbz"),
    );

    // Assign sources across source_url (with secret credentials/query), source:, gid:, eh_gid:,
    // fake domain, and conflicting sources.
    e.store()
        .write(|w| {
            w.set_source_url(
                v1,
                Some("https://user:secretpass@exhentai.org/g/123/AbCdEf0123/?token=leak#frag"),
            )?;
            w.add_tags(
                v2,
                &[
                    shuku_store::Tag {
                        namespace: "gid".into(),
                        value: "123".into(),
                    },
                    shuku_store::Tag {
                        namespace: "eh_gid".into(),
                        value: "555".into(),
                    },
                ],
            )?;
            w.set_source_url(other, Some("https://e-hentai.org/g/1234/ffffffff00/"))?;
            w.add_tags(
                other,
                &[shuku_store::Tag {
                    namespace: "source".into(),
                    value: "https://e-hentai.org.evil.com/g/123/abcdef0123/".into(),
                }],
            )?;
            w.add_tags(
                gone,
                &[shuku_store::Tag {
                    namespace: "source".into(),
                    value: "https://e-hentai.org/g/777/aaaaaaaaaa/".into(),
                }],
            )?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Mark gone.cbz missing via rescan.
    e.rm("gone.cbz");
    e.scan().await;

    let res = e
        .post(
            "/api/archives/lookup",
            json!({
                "gids": ["123", 1234, "777", "999999"],
                "source_urls": [
                    "https://g.e-hentai.org/g/123/abcdef0123/?p=2",
                    "https://e-hentai.org.evil.com/g/123/abcdef0123/"
                ],
                "paths": ["v1.cbz", "copies/v1-copy.cbz", "gone.cbz", "nonexistent.cbz"]
            }),
        )
        .await;

    assert!(res.get("coverage").is_none());
    // GID 123 returns BOTH v1 and v2 (status="multiple"), never 1234 or evil domain.
    assert_eq!(res["gids"][0]["status"], "multiple");
    let g123_ids: Vec<i64> = arr(&res["gids"][0], "matches")
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect();
    assert_eq!(g123_ids, [v1, v2]);
    // Secret credentials and query tokens must not leak anywhere in the response.
    let body_text = res.to_string();
    assert!(!body_text.contains("secretpass") && !body_text.contains("token=leak"));
    // v2 has conflicting GIDs (123 vs 555) -> conflict explicitly reported with evidence.
    let m_v2 = &res["gids"][0]["matches"][1];
    assert_eq!(m_v2["source_conflict"], true);
    assert!(
        arr(m_v2, "conflict_reasons")
            .iter()
            .any(|r| r == "multiple_eh_gids")
    );
    assert_eq!(arr(m_v2, "sources").len(), 2);

    // GID 1234 matches only other.
    assert_eq!(res["gids"][1]["status"], "matched");
    assert_eq!(res["gids"][1]["matches"][0]["id"], other);
    // GID 777 is missing.
    assert_eq!(res["gids"][2]["status"], "missing");
    assert_eq!(res["gids"][2]["matches"][0]["missing"], true);
    // GID 999999 is reliably absent.
    assert_eq!(res["gids"][3]["status"], "not_found");

    // Normalized URL matches v1 across host/scheme/query variants; fake domain matches only its own URL, never v1.
    assert_eq!(res["source_urls"][0]["status"], "matched");
    assert_eq!(res["source_urls"][0]["matches"][0]["id"], v1);
    assert_eq!(res["source_urls"][1]["matches"][0]["id"], other);

    // Primary vs copy vs missing vs absent path lookup.
    assert_eq!(res["paths"][0]["status"], "matched");
    assert_eq!(res["paths"][0]["matches"][0]["match_kind"], "primary");
    assert_eq!(res["paths"][1]["status"], "matched");
    assert_eq!(res["paths"][1]["matches"][0]["match_kind"], "copy");
    assert_eq!(res["paths"][1]["matches"][0]["id"], v1);
    assert_eq!(res["paths"][2]["status"], "missing");
    assert_eq!(res["paths"][3]["status"], "not_found");

    // Validation errors -> 400.
    for bad in [
        json!({}),
        json!({"gids": ["0"]}),
        json!({"gids": ["123abc"]}),
        json!({"source_urls": ["javascript:alert(1)"]}),
        json!({"paths": ["../escape.cbz"]}),
        json!({"paths": ["/abs/path.cbz"]}),
    ] {
        e.ms("POST", "/api/archives/lookup", bad, S::BAD_REQUEST)
            .await;
    }
}

#[tokio::test]
async fn p1_version_preview_handles_dual_progress_order_inserts_spreads_translations_and_snapshot()
{
    let f = Fixture::new();
    // Construct 4 distinct valid PNG pages + 1 landscape spread page + 4 distinct translated pages.
    let p0 = Fixture::png_bytes(10, 20);
    let p1 = Fixture::png_bytes(11, 20);
    let p2 = Fixture::png_bytes(12, 20);
    let p3 = Fixture::png_bytes(13, 20);
    let credit = Fixture::png_bytes(14, 20);
    let spread = Fixture::png_bytes(40, 20); // landscape width > 1.15 * height
    let t0 = Fixture::png_bytes(15, 20);
    let t1 = Fixture::png_bytes(16, 20);
    let t2 = Fixture::png_bytes(17, 20);
    let t3 = Fixture::png_bytes(18, 20);

    // 1. Two 4-page versions with IDENTICAL page count (4 vs 4) but SWAPPED pages 1 & 2,
    //    BOTH with reading progress (mirrors the 76p vs 76p dual-progress case!).
    f.zip(
        "dual_src.cbz",
        CompressionMethod::Stored,
        &[
            ("1.png", &p0),
            ("2.png", &p1),
            ("3.png", &p2),
            ("4.png", &p3),
        ],
    );
    f.zip(
        "dual_dst.cbz",
        CompressionMethod::Deflated,
        &[
            ("1.png", &p0),
            ("2.png", &p2),
            ("3.png", &p1),
            ("4.png", &p3),
        ],
    );
    // 2. Inserted credit page at front + deleted p3 (4p -> 4p or 5p -> test anchor shift).
    f.zip(
        "shifted.cbz",
        CompressionMethod::Stored,
        &[
            ("0.png", &credit),
            ("1.png", &p0),
            ("2.png", &p1),
            ("3.png", &p2),
            ("4.png", &p3),
        ],
    );
    // 3. Spread version (2 single pages merged into 1 landscape spread).
    f.zip(
        "spread.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &spread), ("3.png", &p3)],
    );
    // 4. Translated version (zero shared hashes, different language tags).
    f.zip(
        "translated.cbz",
        CompressionMethod::Stored,
        &[
            ("1.png", &t0),
            ("2.png", &t1),
            ("3.png", &t2),
            ("4.png", &t3),
        ],
    );

    let e = f.boot_scan().await;
    e.hash().await;
    let (dual_src, dual_dst, shifted, spread_id, trans_id) = (
        e.id("dual_src.cbz"),
        e.id("dual_dst.cbz"),
        e.id("shifted.cbz"),
        e.id("spread.cbz"),
        e.id("translated.cbz"),
    );

    // Set progress on BOTH dual_src (page 1) and dual_dst (page 3), plus categories & tags.
    let cat1 = e.create_cat(json!({"name": "收藏A"})).await;
    let cat2 = e.create_cat(json!({"name": "收藏B"})).await;
    e.store()
        .write(|w| {
            w.write_progress(dual_src, 1, 1000)?;
            w.write_progress(dual_dst, 3, 2000)?;
            w.set_category_member(cat1, dual_src, true)?;
            w.set_category_member(cat2, dual_dst, true)?;
            w.set_source_url(dual_src, Some("https://18comic.vip/album/100"))?;
            w.set_source_url(dual_dst, Some("https://e-hentai.org/g/200/aaaaaaaaaa/"))?;
            w.add_tags(
                dual_src,
                &[shuku_store::Tag {
                    namespace: "language".into(),
                    value: "japanese".into(),
                }],
            )?;
            w.add_tags(
                trans_id,
                &[shuku_store::Tag {
                    namespace: "language".into(),
                    value: "chinese".into(),
                }],
            )?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Case A: Dual progress with same page count but swapped order.
    let prev = e
        .post(
            "/api/archives/version-preview",
            json!({"source_id": dual_src, "target_id": dual_dst}),
        )
        .await;
    assert_eq!(prev["read_only"], true);
    assert_eq!(prev["exact_copy_merge_eligible"], false);
    assert_eq!(prev["overall_status"], "conflict");
    assert_eq!(prev["pages"]["same_page_count"], true);
    assert_eq!(prev["pages"]["exact_order_match"], false);
    assert_eq!(prev["pages"]["same_page_multiset"], true);
    assert!(prev["pages"]["reordered_page_count"].as_u64().unwrap() >= 1);
    assert_eq!(
        prev["progress_plan"]["status"],
        "conflict_both_have_progress"
    );
    assert_eq!(prev["progress_plan"]["requires_manual_decision"], true);
    assert!(prev["progress_plan"]["proposed_target_page"].is_null());
    assert_eq!(prev["conflicts"]["source_conflict"], true);
    assert_eq!(prev["conflicts"]["bookmarks"]["supported"], false);
    assert_eq!(
        arr(&prev["conflicts"], "categories_only_in_source").len(),
        1
    );
    assert_eq!(
        arr(&prev["conflicts"], "categories_only_in_target").len(),
        1
    );

    // Case B: Inserted page at front -> source page 1 reliably shifts to target page 2 (+1).
    let prev_shift = e
        .post(
            "/api/archives/version-preview",
            json!({"source_id": dual_src, "target_id": shifted}),
        )
        .await;
    assert_eq!(prev_shift["pages"]["inserted_in_target_count"], 1);
    assert_eq!(prev_shift["pages"]["deleted_from_source_count"], 0);
    assert_eq!(prev_shift["progress_plan"]["status"], "mappable_anchored");
    assert_eq!(prev_shift["progress_plan"]["proposed_target_page"], 2);
    assert_eq!(prev_shift["progress_plan"]["page_offset"], 1);

    // Case C: Spread layout change -> spread_layout_changed=true & page 1 unmappable.
    let prev_spread = e
        .post(
            "/api/archives/version-preview",
            json!({"source_id": dual_src, "target_id": spread_id}),
        )
        .await;
    assert_eq!(
        prev_spread["pages"]["spread_changes"]["spread_layout_changed"],
        true
    );
    assert_eq!(prev_spread["progress_plan"]["status"], "unmappable");
    assert!(prev_spread["progress_plan"]["proposed_target_page"].is_null());

    // Case D: Translated edition -> translation_suspected & language_conflict & unmappable.
    let prev_trans = e
        .post(
            "/api/archives/version-preview",
            json!({"source_id": dual_src, "target_id": trans_id}),
        )
        .await;
    assert_eq!(prev_trans["pages"]["translation_suspected"], true);
    assert_eq!(prev_trans["conflicts"]["language_conflict"], true);
    assert_eq!(prev_trans["progress_plan"]["status"], "unmappable");

    // Case E: Stale snapshot revision guard -> snapshot_changed=true.
    let prev_stale = e
        .post(
            "/api/archives/version-preview",
            json!({
                "source_id": dual_src,
                "target_id": shifted,
                "source_image_revision": 99
            }),
        )
        .await;
    assert_eq!(prev_stale["snapshot_changed"], true);
    assert_eq!(prev_stale["overall_status"], "snapshot_changed");
    assert_eq!(prev_stale["progress_plan"]["status"], "snapshot_changed");

    // Strict zero-mutation invariant: neither side's progress or metadata changed!
    let a_after = e.store().archive(dual_src).unwrap().unwrap();
    let b_after = e.store().archive(dual_dst).unwrap().unwrap();
    assert_eq!(a_after.progress.unwrap().page, 1);
    assert_eq!(b_after.progress.unwrap().page, 3);
    assert!(
        e.store()
            .archive(shifted)
            .unwrap()
            .unwrap()
            .progress
            .is_none()
    );
}

#[tokio::test]
async fn p1_native_readonly_mcp_and_page_sha256_edge_cases() {
    let f = Fixture::new();
    let img0 = Fixture::png_bytes(10, 20);
    let img1 = Fixture::png_bytes(12, 24);
    f.zip(
        "book.cbz",
        CompressionMethod::Deflated,
        &[("01.png", &img0), ("02.png", &img1)],
    );
    f.cp("book.cbz", "copy-book.cbz");
    f.zip(
        "mcp-broken-page.cbz",
        CompressionMethod::Stored,
        &[("01.jpg", &[0u8; 64]), ("02.png", &img1)],
    );
    f.folder("loose", &[("1.png", &img0)]);

    let e = f.boot_scan().await;
    let old_copy_id = e.id("copy-book.cbz");
    let old_copy_v = {
        let a = e.store().archive(old_copy_id).unwrap().unwrap();
        a.metadata.quick_hash
    };
    e.hash().await;
    let (book_id, broken_id, loose_id) =
        (e.id("book.cbz"), e.id("mcp-broken-page.cbz"), e.id("loose"));
    assert_eq!(e.find("copy-book.cbz"), Some(book_id));

    let (_, token) = e.app.create_device_token("readonly-agent").unwrap();
    let bearer = format!("Bearer {token}");
    let auth_h = [("authorization", bearer.as_str())];

    let mcp_call = |id: i64, method: &str, params: Value| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});

    // Unauthenticated MCP stays rejected (401).
    e.ms(
        "POST",
        "/mcp",
        mcp_call(1, "tools/list", json!({})),
        S::UNAUTHORIZED,
    )
    .await;

    // Verify all newly added tools are strictly readOnlyHint=true and no write tools were added.
    let list_reply = e
        .req(
            "POST",
            "/mcp",
            Some(mcp_call(1, "tools/list", json!({}))),
            &auth_h,
        )
        .await
        .expect_json(S::OK);
    let tools = arr(&list_reply["result"], "tools");
    for name in [
        "lookup_archives",
        "list_archive_files",
        "get_archive_pages",
        "page_sha256",
        "version_preview",
        "list_duplicates",
        "near_versions",
        "preview_18comic_metadata",
    ] {
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing MCP tool {name}"));
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{name}");
    }

    let call_tool = |name: &str, args: Value| {
        let req = mcp_call(2, "tools/call", json!({"name": name, "arguments": args}));
        async {
            let reply = e
                .req("POST", "/mcp", Some(req), &auth_h)
                .await
                .expect_json(S::OK);
            let res = &reply["result"];
            let is_err = res["isError"].as_bool().unwrap();
            let text = res["content"][0]["text"].as_str().unwrap();
            (is_err, serde_json::from_str::<Value>(text).unwrap())
        }
    };

    // 1. list_archive_files: paginated, includes primary & copy, never leaks absolute content_dir.
    let (err, files_p1) = call_tool("list_archive_files", json!({"limit": 2})).await;
    assert!(!err, "{files_p1}");
    assert_eq!(files_p1["total"], 3);
    assert_eq!(files_p1["more"], true);
    let abs_dir = e.config.content_dir.to_string_lossy().into_owned();
    assert!(!files_p1.to_string().contains(&abs_dir));
    let next_after = files_p1["next_after"].as_i64().unwrap();
    let (err, files_p2) = call_tool(
        "list_archive_files",
        json!({"after": next_after, "limit": 2}),
    )
    .await;
    assert!(!err && files_p2["more"] == false);
    let all_items: Vec<_> = arr(&files_p1, "items")
        .iter()
        .chain(arr(&files_p2, "items").iter())
        .collect();
    assert_eq!(all_items.len(), 3);
    let book_row = all_items.iter().find(|x| x["id"] == book_id).unwrap();
    assert_eq!(book_row["copies"], json!(["copy-book.cbz"]));

    // 2. page_sha256: exact uncompressed SHA-256 on ZIP and folder books, 0-based index.
    let expected_sha0 = {
        let d = shuku_archive::ordered_page_sha256(e.p("loose")).unwrap();
        shuku_archive::sha256_hex(&d[0].1)
    };
    let expected_sha1_0 = shuku_metadata::ehentai::image_hash(&img0);
    let http_sha_zip = e
        .j(&format!("/api/archives/{book_id}/pages/0/sha256"))
        .await;
    assert_eq!(http_sha_zip["sha256"], expected_sha0);
    assert_eq!(http_sha_zip["sha1"], expected_sha1_0);
    let http_sha_folder = e
        .j(&format!("/api/archives/{loose_id}/pages/0/sha256"))
        .await;
    assert_eq!(http_sha_folder["sha256"], expected_sha0);
    assert_eq!(http_sha_folder["sha1"], expected_sha1_0);

    let (err, sha_zip) = call_tool("page_sha256", json!({"id": book_id, "page": 0})).await;
    assert!(!err, "{sha_zip}");
    assert_eq!(sha_zip["sha256"], expected_sha0);
    assert_eq!(sha_zip["sha1"], expected_sha1_0);
    assert_eq!(sha_zip["page"], 0);
    assert_eq!(sha_zip["page_count"], 2);
    assert!(!sha_zip.to_string().contains(&abs_dir));

    let (err, sha_folder) = call_tool("page_sha256", json!({"id": loose_id, "page": 0})).await;
    assert!(!err, "{sha_folder}");
    assert_eq!(sha_folder["sha256"], expected_sha0);
    assert_eq!(sha_folder["sha1"], expected_sha1_0);

    // 3. Edge cases: wrong ID (404), stale v (409), out-of-bounds page (404), broken page (422).
    e.gs("/api/archives/999999/pages/0/sha256", S::NOT_FOUND)
        .await;
    e.gs(
        &format!("/api/archives/{book_id}/pages/0/sha256?v=stale"),
        S::CONFLICT,
    )
    .await;
    e.gs(
        &format!("/api/archives/{book_id}/pages/99/sha256"),
        S::NOT_FOUND,
    )
    .await;
    e.gs(
        &format!("/api/archives/{broken_id}/pages/0/sha256"),
        S::UNPROCESSABLE_ENTITY,
    )
    .await;

    let (is_err, _) = call_tool(
        "page_sha256",
        json!({"id": book_id, "page": 0, "v": "stale"}),
    )
    .await;
    assert!(is_err);
    let (is_err, _) = call_tool("page_sha256", json!({"id": broken_id, "page": 0})).await;
    assert!(is_err);

    // 4. Redirected old ID: valid old v -> HTTP 307 & MCP follows; stale/missing v -> 404.
    let redir = e
        .gs(
            &format!("/api/archives/{old_copy_id}/pages/0/sha256?v={old_copy_v}"),
            S::TEMPORARY_REDIRECT,
        )
        .await;
    assert!(
        redir.headers["location"]
            .to_str()
            .unwrap()
            .starts_with(&format!("/api/archives/{book_id}/pages/0/sha256?v="))
    );
    e.gs(
        &format!("/api/archives/{old_copy_id}/pages/0/sha256?v=wrong"),
        S::NOT_FOUND,
    )
    .await;
    e.gs(
        &format!("/api/archives/{old_copy_id}/pages/0/sha256"),
        S::NOT_FOUND,
    )
    .await;
    let (err, followed) = call_tool(
        "page_sha256",
        json!({"id": old_copy_id, "page": 0, "v": old_copy_v}),
    )
    .await;
    assert!(!err, "{followed}");
    assert_eq!(followed["id"], book_id);
    assert_eq!(followed["sha256"], expected_sha0);
}

#[tokio::test]
async fn p2_duplicates_http_stable_pagination_and_invalidation() {
    let e = Env::new().await;
    let total_groups = 520usize;
    let mut first_pair = None;
    e.store()
        .write(|w| {
            let pages = vec![shuku_store::Page {
                entry_name: "1.png".into(),
                data_offset: 30,
                compressed_size: 10,
                size: 10,
                method: shuku_store::CompressionMethod::Stored,
                width: 10,
                height: 10,
            }];
            for g in 0..total_groups {
                let hash = format!("dup{g:04}");
                let mut m1 = shuku_store::ArchiveMetadata {
                    path: format!("g{g:04}-a.cbz"),
                    title: format!("Book {g}"),
                    summary: String::new(),
                    file_size: 100,
                    mtime: 1,
                    quick_hash: format!("q{g:04}"),
                    content_hash: Some(hash.clone()),
                    date_added: 1,
                    source_url: None,
                    is_new: false,
                    lrr_id: None,
                };
                let id1 = w.save_archive(None, &m1, &pages)?;
                if g % 4 == 0 {
                    w.record_copy(id1, &format!("g{g:04}-copy.cbz"), 1, None)?;
                } else {
                    m1.path = format!("g{g:04}-b.cbz");
                    let id2 = w.save_archive(None, &m1, &pages)?;
                    if first_pair.is_none() {
                        first_pair = Some((id1, id2, hash));
                    }
                }
            }
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Traverse all 520 groups with limit=200 (3 pages).
    let mut seen = std::collections::BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut saved_cursor = None;
    let mut page_count = 0usize;
    loop {
        let uri = match &cursor {
            Some(c) => format!("/api/admin/duplicates?limit=200&cursor={c}"),
            None => "/api/admin/duplicates?limit=200".into(),
        };
        let body = e.j(&uri).await;
        page_count += 1;
        assert_eq!(body["total"], total_groups as u64);
        for g in arr(&body, "groups") {
            let h = g["hash"].as_str().unwrap().to_owned();
            assert!(seen.insert(h.clone()), "duplicate group {h}");
        }
        if saved_cursor.is_none() {
            saved_cursor = body["next_cursor"].as_str().map(str::to_owned);
        }
        if body["more"] == false {
            assert!(body["next_cursor"].is_null());
            break;
        }
        cursor = body["next_cursor"].as_str().map(str::to_owned);
    }
    assert_eq!(page_count, 3);
    assert_eq!(seen.len(), total_groups);

    // Invalid cursor -> 400.
    e.gs("/api/admin/duplicates?cursor=bad", S::BAD_REQUEST)
        .await;

    // Library changes mid-pagination (merge) -> saved cursor returns 409 Conflict!
    let (keep, other, hash) = first_pair.unwrap();
    e.store()
        .write(|w| w.merge_copy(keep, other, &hash, Some(1), Some(2), false))
        .unwrap();
    e.gs(
        &format!(
            "/api/admin/duplicates?limit=200&cursor={}",
            saved_cursor.unwrap()
        ),
        S::CONFLICT,
    )
    .await;
}

#[tokio::test]
async fn p2_near_versions_classifies_all_variants_and_ignores_title_size_only_matches() {
    let f = Fixture::new();
    let p0 = Fixture::png_bytes(10, 20);
    let p1 = Fixture::png_bytes(11, 20);
    let extra = Fixture::png_bytes(12, 20);
    let trans0 = Fixture::png_bytes(13, 20);
    let trans1 = Fixture::png_bytes(14, 20);
    let unrl0 = Fixture::png_bytes(15, 20);
    let unrl1 = Fixture::png_bytes(16, 20);

    // 1. identical_file
    f.zip(
        "id_a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p1)],
    );
    f.cp("id_a.cbz", "id_b.cbz");
    // 2. repacked_same_pages (Deflated + extra ComicInfo.xml, same page multiset)
    f.zip(
        "repack.cbz",
        CompressionMethod::Deflated,
        &[
            ("1.png", &p0),
            ("2.png", &p1),
            ("ComicInfo.xml", b"<ComicInfo/>"),
        ],
    );
    // 3. suspected_revision (same EH GID 700, shared p0 & p1 + added extra page)
    f.zip(
        "rev_a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p1)],
    );
    f.zip(
        "rev_b.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p1), ("3.png", &extra)],
    );
    // 4. different_translation (same EH GID 800, distinct pages & language tags)
    f.zip(
        "tr_jp.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p1)],
    );
    f.zip(
        "tr_cn.cbz",
        CompressionMethod::Stored,
        &[("1.png", &trans0), ("2.png", &trans1)],
    );
    // 5. Title-and-size-only coincidence: identical title & similar size, distinct content/pages/no shared source!
    f.zip(
        "same_name_1.cbz",
        CompressionMethod::Stored,
        &[("1.png", &unrl0)],
    );
    f.zip(
        "same_name_2.cbz",
        CompressionMethod::Stored,
        &[("1.png", &unrl1)],
    );

    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    e.hash().await;
    let (rev_a, rev_b, tr_jp, tr_cn, sn1, sn2) = (
        e.id("rev_a.cbz"),
        e.id("rev_b.cbz"),
        e.id("tr_jp.cbz"),
        e.id("tr_cn.cbz"),
        e.id("same_name_1.cbz"),
        e.id("same_name_2.cbz"),
    );

    e.store()
        .write(|w| {
            w.set_source_url(rev_a, Some("https://e-hentai.org/g/700/aaaaaaaaaa/"))?;
            w.set_source_url(rev_b, Some("https://exhentai.org/g/700/bbbbbbbbbb/"))?;
            w.set_source_url(tr_jp, Some("https://e-hentai.org/g/800/aaaaaaaaaa/"))?;
            w.set_source_url(tr_cn, Some("https://e-hentai.org/g/800/bbbbbbbbbb/"))?;
            w.add_tags(
                tr_jp,
                &[shuku_store::Tag {
                    namespace: "language".into(),
                    value: "japanese".into(),
                }],
            )?;
            w.add_tags(
                tr_cn,
                &[shuku_store::Tag {
                    namespace: "language".into(),
                    value: "chinese".into(),
                }],
            )?;
            // Give same_name_1 & same_name_2 the exact same title.
            w.edit_archive(sn1, Some("Identical Title"), None)?;
            w.edit_archive(sn2, Some("Identical Title"), None)?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    let report = e
        .j("/api/admin/near-versions?verify_pages=true&limit=50")
        .await;
    assert_eq!(report["read_only"], true);
    assert_eq!(report["auto_action"], "none");
    let groups = arr(&report, "groups");

    let has_class = |cls: &str| groups.iter().any(|g| g["classification"] == cls);
    assert!(has_class("identical_file"), "{groups:?}");
    assert!(has_class("repacked_same_pages"), "{groups:?}");
    assert!(has_class("suspected_revision"), "{groups:?}");
    assert!(has_class("different_translation"), "{groups:?}");

    // Verify title-only / size-only unrelated books are NEVER flagged!
    assert!(
        !groups.iter().any(|g| {
            arr(g, "members")
                .iter()
                .any(|m| m["id"] == sn1 || m["id"] == sn2)
        }),
        "title/size-only books must not be reported as duplicates: {groups:?}"
    );

    // Suspected revision carries verified page overlap evidence.
    let rev_group = groups
        .iter()
        .find(|g| g["classification"] == "suspected_revision")
        .unwrap();
    assert_eq!(rev_group["page_evidence"]["verified_on_disk"], true);
    assert_eq!(
        rev_group["page_evidence"]["pairs"][0]["shared_page_count"],
        2
    );

    // Zero archives merged or deleted.
    assert_eq!(e.store().stats().unwrap().archives, 9);
}

#[tokio::test]
async fn p2_18comic_embedded_metadata_preview_validates_conflicts_and_never_writes() {
    let f = Fixture::new();
    let img = Fixture::png_bytes(10, 20);

    let good_json = br#"{"album_id": 456789, "title": "Embedded Title", "authors": ["AuthorA"], "tags": ["existing_tag", "new_tag", "bad,tag"], "description": "Embedded desc", "url": "https://18comic.vip/album/456789/?ref=x"}"#;
    f.zip(
        "clean.cbz",
        CompressionMethod::Deflated,
        &[("1.png", &img), ("18comic_metadata.json", good_json)],
    );
    f.zip(
        "dup_json.cbz",
        CompressionMethod::Stored,
        &[
            ("1.png", &img),
            ("18comic_metadata.json", good_json),
            ("sub/18comic_metadata.json", good_json),
        ],
    );
    let huge = vec![b' '; 1024 * 1024 + 64];
    f.zip(
        "oversized.cbz",
        CompressionMethod::Deflated,
        &[("1.png", &img), ("18comic_metadata.json", &huge)],
    );
    f.zip(
        "malformed.cbz",
        CompressionMethod::Stored,
        &[("1.png", &img), ("18comic_metadata.json", b"{not json")],
    );
    f.zip("no_json.cbz", CompressionMethod::Stored, &[("1.png", &img)]);
    f.folder("folder_book", &[("1.png", &img)]);

    let e = f.boot_scan().await;
    let (clean_id, dup_id, over_id, bad_id, none_id, folder_id) = (
        e.id("clean.cbz"),
        e.id("dup_json.cbz"),
        e.id("oversized.cbz"),
        e.id("malformed.cbz"),
        e.id("no_json.cbz"),
        e.id("folder_book"),
    );

    e.store()
        .write(|w| {
            w.edit_archive(clean_id, Some("User Custom Title"), None)?;
            w.add_tags(
                clean_id,
                &[shuku_store::Tag {
                    namespace: String::new(),
                    value: "existing_tag".into(),
                }],
            )?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();
    let zip_before = fs::read(e.p("clean.cbz")).unwrap();

    // 1. Clean ZIP with invalid tag dropped: preserves user title, reports to_add vs existing vs conflicts & disclaimer.
    let p_clean = e
        .j(&format!(
            "/api/archives/{clean_id}/metadata/18comic-preview"
        ))
        .await;
    assert_eq!(p_clean["read_only"], true);
    assert_eq!(p_clean["trusted_download_receipt"], false);
    assert_eq!(p_clean["user_title_preserved"], true);
    assert_eq!(p_clean["album_id"], 456789);
    assert!(p_clean["to_add"]["title"].is_null());
    assert_eq!(
        p_clean["to_add"]["source_url"],
        "https://18comic.vip/album/456789"
    );
    assert!(
        arr(&p_clean, "missing_evidence")
            .iter()
            .any(|v| v == "embedded_json_is_not_trusted_download_receipt")
    );
    assert_eq!(arr(&p_clean["existing"], "matched_tags").len(), 1);
    assert_eq!(arr(&p_clean["to_add"], "tags").len(), 2); // artist:AuthorA + new_tag
    assert_eq!(p_clean["invalid_tags"], json!(["bad,tag"]));

    // 2. Existing different source_url + EH gid -> preserved, flagged as conflict, to_add.source_url is null.
    e.store()
        .write(|w| w.set_source_url(clean_id, Some("https://e-hentai.org/g/100/aaaaaaaaaa/")))
        .unwrap();
    let p_conf = e
        .j(&format!(
            "/api/archives/{clean_id}/metadata/18comic-preview"
        ))
        .await;
    assert_eq!(p_conf["status"], "conflict");
    assert!(p_conf["to_add"]["source_url"].is_null());
    assert!(arr(&p_conf, "conflicts").iter().any(|c| {
        c.as_str()
            .unwrap()
            .starts_with("existing_source_url_differs")
    }));

    // 3. Duplicate members, oversized, malformed, missing, and folder book.
    let p_dup = e
        .j(&format!("/api/archives/{dup_id}/metadata/18comic-preview"))
        .await;
    assert_eq!(p_dup["status"], "conflict");
    assert_eq!(arr(&p_dup, "members").len(), 2);
    assert!(
        arr(&p_dup, "conflicts")
            .iter()
            .any(|c| c == "duplicate_metadata_members")
    );

    let p_over = e
        .j(&format!("/api/archives/{over_id}/metadata/18comic-preview"))
        .await;
    assert_eq!(p_over["status"], "invalid");
    assert_eq!(p_over["oversized"], true);

    let p_bad = e
        .j(&format!("/api/archives/{bad_id}/metadata/18comic-preview"))
        .await;
    assert_eq!(p_bad["status"], "invalid");

    let p_none = e
        .j(&format!("/api/archives/{none_id}/metadata/18comic-preview"))
        .await;
    assert_eq!(p_none["status"], "not_found");

    let p_dir = e
        .j(&format!(
            "/api/archives/{folder_id}/metadata/18comic-preview"
        ))
        .await;
    assert_eq!(p_dir["status"], "not_zip");

    // ZIP and DB untouched after all previews!
    assert_eq!(fs::read(e.p("clean.cbz")).unwrap(), zip_before);
    let after = e.store().archive(clean_id).unwrap().unwrap();
    assert_eq!(after.metadata.title, "User Custom Title");
    assert_eq!(after.tags.len(), 1);
}
