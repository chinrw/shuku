use super::{Env, Fixture, arr, item_ids};
use axum::http::StatusCode as S;
use serde_json::json;
use zip::CompressionMethod;

#[tokio::test]
async fn edition_groups_crud_merge_validation_and_revisions() {
    let f = Fixture::new();
    let p0 = Fixture::png_bytes(10, 20);
    let p1 = Fixture::png_bytes(11, 20);
    let p2 = Fixture::png_bytes(12, 20);
    let p3 = Fixture::png_bytes(13, 20);
    let p4 = Fixture::png_bytes(14, 20);
    f.zip("ed_a.cbz", CompressionMethod::Stored, &[("1.png", &p0)]);
    f.zip("ed_b.cbz", CompressionMethod::Stored, &[("1.png", &p1)]);
    f.zip("ed_c.cbz", CompressionMethod::Stored, &[("1.png", &p2)]);
    f.zip("ed_d.cbz", CompressionMethod::Stored, &[("1.png", &p3)]);
    f.zip("solo.cbz", CompressionMethod::Stored, &[("1.png", &p4)]);

    let e = f.boot_scan().await;
    let (a, b, c, d, solo) = (
        e.id("ed_a.cbz"),
        e.id("ed_b.cbz"),
        e.id("ed_c.cbz"),
        e.id("ed_d.cbz"),
        e.id("solo.cbz"),
    );

    e.set_tags(a, &[("language", "japanese"), ("artist", "alpha")]);
    e.set_tags(b, &[("language", "chinese"), ("artist", "alpha")]);
    e.store()
        .write(|w| w.set_source_url(a, Some("https://e-hentai.org/g/7001/aaaaaaaaaa/")))
        .unwrap();
    let cat_id = e.create_cat(json!({"name": "Favorites"})).await;
    e.call(
        "PUT",
        &format!("/api/categories/{cat_id}/archives/{a}"),
        S::NO_CONTENT,
    )
    .await;
    e.refresh().await;

    // 1. Validation (400), missing archive (404), and same-origin CSRF (403).
    e.bad_bodies(
        "POST",
        "/api/editions",
        &[
            json!({"archive_ids": []}),
            json!({"archive_ids": [a]}),
            json!({"archive_ids": [a, a]}),
            json!({"archive_ids": [a, b], "primary_id": solo}),
            json!({"archive_ids": [a, b], "labels": {solo.to_string(): "unrelated"}}),
            json!({"archive_ids": [a, b], "labels": {a.to_string(): "bad\ncontrol"}}),
            json!({"archive_ids": [a, b], "labels": {a.to_string(): "cookie: ipb_pass_hash=abc"}}),
            json!({"archive_ids": [a, b], "expected_revisions": [{"id": a, "image_revision": 0}, {"id": a, "image_revision": 0}]}),
            json!({"archive_ids": [a, b], "unknown_field": true}),
        ],
    )
    .await;
    e.ms(
        "POST",
        "/api/editions",
        json!({"archive_ids": [a, 999_999]}),
        S::NOT_FOUND,
    )
    .await;
    e.gs("/api/editions/999999", S::NOT_FOUND).await;
    e.cross(
        "POST",
        "/api/editions",
        Some(json!({"archive_ids": [a, b]})),
    )
    .await;

    // 2. Fail-closed 409 Conflict when expected_revisions mismatches live (id, image_revision).
    let mut ab_sorted = [a, b];
    ab_sorted.sort_unstable();
    let expected_live = json!([
        {"id": ab_sorted[0], "image_revision": 0},
        {"id": ab_sorted[1], "image_revision": 0}
    ]);
    let conflict = e
        .ms(
            "POST",
            "/api/editions",
            json!({
                "archive_ids": [a, b],
                "expected_revisions": [
                    {"id": a, "image_revision": 0},
                    {"id": b, "image_revision": 2}
                ]
            }),
            S::CONFLICT,
        )
        .await
        .parse_json();
    assert_eq!(conflict["live_members"], expected_live);
    assert!(conflict["data_version"].is_i64());

    let missing_rev = e
        .ms(
            "POST",
            "/api/editions",
            json!({
                "archive_ids": [a, b],
                "expected_revisions": [{"id": a, "image_revision": 0}]
            }),
            S::CONFLICT,
        )
        .await
        .parse_json();
    assert_eq!(missing_rev["live_members"], expected_live);

    // 3. Create group 1 = {a, b} with primary = b, labels, and matching expected_revisions.
    let created = e
        .post(
            "/api/editions",
            json!({
                "archive_ids": [a, b],
                "primary_id": b,
                "labels": {
                    a.to_string(): "日文原版",
                    b.to_string(): "中文 · 完整版"
                },
                "expected_revisions": [
                    {"id": b, "image_revision": 0},
                    {"id": a, "image_revision": 0}
                ]
            }),
        )
        .await;
    assert!(created["data_version"].is_i64());
    let g1_id = created["group"]["group_id"].as_i64().unwrap();
    assert_eq!(created["group"]["primary_id"], b);
    let members = arr(&created["group"], "members");
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["id"], a);
    assert_eq!(members[0]["label"], "日文原版");
    assert_eq!(members[0]["is_primary"], false);
    assert_eq!(members[0]["languages"], json!(["japanese"]));
    assert_eq!(members[0]["categories"], json!([cat_id]));
    assert_eq!(
        members[0]["source_url"],
        "https://e-hentai.org/g/7001/aaaaaaaaaa/"
    );
    assert_eq!(members[0]["missing"], false);
    assert_eq!(members[0]["deletable"], true);
    assert!(
        members[0]["cover_url"]
            .as_str()
            .unwrap()
            .contains(&format!("/api/archives/{a}/thumbnail"))
    );
    assert_eq!(members[1]["id"], b);
    assert_eq!(members[1]["label"], "中文 · 完整版");
    assert_eq!(members[1]["is_primary"], true);
    assert_eq!(members[1]["languages"], json!(["chinese"]));

    // GET /api/editions/{group_id} matches created detail.
    let fetched = e.j(&format!("/api/editions/{g1_id}")).await;
    assert_eq!(fetched, created["group"]);

    // GET /api/archives/{id} exposes `editions` detail for grouped books and `null` for standalone.
    assert_eq!(e.book(a).await["editions"], fetched);
    assert_eq!(e.book(b).await["editions"], fetched);
    assert!(e.book(solo).await["editions"].is_null());

    // 4. Merge two existing edition groups cleanly via POST /api/editions without dropping members.
    let g2 = e
        .post(
            "/api/editions",
            json!({
                "archive_ids": [c, d],
                "primary_id": c,
                "labels": {c.to_string(): "无修版", d.to_string(): "合集版"}
            }),
        )
        .await;
    let g2_id = g2["group"]["group_id"].as_i64().unwrap();
    assert_ne!(g1_id, g2_id);

    let merged = e
        .post("/api/editions", json!({"archive_ids": [b, c]}))
        .await;
    assert_eq!(merged["group"]["group_id"], g1_id);
    assert_eq!(merged["group"]["primary_id"], b);
    let merged_members: Vec<(i64, &str)> = arr(&merged["group"], "members")
        .iter()
        .map(|m| (m["id"].as_i64().unwrap(), m["label"].as_str().unwrap()))
        .collect();
    assert_eq!(
        merged_members,
        vec![
            (a, "日文原版"),
            (b, "中文 · 完整版"),
            (c, "无修版"),
            (d, "合集版")
        ]
    );
    e.gs(&format!("/api/editions/{g2_id}"), S::NOT_FOUND).await;

    // Cross-site CSRF check on PATCH & DELETE.
    e.cross(
        "PATCH",
        &format!("/api/editions/{g1_id}"),
        Some(json!({"primary_id": a})),
    )
    .await;
    e.cross("DELETE", &format!("/api/editions/{g1_id}"), None)
        .await;
}

#[tokio::test]
async fn edition_groups_search_recent_folding_and_resume_target() {
    let f = Fixture::new();
    let p0 = Fixture::png_bytes(10, 20);
    let p1 = Fixture::png_bytes(11, 20);
    let p2 = Fixture::png_bytes(12, 20);
    let p3 = Fixture::png_bytes(13, 20);
    f.zip(
        "work_jp.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p1), ("3.png", &p2)],
    );
    f.zip(
        "work_cn_a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p1), ("2.png", &p2), ("3.png", &p3)],
    );
    f.zip(
        "work_cn_b.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p2), ("2.png", &p3), ("3.png", &p0)],
    );
    f.zip(
        "solo.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p3), ("2.png", &p0)],
    );

    let e = f.boot_scan().await;
    let (jp, cn_a, cn_b, solo) = (
        e.id("work_jp.cbz"),
        e.id("work_cn_a.cbz"),
        e.id("work_cn_b.cbz"),
        e.id("solo.cbz"),
    );
    e.set_tags(jp, &[("language", "japanese"), ("artist", "alpha")]);
    e.set_tags(cn_a, &[("language", "chinese"), ("artist", "alpha")]);
    e.set_tags(cn_b, &[("language", "chinese"), ("artist", "alpha")]);
    e.set_tags(solo, &[("language", "chinese"), ("artist", "beta")]);
    e.refresh().await;

    let rev_before = e.search("").await["reading_revision"].as_i64().unwrap();

    // Group {jp (primary), cn_a, cn_b} — snapshot refreshes immediately without manual e.refresh().
    let created = e
        .post(
            "/api/editions",
            json!({"archive_ids": [jp, cn_a, cn_b], "primary_id": jp}),
        )
        .await;
    let gid = created["group"]["group_id"].as_i64().unwrap();

    // reading_changes sees the edition snapshot publish immediately.
    let change = e
        .j(&format!("/api/reading/changes?since={rev_before}"))
        .await;
    assert_eq!(change["reading_revision"], rev_before + 1);
    assert!(change["patch"].is_null());

    // Default GET /api/search folds to 1 card (primary = jp) + solo (total = 2).
    let folded = e.search("sort=title").await;
    assert_eq!(folded["total"], 2);
    assert_eq!(item_ids(&folded), vec![solo, jp]);
    let solo_item = &arr(&folded, "items")[0];
    let jp_item = &arr(&folded, "items")[1];
    assert!(solo_item.get("editions").is_none());
    assert_eq!(jp_item["editions"]["group_id"], gid);
    assert_eq!(jp_item["editions"]["count"], 3);
    assert_eq!(jp_item["editions"]["primary_id"], jp);
    // Unread group falls back to primary_id on resume.
    assert_eq!(jp_item["editions"]["resume"]["id"], jp);
    assert_eq!(jp_item["editions"]["resume"]["page_count"], 3);
    assert!(jp_item["editions"]["resume"]["progress"].is_null());

    // group_editions=false expands all 4 books.
    let unfolded = e.search("group_editions=false").await;
    assert_eq!(unfolded["total"], 4);

    // Search filter matching only non-primary editions (`language:chinese`) returns 1 best-ranked
    // matched member of {cn_a, cn_b} plus `solo` (never pulls in unmatched `jp`).
    let cn_folded = e.search("q=language:chinese&sort=title").await;
    assert_eq!(cn_folded["total"], 2);
    assert_eq!(item_ids(&cn_folded), vec![solo, cn_a]);
    assert_eq!(arr(&cn_folded, "items")[1]["editions"]["group_id"], gid);
    assert_eq!(arr(&cn_folded, "items")[1]["editions"]["primary_id"], jp);

    let cn_unfolded = e
        .search("q=language:chinese&sort=title&group_editions=false")
        .await;
    assert_eq!(cn_unfolded["total"], 3);
    assert_eq!(item_ids(&cn_unfolded), vec![solo, cn_a, cn_b]);

    // Progress on secondary edition `cn_a` (client_time = 1000) makes `editions.resume` point to `cn_a`
    // even though the shelf card remains `jp` (primary).
    e.put(
        &format!("/api/archives/{cn_a}/progress"),
        json!({"page": 1, "client_time": 1000}),
    )
    .await;
    let after_p1 = e.search("sort=title").await;
    let jp_card = arr(&after_p1, "items")
        .iter()
        .find(|i| i["id"] == jp)
        .unwrap();
    assert_eq!(jp_card["editions"]["resume"]["id"], cn_a);
    assert_eq!(jp_card["editions"]["resume"]["progress"]["page"], 1);
    assert_eq!(
        jp_card["editions"]["resume"]["progress"]["client_time"],
        1000
    );

    // Equal client_time = 1000 on `cn_b` breaks ties by archive ID descending.
    e.put(
        &format!("/api/archives/{cn_b}/progress"),
        json!({"page": 2, "client_time": 1000}),
    )
    .await;
    let tie_winner = cn_a.max(cn_b);
    let after_tie = e.search("sort=title").await;
    let jp_card = arr(&after_tie, "items")
        .iter()
        .find(|i| i["id"] == jp)
        .unwrap();
    assert_eq!(jp_card["editions"]["resume"]["id"], tie_winner);

    // Newer progress on `cn_a` (client_time = 2000) + older progress on `solo` (client_time = 500).
    e.put(
        &format!("/api/archives/{cn_a}/progress"),
        json!({"page": 2, "client_time": 2000}),
    )
    .await;
    e.put(
        &format!("/api/archives/{solo}/progress"),
        json!({"page": 0, "client_time": 500}),
    )
    .await;

    let after_p2 = e.search("sort=title").await;
    let jp_card = arr(&after_p2, "items")
        .iter()
        .find(|i| i["id"] == jp)
        .unwrap();
    assert_eq!(jp_card["editions"]["resume"]["id"], cn_a);
    assert_eq!(jp_card["editions"]["resume"]["progress"]["page"], 2);
    assert_eq!(jp_card["editions"]["resume"]["progress"]["finished"], true);

    // /api/recent deduplicates by edition_group BEFORE truncation to `limit=2`:
    // With cn_a (2000), cn_b (1000), solo (500), `limit=2` must return [cn_a, solo], not [cn_a].
    let recent_folded = e.j("/api/recent?limit=2").await;
    assert_eq!(item_ids(&recent_folded), vec![cn_a, solo]);
    assert_eq!(arr(&recent_folded, "items")[0]["editions"]["group_id"], gid);
    assert_eq!(
        arr(&recent_folded, "items")[0]["editions"]["resume"]["id"],
        cn_a
    );

    // /api/recent?group_editions=false returns individual editions [cn_a, cn_b].
    let recent_unfolded = e.j("/api/recent?limit=2&group_editions=false").await;
    assert_eq!(item_ids(&recent_unfolded), vec![cn_a, cn_b]);

    // Full snapshot rebuild produces identical search and recent results to incremental updates.
    e.refresh().await;
    assert_eq!(
        item_ids(&e.j("/api/recent?limit=2").await),
        vec![cn_a, solo]
    );
    assert_eq!(
        arr(&e.search("sort=title").await, "items")
            .iter()
            .find(|i| i["id"] == jp)
            .unwrap()["editions"]["resume"]["id"],
        cn_a
    );
}

#[tokio::test]
async fn edition_groups_patch_dissolve_delete_and_copy_merge_lifecycle() {
    let f = Fixture::new();
    let p0 = Fixture::png_bytes(10, 20);
    let p1 = Fixture::png_bytes(11, 20);
    let p2 = Fixture::png_bytes(12, 20);
    let p3 = Fixture::png_bytes(13, 20);
    let p4 = Fixture::png_bytes(14, 20);

    f.zip("g1_a.cbz", CompressionMethod::Stored, &[("1.png", &p0)]);
    f.zip("g1_b.cbz", CompressionMethod::Stored, &[("1.png", &p1)]);
    f.zip("g1_c.cbz", CompressionMethod::Stored, &[("1.png", &p2)]);
    f.zip("g1_d.cbz", CompressionMethod::Stored, &[("1.png", &p3)]);
    // Exact copy pairs for copy-merge lifecycle verification.
    f.zip("dup_keep.cbz", CompressionMethod::Stored, &[("1.png", &p4)]);
    f.cp("dup_keep.cbz", "dup_other.cbz");
    f.zip(
        "dup2_keep.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p4)],
    );
    f.cp("dup2_keep.cbz", "dup2_other.cbz");

    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    e.hash().await;
    let (a, b, c, d, dup_keep, dup_other, dup2_keep, dup2_other) = (
        e.id("g1_a.cbz"),
        e.id("g1_b.cbz"),
        e.id("g1_c.cbz"),
        e.id("g1_d.cbz"),
        e.id("dup_keep.cbz"),
        e.id("dup_other.cbz"),
        e.id("dup2_keep.cbz"),
        e.id("dup2_other.cbz"),
    );

    // 1. PATCH: set primary, add member, remove primary (auto-promote), update labels, auto-dissolve.
    let g1 = e
        .post(
            "/api/editions",
            json!({"archive_ids": [a, b], "primary_id": a}),
        )
        .await;
    let g1_id = g1["group"]["group_id"].as_i64().unwrap();

    // Empty PATCH returns 400.
    e.ms(
        "PATCH",
        &format!("/api/editions/{g1_id}"),
        json!({}),
        S::BAD_REQUEST,
    )
    .await;

    // Add `c`, set primary to `b`, label `c`.
    let patched1 = e
        .ok(
            "PATCH",
            &format!("/api/editions/{g1_id}"),
            json!({
                "primary_id": b,
                "add_archive_ids": [c],
                "labels": {b.to_string(): "主版本", c.to_string(): "追加版"}
            }),
        )
        .await;
    assert_eq!(patched1["dissolved"], false);
    assert_eq!(patched1["group"]["primary_id"], b);
    assert_eq!(arr(&patched1["group"], "members").len(), 3);

    // Remove current primary `b` -> auto-promotes first remaining member (`a`).
    let patched2 = e
        .ok(
            "PATCH",
            &format!("/api/editions/{g1_id}"),
            json!({"remove_archive_ids": [b]}),
        )
        .await;
    assert_eq!(patched2["dissolved"], false);
    assert_eq!(patched2["group"]["primary_id"], a);
    assert_eq!(arr(&patched2["group"], "members").len(), 2);

    // Remove `c` -> only 1 member remains, auto-dissolves!
    let patched3 = e
        .ok(
            "PATCH",
            &format!("/api/editions/{g1_id}"),
            json!({"remove_archive_ids": [c]}),
        )
        .await;
    assert_eq!(patched3["dissolved"], true);
    assert!(patched3["group"].is_null());
    e.gs(&format!("/api/editions/{g1_id}"), S::NOT_FOUND).await;
    // Archives remain intact.
    assert!(e.book(a).await["editions"].is_null());

    // 2. DELETE /api/editions/{id} dissolves group idempotently without deleting archives.
    let g_del = e
        .post("/api/editions", json!({"archive_ids": [a, b, c]}))
        .await;
    let g_del_id = g_del["group"]["group_id"].as_i64().unwrap();
    let del1 = e
        .ds(&format!("/api/editions/{g_del_id}"), S::OK)
        .await
        .parse_json();
    assert_eq!(del1["deleted"], true);
    assert!(del1["data_version"].is_i64());
    let del2 = e
        .ds(&format!("/api/editions/{g_del_id}"), S::OK)
        .await
        .parse_json();
    assert_eq!(del2["deleted"], false);
    assert!(e.book(a).await["editions"].is_null());

    // 3. Deleting primary archive via DELETE /api/archives/{id}?file=true promotes remaining primary;
    //    deleting a missing archive via POST /api/admin/missing/delete auto-dissolves a 2-member group.
    let g_life = e
        .post(
            "/api/editions",
            json!({"archive_ids": [a, b, c], "primary_id": a}),
        )
        .await;
    let g_life_id = g_life["group"]["group_id"].as_i64().unwrap();
    e.ds(&format!("/api/archives/{a}?file=true"), S::NO_CONTENT)
        .await;
    let after_file_del = e.j(&format!("/api/editions/{g_life_id}")).await;
    assert_eq!(after_file_del["primary_id"], b);
    assert_eq!(arr(&after_file_del, "members").len(), 2);

    // Remove `c`'s file from disk and delete its missing record via admin endpoint -> auto-dissolves!
    e.rm("g1_c.cbz");
    let del_missing = e
        .post("/api/admin/missing/delete", json!({"ids": [c]}))
        .await;
    assert_eq!(del_missing["deleted"], json!([c]));
    e.gs(&format!("/api/editions/{g_life_id}"), S::NOT_FOUND)
        .await;
    assert!(e.book(b).await["editions"].is_null());

    // 4. Exact-copy merge (`POST /api/admin/duplicates/merge`):
    //    Case A: `dup_other` is primary of `{dup_other, d}`, `dup_keep` is ungrouped -> rebinds to `{dup_keep, d}`!
    let g_rebind = e
        .post(
            "/api/editions",
            json!({
                "archive_ids": [dup_other, d],
                "primary_id": dup_other,
                "labels": {dup_other.to_string(): "主版"}
            }),
        )
        .await;
    let g_rebind_id = g_rebind["group"]["group_id"].as_i64().unwrap();
    let hash1 = e
        .store()
        .archive(dup_keep)
        .unwrap()
        .unwrap()
        .metadata
        .content_hash
        .unwrap();
    e.post(
        "/api/admin/duplicates/merge",
        json!({"keep": dup_keep, "others": [dup_other], "hash": hash1}),
    )
    .await;
    let rebound = e.j(&format!("/api/editions/{g_rebind_id}")).await;
    assert_eq!(rebound["primary_id"], dup_keep);
    assert_eq!(
        arr(&rebound, "members")
            .iter()
            .map(|m| (m["id"].as_i64().unwrap(), m["label"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        vec![(dup_keep, "主版"), (d, "")]
    );

    //    Case B: `dup2_keep` and `dup2_other` are the ONLY 2 members of a group -> auto-dissolves on merge!
    let g_same = e
        .post(
            "/api/editions",
            json!({"archive_ids": [dup2_keep, dup2_other], "primary_id": dup2_other}),
        )
        .await;
    let g_same_id = g_same["group"]["group_id"].as_i64().unwrap();
    let hash2 = e
        .store()
        .archive(dup2_keep)
        .unwrap()
        .unwrap()
        .metadata
        .content_hash
        .unwrap();
    e.post(
        "/api/admin/duplicates/merge",
        json!({"keep": dup2_keep, "others": [dup2_other], "hash": hash2}),
    )
    .await;
    e.gs(&format!("/api/editions/{g_same_id}"), S::NOT_FOUND)
        .await;
    assert!(e.book(dup2_keep).await["editions"].is_null());
}

#[tokio::test]
async fn edition_groups_auto_resolve_near_versions_and_resurface_on_partial_or_dissolve() {
    let f = Fixture::new();
    let p0 = Fixture::png_bytes(10, 20);
    let p1 = Fixture::png_bytes(11, 20);
    let p2 = Fixture::png_bytes(12, 20);
    let p3 = Fixture::png_bytes(13, 20);
    let p4 = Fixture::png_bytes(14, 20);

    // Bucket 1: 2-member different_translation (`source:eh_gid = 9101`)
    f.zip(
        "t1_jp.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p1)],
    );
    f.zip(
        "t1_cn.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p2), ("2.png", &p3)],
    );

    // Bucket 2: 3-member suspected_revision (`source:eh_gid = 9102`)
    f.zip(
        "r_a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p2)],
    );
    f.zip(
        "r_b.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p3)],
    );
    f.zip(
        "r_c.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p0), ("2.png", &p4)],
    );

    // Bucket 3: repacked_same_pages (`page_fingerprint`)
    f.zip(
        "rp_a.cbz",
        CompressionMethod::Stored,
        &[("1.png", &p1), ("2.png", &p4)],
    );
    f.zip(
        "rp_b.cbz",
        CompressionMethod::Deflated,
        &[("1.png", &p1), ("2.png", &p4)],
    );

    let e = f.boot_scan().await;
    e.sql_batch("UPDATE archive SET auto_copy = 0");
    e.hash().await;

    let (t1_jp, t1_cn, r_a, r_b, r_c, rp_a, rp_b) = (
        e.id("t1_jp.cbz"),
        e.id("t1_cn.cbz"),
        e.id("r_a.cbz"),
        e.id("r_b.cbz"),
        e.id("r_c.cbz"),
        e.id("rp_a.cbz"),
        e.id("rp_b.cbz"),
    );

    e.store()
        .write(|w| {
            w.set_source_url(t1_jp, Some("https://e-hentai.org/g/9101/aaaaaaaaaa/"))?;
            w.set_source_url(t1_cn, Some("https://exhentai.org/g/9101/bbbbbbbbbb/"))?;
            w.add_tags(
                t1_jp,
                &[shuku_store::Tag {
                    namespace: "language".into(),
                    value: "japanese".into(),
                }],
            )?;
            w.add_tags(
                t1_cn,
                &[shuku_store::Tag {
                    namespace: "language".into(),
                    value: "chinese".into(),
                }],
            )?;
            w.set_source_url(r_a, Some("https://e-hentai.org/g/9102/aaaaaaaaaa/"))?;
            w.set_source_url(r_b, Some("https://e-hentai.org/g/9102/bbbbbbbbbb/"))?;
            w.set_source_url(r_c, Some("https://e-hentai.org/g/9102/cccccccccc/"))?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // Baseline: 3 buckets visible, all with edition_group_id: null.
    let base = e.j("/api/admin/near-versions?limit=50").await;
    assert_eq!(base["total"], 3);
    assert_eq!(base["reviewed_hidden"], 0);
    for g in arr(&base, "groups") {
        assert!(g["edition_group_id"].is_null());
    }

    // Group {t1_jp, t1_cn} -> auto-resolves bucket 9101 under default include_reviewed=false!
    let g_tr = e
        .post("/api/editions", json!({"archive_ids": [t1_jp, t1_cn]}))
        .await;
    let g_tr_id = g_tr["group"]["group_id"].as_i64().unwrap();

    let after_tr = e.j("/api/admin/near-versions?limit=50").await;
    assert_eq!(after_tr["total"], 2);
    assert_eq!(after_tr["reviewed_hidden"], 1);
    assert!(!arr(&after_tr, "groups").iter().any(|g| g["key"] == "9101"));

    // Filtered by classification=different_translation also hides it and counts reviewed_hidden=1.
    let tr_cls_hidden = e
        .j("/api/admin/near-versions?classification=different_translation")
        .await;
    assert_eq!(tr_cls_hidden["total"], 0);
    assert_eq!(tr_cls_hidden["reviewed_hidden"], 1);

    // Single-archive query hides it under default include_reviewed=false and exposes edition_group_id under true.
    let single_hidden = e
        .j(&format!("/api/admin/near-versions?archive_id={t1_jp}"))
        .await;
    assert_eq!(single_hidden["total"], 0);
    assert_eq!(single_hidden["reviewed_hidden"], 1);

    let single_shown = e
        .j(&format!(
            "/api/admin/near-versions?archive_id={t1_jp}&include_reviewed=true"
        ))
        .await;
    assert_eq!(single_shown["total"], 1);
    assert_eq!(single_shown["reviewed_hidden"], 0);
    assert_eq!(single_shown["groups"][0]["edition_group_id"], g_tr_id);

    // Grouping only 2 of 3 members {r_a, r_b} does NOT silence bucket 9102 (r_c is still outside).
    let g_rev = e
        .post("/api/editions", json!({"archive_ids": [r_a, r_b]}))
        .await;
    let g_rev_id = g_rev["group"]["group_id"].as_i64().unwrap();
    let partial = e
        .j("/api/admin/near-versions?classification=suspected_revision")
        .await;
    assert_eq!(partial["total"], 1);
    assert_eq!(partial["reviewed_hidden"], 0);
    assert_eq!(partial["groups"][0]["key"], "9102");
    assert!(partial["groups"][0]["edition_group_id"].is_null());

    // Adding the 3rd member `r_c` resolves bucket 9102 completely!
    e.ok(
        "PATCH",
        &format!("/api/editions/{g_rev_id}"),
        json!({"add_archive_ids": [r_c]}),
    )
    .await;
    let resolved_rev = e
        .j("/api/admin/near-versions?classification=suspected_revision")
        .await;
    assert_eq!(resolved_rev["total"], 0);
    assert_eq!(resolved_rev["reviewed_hidden"], 1);

    // Group repacked_same_pages bucket {rp_a, rp_b} too -> all 3 buckets hidden!
    let g_rp = e
        .post("/api/editions", json!({"archive_ids": [rp_a, rp_b]}))
        .await;
    let g_rp_id = g_rp["group"]["group_id"].as_i64().unwrap();

    let all_hidden = e.j("/api/admin/near-versions?limit=50").await;
    assert_eq!(all_hidden["total"], 0);
    assert_eq!(all_hidden["reviewed_hidden"], 3);

    // include_reviewed=true returns all 3 buckets with their respective edition_group_id.
    let all_shown = e
        .j("/api/admin/near-versions?limit=50&include_reviewed=true")
        .await;
    assert_eq!(all_shown["total"], 3);
    assert_eq!(all_shown["reviewed_hidden"], 0);
    let shown_ids: Vec<i64> = arr(&all_shown, "groups")
        .iter()
        .map(|g| g["edition_group_id"].as_i64().unwrap())
        .collect();
    assert!(shown_ids.contains(&g_tr_id));
    assert!(shown_ids.contains(&g_rev_id));
    assert!(shown_ids.contains(&g_rp_id));

    // Dissolving g_tr immediately re-surfaces bucket 9101 under include_reviewed=false!
    e.ds(&format!("/api/editions/{g_tr_id}"), S::OK).await;
    let resurfaced = e.j("/api/admin/near-versions?limit=50").await;
    assert_eq!(resurfaced["total"], 1);
    assert_eq!(resurfaced["reviewed_hidden"], 2);
    assert_eq!(resurfaced["groups"][0]["key"], "9101");
    assert!(resurfaced["groups"][0]["edition_group_id"].is_null());
}

#[tokio::test]
async fn edition_groups_incremental_progress_matches_fresh_snapshot_with_series() {
    use super::prop;
    use serde_json::Value;

    async fn view(e: &Env) -> Value {
        json!([
            e.j("/api/recent?limit=100&group_editions=false").await["items"],
            e.j("/api/recent?limit=100&group_editions=true").await["items"],
            e.j("/api/recent?limit=100&group=series&group_editions=false")
                .await["items"],
            e.j("/api/recent?limit=100&group=series&group_editions=true")
                .await["items"],
            e.j("/api/search?limit=200&group_editions=true").await["items"],
            e.j("/api/search?limit=200&group=series&group_editions=true")
                .await["items"],
        ])
    }

    let e = Env::new().await;
    let mut rng = prop::Rng::from_env();
    let mut sql = String::from("BEGIN;");
    for s in 1..=4 {
        sql.push_str(&format!(
            "INSERT INTO series(id,name,key) VALUES({s},'S{s}','s{s}');"
        ));
    }
    let mut ids = Vec::new();
    for i in 0..48 {
        let id = i * 64 + 1;
        ids.push(id);
        let (sid, vol) = if i < 24 {
            (format!("{}", i / 6 + 1), format!("{}", i % 6 + 1))
        } else {
            ("NULL".into(), "NULL".into())
        };
        sql.push_str(&format!(
            "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,missing,series_id,volume)
             VALUES({id},'{id}.cbz','book {id}','',1,1,'q',4,{id},0,0,{sid},{vol});"
        ));
        if i < 30 {
            sql.push_str(&format!(
                "INSERT INTO progress(archive_id,page,client_time,updated_at,finished) VALUES({id},{},100,1,0);",
                i % 3
            ));
        }
    }
    // Create edition groups overlapping series members and standalone books.
    for g in 0..8 {
        let a = ids[g * 4];
        let b = ids[g * 4 + 1];
        let c = ids[g * 4 + 2];
        let gid = g + 1;
        sql.push_str(&format!(
            "INSERT INTO edition_groups(id,primary_archive_id,created_at,updated_at) VALUES({gid},{a},1,1);
             INSERT INTO edition_group_member(archive_id,group_id,label,sort_order) VALUES({a},{gid},'',0),({b},{gid},'',1),({c},{gid},'',2);"
        ));
    }
    e.sql_batch(&(sql + "COMMIT;"));
    e.refresh().await;

    let mut ts = 200i64;
    for turn in 0..16 {
        ts += 10;
        let id = *rng.pick(&ids);
        let page = rng.range(0, 3) as u32;
        e.put(
            &format!("/api/archives/{id}/progress"),
            json!({"page": page, "client_time": ts}),
        )
        .await;
        let delta = view(&e).await;
        e.refresh().await;
        assert_eq!(delta, view(&e).await, "turn {turn} id={id}");
    }
}
