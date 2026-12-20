use super::{Env, Fixture, arr, restarted, tag};
use axum::http::StatusCode as S;
use serde_json::{Value, json};
use shuku_store::LrrTankoubon;
use std::fs;
use zip::CompressionMethod;

fn find_source_id(snap: &Value, key_substr: &str) -> i64 {
    arr(snap, "sources")
        .iter()
        .find(|s| s["key"].as_str().unwrap_or("").contains(key_substr))
        .unwrap_or_else(|| panic!("source matching {key_substr:?} not found in {snap}"))["id"]
        .as_i64()
        .unwrap()
}

async fn review(e: &Env, id: i64, snap: &Value, apply: bool, action: Value) -> Value {
    e.post(
        &format!("/api/archives/{id}/sources/review"),
        json!({
            "expected_image_revision": snap["image_revision"],
            "expected_source_version": snap["source_version"],
            "apply": apply,
            "action": action,
        }),
    )
    .await
}

#[tokio::test]
async fn scenario_01_02_empty_source_and_placeholder_marker_fixture() {
    let f = Fixture::new();
    f.archive("empty.cbz", 10, 20);
    f.archive("marker.cbz", 12, 22);
    let e = f.boot_scan().await;
    let (empty_id, marker_id) = (e.id("empty.cbz"), e.id("marker.cbz"));

    // --- Scenario (1): empty source / no primary allowed ---
    let s0 = e.j(&format!("/api/archives/{empty_id}/sources")).await;
    assert!(s0["source_url"].is_null());
    assert!(s0["source_placeholder"].is_null());
    assert!(s0["primary_source_id"].is_null());
    assert_eq!(s0["source_conflict"], false);
    assert_eq!(s0["conflict_reasons"], json!([]));
    assert_eq!(arr(&s0, "sources").len(), 0);

    // Adding an unverified lead without setting primary leaves primary_source_id & source_url null.
    let add_lead = review(
        &e,
        empty_id,
        &s0,
        true,
        json!({
            "type": "add_source",
            "url_or_gid": "https://example.org/work/42",
            "role": "unverified_lead",
            "status": "unverified",
            "set_primary": false,
            "note": "manual lead without primary"
        }),
    )
    .await;
    assert_eq!(add_lead["applied"], true);
    assert!(add_lead["after"]["source_url"].is_null());
    assert!(add_lead["after"]["primary_source_id"].is_null());
    assert_eq!(arr(&add_lead["after"], "sources").len(), 1);
    let lead_id = find_source_id(&add_lead["after"], "example.org/work/42");

    // Promote to primary, then clear primary -> no primary allowed again and record preserved.
    let promoted = review(
        &e,
        empty_id,
        &add_lead["after"],
        true,
        json!({
            "type": "update_source",
            "source_id": lead_id,
            "role": "current_version",
            "status": "confirmed",
            "set_primary": true
        }),
    )
    .await;
    assert_eq!(
        promoted["after"]["source_url"],
        "https://example.org/work/42"
    );
    assert_eq!(promoted["after"]["primary_source_id"], lead_id);

    let cleared = review(
        &e,
        empty_id,
        &promoted["after"],
        true,
        json!({
            "type": "clear_primary",
            "demote_role": "revision_or_historical",
            "note": "unset primary for now"
        }),
    )
    .await;
    assert!(cleared["after"]["source_url"].is_null());
    assert!(cleared["after"]["primary_source_id"].is_null());
    assert_eq!(cleared["diff"]["source_url_changed"], true);
    assert_eq!(cleared["after"]["sources"][0]["is_primary"], false);
    assert_eq!(
        cleared["after"]["sources"][0]["role"],
        "revision_or_historical"
    );

    // --- Scenario (2): `nogalleryinehentai` placeholder (`marker` fixture) ---
    e.store()
        .write(|w| {
            w.set_source_url(marker_id, Some("nogalleryinehentai"))?;
            w.add_tags(marker_id, &[tag("source", "example.org/gallery/99")])?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();
    e.refresh().await;

    let marker_snap = e.j(&format!("/api/archives/{marker_id}/sources")).await;
    assert_eq!(marker_snap["source_placeholder"], "nogalleryinehentai");
    assert!(marker_snap["primary_source_id"].is_null());
    assert_eq!(marker_snap["source_conflict"], true);
    assert_eq!(
        marker_snap["conflict_reasons"],
        json!(["placeholder_source_url"])
    );
    let marker_sources = arr(&marker_snap, "sources");
    assert_eq!(marker_sources.len(), 1);
    assert_eq!(marker_sources[0]["site"], "url");
    assert_eq!(marker_sources[0]["key"], "https://example.org/gallery/99");
    assert_eq!(marker_sources[0]["url"], "https://example.org/gallery/99");
    assert_eq!(marker_sources[0]["role"], "unverified_lead");
    assert_eq!(marker_sources[0]["status"], "unverified");
    assert_eq!(marker_sources[0]["is_primary"], false);
    assert!(
        !marker_sources
            .iter()
            .any(|s| s["key"].as_str().unwrap_or("").contains("nogallery"))
    );

    // Included in `missing_source` search filter.
    let missing_ids = e.ids("filter=missing_source").await;
    assert!(missing_ids.contains(&marker_id), "{missing_ids:?}");
    assert!(missing_ids.contains(&empty_id), "{missing_ids:?}");

    // Lookup finds the unverified lead, never turns `nogalleryinehentai` into a URL.
    let lu = e
        .post(
            "/api/archives/lookup",
            json!({"source_urls": ["https://example.org/gallery/99"]}),
        )
        .await;
    assert_eq!(lu["source_urls"][0]["status"], "matched");
    assert_eq!(lu["source_urls"][0]["ownership"], "conflict");
    let m = &lu["source_urls"][0]["matches"][0];
    assert_eq!(m["id"], marker_id);
    assert!(m["source_url"].is_null());
    assert_eq!(m["source_placeholder"], "nogalleryinehentai");
    assert_eq!(m["source_conflict"], true);
    assert_eq!(m["conflict_reasons"], json!(["placeholder_source_url"]));

    // `nogalleryinehentai` is rejected both in lookup URLs and in add_source.
    e.ms(
        "POST",
        "/api/archives/lookup",
        json!({"source_urls": ["nogalleryinehentai"]}),
        S::BAD_REQUEST,
    )
    .await;
    e.ms(
        "POST",
        &format!("/api/archives/{marker_id}/sources/review"),
        json!({
            "expected_image_revision": marker_snap["image_revision"],
            "expected_source_version": marker_snap["source_version"],
            "apply": false,
            "action": {"type": "add_source", "url_or_gid": "nogalleryinehentai"}
        }),
        S::BAD_REQUEST,
    )
    .await;

    // Admin review queue `placeholders` filter surfaces marker archive.
    let ph_page = e.j("/api/admin/sources/review?filter=placeholders").await;
    assert_eq!(ph_page["counts"]["placeholders"], 1);
    assert_eq!(arr(&ph_page, "items").len(), 1);
    assert_eq!(ph_page["items"][0]["archive_id"], marker_id);

    // Clear placeholder via preview + apply preserves unverified lead without auto-promoting it.
    let ph_preview = review(
        &e,
        marker_id,
        &marker_snap,
        false,
        json!({"type": "clear_placeholder", "note": "remove legacy marker"}),
    )
    .await;
    assert_eq!(ph_preview["applied"], false);
    assert!(ph_preview["after"]["source_placeholder"].is_null());
    assert!(ph_preview["after"]["primary_source_id"].is_null());
    assert_eq!(ph_preview["after"]["sources"][0]["is_primary"], false);

    let ph_applied = review(
        &e,
        marker_id,
        &marker_snap,
        true,
        json!({"type": "clear_placeholder", "note": "remove legacy marker"}),
    )
    .await;
    assert_eq!(ph_applied["applied"], true);
    assert!(ph_applied["after"]["source_url"].is_null());
    assert!(ph_applied["after"]["source_placeholder"].is_null());
    assert!(ph_applied["after"]["primary_source_id"].is_null());
    assert_eq!(ph_applied["after"]["sources"].as_array().unwrap().len(), 1);
    assert_eq!(ph_applied["after"]["sources"][0]["role"], "unverified_lead");
    assert_eq!(ph_applied["after"]["sources"][0]["is_primary"], false);
}

#[tokio::test]
async fn scenario_03_same_page_set_different_order_and_repacked_role() {
    let f = Fixture::new();
    let img_a = Fixture::png_bytes(10, 20);
    let img_b = Fixture::png_bytes(14, 20);
    // `same-page-set` fixture: [a, b, a] vs [a, a, b].
    f.zip(
        "seq_aba.cbz",
        CompressionMethod::Stored,
        &[("1.png", &img_a), ("2.png", &img_b), ("3.png", &img_a)],
    );
    f.zip(
        "seq_aab.cbz",
        CompressionMethod::Deflated,
        &[("1.png", &img_a), ("2.png", &img_a), ("3.png", &img_b)],
    );
    let e = f.boot_scan().await;
    e.hash().await;
    let (id_aba, id_aab) = (e.id("seq_aba.cbz"), e.id("seq_aab.cbz"));

    // For every source reading position (0, 1, 2), version-preview rejects positional progress remap.
    for page in 0u32..3 {
        e.store()
            .write(|w| w.write_progress(id_aba, page, 10_000 + i64::from(page) * 1000))
            .unwrap();
        let prev = e
            .post(
                "/api/archives/version-preview",
                json!({"source_id": id_aba, "target_id": id_aab}),
            )
            .await;
        assert_eq!(prev["read_only"], true);
        assert_eq!(prev["exact_copy_merge_eligible"], false);
        assert_eq!(prev["pages"]["same_page_count"], true);
        assert_eq!(prev["pages"]["same_page_multiset"], true);
        assert_eq!(prev["pages"]["exact_order_match"], false);
        assert!(prev["pages"]["reordered_page_count"].as_u64().unwrap() >= 1);
        assert_eq!(
            prev["progress_plan"]["status"], "unmappable",
            "page={page} must not remap positionally: {prev}"
        );
        assert!(prev["progress_plan"]["proposed_target_page"].is_null());
        assert_eq!(prev["progress_plan"]["requires_manual_decision"], true);
    }

    // Confirming a `repacked_same_pages` primary source is allowed and surfaces `repacked_confirmed`.
    let snap = e.j(&format!("/api/archives/{id_aab}/sources")).await;
    let res = review(
        &e,
        id_aab,
        &snap,
        true,
        json!({
            "type": "add_source",
            "url_or_gid": "https://exhentai.org/g/3001/abcdef0123/",
            "role": "repacked_same_pages",
            "status": "confirmed",
            "set_primary": true,
            "evidence_summary": "shared page multiset verified manually"
        }),
    )
    .await;
    assert_eq!(res["applied"], true);
    assert_eq!(res["after"]["sources"][0]["role"], "repacked_same_pages");
    assert_eq!(res["after"]["sources"][0]["is_primary"], true);
    assert_eq!(res["after"]["sources"][0]["status"], "confirmed");

    let lu = e
        .post("/api/archives/lookup", json!({"gids": ["3001"]}))
        .await;
    assert_eq!(lu["gids"][0]["status"], "matched");
    assert_eq!(lu["gids"][0]["ownership"], "repacked_confirmed");
    assert_eq!(lu["gids"][0]["matches"][0]["id"], id_aab);
    assert_eq!(
        lu["gids"][0]["matches"][0]["matched_role"],
        "repacked_same_pages"
    );
}

#[tokio::test]
async fn scenario_04_05_exact_other_translation_and_crossed_evidence_fixtures() {
    let f = Fixture::new();
    f.archive("trans11.cbz", 10, 20);
    f.archive("crossed12.cbz", 12, 24);
    let e = f.boot_scan().await;
    let (id11, id12) = (e.id("trans11.cbz"), e.id("crossed12.cbz"));

    // --- Scenario (4): `exact-other-translation` fixture ---
    e.store()
        .write(|w| {
            w.set_source_url(id11, Some("exhentai.org/g/123/testa/"))?;
            w.add_tags(id11, &[tag("source", "e-hentai.org/g/1234/testb/")])?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    let before11 = e.j(&format!("/api/archives/{id11}/sources")).await;
    assert_eq!(before11["source_conflict"], true);
    assert!(
        arr(&before11, "conflict_reasons")
            .iter()
            .any(|r| r == "multiple_eh_gids")
    );
    let s123 = find_source_id(&before11, "/g/123/testa/");
    let s1234 = find_source_id(&before11, "/g/1234/testb/");

    // Before review, lookup(1234) still treats unverified secondary as conflicting candidate.
    let pre_lu = e
        .post("/api/archives/lookup", json!({"gids": ["123", "1234"]}))
        .await;
    assert_eq!(pre_lu["schema_version"], 2);
    assert_eq!(pre_lu["gids"][0]["ownership"], "conflict");
    assert_eq!(pre_lu["gids"][1]["ownership"], "conflict");

    // Confirm 123 as current_version primary, then 1234 as other_translation non-primary.
    let step1 = review(
        &e,
        id11,
        &before11,
        true,
        json!({
            "type": "update_source",
            "source_id": s123,
            "role": "current_version",
            "status": "confirmed",
            "set_primary": true,
            "evidence_summary": "36 pages / 32000000 bytes match"
        }),
    )
    .await;
    let step2 = review(
        &e,
        id11,
        &step1["after"],
        true,
        json!({
            "type": "update_source",
            "source_id": s1234,
            "role": "other_translation",
            "status": "confirmed",
            "set_primary": false,
            "evidence_summary": "quarantine merge from other translation"
        }),
    )
    .await;
    assert_eq!(step2["after"]["source_conflict"], false);
    assert_eq!(step2["after"]["conflict_reasons"], json!([]));

    let post_lu = e
        .post(
            "/api/archives/lookup",
            json!({
                "gids": ["123", "1234"],
                "source_urls": ["https://e-hentai.org/g/1234/testb/"]
            }),
        )
        .await;
    // 123 -> matched + current_confirmed.
    assert_eq!(post_lu["gids"][0]["status"], "matched");
    assert_eq!(post_lu["gids"][0]["ownership"], "current_confirmed");
    assert_eq!(post_lu["gids"][0]["matches"][0]["id"], id11);
    assert_eq!(post_lu["gids"][0]["matches"][0]["source_conflict"], false);
    assert_eq!(arr(&post_lu["gids"][0], "related_matches").len(), 0);

    // 1234 -> backward-compatible `not_found`, `ownership: "non_current_only"`, `matches: []`, `related_matches: [id11]`.
    for entry in [&post_lu["gids"][1], &post_lu["source_urls"][0]] {
        assert_eq!(entry["status"], "not_found");
        assert_eq!(entry["ownership"], "non_current_only");
        assert_eq!(entry["matches"], json!([]));
        assert_eq!(arr(entry, "related_matches").len(), 1);
        assert_eq!(entry["related_matches"][0]["id"], id11);
        assert_eq!(
            entry["related_matches"][0]["matched_role"],
            "other_translation"
        );
        assert_eq!(entry["related_matches"][0]["matched_status"], "confirmed");
        assert_eq!(entry["related_matches"][0]["matched_is_primary"], false);
        assert_eq!(entry["related_matches"][0]["source_conflict"], false);
    }

    // --- Scenario (5): `crossed-evidence` fixture ---
    let cat_id = e.create_cat(json!({"name": "CrossedCat"})).await;
    let file_bytes_before = fs::read(e.p("crossed12.cbz")).unwrap();
    e.store()
        .write(|w| {
            w.edit_archive(id12, Some("Crossed Original Title"), Some("Keep summary"))?;
            w.set_source_url(id12, Some("exhentai.org/g/800/testc/"))?;
            w.add_tags(
                id12,
                &[
                    tag("artist", "keep_artist"),
                    tag("source", "exhentai.org/g/801/testd/"),
                ],
            )?;
            w.write_progress(id12, 1, 555_000)?;
            w.set_category_member(cat_id, id12, true)?;
            w.import_lrr_tankoubon(&LrrTankoubon {
                lrr_id: "TANK_CROSSED".into(),
                name: "CrossedTank".into(),
                summary: String::new(),
                tags: Vec::new(),
                archives: vec![(id12, 1)],
            })?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Held for review without silent overwrite.
    let before12 = e.j(&format!("/api/archives/{id12}/sources")).await;
    assert_eq!(before12["source_conflict"], true);
    assert_eq!(before12["source_url"], "https://e-hentai.org/g/800/testc/");
    let s800 = find_source_id(&before12, "/g/800/testc/");
    let s801 = find_source_id(&before12, "/g/801/testd/");
    let conflicts_page = e.j("/api/admin/sources/review?filter=conflicts").await;
    assert!(
        arr(&conflicts_page, "items")
            .iter()
            .any(|it| it["archive_id"] == id12)
    );

    // Step 1: mandatory preview (`apply: false`) shows exact diff and writes nothing.
    let swap_action = json!({
        "type": "update_source",
        "source_id": s801,
        "role": "current_version",
        "status": "confirmed",
        "set_primary": true,
        "demote_existing_primary_role": "revision_or_historical",
        "demote_existing_primary_status": "confirmed",
        "evidence_summary": "35 pages / 50MB matches 801"
    });
    let preview = review(&e, id12, &before12, false, swap_action.clone()).await;
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["diff"]["source_url_changed"], true);
    assert_eq!(preview["diff"]["primary_source_changed"], true);
    assert_eq!(preview["diff"]["old_primary_source_id"], s800);
    assert_eq!(preview["diff"]["new_primary_source_id"], s801);
    assert_eq!(
        preview["diff"]["old_source_url"],
        "https://e-hentai.org/g/800/testc/"
    );
    assert_eq!(
        preview["diff"]["new_source_url"],
        "https://e-hentai.org/g/801/testd/"
    );
    assert_eq!(
        preview["diff"]["untouched"],
        json!([
            "title",
            "tags",
            "progress",
            "categories",
            "tankoubons",
            "files"
        ])
    );
    // DB still holds 800 after preview.
    assert_eq!(
        e.store()
            .archive(id12)
            .unwrap()
            .unwrap()
            .metadata
            .source_url
            .as_deref(),
        Some("exhentai.org/g/800/testc/")
    );

    // Step 2: apply atomic swap in one tx.
    let applied = review(&e, id12, &before12, true, swap_action).await;
    assert_eq!(applied["applied"], true);
    assert_eq!(applied["after"]["source_conflict"], false);
    assert_eq!(applied["after"]["primary_source_id"], s801);
    assert_eq!(
        applied["after"]["source_url"],
        "https://e-hentai.org/g/801/testd/"
    );
    assert_eq!(
        applied["after"]["source_version"].as_i64().unwrap(),
        before12["source_version"].as_i64().unwrap() + 1
    );

    // Lookup reflects atomic index update: 801 current_confirmed, 800 non_current_only.
    let lu12 = e
        .post("/api/archives/lookup", json!({"gids": ["800", "801"]}))
        .await;
    assert_eq!(lu12["gids"][0]["status"], "not_found");
    assert_eq!(lu12["gids"][0]["ownership"], "non_current_only");
    assert_eq!(lu12["gids"][0]["related_matches"][0]["id"], id12);
    assert_eq!(lu12["gids"][1]["status"], "matched");
    assert_eq!(lu12["gids"][1]["ownership"], "current_confirmed");
    assert_eq!(lu12["gids"][1]["matches"][0]["id"], id12);

    // Untouched invariants: title, summary, tags, progress, categories, tankoubons, file bytes!
    let arch = e.store().archive(id12).unwrap().unwrap();
    assert_eq!(arch.metadata.title, "Crossed Original Title");
    assert_eq!(arch.metadata.summary, "Keep summary");
    assert_eq!(
        arch.metadata.source_url.as_deref(),
        Some("https://e-hentai.org/g/801/testd/")
    );
    assert!(arch.tags.contains(&tag("artist", "keep_artist")));
    assert!(
        arch.tags
            .contains(&tag("source", "exhentai.org/g/801/testd/"))
    );
    assert_eq!(arch.progress.as_ref().map(|p| p.page), Some(1));
    assert_eq!(e.store().archive_categories(id12).unwrap(), [cat_id]);
    let tank_count: i64 = shuku_store::open_connection(e.config.data_dir.join("shuku.sqlite"))
        .unwrap()
        .query_row(
            "SELECT count(*) FROM tankoubon_archive WHERE archive_id = ?1",
            [id12],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tank_count, 1);
    assert_eq!(fs::read(e.p("crossed12.cbz")).unwrap(), file_bytes_before);
}

#[tokio::test]
async fn scenario_06_07_09_gid_boundaries_spoofs_conflicting_tokens_and_multiple_books() {
    let f = Fixture::new();
    f.archive("g123.cbz", 10, 20);
    f.archive("g1234.cbz", 11, 20);
    f.archive("spoof.cbz", 12, 20);
    f.archive("tokens.cbz", 13, 20);
    f.archive("multi_a.cbz", 14, 20);
    f.archive("multi_b.cbz", 15, 20);
    let e = f.boot().await;
    // Before first scan: incomplete coverage reports `status: "unknown"`, `ownership: "unknown"`.
    let pre = e
        .post("/api/archives/lookup", json!({"gids": ["5152"]}))
        .await;
    assert_eq!(pre["coverage"]["reason"], "scan_not_started");
    assert_eq!(pre["gids"][0]["status"], "unknown");
    assert_eq!(pre["gids"][0]["ownership"], "unknown");
    assert_eq!(pre["gids"][0]["matches"], json!([]));
    e.scan().await;
    let (id123, id1234, id_spoof, id_tok, id_ma, id_mb) = (
        e.id("g123.cbz"),
        e.id("g1234.cbz"),
        e.id("spoof.cbz"),
        e.id("tokens.cbz"),
        e.id("multi_a.cbz"),
        e.id("multi_b.cbz"),
    );

    e.store()
        .write(|w| {
            // Scenario (6): exact GID boundary 123 vs 1234 & spoofed domains.
            w.set_source_url(id123, Some("https://e-hentai.org/g/123/aaaa1111/"))?;
            w.set_source_url(id1234, Some("https://e-hentai.org/g/1234/bbbb2222/"))?;
            w.set_source_url(
                id_spoof,
                Some("https://e-hentai.org.evil.com/g/123/aaaa1111/"),
            )?;
            w.add_tags(
                id_spoof,
                &[tag(
                    "source",
                    "https://e-hentai.org@evil.com/g/123/aaaa1111/",
                )],
            )?;
            // Scenario (7): conflicting EH tokens under same GID 100.
            w.set_source_url(id_tok, Some("https://e-hentai.org/g/100/aaaa/"))?;
            w.add_tags(id_tok, &[tag("source", "https://exhentai.org/g/100/bbbb/")])?;
            // Scenario (9): `multiple` fixture: same GID across two books (one clean, one conflicted).
            w.set_source_url(id_ma, Some("https://e-hentai.org/g/5152/cccc/"))?;
            w.set_source_url(id_mb, Some("https://exhentai.org/g/5152/cccc/"))?;
            w.add_tags(id_mb, &[tag("gid", "9999")])?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // --- Scenario (6) assertions ---
    let spoof_snap = e.j(&format!("/api/archives/{id_spoof}/sources")).await;
    for src in arr(&spoof_snap, "sources") {
        assert_eq!(src["site"], "url");
        assert!(src["external_id"].is_null());
    }
    let lu6 = e
        .post(
            "/api/archives/lookup",
            json!({
                "gids": ["123", "1234"],
                "source_urls": ["https://e-hentai.org.evil.com/g/123/aaaa1111/"]
            }),
        )
        .await;
    assert_eq!(lu6["gids"][0]["status"], "matched");
    assert_eq!(arr(&lu6["gids"][0], "matches").len(), 1);
    assert_eq!(lu6["gids"][0]["matches"][0]["id"], id123);
    assert_eq!(lu6["gids"][1]["status"], "matched");
    assert_eq!(arr(&lu6["gids"][1], "matches").len(), 1);
    assert_eq!(lu6["gids"][1]["matches"][0]["id"], id1234);
    assert_eq!(lu6["source_urls"][0]["matches"][0]["id"], id_spoof);

    // --- Scenario (7) assertions: conflicting EH tokens cannot confirm both ---
    let tok_snap = e.j(&format!("/api/archives/{id_tok}/sources")).await;
    assert_eq!(tok_snap["source_conflict"], true);
    assert!(
        arr(&tok_snap, "conflict_reasons")
            .iter()
            .any(|r| r == "conflicting_eh_tokens")
    );
    let sid_a = find_source_id(&tok_snap, "/g/100/aaaa/");
    let sid_b = find_source_id(&tok_snap, "/g/100/bbbb/");

    // Confirm token `aaaa`.
    let after_a = review(
        &e,
        id_tok,
        &tok_snap,
        true,
        json!({
            "type": "update_source",
            "source_id": sid_a,
            "role": "current_version",
            "status": "confirmed",
            "set_primary": true
        }),
    )
    .await;

    // Attempting to confirm token `bbbb` (even as historical/other_translation, preview or apply) fails 400!
    for role in [
        "current_version",
        "revision_or_historical",
        "other_translation",
    ] {
        for apply in [false, true] {
            e.ms(
                "POST",
                &format!("/api/archives/{id_tok}/sources/review"),
                json!({
                    "expected_image_revision": after_a["after"]["image_revision"],
                    "expected_source_version": after_a["after"]["source_version"],
                    "apply": apply,
                    "action": {
                        "type": "update_source",
                        "source_id": sid_b,
                        "role": role,
                        "status": "confirmed",
                        "set_primary": false
                    }
                }),
                S::BAD_REQUEST,
            )
            .await;
        }
    }
    // Adding a third conflicting token directly as confirmed also fails 400.
    e.ms(
        "POST",
        &format!("/api/archives/{id_tok}/sources/review"),
        json!({
            "expected_image_revision": after_a["after"]["image_revision"],
            "expected_source_version": after_a["after"]["source_version"],
            "apply": true,
            "action": {
                "type": "add_source",
                "url_or_gid": "https://e-hentai.org/g/100/cccc/",
                "role": "revision_or_historical",
                "status": "confirmed",
                "set_primary": false
            }
        }),
        S::BAD_REQUEST,
    )
    .await;

    // Rejecting `bbbb` resolves the conflict and removes `bbbb` from lookup index.
    let rejected_b = review(
        &e,
        id_tok,
        &after_a["after"],
        true,
        json!({
            "type": "update_source",
            "source_id": sid_b,
            "status": "rejected",
            "evidence_summary": "wrong token"
        }),
    )
    .await;
    assert_eq!(rejected_b["after"]["source_conflict"], false);
    assert_eq!(rejected_b["after"]["conflict_reasons"], json!([]));
    let lu_tok = e
        .post(
            "/api/archives/lookup",
            json!({
                "source_urls": [
                    "https://e-hentai.org/g/100/aaaa/",
                    "https://e-hentai.org/g/100/bbbb/"
                ]
            }),
        )
        .await;
    assert_eq!(lu_tok["source_urls"][0]["status"], "matched");
    assert_eq!(lu_tok["source_urls"][1]["status"], "not_found");

    // --- Scenario (9) assertions: `multiple` fixture ---
    let lu9 = e
        .post("/api/archives/lookup", json!({"gids": ["5152"]}))
        .await;
    assert_eq!(lu9["gids"][0]["status"], "multiple");
    assert_eq!(lu9["gids"][0]["ownership"], "multiple");
    let matches = arr(&lu9["gids"][0], "matches");
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0]["id"], id_ma);
    assert_eq!(matches[0]["source_conflict"], false);
    assert_eq!(matches[1]["id"], id_mb);
    assert_eq!(matches[1]["source_conflict"], true);
}

#[tokio::test]
async fn scenario_08_legacy_arcid_oldid_fixture() {
    let f = Fixture::new();
    // 16 shared identical pages + 1 differing 17th page -> different file sizes and different full hashes.
    let shared_pages: Vec<Vec<u8>> = (0..16)
        .map(|i| Fixture::png_bytes(10 + i, 20 + i))
        .collect();
    let page17_a = Fixture::png_bytes(30, 30);
    let page17_b = Fixture::png_bytes(80, 80);

    let mut entries_a: Vec<(String, &[u8])> = shared_pages
        .iter()
        .enumerate()
        .map(|(i, b)| (format!("{i:02}.png"), b.as_slice()))
        .collect();
    entries_a.push(("16.png".into(), &page17_a));
    let refs_a: Vec<(&str, &[u8])> = entries_a.iter().map(|(k, v)| (k.as_str(), *v)).collect();

    let mut entries_b: Vec<(String, &[u8])> = shared_pages
        .iter()
        .enumerate()
        .map(|(i, b)| (format!("{i:02}.png"), b.as_slice()))
        .collect();
    entries_b.push(("16.png".into(), &page17_b));
    let refs_b: Vec<(&str, &[u8])> = entries_b.iter().map(|(k, v)| (k.as_str(), *v)).collect();

    f.zip("oldid_14.cbz", CompressionMethod::Stored, &refs_a);
    f.zip("oldid_15.cbz", CompressionMethod::Stored, &refs_b);

    let e = f.boot_scan().await;
    e.hash().await;
    let (id14, id15) = (e.id("oldid_14.cbz"), e.id("oldid_15.cbz"));
    assert_ne!(id14, id15);

    // Assign identical legacy 40-hex LRR `arcid` to both books (simulating 512 KiB prefix hash collision).
    let same_arcid = "1415141514151415141514151415141514151415";
    e.sql_batch(&format!(
        "UPDATE archive SET lrr_id = '{same_arcid}' WHERE id IN ({id14}, {id15});"
    ));

    // Rescan + re-hash keeps identities completely separate.
    e.scan().await;
    e.hash().await;
    let a14 = e.store().archive(id14).unwrap().unwrap();
    let a15 = e.store().archive(id15).unwrap().unwrap();
    assert_ne!(a14.metadata.file_size, a15.metadata.file_size);
    assert_ne!(a14.metadata.content_hash, a15.metadata.content_hash);
    assert_eq!(a14.metadata.lrr_id.as_deref(), Some(same_arcid));
    assert_eq!(a15.metadata.lrr_id.as_deref(), Some(same_arcid));

    // Version preview confirms 16 shared pages of 17, but `exact_copy_merge_eligible: false`.
    let prev = e
        .post(
            "/api/archives/version-preview",
            json!({"source_id": id14, "target_id": id15}),
        )
        .await;
    assert_eq!(prev["exact_copy_merge_eligible"], false);
    assert_eq!(prev["pages"]["exact_file_hash_match"], false);
    assert_eq!(prev["pages"]["source_page_count"], 17);
    assert_eq!(prev["pages"]["target_page_count"], 17);
    assert_eq!(prev["pages"]["shared_page_count"], 16);

    // Exact-copy merge MUST be rejected with 409 Conflict!
    e.ms(
        "POST",
        "/api/admin/duplicates/merge",
        json!({
            "keep": id14,
            "others": [id15],
            "hash": a14.metadata.content_hash.as_deref().unwrap()
        }),
        S::CONFLICT,
    )
    .await;
    assert!(e.store().archive(id14).unwrap().is_some());
    assert!(e.store().archive(id15).unwrap().is_some());
}

#[tokio::test]
async fn scenario_10_confirmed_historical_rescan_and_eh_known_gallery() {
    let f = Fixture::new();
    f.archive("hist18.cbz", 10, 20);
    let e = f.boot_scan().await;
    e.hash().await;
    let id18 = e.id("hist18.cbz");

    e.store()
        .write(|w| {
            w.set_source_url(id18, Some("https://exhentai.org/g/999/aaaa1111/"))?;
            w.add_tags(
                id18,
                &[
                    tag("source", "https://exhentai.org/g/998/bbbb2222/"),
                    tag("gid", "998"),
                ],
            )?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    let s0 = e.j(&format!("/api/archives/{id18}/sources")).await;
    let s999 = find_source_id(&s0, "/g/999/aaaa1111/");
    let s998 = find_source_id(&s0, "/g/998/bbbb2222/");

    let s1 = review(
        &e,
        id18,
        &s0,
        true,
        json!({
            "type": "update_source",
            "source_id": s999,
            "role": "current_version",
            "status": "confirmed",
            "set_primary": true
        }),
    )
    .await;
    let s2 = review(
        &e,
        id18,
        &s1["after"],
        true,
        json!({
            "type": "update_source",
            "source_id": s998,
            "role": "revision_or_historical",
            "status": "confirmed",
            "set_primary": false
        }),
    )
    .await;
    assert_eq!(s2["after"]["source_conflict"], false);

    // Lookup(998) -> `not_found`, `ownership: "non_current_only"`, `matches: []`, `related_matches: [id18]`.
    let lu = e
        .post("/api/archives/lookup", json!({"gids": ["998", "999"]}))
        .await;
    assert_eq!(lu["gids"][0]["status"], "not_found");
    assert_eq!(lu["gids"][0]["ownership"], "non_current_only");
    assert_eq!(lu["gids"][0]["matches"], json!([]));
    assert_eq!(lu["gids"][0]["related_matches"][0]["id"], id18);
    assert_eq!(
        lu["gids"][0]["related_matches"][0]["matched_role"],
        "revision_or_historical"
    );
    assert_eq!(lu["gids"][1]["status"], "matched");
    assert_eq!(lu["gids"][1]["ownership"], "current_confirmed");

    // Rescan (unchanged AND moved to a new path with identical bytes) preserves approvals & revision!
    e.scan().await;
    e.mv("hist18.cbz", "moved/hist18.cbz");
    e.scan().await;
    let after_rescan = e.j(&format!("/api/archives/{id18}/sources")).await;
    assert_eq!(after_rescan["source_conflict"], false);
    assert_eq!(after_rescan["primary_source_id"], s999);
    let rec999 = arr(&after_rescan, "sources")
        .iter()
        .find(|r| r["id"] == s999)
        .unwrap();
    let rec998 = arr(&after_rescan, "sources")
        .iter()
        .find(|r| r["id"] == s998)
        .unwrap();
    assert_eq!(rec999["status"], "confirmed");
    assert_eq!(rec999["role"], "current_version");
    assert_eq!(rec999["stale_revision"], false);
    assert_eq!(rec998["status"], "confirmed");
    assert_eq!(rec998["role"], "revision_or_historical");

    // E-Hentai `known_gallery` never treats historical/legacy tags as confirmed current gallery.
    let hist_tags = [
        tag("source", "https://exhentai.org/g/998/bbbb2222/"),
        tag("gid", "998"),
    ];
    assert_eq!(
        shuku_metadata::ehentai::known_gallery(None, &hist_tags),
        None
    );
    assert_eq!(
        shuku_metadata::ehentai::known_gallery(Some("nogalleryinehentai"), &hist_tags),
        None
    );
}

#[tokio::test]
async fn scenario_12_edited_during_review_and_stale_revision() {
    let f = Fixture::new();
    f.archive("edit19.cbz", 10, 20);
    let e = f.boot_scan().await;
    let id19 = e.id("edit19.cbz");

    // Set initial revision = 4 to mirror the `edited-during-review` fixture (4 -> 5 on file change).
    e.sql_exec_i64("UPDATE archive SET image_revision = 4 WHERE id = ?1", id19);
    e.store()
        .write(|w| {
            w.set_source_url(id19, Some("https://e-hentai.org/g/1900/aaaa/"))?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    let snap4 = e.j(&format!("/api/archives/{id19}/sources")).await;
    assert_eq!(snap4["image_revision"], 4);
    let sid = find_source_id(&snap4, "/g/1900/aaaa/");
    let confirm_action = json!({
        "type": "update_source",
        "source_id": sid,
        "role": "current_version",
        "status": "confirmed",
        "set_primary": true
    });

    // Preview succeeds at image_revision=4.
    let prev = review(&e, id19, &snap4, false, confirm_action.clone()).await;
    assert_eq!(prev["applied"], false);
    assert_eq!(prev["image_revision"], 4);

    // Replace archive file on disk with different page dimensions/content and rescan -> revision 4 -> 5.
    e.archive("edit19.cbz", 16, 28);
    e.set_mtime("edit19.cbz", 1_800_000_010);
    e.scan().await;

    let snap5 = e.j(&format!("/api/archives/{id19}/sources")).await;
    assert_eq!(snap5["image_revision"], 5);
    assert_eq!(snap5["source_version"], snap4["source_version"]);

    // Both preview and apply with stale expected_image_revision=4 fail with 409 Conflict & zero partial writes.
    for apply in [false, true] {
        e.ms(
            "POST",
            &format!("/api/archives/{id19}/sources/review"),
            json!({
                "expected_image_revision": 4,
                "expected_source_version": snap4["source_version"],
                "apply": apply,
                "action": confirm_action
            }),
            S::CONFLICT,
        )
        .await;
    }
    let after_conflict = e.j(&format!("/api/archives/{id19}/sources")).await;
    assert_eq!(after_conflict["source_version"], snap5["source_version"]);
    assert_eq!(after_conflict["sources"][0]["status"], "unverified");

    // Confirm primary at revision 5, then replace archive again -> revision 6 marks primary stale!
    let confirmed5 = review(&e, id19, &snap5, true, confirm_action.clone()).await;
    assert_eq!(confirmed5["after"]["sources"][0]["status"], "confirmed");
    assert_eq!(
        confirmed5["after"]["sources"][0]["linked_image_revision"],
        5
    );
    assert_eq!(confirmed5["after"]["sources"][0]["stale_revision"], false);

    e.archive("edit19.cbz", 22, 34);
    e.set_mtime("edit19.cbz", 1_800_000_020);
    e.scan().await;

    let snap6 = e.j(&format!("/api/archives/{id19}/sources")).await;
    assert_eq!(snap6["image_revision"], 6);
    assert_eq!(snap6["sources"][0]["stale_revision"], true);
    assert_eq!(snap6["source_conflict"], true);
    assert!(
        arr(&snap6, "conflict_reasons")
            .iter()
            .any(|r| r == "primary_revision_stale")
    );

    // Lookup and review queue both surface the stale confirmed primary.
    let lu_stale = e
        .post("/api/archives/lookup", json!({"gids": ["1900"]}))
        .await;
    assert_eq!(lu_stale["gids"][0]["ownership"], "conflict");
    assert_eq!(
        lu_stale["gids"][0]["matches"][0]["matched_stale_revision"],
        true
    );
    assert!(
        arr(&lu_stale["gids"][0]["matches"][0], "conflict_reasons")
            .iter()
            .any(|r| r == "primary_revision_stale")
    );
    let queue = e.j("/api/admin/sources/review?filter=conflicts").await;
    assert!(
        arr(&queue, "items")
            .iter()
            .any(|it| it["archive_id"] == id19)
    );

    // Neither editing notes nor recording evidence confirms the replacement file.
    let mut snapshot = snap6;
    for action in [
        json!({"type": "update_source", "source_id": sid, "note": "Check the new pages"}),
        json!({"type": "update_source", "source_id": sid, "evidence_summary": "Page count changed"}),
    ] {
        for apply in [false, true] {
            let result = review(&e, id19, &snapshot, apply, action.clone()).await;
            let record = &result["after"]["sources"][0];
            assert_eq!(record["linked_image_revision"], 5);
            assert_eq!(record["reviewed_at"], snapshot["sources"][0]["reviewed_at"]);
            assert_eq!(record["stale_revision"], true);
            assert_eq!(result["after"]["source_conflict"], true);
            if apply {
                snapshot = result["after"].clone();
            }
        }
    }
    let lookup = e
        .post("/api/archives/lookup", json!({"gids": [1900]}))
        .await;
    assert_eq!(lookup["gids"][0]["ownership"], "conflict");

    // Re-confirming at revision 6 clears staleness cleanly.
    let reconfirmed = review(&e, id19, &snapshot, true, confirm_action).await;
    assert_eq!(
        reconfirmed["after"]["sources"][0]["linked_image_revision"],
        6
    );
    assert_eq!(reconfirmed["after"]["sources"][0]["stale_revision"], false);
    assert_eq!(reconfirmed["after"]["source_conflict"], false);
}

#[tokio::test]
async fn replacing_tags_does_not_recreate_a_rejected_gallery_as_a_bare_gid() {
    let f = Fixture::new();
    f.archive("tags.cbz", 10, 20);
    let e = f.boot_scan().await;
    let id = e.id("tags.cbz");
    let path = format!("/api/archives/{id}");
    let url = "source:https://e-hentai.org/g/123/abcdef1234/";
    e.patch(&path, json!({"tags": [url, "gid:123", "eh_gid:123"]}))
        .await;
    let snap = e.j(&format!("{path}/sources")).await;
    assert_eq!(arr(&snap, "sources").len(), 1);
    let source_id = snap["sources"][0]["id"].as_i64().unwrap();
    let rejected = review(
        &e,
        id,
        &snap,
        true,
        json!({"type": "update_source", "source_id": source_id, "status": "rejected"}),
    )
    .await;

    let edited = e
        .patch(
            &path,
            json!({"tags": [url, "gid:123", "eh_gid:123", "artist:foo"]}),
        )
        .await;
    assert_eq!(edited["source_records"], rejected["after"]["sources"]);
    assert_eq!(
        edited["source_version"],
        rejected["after"]["source_version"]
    );
    let lookup = e.post("/api/archives/lookup", json!({"gids": [123]})).await;
    assert_eq!(lookup["gids"][0]["status"], "not_found");

    // A different, explicitly reviewed URL with the same GID still has its own decision.
    let alternate = review(
        &e,
        id,
        &rejected["after"],
        true,
        json!({
            "type": "add_source", "url_or_gid": "https://e-hentai.org/g/123/9876543210/",
            "role": "other_translation", "status": "confirmed"
        }),
    )
    .await;
    e.patch(&path, json!({"tags": [url, "gid:123"]})).await;
    let lookup = e.post("/api/archives/lookup", json!({"gids": [123]})).await;
    assert_eq!(lookup["gids"][0]["ownership"], "non_current_only");

    let alternate_id = find_source_id(&alternate["after"], "9876543210");
    let snap = e.j(&format!("{path}/sources")).await;
    review(
        &e,
        id,
        &snap,
        true,
        json!({"type": "update_source", "source_id": alternate_id, "status": "rejected"}),
    )
    .await;
    e.patch(&path, json!({"tags": [url, "gid:123", "artist:bar"]}))
        .await;
    let lookup = e.post("/api/archives/lookup", json!({"gids": [123]})).await;
    assert_eq!(lookup["gids"][0]["status"], "not_found");
}

#[tokio::test]
async fn comicinfo_fills_other_fields_without_reviving_reviewed_sources() {
    let f = Fixture::new();
    f.archive("info.cbz", 10, 20);
    let url = "https://example.org/book/7";
    f.add_xml(
        "info.cbz",
        &format!("<ComicInfo><Web>{url}</Web><Summary>Synopsis</Summary></ComicInfo>"),
    );
    let e = f.boot_scan().await;
    let id = e.id("info.cbz");
    let path = format!("/api/archives/{id}");
    let snap = e.j(&format!("{path}/sources")).await;
    let rejected = review(
        &e,
        id,
        &snap,
        true,
        json!({"type": "add_source", "url_or_gid": url, "status": "rejected"}),
    )
    .await;
    for apply in [false, true] {
        let result = e
            .post(
                &format!("{path}/metadata"),
                json!({"provider": "comicinfo", "apply": apply}),
            )
            .await;
        assert!(result["source_url"].is_null());
        assert_eq!(result["summary"], "Synopsis");
    }
    let book = e.book(id).await;
    assert_eq!(book["summary"], "Synopsis");
    assert!(book["source_url"].is_null());
    assert_eq!(book["source_records"], rejected["after"]["sources"]);
    assert_eq!(book["source_version"], rejected["after"]["source_version"]);

    // An explicit legacy edit can still restore the URL without confirming it.
    let restored = e.patch(&path, json!({"source_url": url})).await;
    assert_eq!(restored["source_records"][0]["status"], "unverified");
    assert_eq!(restored["source_records"][0]["is_primary"], true);
}

#[tokio::test]
async fn scenario_13_concurrent_source_version_and_merged_redirect_traceability() {
    let f = Fixture::new();
    f.archive("keep.cbz", 10, 20);
    f.cp("keep.cbz", "other.cbz");
    let e = f.boot_scan().await;
    // Disable auto_copy so we control the merge explicitly via HTTP.
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    e.hash().await;
    let (keep_id, other_id) = (e.id("keep.cbz"), e.id("other.cbz"));
    assert_ne!(keep_id, other_id);

    e.store()
        .write(|w| {
            w.set_source_url(keep_id, Some("https://e-hentai.org/g/301/aaaa/"))?;
            w.set_source_url(other_id, Some("https://e-hentai.org/g/302/bbbb/"))?;
            w.add_tags(other_id, &[tag("gid", "303")])?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Concurrent edit on `keep_id`: two reviewers read the same source_version.
    let snap_a = e.j(&format!("/api/archives/{keep_id}/sources")).await;
    let snap_b = snap_a.clone();
    let s301 = find_source_id(&snap_a, "/g/301/aaaa/");

    let ok_a = review(
        &e,
        keep_id,
        &snap_a,
        true,
        json!({
            "type": "update_source",
            "source_id": s301,
            "role": "current_version",
            "status": "confirmed",
            "set_primary": true
        }),
    )
    .await;
    assert_eq!(
        ok_a["after"]["source_version"].as_i64().unwrap(),
        snap_a["source_version"].as_i64().unwrap() + 1
    );

    // Second reviewer using stale `source_version` fails 409 (both preview & apply).
    for apply in [false, true] {
        e.ms(
            "POST",
            &format!("/api/archives/{keep_id}/sources/review"),
            json!({
                "expected_image_revision": snap_b["image_revision"],
                "expected_source_version": snap_b["source_version"],
                "apply": apply,
                "action": {
                    "type": "add_source",
                    "url_or_gid": "https://example.org/stale-concurrent"
                }
            }),
            S::CONFLICT,
        )
        .await;
    }

    // Merge exact copy `other_id` -> `keep_id`.
    let hash = e
        .store()
        .archive(keep_id)
        .unwrap()
        .unwrap()
        .metadata
        .content_hash
        .unwrap();
    let other_snap_before_merge = e.j(&format!("/api/archives/{other_id}/sources")).await;
    e.post(
        "/api/admin/duplicates/merge",
        json!({"keep": keep_id, "others": [other_id], "hash": hash}),
    )
    .await;

    // GET on old merged ID returns 307 Temporary Redirect to `/api/archives/{keep_id}/sources`.
    let redir = e
        .gs(
            &format!("/api/archives/{other_id}/sources"),
            S::TEMPORARY_REDIRECT,
        )
        .await;
    assert_eq!(
        redir.headers["location"].to_str().unwrap(),
        format!("/api/archives/{keep_id}/sources")
    );

    // POST review on old merged ID returns 409 Conflict (preview and apply).
    for apply in [false, true] {
        e.ms(
            "POST",
            &format!("/api/archives/{other_id}/sources/review"),
            json!({
                "expected_image_revision": other_snap_before_merge["image_revision"],
                "expected_source_version": other_snap_before_merge["source_version"],
                "apply": apply,
                "action": {"type": "clear_primary"}
            }),
            S::CONFLICT,
        )
        .await;
    }

    // Kept archive retains its confirmed primary 301 AND transferred sources 302 & 303 with
    // `copy_merge` evidence citing `redirect:<other_id>` and `related_archive_id: other_id`.
    let merged_snap = e.j(&format!("/api/archives/{keep_id}/sources")).await;
    assert_eq!(merged_snap["primary_source_id"], s301);
    let expected_ref = format!("redirect:{other_id}");
    for needle in ["/g/302/bbbb/", "303"] {
        let rec = arr(&merged_snap, "sources")
            .iter()
            .find(|s| s["key"].as_str().unwrap_or("").contains(needle))
            .unwrap_or_else(|| panic!("transferred source {needle} missing: {merged_snap}"));
        assert_eq!(rec["is_primary"], false);
        assert!(
            arr(rec, "evidence").iter().any(|ev| {
                ev["kind"] == "copy_merge"
                    && ev["related_archive_id"] == other_id
                    && ev["ref_label"] == expected_ref
            }),
            "missing copy_merge redirect evidence on {rec}"
        );
    }
}

#[tokio::test]
async fn scenario_14_rollback_auth_csrf_and_sanitization() {
    let f = Fixture::new();
    f.archive("guard.cbz", 10, 20);
    let e = f.boot_scan().await;
    let id = e.id("guard.cbz");

    let cat_id = e.create_cat(json!({"name": "GuardCat"})).await;
    let bytes_before = fs::read(e.p("guard.cbz")).unwrap();
    e.store()
        .write(|w| {
            w.edit_archive(id, Some("Guard Title"), Some("Guard Summary"))?;
            w.set_source_url(id, Some("https://e-hentai.org/g/1400/aaaa/"))?;
            w.add_tags(id, &[tag("artist", "guard_author")])?;
            w.write_progress(id, 1, 999_000)?;
            w.set_category_member(cat_id, id, true)?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    let snap = e.j(&format!("/api/archives/{id}/sources")).await;
    let sid = find_source_id(&snap, "/g/1400/aaaa/");

    // Invalid review mutations fail 400 and roll back cleanly without bumping source_version.
    for bad_action in [
        json!({"type": "update_source", "source_id": 999_999, "status": "confirmed", "role": "current_version"}),
        json!({"type": "update_source", "source_id": sid, "status": "rejected", "set_primary": true}),
        json!({"type": "update_source", "source_id": sid, "status": "confirmed", "role": "unverified_lead"}),
        json!({"type": "update_source", "source_id": sid, "role": "other_translation", "set_primary": true}),
        json!({"type": "add_source", "url_or_gid": "https://example.org/dup", "evidence_kind": "lrr_import"}),
    ] {
        e.ms(
            "POST",
            &format!("/api/archives/{id}/sources/review"),
            json!({
                "expected_image_revision": snap["image_revision"],
                "expected_source_version": snap["source_version"],
                "apply": true,
                "action": bad_action
            }),
            S::BAD_REQUEST,
        )
        .await;
    }

    // Unsanitized text (cookies, credentials, tokens, absolute paths, control chars) rejected 400!
    let bad_texts = [
        "ipb_pass_hash=deadbeef",
        "ipb_member_id=12345",
        "igneous=abcdef",
        "Cookie: secret=1",
        "Authorization: Bearer xyz",
        "token shuku_0123456789",
        "https://user:pass@example.org/gallery/1",
        "/var/lib/shuku/shuku.sqlite",
        "found at ~/Documents/secret.cbz",
        "C:\\Users\\admin\\manga.cbz",
        "file:///etc/passwd",
        "line1\nline2",
    ];
    for text in bad_texts {
        for action in [
            json!({
                "type": "add_source",
                "url_or_gid": "https://example.org/clean/1",
                "note": text
            }),
            json!({
                "type": "add_source",
                "url_or_gid": "https://example.org/clean/2",
                "evidence_summary": text
            }),
            json!({
                "type": "add_source",
                "url_or_gid": "https://example.org/clean/3",
                "evidence_ref": text
            }),
        ] {
            e.ms(
                "POST",
                &format!("/api/archives/{id}/sources/review"),
                json!({
                    "expected_image_revision": snap["image_revision"],
                    "expected_source_version": snap["source_version"],
                    "apply": true,
                    "action": action
                }),
                S::BAD_REQUEST,
            )
            .await;
        }
    }

    // Verify clean rollback: zero changes to source_version, sources, title, tags, progress, category, file.
    let snap_after_bad = e.j(&format!("/api/archives/{id}/sources")).await;
    assert_eq!(snap_after_bad["source_version"], snap["source_version"]);
    assert_eq!(arr(&snap_after_bad, "sources").len(), 1);
    let arch = e.store().archive(id).unwrap().unwrap();
    assert_eq!(arch.metadata.title, "Guard Title");
    assert_eq!(arch.metadata.summary, "Guard Summary");
    assert_eq!(arch.tags, [tag("artist", "guard_author")]);
    assert_eq!(arch.progress.as_ref().map(|p| p.page), Some(1));
    assert_eq!(fs::read(e.p("guard.cbz")).unwrap(), bytes_before);

    // Same-origin CSRF enforcement on `POST /api/archives/{id}/sources/review`.
    let valid_body = json!({
        "expected_image_revision": snap["image_revision"],
        "expected_source_version": snap["source_version"],
        "apply": false,
        "action": {
            "type": "update_source",
            "source_id": sid,
            "role": "current_version",
            "status": "confirmed",
            "set_primary": true
        }
    });
    e.cross(
        "POST",
        &format!("/api/archives/{id}/sources/review"),
        Some(valid_body.clone()),
    )
    .await;
    e.req(
        "POST",
        &format!("/api/archives/{id}/sources/review"),
        Some(valid_body.clone()),
        &[("host", "127.0.0.1"), ("origin", "https://evil.example")],
    )
    .await
    .is(S::FORBIDDEN);

    // Auth token enforcement when `require_token: true`.
    let (_, token) = e.create_token("reviewer").await;
    let auth = format!("Bearer {token}");
    e.req(
        "PUT",
        "/api/auth",
        Some(json!({"require_token": true})),
        &[("authorization", auth.as_str())],
    )
    .await
    .is(S::OK);
    e.gs(&format!("/api/archives/{id}/sources"), S::UNAUTHORIZED)
        .await;
    e.gs("/api/admin/sources/review", S::UNAUTHORIZED).await;
    e.gs("/api/admin/sources/migration-preview", S::UNAUTHORIZED)
        .await;
    e.ms(
        "POST",
        &format!("/api/archives/{id}/sources/review"),
        valid_body.clone(),
        S::UNAUTHORIZED,
    )
    .await;

    let ok = e
        .req(
            "POST",
            &format!("/api/archives/{id}/sources/review"),
            Some(valid_body),
            &[
                ("authorization", auth.as_str()),
                ("sec-fetch-site", "same-origin"),
                ("host", "127.0.0.1"),
                ("origin", "http://127.0.0.1"),
            ],
        )
        .await
        .expect_json(S::OK);
    assert_eq!(ok["applied"], false);
}

#[tokio::test]
async fn scenario_15_legacy_client_compatibility_and_lean_search() {
    let f = Fixture::new();
    f.archive("legacy.cbz", 10, 20);
    let e = f.boot_scan().await;
    let id = e.id("legacy.cbz");

    // 1. Legacy PATCH sets source_url -> creates primary archive_source & indexes it.
    e.patch(
        &format!("/api/archives/{id}"),
        json!({"source_url": "https://exhentai.org/g/1501/aaaa/"}),
    )
    .await;
    let d1 = e.book(id).await;
    assert_eq!(d1["source_url"], "https://exhentai.org/g/1501/aaaa/");
    assert_eq!(arr(&d1, "source_records").len(), 1);
    assert_eq!(d1["source_records"][0]["is_primary"], true);
    assert_eq!(d1["primary_source_id"], d1["source_records"][0]["id"]);
    let lu1 = e
        .post("/api/archives/lookup", json!({"gids": ["1501"]}))
        .await;
    assert_eq!(lu1["gids"][0]["status"], "matched");

    // 2. Legacy PATCH changes source_url -> single primary updated & old unverified index row replaced.
    e.patch(
        &format!("/api/archives/{id}"),
        json!({"source_url": "https://e-hentai.org/g/1502/bbbb/"}),
    )
    .await;
    let s2 = e.j(&format!("/api/archives/{id}/sources")).await;
    assert_eq!(arr(&s2, "sources").len(), 1);
    assert_eq!(s2["sources"][0]["external_id"], "1502");
    assert_eq!(s2["sources"][0]["is_primary"], true);
    let lu2 = e
        .post("/api/archives/lookup", json!({"gids": ["1501", "1502"]}))
        .await;
    assert_eq!(lu2["gids"][0]["status"], "not_found");
    assert_eq!(lu2["gids"][1]["status"], "matched");

    // 3. Legacy PATCH clears source_url ("") -> removes unverified primary & re-enters missing_source.
    e.patch(&format!("/api/archives/{id}"), json!({"source_url": ""}))
        .await;
    e.refresh().await;
    let s3 = e.j(&format!("/api/archives/{id}/sources")).await;
    assert!(s3["source_url"].is_null());
    assert!(s3["primary_source_id"].is_null());
    assert_eq!(arr(&s3, "sources").len(), 0);
    let lu3 = e
        .post("/api/archives/lookup", json!({"gids": ["1502"]}))
        .await;
    assert_eq!(lu3["gids"][0]["status"], "not_found");
    assert!(e.ids("filter=missing_source").await.contains(&id));

    // 4. Default `GET /api/search` stays lean: NEVER embeds `source_records`, `sources`, or `evidence`!
    e.patch(
        &format!("/api/archives/{id}"),
        json!({
            "source_url": "https://e-hentai.org/g/1503/cccc/",
            "add_tags": ["source:https://bgm.tv/subject/42"]
        }),
    )
    .await;
    e.refresh().await;
    let search = e.search("").await;
    let items = arr(&search, "items");
    assert_eq!(items.len(), 1);
    let item = items[0].as_object().unwrap();
    for forbidden in [
        "source_records",
        "sources",
        "evidence",
        "conflict_reasons",
        "source_conflict",
        "source_placeholder",
    ] {
        assert!(
            !item.contains_key(forbidden),
            "default /api/search must not embed {forbidden}: {item:?}"
        );
    }

    // 5. Legacy PATCH changing `source_url` to a previously confirmed non-current (`other_translation` /
    //    `revision_or_historical`) or `rejected` source MUST reset status to `unverified` (never silently
    //    auto-confirm a role change to `current_version`!).
    let s_pre = e.j(&format!("/api/archives/{id}/sources")).await;
    let sid_1503 = find_source_id(&s_pre, "/g/1503/cccc/");
    let s_conf = review(
        &e,
        id,
        &s_pre,
        true,
        json!({
            "type": "update_source",
            "source_id": sid_1503,
            "role": "current_version",
            "status": "confirmed",
            "set_primary": true
        }),
    )
    .await;
    let s_ot = review(
        &e,
        id,
        &s_conf["after"],
        true,
        json!({
            "type": "add_source",
            "url_or_gid": "https://e-hentai.org/g/1504/dddd/",
            "role": "other_translation",
            "status": "confirmed",
            "set_primary": false
        }),
    )
    .await;
    let pre_1504 = arr(&s_ot["after"], "sources")
        .iter()
        .find(|r| r["external_id"] == "1504")
        .unwrap();
    assert_eq!(pre_1504["role"], "other_translation");
    assert_eq!(pre_1504["status"], "confirmed");
    assert!(!pre_1504["linked_image_revision"].is_null());

    // Legacy PATCH promotes 1504 to `archive.source_url`: role changes to `current_version`,
    // so status MUST reset to `unverified` with null `linked_image_revision` & `reviewed_at`.
    e.patch(
        &format!("/api/archives/{id}"),
        json!({"source_url": "https://e-hentai.org/g/1504/dddd/"}),
    )
    .await;
    let s_after_patch = e.j(&format!("/api/archives/{id}/sources")).await;
    let rec_1504 = arr(&s_after_patch, "sources")
        .iter()
        .find(|r| r["external_id"] == "1504")
        .unwrap();
    assert_eq!(rec_1504["is_primary"], true);
    assert_eq!(rec_1504["role"], "current_version");
    assert_eq!(rec_1504["status"], "unverified");
    assert!(rec_1504["linked_image_revision"].is_null());
    assert!(rec_1504["reviewed_at"].is_null());
}

#[tokio::test]
async fn scenario_11_16_migration_preview_restart_batch_lookup_and_readonly_mcp() {
    let f = Fixture::new();
    f.archive("a_confirmed.cbz", 10, 20);
    f.archive("b_conflict.cbz", 11, 20);
    f.archive("c_placeholder.cbz", 12, 20);
    f.archive("d_merge_keep.cbz", 13, 20);
    f.cp("d_merge_keep.cbz", "d_merge_other.cbz");
    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    e.hash().await;
    let (id_a, id_b, id_c, id_keep, id_other) = (
        e.id("a_confirmed.cbz"),
        e.id("b_conflict.cbz"),
        e.id("c_placeholder.cbz"),
        e.id("d_merge_keep.cbz"),
        e.id("d_merge_other.cbz"),
    );

    e.store()
        .write(|w| {
            w.set_source_url(id_a, Some("https://e-hentai.org/g/6001/aaaa/"))?;
            w.add_tags(id_a, &[tag("source", "https://e-hentai.org/g/6002/bbbb/")])?;
            w.set_source_url(id_b, Some("https://e-hentai.org/g/6003/cccc/"))?;
            w.add_tags(id_b, &[tag("gid", "6004")])?;
            w.set_source_url(id_c, Some("nogalleryinehentai"))?;
            w.add_tags(id_c, &[tag("source", "example.org/lead/6005")])?;
            w.set_source_url(id_keep, Some("https://e-hentai.org/g/6006/dddd/"))?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Confirm 6001 current + 6002 historical on id_a.
    let sa0 = e.j(&format!("/api/archives/{id_a}/sources")).await;
    let s6001 = find_source_id(&sa0, "/g/6001/aaaa/");
    let s6002 = find_source_id(&sa0, "/g/6002/bbbb/");
    let sa1 = review(
        &e,
        id_a,
        &sa0,
        true,
        json!({"type": "update_source", "source_id": s6001, "role": "current_version", "status": "confirmed", "set_primary": true}),
    )
    .await;
    review(
        &e,
        id_a,
        &sa1["after"],
        true,
        json!({"type": "update_source", "source_id": s6002, "role": "revision_or_historical", "status": "confirmed", "set_primary": false}),
    )
    .await;

    // Merge id_other -> id_keep so we also verify MCP 307 redirect following on get_archive_sources.
    let hash = e
        .store()
        .archive(id_keep)
        .unwrap()
        .unwrap()
        .metadata
        .content_hash
        .unwrap();
    e.post(
        "/api/admin/duplicates/merge",
        json!({"keep": id_keep, "others": [id_other], "hash": hash}),
    )
    .await;

    // --- Scenario (11): migration-preview & server restart idempotency ---
    let prev1 = e.j("/api/admin/sources/migration-preview").await;
    assert_eq!(prev1["read_only"], true);
    assert_eq!(prev1["total_archives"], 4);
    assert_eq!(prev1["with_primary_source"], 3);
    assert_eq!(prev1["with_multiple_sources"], 2);
    assert_eq!(prev1["with_placeholder_source"], 1);
    assert_eq!(prev1["with_confirmed_sources"], 1);
    assert_eq!(prev1["with_conflicts"], 2); // id_b + id_c
    assert_eq!(prev1["missing_primary_with_leads"], 1); // id_c
    assert_eq!(prev1["would_create_sources"], 0);
    assert!(
        prev1["skipped_reasons"]["placeholder_nogalleryinehentai"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert!(
        prev1["skipped_reasons"]["already_tracked"]
            .as_u64()
            .unwrap()
            >= 5
    );
    assert_eq!(prev1["skipped_reasons"]["preserved_reviewed_decision"], 2);
    assert_eq!(arr(&prev1, "conflict_samples").len(), 2);

    let count_rows = |env: &Env| -> (i64, i64) {
        let conn = shuku_store::open_connection(env.config.data_dir.join("shuku.sqlite")).unwrap();
        let src: i64 = conn
            .query_row("SELECT count(*) FROM archive_source", [], |r| r.get(0))
            .unwrap();
        let ev: i64 = conn
            .query_row("SELECT count(*) FROM archive_source_evidence", [], |r| {
                r.get(0)
            })
            .unwrap();
        (src, ev)
    };
    let counts_before_restart = count_rows(&e);

    // Restart server & rescan -> zero duplicate source/evidence rows and reviewed state intact.
    let e = restarted(e).await;
    e.scan().await;
    assert_eq!(count_rows(&e), counts_before_restart);
    let sa_after_restart = e.j(&format!("/api/archives/{id_a}/sources")).await;
    assert_eq!(sa_after_restart["source_conflict"], false);
    assert_eq!(sa_after_restart["primary_source_id"], s6001);

    // --- Scenario (16): batch lookup & read-only MCP (zero new write tools) ---
    let (_, token) = e.app.create_device_token("sources-mcp-agent").unwrap();
    let bearer = format!("Bearer {token}");
    let auth_h = [("authorization", bearer.as_str())];
    let mcp = |id: i64, method: &str, params: Value| json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});

    let list = e
        .req(
            "POST",
            "/mcp",
            Some(mcp(1, "tools/list", json!({}))),
            &auth_h,
        )
        .await
        .expect_json(S::OK);
    let tools = arr(&list["result"], "tools");

    // All 4 multi-source / lookup MCP tools exist and are strictly readOnlyHint=true.
    for name in [
        "lookup_archives",
        "get_archive_sources",
        "list_source_reviews",
        "preview_source_migration",
    ] {
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing MCP tool {name}"));
        assert_eq!(tool["annotations"]["readOnlyHint"], true, "{name}");
    }

    // Verify exact write-tool list has ZERO new write tools (no source review/write tool in MCP).
    let mut write_tools: Vec<&str> = tools
        .iter()
        .filter(|t| t["annotations"]["readOnlyHint"] != true)
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    write_tools.sort_unstable();
    assert_eq!(
        write_tools,
        [
            "approve_metadata_candidate",
            "batch_edit",
            "create_category",
            "edit_archive",
            "fetch_metadata",
            "queue_metadata",
            "reject_metadata_candidate",
            "rename_tag",
            "set_category_member",
            "update_metadata_candidate",
        ]
    );

    let call = |name: &str, args: Value| {
        let req = mcp(2, "tools/call", json!({"name": name, "arguments": args}));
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

    // 1. lookup_archives
    let (err, lu) = call(
        "lookup_archives",
        json!({
            "gids": ["6001", "6002", "6003", "999999"],
            "source_urls": ["https://example.org/lead/6005"],
            "paths": ["d_merge_other.cbz"]
        }),
    )
    .await;
    assert!(!err, "{lu}");
    assert_eq!(lu["schema_version"], 2);
    assert_eq!(lu["gids"][0]["ownership"], "current_confirmed");
    assert_eq!(lu["gids"][1]["status"], "not_found");
    assert_eq!(lu["gids"][1]["ownership"], "non_current_only");
    assert_eq!(lu["gids"][1]["related_matches"][0]["id"], id_a);
    assert_eq!(lu["gids"][2]["ownership"], "conflict");
    assert_eq!(lu["gids"][3]["status"], "not_found");
    assert_eq!(lu["source_urls"][0]["matches"][0]["id"], id_c);
    assert_eq!(lu["paths"][0]["matches"][0]["id"], id_keep);
    assert_eq!(lu["paths"][0]["matches"][0]["match_kind"], "copy");

    // 2. get_archive_sources (direct ID AND merged old ID via 307 redirect)
    let (err, src_a) = call("get_archive_sources", json!({"id": id_a})).await;
    assert!(!err, "{src_a}");
    assert_eq!(src_a["archive_id"], id_a);
    assert_eq!(arr(&src_a, "sources").len(), 2);

    let (err, src_redir) = call("get_archive_sources", json!({"id": id_other})).await;
    assert!(!err, "{src_redir}");
    assert_eq!(src_redir["archive_id"], id_keep);

    // 3. list_source_reviews
    let (err, rev_list) = call(
        "list_source_reviews",
        json!({"filter": "needs_review", "limit": 10}),
    )
    .await;
    assert!(!err, "{rev_list}");
    assert_eq!(rev_list["filter"], "needs_review");
    let rev_ids: Vec<i64> = arr(&rev_list, "items")
        .iter()
        .map(|i| i["archive_id"].as_i64().unwrap())
        .collect();
    assert_eq!(rev_ids, [id_b, id_c]);

    // 4. preview_source_migration
    let (err, mig) = call("preview_source_migration", json!({"limit": 10})).await;
    assert!(!err, "{mig}");
    assert_eq!(mig["read_only"], true);
    assert_eq!(mig["with_conflicts"], 2);
    assert_eq!(mig["with_placeholder_source"], 1);
}

#[tokio::test]
async fn agent_source_audit_batch_snapshots_and_review_filters() {
    let f = Fixture::new();
    let img_a = Fixture::png_bytes(10, 20);
    let img_b = Fixture::png_bytes(12, 24);
    let xml_target = concat!(
        "<ComicInfo>",
        "<Title>XML Target Title</Title>",
        "<Summary>XML Summary</Summary>",
        "<Penciller>XmlArtist</Penciller>",
        "<Web>https://user:secret@exhentai.org/g/9100/AbCdEf0123/?token=leak#frag ",
        "nogalleryinehentai javascript:alert(1) https://18comic.vip/album/7777</Web>",
        "</ComicInfo>"
    );
    let comic18_json = br#"{"album_id": 7777, "title": "18C Embedded", "authors": ["C18Author"], "tags": ["c18_tag"], "url": "https://18comic.vip/album/7777"}"#;
    f.zip(
        "(C104) [AuditCircle (AuditArtist)] Target Book [Chinese].cbz",
        CompressionMethod::Deflated,
        &[
            ("01.png", &img_a),
            ("02.png", &img_b),
            ("ComicInfo.xml", xml_target.as_bytes()),
            ("18comic_metadata.json", comic18_json),
        ],
    );
    // Exact copy (to be merged so we can verify 307 redirect + batch `redirected`).
    f.cp(
        "(C104) [AuditCircle (AuditArtist)] Target Book [Chinese].cbz",
        "target_copy.cbz",
    );
    // Repacked archive with same pages (same page_fingerprint, different content_hash).
    f.zip(
        "repack_peer.cbz",
        CompressionMethod::Stored,
        &[("01.png", &img_a), ("02.png", &img_b)],
    );
    // Folder book with ComicInfo.xml.
    f.folder(
        "[FolderArtist] Folder Book",
        &[
            ("01.png", &img_a),
            (
                "ComicInfo.xml",
                b"<ComicInfo><Title>Folder XML</Title><Web>https://e-hentai.org/g/9100/abcdef0123/</Web></ComicInfo>",
            ),
        ],
    );
    // Archive that will be deleted from disk to verify `file_unavailable` on audit.
    f.archive("vanished.cbz", 14, 26);
    // Single-source unverified 18comic archive + confirmed stale EH archive for review filters.
    f.archive("unv_18c.cbz", 16, 28);
    f.archive("stale_eh.cbz", 18, 30);

    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    e.hash().await;
    let (target_id, old_copy_id, repack_id, folder_id, vanished_id, unv_id, stale_id) = (
        e.id("(C104) [AuditCircle (AuditArtist)] Target Book [Chinese].cbz"),
        e.id("target_copy.cbz"),
        e.id("repack_peer.cbz"),
        e.id("[FolderArtist] Folder Book"),
        e.id("vanished.cbz"),
        e.id("unv_18c.cbz"),
        e.id("stale_eh.cbz"),
    );

    // Merge old_copy_id -> target_id.
    let target_hash = e
        .store()
        .archive(target_id)
        .unwrap()
        .unwrap()
        .metadata
        .content_hash
        .unwrap();
    e.post(
        "/api/admin/duplicates/merge",
        json!({"keep": target_id, "others": [old_copy_id], "hash": target_hash}),
    )
    .await;

    let cat_id = e.create_cat(json!({"name": "AgentAuditCat"})).await;
    e.store()
        .write(|w| {
            // Give target a DIFFERENT source_url so audit proves embedded ComicInfo `<Web>` is still surfaced raw!
            w.set_source_url(target_id, Some("https://e-hentai.org/g/9200/1111111111/"))?;
            w.add_tags(
                target_id,
                &[
                    tag("language", "chinese"),
                    tag("gid", "9100"),
                ],
            )?;
            w.set_category_member(cat_id, target_id, true)?;
            w.set_series(target_id, "auditseries", "AuditSeries", 1.0)?;
            w.set_series(repack_id, "auditseries", "AuditSeries", 2.0)?;
            w.save_metadata_candidate(
                target_id,
                "ehentai",
                r#"{"title":"Cand Title","tags":[],"source_url":"https://exhentai.org/g/9100/abcdef0123/","needs_review":true}"#,
                1_700_000_000_000,
            )?;

            // Shared EH GID 9100 on folder_id so folder_id appears in related_archives via shared_source.
            w.set_source_url(folder_id, Some("https://e-hentai.org/g/9100/abcdef0123/"))?;

            // Unverified single-source 18comic book.
            w.set_source_url(unv_id, Some("https://18comic.vip/album/8888"))?;

            // Confirmed EH primary on stale_id.
            w.set_source_url(stale_id, Some("https://e-hentai.org/g/9300/2222222222/"))?;
            let sid = w.archive_sources(stale_id)?[0].id;
            w.apply_source_review(
                stale_id,
                0,
                1,
                &shuku_store::SourceReviewAction::UpdateSource {
                    source_id: sid,
                    role: Some(shuku_store::SourceRole::CurrentVersion),
                    status: Some(shuku_store::SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Make stale_id stale by replacing its file and rescanning, and remove vanished.cbz from disk.
    e.archive("stale_eh.cbz", 24, 36);
    e.set_mtime("stale_eh.cbz", 1_800_000_050);
    e.rm("vanished.cbz");
    e.scan().await;
    e.refresh().await;

    let abs_dir = e.config.content_dir.to_string_lossy().into_owned();
    let zip_bytes_before =
        fs::read(e.p("(C104) [AuditCircle (AuditArtist)] Target Book [Chinese].cbz")).unwrap();

    // --- 1. GET /api/archives/{id}/sources/audit (include_embedded=true default) ---
    let audit = e
        .j(&format!("/api/archives/{target_id}/sources/audit"))
        .await;
    assert_eq!(audit["read_only"], true);
    assert!(audit["data_version"].is_i64());
    assert!(!audit.to_string().contains(&abs_dir));
    assert!(!audit.to_string().contains("secret"));
    assert!(!audit.to_string().contains("token=leak"));
    assert_eq!(audit["snapshot"]["archive_id"], target_id);
    assert_eq!(audit["snapshot"]["source_conflict"], true);
    assert_eq!(audit["archive"]["copies"], json!(["target_copy.cbz"]));
    assert_eq!(audit["archive"]["has_page_fingerprint"], true);
    assert_eq!(audit["archive"]["languages"], json!(["chinese"]));
    assert_eq!(audit["archive"]["categories"][0]["name"], "AgentAuditCat");
    assert_eq!(audit["archive"]["series"]["name"], "AuditSeries");
    assert_eq!(audit["archive"]["series"]["next"], repack_id);
    assert!(
        audit["archive"]["cover_url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/api/archives/{target_id}/thumbnail?v="))
    );
    assert_eq!(audit["metadata_candidates"][0]["provider"], "ehentai");
    assert_eq!(audit["metadata_candidates"][0]["needs_review"], true);

    // Related archives cover both same_page_fingerprint (repack_id) and shared_source (folder_id).
    let related = arr(&audit, "related_archives");
    let rel_repack = related.iter().find(|r| r["id"] == repack_id).unwrap();
    assert!(
        arr(rel_repack, "signals")
            .iter()
            .any(|s| s == "same_page_fingerprint")
    );
    let rel_folder = related.iter().find(|r| r["id"] == folder_id).unwrap();
    assert!(
        arr(rel_folder, "signals")
            .iter()
            .any(|s| s == "shared_source")
    );

    // Embedded clues: filename + raw sanitized ComicInfo.xml + 18comic_metadata.json.
    assert_eq!(audit["embedded"]["filename"]["matched"], true);
    assert_eq!(audit["embedded"]["filename"]["title"], "Target Book");
    assert_eq!(audit["embedded"]["comicinfo"]["status"], "found");
    assert_eq!(audit["embedded"]["comicinfo"]["title"], "XML Target Title");
    assert_eq!(
        audit["embedded"]["comicinfo"]["source_url"],
        "https://e-hentai.org/g/9100/abcdef0123/"
    );
    assert_eq!(
        audit["embedded"]["comicinfo"]["web_urls"],
        json!([
            "https://e-hentai.org/g/9100/abcdef0123/",
            "https://18comic.vip/album/7777"
        ])
    );
    assert_eq!(audit["embedded"]["comicinfo"]["has_placeholder_web"], true);
    assert_eq!(audit["embedded"]["comicinfo"]["has_unparseable_web"], true);
    assert_eq!(audit["embedded"]["comic18"]["album_id"], 7777);
    assert_eq!(audit["embedded"]["comic18"]["read_only"], true);

    // include_embedded=false omits `embedded`.
    let audit_no_emb = e
        .j(&format!(
            "/api/archives/{target_id}/sources/audit?include_embedded=false"
        ))
        .await;
    assert!(audit_no_emb.get("embedded").is_none());

    // Folder book audit reads ComicInfo.xml and reports `not_zip` for comic18.
    let audit_folder = e
        .j(&format!("/api/archives/{folder_id}/sources/audit"))
        .await;
    assert_eq!(audit_folder["embedded"]["comicinfo"]["status"], "found");
    assert_eq!(audit_folder["embedded"]["comicinfo"]["title"], "Folder XML");
    assert_eq!(
        audit_folder["embedded"]["comicinfo"]["source_url"],
        "https://e-hentai.org/g/9100/abcdef0123/"
    );
    assert_eq!(audit_folder["embedded"]["comic18"]["status"], "not_zip");

    // Vanished file still returns 200 with `file_unavailable`.
    let audit_vanished = e
        .j(&format!("/api/archives/{vanished_id}/sources/audit"))
        .await;
    assert_eq!(audit_vanished["snapshot"]["missing"], true);
    assert_eq!(
        audit_vanished["embedded"]["comicinfo"]["status"],
        "file_unavailable"
    );

    // Missing ID -> 404; merged old ID -> 307 preserving query string.
    e.gs("/api/archives/999999/sources/audit", S::NOT_FOUND)
        .await;
    let redir = e
        .gs(
            &format!("/api/archives/{old_copy_id}/sources/audit?include_embedded=false"),
            S::TEMPORARY_REDIRECT,
        )
        .await;
    assert_eq!(
        redir.headers["location"].to_str().unwrap(),
        format!("/api/archives/{target_id}/sources/audit?include_embedded=false")
    );

    // Strictly read-only: ZIP bytes untouched.
    assert_eq!(
        fs::read(e.p("(C104) [AuditCircle (AuditArtist)] Target Book [Chinese].cbz")).unwrap(),
        zip_bytes_before
    );

    // --- 2. POST /api/archives/sources/batch ---
    let batch = e
        .post(
            "/api/archives/sources/batch",
            json!({"ids": [target_id, old_copy_id, unv_id, target_id, 999_999]}),
        )
        .await;
    assert_eq!(batch["read_only"], true);
    assert!(batch["data_version"].is_i64());
    let batch_ids: Vec<i64> = arr(&batch, "items")
        .iter()
        .map(|s| s["archive_id"].as_i64().unwrap())
        .collect();
    assert_eq!(batch_ids, [target_id, unv_id]);
    assert_eq!(
        batch["redirected"],
        json!([{"id": old_copy_id, "target_id": target_id}])
    );
    assert_eq!(batch["not_found"], json!([999_999]));

    // Validation errors on batch endpoint -> 400.
    let too_many: Vec<i64> = (1..=201).collect();
    for bad in [
        json!({"ids": []}),
        json!({"ids": too_many}),
        json!({"ids": [target_id], "extra": true}),
    ] {
        e.ms("POST", "/api/archives/sources/batch", bad, S::BAD_REQUEST)
            .await;
    }

    // --- 3. Extended GET /api/admin/sources/review filters ---
    let q_unv_18c = e
        .j("/api/admin/sources/review?filter=unverified&site=18comic")
        .await;
    assert_eq!(q_unv_18c["filter"], "unverified");
    assert_eq!(q_unv_18c["site"], "18comic");
    assert_eq!(
        arr(&q_unv_18c, "items")
            .iter()
            .map(|i| i["archive_id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [unv_id]
    );

    let q_stale = e.j("/api/admin/sources/review?filter=stale").await;
    assert_eq!(q_stale["filter"], "stale");
    assert_eq!(
        arr(&q_stale, "items")
            .iter()
            .map(|i| i["archive_id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [stale_id]
    );

    let q_reason = e
        .j("/api/admin/sources/review?filter=conflicts&site=ehentai&conflict_reason=multiple_eh_gids&limit=1")
        .await;
    assert_eq!(q_reason["site"], "ehentai");
    assert_eq!(q_reason["conflict_reason"], "multiple_eh_gids");
    assert_eq!(
        arr(&q_reason, "items")
            .iter()
            .map(|i| i["archive_id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [target_id]
    );
    assert_eq!(q_reason["more"], false);

    // Invalid filter/site/conflict_reason -> 400.
    for bad_q in [
        "/api/admin/sources/review?filter=bogus",
        "/api/admin/sources/review?site=bogus",
        "/api/admin/sources/review?conflict_reason=bogus",
    ] {
        e.gs(bad_q, S::BAD_REQUEST).await;
    }

    // --- 4. Auth enforcement on new endpoints when require_token=true ---
    let (_, token) = e.create_token("audit-agent").await;
    let bearer = format!("Bearer {token}");
    e.req(
        "PUT",
        "/api/auth",
        Some(json!({"require_token": true})),
        &[("authorization", bearer.as_str())],
    )
    .await
    .is(S::OK);

    e.gs(
        &format!("/api/archives/{target_id}/sources/audit"),
        S::UNAUTHORIZED,
    )
    .await;
    e.ms(
        "POST",
        "/api/archives/sources/batch",
        json!({"ids": [target_id]}),
        S::UNAUTHORIZED,
    )
    .await;

    let ok_audit = e
        .req(
            "GET",
            &format!("/api/archives/{target_id}/sources/audit?include_embedded=false"),
            None,
            &[("authorization", bearer.as_str())],
        )
        .await
        .expect_json(S::OK);
    assert_eq!(ok_audit["snapshot"]["archive_id"], target_id);

    let ok_batch = e
        .req(
            "POST",
            "/api/archives/sources/batch",
            Some(json!({"ids": [target_id]})),
            &[("authorization", bearer.as_str())],
        )
        .await
        .expect_json(S::OK);
    assert_eq!(ok_batch["items"][0]["archive_id"], target_id);
}
