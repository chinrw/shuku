use super::{Env, Fixture, arr};
use axum::http::StatusCode as S;
use serde_json::json;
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
async fn p1_list_archive_files_and_page_sha256_edge_cases() {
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
        "broken-page.cbz",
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
    let (book_id, broken_id, loose_id) = (e.id("book.cbz"), e.id("broken-page.cbz"), e.id("loose"));
    assert_eq!(e.find("copy-book.cbz"), Some(book_id));

    // 1. /api/archives/files: paginated, includes primary & copy, never leaks absolute content_dir.
    let files_p1 = e.j("/api/archives/files?limit=2").await;
    assert_eq!(files_p1["total"], 3);
    assert_eq!(files_p1["more"], true);
    let abs_dir = e.config.content_dir.to_string_lossy().into_owned();
    assert!(!files_p1.to_string().contains(&abs_dir));
    let next_after = files_p1["next_after"].as_i64().unwrap();
    let files_p2 = e
        .j(&format!("/api/archives/files?after={next_after}&limit=2"))
        .await;
    assert_eq!(files_p2["more"], false);
    let all_items: Vec<_> = arr(&files_p1, "items")
        .iter()
        .chain(arr(&files_p2, "items").iter())
        .collect();
    assert_eq!(all_items.len(), 3);
    let book_row = all_items.iter().find(|x| x["id"] == book_id).unwrap();
    assert_eq!(book_row["copies"], json!(["copy-book.cbz"]));

    // 2. /api/archives/{id}/pages/{n}/sha256: exact uncompressed SHA-256 & SHA-1 on ZIP and folder books.
    let expected_sha0 = {
        let d = shuku_archive::ordered_page_sha256(e.p("loose")).unwrap();
        shuku_archive::sha256_hex(&d[0].1)
    };
    let expected_sha1_0 = shuku_metadata::ehentai::image_hash(&img0);
    let sha_zip = e
        .j(&format!("/api/archives/{book_id}/pages/0/sha256"))
        .await;
    assert_eq!(sha_zip["sha256"], expected_sha0);
    assert_eq!(sha_zip["sha1"], expected_sha1_0);
    assert_eq!(sha_zip["page"], 0);
    assert_eq!(sha_zip["page_count"], 2);
    assert!(!sha_zip.to_string().contains(&abs_dir));

    let sha_folder = e
        .j(&format!("/api/archives/{loose_id}/pages/0/sha256"))
        .await;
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

    // 4. Redirected old ID: valid old v -> HTTP 307 pointing at kept archive; stale/missing v -> 404.
    let redir = e
        .gs(
            &format!("/api/archives/{old_copy_id}/pages/0/sha256?v={old_copy_v}"),
            S::TEMPORARY_REDIRECT,
        )
        .await;
    let loc = redir.headers["location"].to_str().unwrap();
    assert!(loc.starts_with(&format!("/api/archives/{book_id}/pages/0/sha256?v=")));
    let followed = e.j(loc).await;
    assert_eq!(followed["id"], book_id);
    assert_eq!(followed["sha256"], expected_sha0);
    assert_eq!(followed["sha1"], expected_sha1_0);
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
                animated: false,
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

#[tokio::test]
async fn p2_near_version_reviews_classification_filtering_staleness_and_delete() {
    let f = Fixture::new();
    let p0 = Fixture::png_bytes(10, 20);
    let p1 = Fixture::png_bytes(11, 20);
    let p2 = Fixture::png_bytes(12, 20);
    let p3 = Fixture::png_bytes(13, 20);
    let p4 = Fixture::png_bytes(14, 20);
    let p5 = Fixture::png_bytes(15, 20);
    let p6 = Fixture::png_bytes(16, 20);

    // 1. identical_file (content_hash)
    f.zip(
        "dup_a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p1)],
    );
    f.cp("dup_a.cbz", "dup_b.cbz");

    // 2. Two repacked_same_pages buckets (page_fingerprint) for pagination checks
    f.zip(
        "repack_1.cbz",
        CompressionMethod::Deflated,
        &[
            ("1.png", &p0),
            ("2.png", &p1),
            ("ComicInfo.xml", b"<ComicInfo/>"),
        ],
    );
    f.zip(
        "repack_2a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p2), ("2.png", &p3)],
    );
    f.zip(
        "repack_2b.cbz",
        CompressionMethod::Deflated,
        &[("1.png", &p2), ("2.png", &p3)],
    );

    // 3. different_translation (source:eh_gid = 8001)
    f.zip(
        "tr_jp.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p4)],
    );
    f.zip(
        "tr_cn.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p5), ("2.png", &p6)],
    );

    // 4. suspected_revision (source:eh_gid = 8002, close page counts 2 vs 3)
    f.zip(
        "rev_a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p5)],
    );
    f.zip(
        "rev_b.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p5), ("3.png", &p6)],
    );

    // 5. uncertain_same_source (source:eh_gid = 8003, diverging page counts 1 vs 12)
    f.zip("unc_a.cbz", CompressionMethod::Stored, &[("1.png", &p4)]);
    let many_entries: Vec<(String, &[u8])> = (0..12)
        .map(|i| (format!("{i:02}.png"), p6.as_slice()))
        .collect();
    let many_refs: Vec<(&str, &[u8])> =
        many_entries.iter().map(|(n, b)| (n.as_str(), *b)).collect();
    f.zip("unc_b.cbz", CompressionMethod::Stored, &many_refs);

    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    e.hash().await;

    let (tr_jp, tr_cn, rev_a, rev_b, unc_a, unc_b) = (
        e.id("tr_jp.cbz"),
        e.id("tr_cn.cbz"),
        e.id("rev_a.cbz"),
        e.id("rev_b.cbz"),
        e.id("unc_a.cbz"),
        e.id("unc_b.cbz"),
    );

    e.store()
        .write(|w| {
            w.set_source_url(tr_jp, Some("https://e-hentai.org/g/8001/aaaaaaaaaa/"))?;
            w.set_source_url(tr_cn, Some("https://exhentai.org/g/8001/bbbbbbbbbb/"))?;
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
            w.set_source_url(rev_a, Some("https://e-hentai.org/g/8002/aaaaaaaaaa/"))?;
            w.set_source_url(rev_b, Some("https://exhentai.org/g/8002/bbbbbbbbbb/"))?;
            w.set_source_url(unc_a, Some("https://e-hentai.org/g/8003/aaaaaaaaaa/"))?;
            w.set_source_url(unc_b, Some("https://exhentai.org/g/8003/bbbbbbbbbb/"))?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // 1. Invalid classification returns 400; empty classification behaves as unset.
    e.gs(
        "/api/admin/near-versions?classification=bogus",
        S::BAD_REQUEST,
    )
    .await;
    let baseline = e
        .j("/api/admin/near-versions?classification=&limit=50")
        .await;
    assert_eq!(baseline["read_only"], true);
    assert_eq!(baseline["auto_action"], "none");
    assert_eq!(baseline["reviewed_hidden"], 0);
    let baseline_total = baseline["total"].as_u64().unwrap();
    assert!(baseline_total >= 6);
    // Every member exposes image_revision and unreviewed groups carry review: null.
    for g in arr(&baseline, "groups") {
        assert!(g["review"].is_null());
        for m in arr(g, "members") {
            assert!(m["image_revision"].is_i64());
        }
    }

    // 2. classification= filtering returns exact matching subsets and consistent pagination.
    for cls in [
        "identical_file",
        "repacked_same_pages",
        "different_translation",
        "suspected_revision",
        "uncertain_same_source",
    ] {
        let filtered = e
            .j(&format!(
                "/api/admin/near-versions?classification={cls}&limit=50"
            ))
            .await;
        let groups = arr(&filtered, "groups");
        assert!(!groups.is_empty(), "expected non-empty groups for {cls}");
        assert_eq!(filtered["total"].as_u64().unwrap() as usize, groups.len());
        assert_eq!(filtered["more"], false);
        assert!(filtered["next_offset"].is_null());
        for g in groups {
            assert_eq!(g["classification"], cls);
        }
    }

    // Pagination check on repacked_same_pages (2 groups, limit=1).
    let rp_p1 = e
        .j("/api/admin/near-versions?classification=repacked_same_pages&limit=1&offset=0")
        .await;
    assert_eq!(rp_p1["total"], 2);
    assert_eq!(rp_p1["reviewed_hidden"], 0);
    assert_eq!(rp_p1["offset"], 0);
    assert_eq!(rp_p1["limit"], 1);
    assert_eq!(rp_p1["next_offset"], 1);
    assert_eq!(rp_p1["more"], true);
    assert_eq!(arr(&rp_p1, "groups").len(), 1);

    let rp_p2 = e
        .j("/api/admin/near-versions?classification=repacked_same_pages&limit=1&offset=1")
        .await;
    assert_eq!(rp_p2["total"], 2);
    assert_eq!(rp_p2["offset"], 1);
    assert!(rp_p2["next_offset"].is_null());
    assert_eq!(rp_p2["more"], false);
    assert_eq!(arr(&rp_p2, "groups").len(), 1);
    assert_ne!(rp_p1["groups"][0]["key"], rp_p2["groups"][0]["key"]);

    // 3. Validation errors (400), missing bucket (404), and cross-site CSRF guard (403).
    e.bad_bodies(
        "POST",
        "/api/admin/near-versions/review",
        &[
            json!({"signal": "bad_signal", "key": "x", "decision": "keep_both", "expected_members": []}),
            json!({"signal": "source:eh_gid", "key": "", "decision": "keep_both", "expected_members": []}),
            json!({"signal": "source:eh_gid", "key": "8001", "decision": "delete_all", "expected_members": []}),
            json!({
                "signal": "source:eh_gid",
                "key": "8001",
                "decision": "keep_both",
                "expected_members": [{"id": tr_jp, "image_revision": 0}, {"id": tr_jp, "image_revision": 0}]
            }),
            json!({
                "signal": "source:eh_gid",
                "key": "8001",
                "decision": "keep_both",
                "expected_members": [{"id": tr_jp, "image_revision": 0}, {"id": tr_cn, "image_revision": 0}],
                "note": "leaked cookie: ipb_pass_hash=abc"
            }),
        ],
    )
    .await;
    e.ms(
        "POST",
        "/api/admin/near-versions/review",
        json!({
            "signal": "source:eh_gid",
            "key": "999999",
            "decision": "ignored",
            "expected_members": [{"id": tr_jp, "image_revision": 0}]
        }),
        S::NOT_FOUND,
    )
    .await;
    e.cross(
        "POST",
        "/api/admin/near-versions/review",
        Some(json!({
            "signal": "source:eh_gid",
            "key": "8001",
            "decision": "distinct_edition",
            "expected_members": []
        })),
    )
    .await;
    e.cross(
        "DELETE",
        "/api/admin/near-versions/review",
        Some(json!({"signal": "source:eh_gid", "key": "8001"})),
    )
    .await;

    // 4. 409 Conflict fail-closed when omitting a member or passing stale image_revision.
    let mut tr_ids = [tr_jp, tr_cn];
    tr_ids.sort_unstable();
    let tr_live_expected = json!([
        {"id": tr_ids[0], "image_revision": 0},
        {"id": tr_ids[1], "image_revision": 0}
    ]);

    let omitted = e
        .ms(
            "POST",
            "/api/admin/near-versions/review",
            json!({
                "signal": "source:eh_gid",
                "key": "8001",
                "decision": "distinct_edition",
                "expected_members": [{"id": tr_jp, "image_revision": 0}]
            }),
            S::CONFLICT,
        )
        .await
        .parse_json();
    assert!(omitted["error"].is_string());
    assert_eq!(omitted["live_members"], tr_live_expected);

    let stale_rev = e
        .ms(
            "POST",
            "/api/admin/near-versions/review",
            json!({
                "signal": "source:eh_gid",
                "key": "8001",
                "decision": "distinct_edition",
                "expected_members": [
                    {"id": tr_jp, "image_revision": 0},
                    {"id": tr_cn, "image_revision": 99}
                ]
            }),
            S::CONFLICT,
        )
        .await
        .parse_json();
    assert_eq!(stale_rev["live_members"], tr_live_expected);

    // 5. Save all three decisions (`distinct_edition`, `keep_both`, `ignored`) and verify hiding.
    // Pass reverse member order to confirm server canonicalizes order.
    let saved_tr = e
        .post(
            "/api/admin/near-versions/review",
            json!({
                "signal": "source:eh_gid",
                "key": "8001",
                "decision": "distinct_edition",
                "expected_members": [
                    {"id": tr_ids[1], "image_revision": 0},
                    {"id": tr_ids[0], "image_revision": 0}
                ],
                "note": "JP raw vs CN scanlation"
            }),
        )
        .await;
    assert_eq!(saved_tr["signal"], "source:eh_gid");
    assert_eq!(saved_tr["key"], "8001");
    assert_eq!(saved_tr["decision"], "distinct_edition");
    assert_eq!(saved_tr["note"], "JP raw vs CN scanlation");
    assert!(saved_tr["updated_at"].is_i64());
    assert!(saved_tr["data_version"].is_i64());
    assert_eq!(saved_tr["members"], tr_live_expected);

    let saved_rev = e
        .post(
            "/api/admin/near-versions/review",
            json!({
                "signal": "source:eh_gid",
                "key": "8002",
                "decision": "keep_both",
                "expected_members": [
                    {"id": rev_a, "image_revision": 0},
                    {"id": rev_b, "image_revision": 0}
                ]
            }),
        )
        .await;
    assert_eq!(saved_rev["decision"], "keep_both");
    assert_eq!(saved_rev["note"], "");

    let rp1_key = rp_p1["groups"][0]["key"].as_str().unwrap().to_owned();
    let rp1_members: Vec<_> = arr(&rp_p1["groups"][0], "members")
        .iter()
        .map(|m| json!({"id": m["id"], "image_revision": m["image_revision"]}))
        .collect();
    let saved_rp = e
        .post(
            "/api/admin/near-versions/review",
            json!({
                "signal": "page_fingerprint",
                "key": rp1_key,
                "decision": "ignored",
                "expected_members": rp1_members,
                "note": "known repack"
            }),
        )
        .await;
    assert_eq!(saved_rp["decision"], "ignored");

    // Default include_reviewed=false hides all 3 reviewed groups.
    let hidden_all = e.j("/api/admin/near-versions?limit=50").await;
    assert_eq!(hidden_all["reviewed_hidden"], 3);
    assert_eq!(hidden_all["total"], baseline_total - 3);
    assert!(
        !arr(&hidden_all, "groups")
            .iter()
            .any(|g| g["key"] == "8001" || g["key"] == "8002" || g["key"] == rp1_key)
    );

    // classification=repacked_same_pages hides the 1 reviewed repack and shows only the other 1.
    let rp_unrev = e
        .j("/api/admin/near-versions?classification=repacked_same_pages&limit=50")
        .await;
    assert_eq!(rp_unrev["total"], 1);
    assert_eq!(rp_unrev["reviewed_hidden"], 1);
    assert_eq!(arr(&rp_unrev, "groups").len(), 1);
    assert_ne!(rp_unrev["groups"][0]["key"], rp1_key);

    // include_reviewed=true brings them back with stale=false and reviewed_hidden=0.
    let tr_inc = e
        .j("/api/admin/near-versions?classification=different_translation&include_reviewed=true")
        .await;
    assert_eq!(tr_inc["total"], 1);
    assert_eq!(tr_inc["reviewed_hidden"], 0);
    assert_eq!(
        tr_inc["groups"][0]["review"]["decision"],
        "distinct_edition"
    );
    assert_eq!(
        tr_inc["groups"][0]["review"]["note"],
        "JP raw vs CN scanlation"
    );
    assert_eq!(tr_inc["groups"][0]["review"]["stale"], false);

    // 6. archive_id= single-archive query interacts cleanly with include_reviewed & classification.
    let single_hidden = e
        .j(&format!("/api/admin/near-versions?archive_id={tr_jp}"))
        .await;
    assert_eq!(single_hidden["total"], 0);
    assert_eq!(single_hidden["reviewed_hidden"], 1);
    assert!(arr(&single_hidden, "groups").is_empty());

    let single_shown = e
        .j(&format!(
            "/api/admin/near-versions?archive_id={tr_jp}&include_reviewed=true"
        ))
        .await;
    assert_eq!(single_shown["total"], 1);
    assert_eq!(single_shown["reviewed_hidden"], 0);
    assert_eq!(single_shown["groups"][0]["key"], "8001");
    assert_eq!(single_shown["groups"][0]["review"]["stale"], false);

    let single_mismatch_cls = e
        .j(&format!(
            "/api/admin/near-versions?archive_id={tr_jp}&classification=repacked_same_pages"
        ))
        .await;
    assert_eq!(single_mismatch_cls["total"], 0);
    assert_eq!(single_mismatch_cls["reviewed_hidden"], 0);

    // 7. Automatic staleness Case A: bumping a member's image_revision via file replacement
    //    causes the reviewed group to re-appear under include_reviewed=false with stale: true!
    let p_new = Fixture::png_bytes(19, 25);
    e.zip(
        "tr_cn.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p5), ("2.png", &p_new)],
    );
    e.set_mtime("tr_cn.cbz", 1_800_000_000);
    e.scan().await;
    assert!(e.store().archive(tr_cn).unwrap().unwrap().image_revision > 0);

    let after_rev_bump = e
        .j("/api/admin/near-versions?classification=different_translation")
        .await;
    assert_eq!(after_rev_bump["total"], 1);
    assert_eq!(after_rev_bump["reviewed_hidden"], 0);
    assert_eq!(after_rev_bump["groups"][0]["key"], "8001");
    assert_eq!(after_rev_bump["groups"][0]["review"]["stale"], true);
    assert_eq!(
        after_rev_bump["groups"][0]["review"]["decision"],
        "distinct_edition"
    );
    // Single-archive query also surfaces the stale group without include_reviewed=true.
    let single_stale = e
        .j(&format!("/api/admin/near-versions?archive_id={tr_jp}"))
        .await;
    assert_eq!(single_stale["total"], 1);
    assert_eq!(single_stale["reviewed_hidden"], 0);
    assert_eq!(single_stale["groups"][0]["review"]["stale"], true);

    // 8. Automatic staleness Case B: adding a new archive to a reviewed bucket (eh_gid 8002)
    //    causes it to re-appear under include_reviewed=false with stale: true!
    e.zip(
        "rev_c.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p4), ("3.png", &p5)],
    );
    e.scan().await;
    let rev_c = e.id("rev_c.cbz");
    e.store()
        .write(|w| w.set_source_url(rev_c, Some("https://e-hentai.org/g/8002/cccccccccc/")))
        .unwrap();

    let after_member_add = e
        .j("/api/admin/near-versions?classification=suspected_revision")
        .await;
    let rev_group = arr(&after_member_add, "groups")
        .iter()
        .find(|g| g["key"] == "8002")
        .expect("8002 must re-appear after adding a 3rd member");
    assert_eq!(rev_group["review"]["stale"], true);
    assert_eq!(arr(rev_group, "members").len(), 3);

    // 9. DELETE /api/admin/near-versions/review clears reviews via JSON body and query params.
    let del_json = e
        .ok(
            "DELETE",
            "/api/admin/near-versions/review",
            json!({"signal": "page_fingerprint", "key": rp1_key}),
        )
        .await;
    assert_eq!(del_json["deleted"], true);
    assert!(del_json["data_version"].is_i64());

    // Idempotent second DELETE returns deleted: false.
    let del_again = e
        .ok(
            "DELETE",
            "/api/admin/near-versions/review",
            json!({"signal": "page_fingerprint", "key": rp1_key}),
        )
        .await;
    assert_eq!(del_again["deleted"], false);

    // Repacked group is now unreviewed (total=2, reviewed_hidden=0, review=null).
    let rp_after_del = e
        .j("/api/admin/near-versions?classification=repacked_same_pages&limit=50")
        .await;
    assert_eq!(rp_after_del["total"], 2);
    assert_eq!(rp_after_del["reviewed_hidden"], 0);
    for g in arr(&rp_after_del, "groups") {
        assert!(g["review"].is_null());
    }

    // Query-parameter DELETE works cleanly when body is empty.
    let del_query = e
        .ds(
            "/api/admin/near-versions/review?signal=source:eh_gid&key=8001",
            S::OK,
        )
        .await
        .parse_json();
    assert_eq!(del_query["deleted"], true);
    let tr_cleared = e
        .j("/api/admin/near-versions?classification=different_translation")
        .await;
    assert!(tr_cleared["groups"][0]["review"].is_null());

    // Missing params on DELETE return 400.
    e.ds("/api/admin/near-versions/review", S::BAD_REQUEST)
        .await;
}

#[tokio::test]
async fn previews_respect_active_archive_sources_over_rejected_legacy_tags() {
    let f = Fixture::new();
    let img = Fixture::png_bytes(40, 60);
    let img2 = Fixture::png_bytes(44, 60);
    let comic18_json = br#"{
        "id": 998877,
        "title": "JM Book",
        "authors": ["AuthA"],
        "tags": ["new_tag"]
    }"#;
    f.zip(
        "jm.cbz",
        CompressionMethod::Stored,
        &[("1.png", &img), ("18comic_metadata.json", comic18_json)],
    );
    f.zip("other.cbz", CompressionMethod::Stored, &[("1.png", &img2)]);
    let e = f.boot_scan().await;
    let jm_id = e.id("jm.cbz");
    let other_id = e.id("other.cbz");

    // 1. Add legacy `gid:111` tag, then explicitly reject it via source review.
    e.store()
        .write(|w| {
            w.add_tags(
                jm_id,
                &[shuku_store::Tag {
                    namespace: "gid".into(),
                    value: "111".into(),
                }],
            )
        })
        .unwrap();
    let snap = e.j(&format!("/api/archives/{jm_id}/sources")).await;
    let gid_rec_id = snap["sources"][0]["id"].as_i64().unwrap();
    e.ok(
        "POST",
        &format!("/api/archives/{jm_id}/sources/review"),
        json!({
            "expected_image_revision": snap["image_revision"],
            "expected_source_version": snap["source_version"],
            "apply": true,
            "action": {
                "type": "update_source",
                "source_id": gid_rec_id,
                "status": "rejected",
                "note": "wrong legacy gid"
            }
        }),
    )
    .await;

    // Rejected legacy `gid:111` must NOT block 18comic-preview or trigger version-preview source conflict.
    let jm_preview = e
        .j(&format!("/api/archives/{jm_id}/metadata/18comic-preview"))
        .await;
    assert_eq!(jm_preview["status"], "preview_ready");
    assert_eq!(
        jm_preview["to_add"]["source_url"],
        "https://18comic.vip/album/998877"
    );
    assert!(arr(&jm_preview, "conflicts").is_empty());

    e.store()
        .write(|w| w.set_source_url(other_id, Some("https://18comic.vip/album/998877")))
        .unwrap();
    let vp_clean = e
        .ok(
            "POST",
            "/api/archives/version-preview",
            json!({"source_id": jm_id, "target_id": other_id}),
        )
        .await;
    assert_eq!(vp_clean["conflicts"]["source_conflict"], false);

    // 2. Manually add an active secondary source in `archive_source` (not stored in tags):
    // BOTH 18comic-preview and version-preview must detect the conflict!
    let snap2 = e.j(&format!("/api/archives/{jm_id}/sources")).await;
    e.ok(
        "POST",
        &format!("/api/archives/{jm_id}/sources/review"),
        json!({
            "expected_image_revision": snap2["image_revision"],
            "expected_source_version": snap2["source_version"],
            "apply": true,
            "action": {
                "type": "add_source",
                "url_or_gid": "https://bgm.tv/subject/55555",
                "role": "unverified_lead",
                "status": "unverified"
            }
        }),
    )
    .await;
    let jm_conflict = e
        .j(&format!("/api/archives/{jm_id}/metadata/18comic-preview"))
        .await;
    assert_eq!(jm_conflict["status"], "conflict");
    assert!(jm_conflict["to_add"]["source_url"].is_null());

    let vp_conflict = e
        .ok(
            "POST",
            "/api/archives/version-preview",
            json!({"source_id": jm_id, "target_id": other_id}),
        )
        .await;
    assert_eq!(vp_conflict["conflicts"]["source_conflict"], true);
}
