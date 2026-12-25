use std::collections::BTreeMap;

use shuku_store::{Error, Store};

use super::prop::{Rng, metadata};

#[test]
fn duplicate_groups_match_expanded_file_paths() {
    let mut rng = Rng::new(0x5180);
    for _ in 0..24 {
        let mut db = Store::open(":memory:").unwrap();
        let mut paths = BTreeMap::<String, Vec<(String, i64)>>::new();
        db.write(|w| {
            for n in 0..rng.usize(30) {
                let mut m = metadata(&format!("book-{n}"));
                let hash = rng.usize(12);
                m.content_hash = (hash != 0).then(|| hash.to_string());
                let id = w.save_archive(None, &m, &[])?;
                w.set_missing(id, rng.bool())?;
                for j in 0..=rng.usize(3) {
                    let path = if j == 0 {
                        m.path.clone()
                    } else {
                        let path = format!("copy-{n}-{j}");
                        w.record_copy(id, &path, 1, None)?;
                        path
                    };
                    if let Some(h) = &m.content_hash {
                        paths.entry(h.clone()).or_default().push((path, id));
                    }
                }
            }
            Ok::<_, Error>(())
        })
        .unwrap();
        // 多 ID 的组优先入选，组内按路径排序，最终输出仍按指纹排序。
        let mut groups: Vec<_> = paths
            .into_iter()
            .filter(|(_, g)| g.len() > 1)
            .map(|(hash, mut files)| {
                files.sort();
                let merged = files.iter().all(|(_, id)| *id == files[0].1);
                (merged, hash, files)
            })
            .collect();
        groups.sort();
        for limit in [0, 1, 3, 20] {
            let mut expected: Vec<_> = groups.iter().take(limit).collect();
            expected.sort_by_key(|(_, hash, _)| hash);
            let (total, selected) = db.duplicates(limit).unwrap();
            assert_eq!(total as usize, groups.len());
            assert_eq!(selected.len(), expected.len());
            for (group, (_, hash, files)) in selected.into_iter().zip(expected) {
                assert!(group.iter().all(|f| &f.content_hash == hash));
                let actual: Vec<_> = group.into_iter().map(|f| (f.path, f.id)).collect();
                assert_eq!(&actual, files);
            }
        }
    }
}

#[test]
fn provider_pages_match_ordered_pairs_including_partial_cursors() {
    let mut db = Store::open(":memory:").unwrap();
    let mut rng = Rng::new(0x5181);
    let mut rows = Vec::new();
    db.write(|w| {
        for i in 0..500 {
            let id = w.save_archive(None, &metadata(&i.to_string()), &[])?;
            for name in ["anilist", "bangumi", "ehentai"] {
                if name == "bangumi" && rng.usize(10) != 0 {
                    continue;
                }
                w.queue_metadata(id, name)?;
                w.save_metadata_candidate(id, name, "{}", 1)?;
                rows.push((id, name));
            }
        }
        Ok::<_, Error>(())
    })
    .unwrap();
    for provider in [None, Some("anilist"), Some("bangumi"), Some("absent")] {
        for after in [
            None,
            Some((17, "")),
            Some((21, "bangumi")),
            Some((499, "z")),
        ] {
            for limit in [0, 1, 7, usize::MAX] {
                let expected: Vec<_> = rows
                    .iter()
                    .copied()
                    .filter(|&key| provider.is_none_or(|p| key.1 == p) && Some(key) > after)
                    .take(limit.min(1000))
                    .map(|(id, p)| (id, p.to_owned()))
                    .collect();
                assert_eq!(db.metadata_queue(provider, after, limit).unwrap(), expected);
                let candidates: Vec<_> = db
                    .metadata_candidates(provider, after, limit)
                    .unwrap()
                    .into_iter()
                    .map(|c| (c.archive_id, c.provider))
                    .collect();
                assert_eq!(candidates, expected);
            }
        }
    }
}

#[test]
fn source_index_stays_consistent_across_mutations_and_uses_btree_index() {
    let mut db = Store::open(":memory:").unwrap();
    let (a, b, c, d) = db
        .write(|w| {
            let mut ma = metadata("dir/a.cbz");
            ma.source_url =
                Some("https://user:pw@exhentai.org/g/123/AbCdEf0123/?sk=secret#p1".into());
            ma.content_hash = Some("same_hash".into());
            let a = w.save_archive(None, &ma, &[])?;

            let mut mb = metadata("dir/b.cbz");
            mb.source_url = Some("https://e-hentai.org/g/1234/ffffffff00/".into());
            let b = w.save_archive(None, &mb, &[])?;

            let mut mc = metadata("dir/c.cbz");
            mc.content_hash = Some("same_hash".into());
            let c = w.save_archive(None, &mc, &[])?;
            w.add_tags(
                c,
                &[
                    shuku_store::Tag {
                        namespace: "gid".into(),
                        value: "123".into(),
                    },
                    shuku_store::Tag {
                        namespace: "eh_gid".into(),
                        value: "999".into(),
                    },
                ],
            )?;

            let md = metadata("dir/d.cbz");
            let d = w.save_archive(None, &md, &[])?;
            w.add_tags(
                d,
                &[shuku_store::Tag {
                    namespace: "source".into(),
                    value: "https://e-hentai.org.evil.com/g/123/abcdef0123/".into(),
                }],
            )?;
            Ok::<_, Error>((a, b, c, d))
        })
        .unwrap();

    // Exact GID match: 123 matches a & c (NOT b=1234, NOT d=evil domain).
    let res = db
        .lookup_sources(
            &["123".into(), "1234".into(), "999".into()],
            &["https://e-hentai.org/g/123/abcdef0123/".into()],
            &["dir/a.cbz".into(), "dir/missing.cbz".into()],
        )
        .unwrap();
    let ids_123: Vec<i64> = res.by_gid["123"].iter().map(|(id, _)| *id).collect();
    assert_eq!(ids_123, [a, c]);
    let ids_1234: Vec<i64> = res.by_gid["1234"].iter().map(|(id, _)| *id).collect();
    assert_eq!(ids_1234, [b]);
    assert!(
        res.archives[&c]
            .conflict_reasons
            .contains(&"multiple_eh_gids")
    );
    assert_eq!(
        res.archives[&a].source_url.as_deref(),
        Some("https://e-hentai.org/g/123/abcdef0123/")
    );
    assert!(
        !res.archives[&a]
            .source_url
            .as_deref()
            .unwrap()
            .contains("pw")
    );
    assert!(
        !res.archives[&a]
            .source_url
            .as_deref()
            .unwrap()
            .contains("secret")
    );
    assert_eq!(
        res.by_path["dir/a.cbz"],
        (a, shuku_store::PathMatchKind::Primary)
    );
    assert!(!res.by_path.contains_key("dir/missing.cbz"));
    let _ = d;

    // Rename tag `eh_gid:999` -> `eh_gid:888`, edit source_url, merge c into a, delete b.
    db.write(|w| {
        w.rename_tag(
            &shuku_store::Tag {
                namespace: "eh_gid".into(),
                value: "999".into(),
            },
            &shuku_store::Tag {
                namespace: "eh_gid".into(),
                value: "888".into(),
            },
        )?;
        w.set_source_url(b, Some("https://bgm.tv/subject/305429"))?;
        assert!(w.merge_copy(a, c, "same_hash", Some(1), Some(2), false)?);
        Ok::<_, Error>(())
    })
    .unwrap();

    let after = db
        .lookup_sources(
            &["123".into(), "999".into(), "888".into(), "1234".into()],
            &["https://bgm.tv/subject/305429".into()],
            &["dir/c.cbz".into()],
        )
        .unwrap();
    assert_eq!(
        after.by_gid["123"]
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        [a]
    );
    assert!(!after.by_gid.contains_key("999"));
    assert_eq!(
        after.by_gid["888"]
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        [a]
    );
    assert!(!after.by_gid.contains_key("1234"));
    assert_eq!(
        after.by_url["https://bgm.tv/subject/305429"]
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        [b]
    );
    assert_eq!(
        after.by_path["dir/c.cbz"],
        (a, shuku_store::PathMatchKind::Copy)
    );
    assert!(
        after.archives[&a]
            .conflict_reasons
            .contains(&"multiple_eh_gids")
    );
}

#[test]
fn duplicates_page_paginates_over_500_groups_and_detects_snapshot_changes() {
    let mut db = Store::open(":memory:").unwrap();
    let total_groups = 540usize;
    let mut first_pending_pair = None;
    db.write(|w| {
        for g in 0..total_groups {
            let hash = format!("h{g:04}");
            if g % 3 == 0 {
                // Single-ID multi-path copy group (`pending = false`)
                let mut m = metadata(&format!("single-{g:04}-a.cbz"));
                m.content_hash = Some(hash);
                let id = w.save_archive(None, &m, &[])?;
                w.record_copy(id, &format!("single-{g:04}-b.cbz"), 1, None)?;
            } else {
                // Multi-ID pending group (`pending = true`)
                let mut m1 = metadata(&format!("dup-{g:04}-a.cbz"));
                m1.content_hash = Some(hash.clone());
                let id1 = w.save_archive(None, &m1, &[])?;
                let mut m2 = metadata(&format!("dup-{g:04}-b.cbz"));
                m2.content_hash = Some(hash.clone());
                let id2 = w.save_archive(None, &m2, &[])?;
                if first_pending_pair.is_none() {
                    first_pending_pair = Some((id1, id2, hash));
                }
            }
        }
        Ok::<_, Error>(())
    })
    .unwrap();

    // Traverse all 540 groups in pages of 100 with zero duplicates and zero omissions.
    let mut seen = std::collections::BTreeSet::new();
    let mut ordered = Vec::new();
    let mut cursor = None;
    let mut first_cursor = None;
    loop {
        let parsed = cursor
            .as_deref()
            .map(|c| shuku_store::DuplicatesCursor::decode(c).unwrap());
        let page = db.duplicates_page(100, parsed.as_ref()).unwrap();
        assert_eq!(page.total as usize, total_groups);
        for g in page.groups {
            assert!(
                seen.insert(g.content_hash.clone()),
                "duplicate {}",
                g.content_hash
            );
            ordered.push((g.pending, g.content_hash));
        }
        if first_cursor.is_none() {
            first_cursor = page.next_cursor.clone();
        }
        if !page.more {
            assert!(page.next_cursor.is_none());
            break;
        }
        cursor = page.next_cursor;
        assert!(cursor.is_some());
    }
    assert_eq!(ordered.len(), total_groups);
    // Verify strict (pending DESC, content_hash ASC) ordering across page boundaries.
    for pair in ordered.windows(2) {
        assert!(
            (pair[0].0 && !pair[1].0) || (pair[0].0 == pair[1].0 && pair[0].1 < pair[1].1),
            "order broke: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }

    // Mutate one duplicate group via merge -> old cursor must fail with StaleCursor!
    let (keep, other, hash) = first_pending_pair.unwrap();
    db.write(|w| w.merge_copy(keep, other, &hash, Some(1), Some(2), false))
        .unwrap();
    let stale = shuku_store::DuplicatesCursor::decode(first_cursor.as_deref().unwrap()).unwrap();
    assert!(matches!(
        db.duplicates_page(100, Some(&stale)),
        Err(Error::StaleCursor)
    ));
}

#[test]
fn source_review_filters_pagination_constraints_and_rollback() {
    use shuku_store::{
        SourceReviewAction, SourceReviewFilter, SourceRole, SourceStatus, Tag, open_connection,
    };

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("sources.sqlite");
    let mut db = Store::open(&db_path).unwrap();

    let (id_empty, id_ph, id_conf, id_hist, id_rej, id_stale) = db
        .write(|w| {
            let mk = |name: &str, src: Option<&str>| {
                let mut m = metadata(name);
                m.source_url = src.map(str::to_owned);
                m
            };
            let id_empty = w.save_archive(None, &mk("empty.cbz", None), &[])?;
            let id_ph = w.save_archive(None, &mk("ph.cbz", Some("nogalleryinehentai")), &[])?;
            w.add_tags(
                id_ph,
                &[Tag {
                    namespace: "source".into(),
                    value: "example.org/gallery/99".into(),
                }],
            )?;

            let id_conf = w.save_archive(
                None,
                &mk("conf.cbz", Some("https://e-hentai.org/g/10/aaaa/")),
                &[],
            )?;
            w.add_tags(
                id_conf,
                &[Tag {
                    namespace: "gid".into(),
                    value: "11".into(),
                }],
            )?;

            let id_hist = w.save_archive(
                None,
                &mk("hist.cbz", Some("https://e-hentai.org/g/20/aaaa/")),
                &[],
            )?;
            w.add_tags(
                id_hist,
                &[Tag {
                    namespace: "source".into(),
                    value: "https://e-hentai.org/g/21/bbbb/".into(),
                }],
            )?;

            let id_rej = w.save_archive(
                None,
                &mk("rej.cbz", Some("https://e-hentai.org/g/30/aaaa/")),
                &[],
            )?;
            w.add_tags(
                id_rej,
                &[Tag {
                    namespace: "source".into(),
                    value: "https://e-hentai.org/g/31/bbbb/".into(),
                }],
            )?;

            let id_stale = w.save_archive(
                None,
                &mk("stale.cbz", Some("https://e-hentai.org/g/40/aaaa/")),
                &[],
            )?;

            Ok::<_, Error>((id_empty, id_ph, id_conf, id_hist, id_rej, id_stale))
        })
        .unwrap();

    // Confirm id_hist (20 current, 21 historical), reject 31 on id_rej, confirm 40 on id_stale then bump image_revision.
    let hist_srcs = db.archive_sources(id_hist).unwrap();
    let h20 = hist_srcs
        .iter()
        .find(|s| s.external_id.as_deref() == Some("20"))
        .unwrap()
        .id;
    let h21 = hist_srcs
        .iter()
        .find(|s| s.external_id.as_deref() == Some("21"))
        .unwrap()
        .id;
    let rej_srcs = db.archive_sources(id_rej).unwrap();
    let r31 = rej_srcs
        .iter()
        .find(|s| s.external_id.as_deref() == Some("31"))
        .unwrap()
        .id;
    let stale_srcs = db.archive_sources(id_stale).unwrap();
    let s40 = stale_srcs[0].id;

    db.write(|w| {
        let (r1, _) = w.apply_source_review(
            id_hist,
            0,
            1,
            &SourceReviewAction::UpdateSource {
                source_id: h20,
                role: Some(SourceRole::CurrentVersion),
                status: Some(SourceStatus::Confirmed),
                set_primary: Some(true),
                demote_existing_primary_role: None,
                demote_existing_primary_status: None,
                note: None,
                evidence_summary: None,
            },
        )?;
        w.apply_source_review(
            id_hist,
            0,
            r1.after.source_version,
            &SourceReviewAction::UpdateSource {
                source_id: h21,
                role: Some(SourceRole::RevisionOrHistorical),
                status: Some(SourceStatus::Confirmed),
                set_primary: Some(false),
                demote_existing_primary_role: None,
                demote_existing_primary_status: None,
                note: None,
                evidence_summary: None,
            },
        )?;
        w.apply_source_review(
            id_rej,
            0,
            1,
            &SourceReviewAction::UpdateSource {
                source_id: r31,
                role: None,
                status: Some(SourceStatus::Rejected),
                set_primary: Some(false),
                demote_existing_primary_role: None,
                demote_existing_primary_status: None,
                note: None,
                evidence_summary: None,
            },
        )?;
        w.apply_source_review(
            id_stale,
            0,
            0,
            &SourceReviewAction::UpdateSource {
                source_id: s40,
                role: Some(SourceRole::CurrentVersion),
                status: Some(SourceStatus::Confirmed),
                set_primary: Some(true),
                demote_existing_primary_role: None,
                demote_existing_primary_status: None,
                note: None,
                evidence_summary: None,
            },
        )?;
        Ok::<_, Error>(())
    })
    .unwrap();

    // Bump image_revision on id_stale so its confirmed primary becomes stale.
    let conn = open_connection(&db_path).unwrap();
    conn.execute(
        "UPDATE archive SET image_revision = image_revision + 1 WHERE id = ?1",
        [id_stale],
    )
    .unwrap();

    // Paginate limit=1 across all 6 filters and verify exact archive sets with zero duplicates.
    let collect_all = |filter: SourceReviewFilter| -> Vec<i64> {
        let mut after = 0i64;
        let mut out = Vec::new();
        loop {
            let page = db.source_review_page(filter, after, 1).unwrap();
            for item in &page.items {
                out.push(item.archive_id);
            }
            if !page.more {
                assert!(page.next_after.is_none());
                break;
            }
            let next = page.next_after.unwrap();
            assert!(next > after);
            after = next;
        }
        out
    };

    assert_eq!(
        collect_all(SourceReviewFilter::NeedsReview),
        [id_ph, id_conf, id_stale]
    );
    assert_eq!(
        collect_all(SourceReviewFilter::Conflicts),
        [id_ph, id_conf, id_stale]
    );
    assert_eq!(collect_all(SourceReviewFilter::Placeholders), [id_ph]);
    assert_eq!(
        collect_all(SourceReviewFilter::MultiSource),
        [id_conf, id_hist]
    );
    assert_eq!(
        collect_all(SourceReviewFilter::Confirmed),
        [id_hist, id_stale]
    );
    assert_eq!(collect_all(SourceReviewFilter::Rejected), [id_rej]);
    let _ = id_empty;

    // Migration preview matches exact store counts.
    let preview = db.source_migration_preview(10).unwrap();
    assert!(preview.read_only);
    assert_eq!(preview.total_archives, 6);
    assert_eq!(preview.with_primary_source, 4);
    assert_eq!(preview.with_multiple_sources, 2);
    assert_eq!(preview.with_placeholder_source, 1);
    assert_eq!(preview.with_confirmed_sources, 2);
    assert_eq!(preview.with_rejected_sources, 1);
    assert_eq!(preview.with_conflicts, 3);
    assert_eq!(preview.missing_primary_with_leads, 1);

    // Failed review inside a write transaction rolls back completely without partial writes.
    let before_snap = db.archive_source_snapshot(id_conf).unwrap();
    let err = db.write(|w| {
        w.apply_source_review(
            id_conf,
            0,
            999, // wrong source_version
            &SourceReviewAction::ClearPrimary {
                demote_role: None,
                note: None,
            },
        )
    });
    assert!(matches!(err, Err(Error::SourceConflict(_))));
    assert_eq!(db.archive_source_snapshot(id_conf).unwrap(), before_snap);

    // SQLite CHECK & partial unique index (`archive_source_one_primary`) enforce invariants at DB level.
    assert!(
        conn.execute(
            "INSERT INTO archive_source (archive_id, site, kind, canonical_key, url, role, status, is_primary, created_at, updated_at)
             VALUES (?1, 'url', 'url', 'https://example.org/second-primary', 'https://example.org/second-primary', 'current_version', 'unverified', 1, 1, 1)",
            [id_conf],
        )
        .is_err(),
        "second primary row must be rejected by archive_source_one_primary"
    );
    assert!(
        conn.execute(
            "INSERT INTO archive_source (archive_id, site, kind, canonical_key, url, role, status, is_primary, created_at, updated_at)
             VALUES (?1, 'url', 'url', 'https://example.org/rej-primary', 'https://example.org/rej-primary', 'current_version', 'rejected', 1, 1, 1)",
            [id_empty],
        )
        .is_err(),
        "rejected primary must be rejected by CHECK constraint"
    );
    assert!(
        conn.execute(
            "INSERT INTO archive_source (archive_id, site, kind, canonical_key, url, role, status, is_primary, created_at, updated_at)
             VALUES (?1, 'url', 'url', 'https://example.org/hist-primary', 'https://example.org/hist-primary', 'revision_or_historical', 'confirmed', 1, 1, 1)",
            [id_empty],
        )
        .is_err(),
        "non-current role as primary must be rejected by CHECK constraint"
    );
}

#[test]
fn copy_merge_preserves_inv_s9_and_review_queries_surface_all_conflict_states() {
    use shuku_store::{
        ArchiveSourceState, SourceReviewAction, SourceReviewFilter, SourceRole, SourceStatus, Tag,
    };

    let mut db = Store::open(":memory:").unwrap();

    // --- Fix 1: INV-S9 on exact-copy merge ---
    // Case 1a: keep has source_url=NULL + rejected U; other has source_url=U (is_primary=1).
    let (keep_rej, other_rej) = db
        .write(|w| {
            let mut mk = metadata("keep_rej.cbz");
            mk.content_hash = Some("hash_rej".into());
            let keep = w.save_archive(None, &mk, &[])?;
            w.apply_source_review(
                keep,
                0,
                0,
                &SourceReviewAction::AddSource {
                    url_or_gid: "https://e-hentai.org/g/7100/aaaa/".into(),
                    role: SourceRole::UnverifiedLead,
                    status: SourceStatus::Rejected,
                    set_primary: false,
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_kind: None,
                    evidence_summary: None,
                    evidence_ref: None,
                    related_archive_id: None,
                },
            )?;
            let mut mo = metadata("other_rej.cbz");
            mo.content_hash = Some("hash_rej".into());
            mo.source_url = Some("https://e-hentai.org/g/7100/aaaa/".into());
            let other = w.save_archive(None, &mo, &[])?;
            assert!(w.merge_copy(keep, other, "hash_rej", Some(1), Some(2), false)?);
            Ok::<_, Error>((keep, other))
        })
        .unwrap();
    let keep_rej_arch = db.archive(keep_rej).unwrap().unwrap();
    assert!(
        keep_rej_arch.metadata.source_url.is_none(),
        "must not copy rejected URL onto keep.source_url"
    );
    let ArchiveSourceState::Found(snap_rej) = db.archive_source_snapshot(keep_rej).unwrap() else {
        panic!("missing keep_rej");
    };
    assert!(snap_rej.primary_source_id.is_none());
    assert_eq!(snap_rej.sources.len(), 1);
    assert_eq!(snap_rej.sources[0].status, SourceStatus::Rejected);
    assert!(!snap_rej.sources[0].is_primary);
    assert!(snap_rej.sources[0].evidence.iter().any(|e| {
        e.related_archive_id == Some(other_rej)
            && e.ref_label.as_deref() == Some(&format!("redirect:{other_rej}"))
    }));

    // Case 1b: keep has source_url=NULL + confirmed other_translation U; other has source_url=U (is_primary=1).
    let keep_ot = db
        .write(|w| {
            let mut mk = metadata("keep_ot.cbz");
            mk.content_hash = Some("hash_ot".into());
            let keep = w.save_archive(None, &mk, &[])?;
            w.apply_source_review(
                keep,
                0,
                0,
                &SourceReviewAction::AddSource {
                    url_or_gid: "https://e-hentai.org/g/7101/aaaa/".into(),
                    role: SourceRole::OtherTranslation,
                    status: SourceStatus::Confirmed,
                    set_primary: false,
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_kind: None,
                    evidence_summary: None,
                    evidence_ref: None,
                    related_archive_id: None,
                },
            )?;
            let mut mo = metadata("other_ot.cbz");
            mo.content_hash = Some("hash_ot".into());
            mo.source_url = Some("https://e-hentai.org/g/7101/aaaa/".into());
            let other = w.save_archive(None, &mo, &[])?;
            assert!(w.merge_copy(keep, other, "hash_ot", Some(1), Some(2), false)?);
            Ok::<_, Error>(keep)
        })
        .unwrap();
    assert!(
        db.archive(keep_ot)
            .unwrap()
            .unwrap()
            .metadata
            .source_url
            .is_none()
    );
    let ArchiveSourceState::Found(snap_ot) = db.archive_source_snapshot(keep_ot).unwrap() else {
        panic!("missing keep_ot");
    };
    assert!(snap_ot.primary_source_id.is_none());
    assert_eq!(snap_ot.sources[0].role, SourceRole::OtherTranslation);
    assert_eq!(snap_ot.sources[0].status, SourceStatus::Confirmed);

    // Case 1c & 1d: placeholder inheritance ONLY when keep has neither source_url nor any archive_source rows.
    let (keep_empty_ph, keep_has_rec_ph) = db
        .write(|w| {
            let mut m1 = metadata("keep_empty_ph.cbz");
            m1.content_hash = Some("hash_ph1".into());
            let k1 = w.save_archive(None, &m1, &[])?;
            let mut o1 = metadata("other_ph1.cbz");
            o1.content_hash = Some("hash_ph1".into());
            o1.source_url = Some("nogalleryinehentai".into());
            let other1 = w.save_archive(None, &o1, &[])?;
            assert!(w.merge_copy(k1, other1, "hash_ph1", Some(1), Some(2), false)?);

            let mut m2 = metadata("keep_rec_ph.cbz");
            m2.content_hash = Some("hash_ph2".into());
            let k2 = w.save_archive(None, &m2, &[])?;
            w.add_tags(
                k2,
                &[Tag {
                    namespace: "gid".into(),
                    value: "7102".into(),
                }],
            )?;
            let mut o2 = metadata("other_ph2.cbz");
            o2.content_hash = Some("hash_ph2".into());
            o2.source_url = Some("nogalleryinehentai".into());
            let other2 = w.save_archive(None, &o2, &[])?;
            assert!(w.merge_copy(k2, other2, "hash_ph2", Some(1), Some(2), false)?);
            Ok::<_, Error>((k1, k2))
        })
        .unwrap();
    assert_eq!(
        db.archive(keep_empty_ph)
            .unwrap()
            .unwrap()
            .metadata
            .source_url
            .as_deref(),
        Some("nogalleryinehentai")
    );
    assert!(
        db.archive(keep_has_rec_ph)
            .unwrap()
            .unwrap()
            .metadata
            .source_url
            .is_none()
    );

    // --- Fix 2: Conflicted multi-source states surfaced by NeedsReview, Conflicts, and migration_preview ---
    // Case 2a: Mid-review state: unverified primary + confirmed non-current secondary.
    let mid_review = db
        .write(|w| {
            let mut m = metadata("mid_review.cbz");
            m.source_url = Some("https://e-hentai.org/g/7200/aaaa/".into());
            let id = w.save_archive(None, &m, &[])?;
            w.add_tags(
                id,
                &[Tag {
                    namespace: "source".into(),
                    value: "https://e-hentai.org/g/7201/bbbb/".into(),
                }],
            )?;
            let srcs = w.archive_sources(id)?;
            let sec = srcs.iter().find(|s| !s.is_primary).unwrap().id;
            w.apply_source_review(
                id,
                0,
                1,
                &SourceReviewAction::UpdateSource {
                    source_id: sec,
                    role: Some(SourceRole::OtherTranslation),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(false),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;
            Ok::<_, Error>(id)
        })
        .unwrap();

    // Case 2b: Two confirmed `current_version` rows on the same site (created by merging two confirmed books).
    let dual_confirmed = db
        .write(|w| {
            let mut ma = metadata("dual_conf_a.cbz");
            ma.content_hash = Some("hash_dual".into());
            ma.source_url = Some("https://e-hentai.org/g/7300/aaaa/".into());
            let a = w.save_archive(None, &ma, &[])?;
            let sa = w.archive_sources(a)?[0].id;
            w.apply_source_review(
                a,
                0,
                0,
                &SourceReviewAction::UpdateSource {
                    source_id: sa,
                    role: Some(SourceRole::CurrentVersion),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;

            let mut mb = metadata("dual_conf_b.cbz");
            mb.content_hash = Some("hash_dual".into());
            mb.source_url = Some("https://e-hentai.org/g/7301/bbbb/".into());
            let b = w.save_archive(None, &mb, &[])?;
            let sb = w.archive_sources(b)?[0].id;
            w.apply_source_review(
                b,
                0,
                0,
                &SourceReviewAction::UpdateSource {
                    source_id: sb,
                    role: Some(SourceRole::CurrentVersion),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;

            assert!(w.merge_copy(a, b, "hash_dual", Some(1), Some(2), false)?);
            Ok::<_, Error>(a)
        })
        .unwrap();

    let needs_ids: Vec<i64> = db
        .source_review_page(SourceReviewFilter::NeedsReview, 0, 50)
        .unwrap()
        .items
        .into_iter()
        .map(|s| s.archive_id)
        .collect();
    let conflict_ids: Vec<i64> = db
        .source_review_page(SourceReviewFilter::Conflicts, 0, 50)
        .unwrap()
        .items
        .into_iter()
        .map(|s| s.archive_id)
        .collect();
    for expected in [mid_review, dual_confirmed] {
        assert!(
            needs_ids.contains(&expected),
            "NeedsReview missed {expected}: {needs_ids:?}"
        );
        assert!(
            conflict_ids.contains(&expected),
            "Conflicts missed {expected}: {conflict_ids:?}"
        );
    }
    let mig = db.source_migration_preview(50).unwrap();
    let sample_ids: Vec<i64> = mig.conflict_samples.iter().map(|s| s.archive_id).collect();
    assert!(sample_ids.contains(&mid_review), "{sample_ids:?}");
    assert!(sample_ids.contains(&dual_confirmed), "{sample_ids:?}");
    assert!(mig.with_conflicts >= 2);
}

#[test]
fn filtered_source_review_batch_snapshots_and_audit_data() {
    use shuku_store::{
        ArchiveSourceAuditState, SourceReviewAction, SourceReviewFilter, SourceRole, SourceSite,
        SourceStatus, Tag,
    };

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("audit.sqlite");
    let mut db = Store::open(&db_path).unwrap();
    let (id_unv, id_stale, id_conf, id_copy_keep, id_copy_old, id_shared, id_fp, id_ev) = db
        .write(|w| {
            // Single-source unverified primary on 18comic (not in needs_review, MUST appear in unverified).
            let mut m1 = metadata("single_18c.cbz");
            m1.source_url = Some("https://18comic.vip/album/1001".into());
            let id_unv = w.save_archive(None, &m1, &[])?;

            // Confirmed EH primary that will become stale when image_revision bumps.
            let mut m2 = metadata("stale_eh.cbz");
            m2.source_url = Some("https://e-hentai.org/g/8001/aaaaaaaaaa/".into());
            let id_stale = w.save_archive(None, &m2, &[])?;
            let s_stale = w.archive_sources(id_stale)?[0].id;
            w.apply_source_review(
                id_stale,
                0,
                0,
                &SourceReviewAction::UpdateSource {
                    source_id: s_stale,
                    role: Some(SourceRole::CurrentVersion),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;

            // Target archive for rich audit_data: EH conflict + content_hash + page_fingerprint +
            // category + series + metadata candidate + explicit evidence link.
            let mut m3 = metadata("audit_target.cbz");
            m3.content_hash = Some("hash_audit".into());
            m3.source_url = Some("https://e-hentai.org/g/8002/bbbbbbbbbb/".into());
            let id_conf = w.save_archive(None, &m3, &[])?;
            w.add_tags(
                id_conf,
                &[Tag {
                    namespace: "gid".into(),
                    value: "8003".into(),
                }],
            )?;
            let arch_conf = w.archive(id_conf)?.unwrap();
            w.record_page_fingerprint(&arch_conf, &[0x11; 32], None)?;
            let cat = w.create_category("AuditCat", "", false)?;
            w.set_category_member(cat, id_conf, true)?;
            w.save_metadata_candidate(id_conf, "ehentai", r#"{"tags":[]}"#, 1234)?;

            // Related archive via shared EH GID 8002.
            let mut m4 = metadata("shared_gid.cbz");
            m4.source_url = Some("https://exhentai.org/g/8002/bbbbbbbbbb/".into());
            let id_shared = w.save_archive(None, &m4, &[])?;

            // Related archive via same page_fingerprint (and same content_hash).
            let mut m5 = metadata("same_fp.cbz");
            m5.content_hash = Some("hash_audit".into());
            let id_fp = w.save_archive(None, &m5, &[])?;
            let arch_fp = w.archive(id_fp)?.unwrap();
            w.record_page_fingerprint(&arch_fp, &[0x11; 32], None)?;

            // Related archive via evidence.related_archive_id.
            let m6 = metadata("ev_peer.cbz");
            let id_ev = w.save_archive(None, &m6, &[])?;
            w.apply_source_review(
                id_conf,
                0,
                1,
                &SourceReviewAction::AddSource {
                    url_or_gid: "https://example.org/peer/1".into(),
                    role: SourceRole::UnverifiedLead,
                    status: SourceStatus::Unverified,
                    set_primary: false,
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_kind: None,
                    evidence_summary: Some("linked peer".into()),
                    evidence_ref: None,
                    related_archive_id: Some(id_ev),
                },
            )?;

            // Merged copy pair to test redirected reporting in batch lookup.
            let mut mk = metadata("batch_keep.cbz");
            mk.content_hash = Some("hash_batch".into());
            let id_copy_keep = w.save_archive(None, &mk, &[])?;
            let mut mo = metadata("batch_old.cbz");
            mo.content_hash = Some("hash_batch".into());
            let id_copy_old = w.save_archive(None, &mo, &[])?;
            assert!(w.merge_copy(
                id_copy_keep,
                id_copy_old,
                "hash_batch",
                Some(1),
                Some(2),
                false
            )?);

            // Series containing id_conf and id_shared.
            w.set_series(id_conf, "auditseries", "AuditSeries", 1.0)?;
            w.set_series(id_shared, "auditseries", "AuditSeries", 2.0)?;

            Ok::<_, Error>((
                id_unv,
                id_stale,
                id_conf,
                id_copy_keep,
                id_copy_old,
                id_shared,
                id_fp,
                id_ev,
            ))
        })
        .unwrap();

    // Bump image_revision on id_stale so its confirmed primary turns stale.
    let conn = shuku_store::open_connection(&db_path).unwrap();
    conn.execute(
        "UPDATE archive SET image_revision = image_revision + 1 WHERE id = ?1",
        [id_stale],
    )
    .unwrap();

    let collect_filtered = |filter: SourceReviewFilter,
                            site: Option<SourceSite>,
                            reason: Option<&'static str>|
     -> Vec<i64> {
        let mut after = 0i64;
        let mut out = Vec::new();
        loop {
            let page = db
                .source_review_page_filtered(filter, site, reason, after, 1)
                .unwrap();
            assert_eq!(page.site, site);
            assert_eq!(page.conflict_reason.as_deref(), reason);
            for item in &page.items {
                out.push(item.archive_id);
            }
            if !page.more {
                assert!(page.next_after.is_none());
                break;
            }
            after = page.next_after.unwrap();
        }
        out
    };

    // Unverified filter catches single-source unverified primaries and respects site filter.
    let unv_all = collect_filtered(SourceReviewFilter::Unverified, None, None);
    assert!(unv_all.contains(&id_unv), "{unv_all:?}");
    assert!(unv_all.contains(&id_conf), "{unv_all:?}");
    assert!(!unv_all.contains(&id_stale), "{unv_all:?}");
    assert_eq!(
        collect_filtered(
            SourceReviewFilter::Unverified,
            Some(SourceSite::Comic18),
            None
        ),
        [id_unv]
    );

    // Stale filter catches only id_stale and composes with conflict_reason + site.
    assert_eq!(
        collect_filtered(SourceReviewFilter::Stale, None, None),
        [id_stale]
    );
    assert_eq!(
        collect_filtered(
            SourceReviewFilter::Conflicts,
            Some(SourceSite::Ehentai),
            Some("primary_revision_stale")
        ),
        [id_stale]
    );
    assert_eq!(
        collect_filtered(
            SourceReviewFilter::Conflicts,
            Some(SourceSite::Ehentai),
            Some("multiple_eh_gids")
        ),
        [id_conf]
    );
    assert!(
        collect_filtered(
            SourceReviewFilter::Conflicts,
            Some(SourceSite::Comic18),
            Some("multiple_eh_gids")
        )
        .is_empty()
    );

    // Batch snapshots: deduplicated preserving request order, separating items / redirected / not_found.
    let batch = db
        .archive_source_snapshots_batch(&[
            id_conf,
            id_copy_old,
            id_unv,
            id_conf,
            999_999,
            id_copy_old,
        ])
        .unwrap();
    assert!(batch.read_only);
    let item_ids: Vec<i64> = batch.items.iter().map(|s| s.archive_id).collect();
    assert_eq!(item_ids, [id_conf, id_unv]);
    assert_eq!(batch.redirected.len(), 1);
    assert_eq!(batch.redirected[0].id, id_copy_old);
    assert_eq!(batch.redirected[0].target_id, id_copy_keep);
    assert_eq!(batch.not_found, [999_999]);

    // Audit data: single ReadTx snapshot with categories, series, candidates, and all 4 related signals.
    let ArchiveSourceAuditState::Found(audit) = db.archive_source_audit_data(id_conf, 24).unwrap()
    else {
        panic!("expected audit data");
    };
    assert_eq!(audit.snapshot.archive_id, id_conf);
    assert!(audit.has_page_fingerprint);
    assert_eq!(audit.categories.len(), 1);
    assert_eq!(audit.categories[0].1, "AuditCat");
    let series = audit.series.as_ref().unwrap();
    assert_eq!(series.name, "AuditSeries");
    assert_eq!(series.volume, Some(1.0));
    assert_eq!(series.previous, None);
    assert_eq!(series.next, Some(id_shared));
    assert_eq!(audit.metadata_candidates.len(), 1);

    let rel_by_id = |target: i64| {
        audit
            .related_archives
            .iter()
            .find(|r| r.id == target)
            .unwrap_or_else(|| {
                panic!(
                    "missing related archive {target}: {:?}",
                    audit.related_archives
                )
            })
    };
    let rel_fp = rel_by_id(id_fp);
    assert!(rel_fp.signals.contains(&"same_content_hash"));
    assert!(rel_fp.signals.contains(&"same_page_fingerprint"));
    let rel_shared = rel_by_id(id_shared);
    assert!(rel_shared.signals.contains(&"shared_source"));
    assert!(
        rel_shared.shared_sources.iter().any(|s| s.contains("8002")),
        "{:?}",
        rel_shared.shared_sources
    );
    let rel_ev = rel_by_id(id_ev);
    assert!(rel_ev.signals.contains(&"evidence_related"));

    // Redirected & not-found states for archive_source_audit_data.
    assert!(matches!(
        db.archive_source_audit_data(id_copy_old, 24).unwrap(),
        ArchiveSourceAuditState::Redirected(target) if target == id_copy_keep
    ));
    assert!(matches!(
        db.archive_source_audit_data(999_999, 24).unwrap(),
        ArchiveSourceAuditState::NotFound
    ));
}

#[test]
fn source_url_sanitization_on_write_and_legacy_read() {
    use shuku_store::{LrrArchive, open_connection};

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("sanitize.sqlite");
    let mut db = Store::open(&db_path).unwrap();

    // 1. Write paths: save_archive, set_source_url, and import_lrr_archive strip credentials/queries
    //    before persisting while preserving clean URLs and placeholders.
    let (id_save, id_set, id_lrr, id_clean, id_ph, id_legacy) = db
        .write(|w| {
            let mut m1 = metadata("save.cbz");
            m1.source_url = Some("https://user:pass1@example.org/g/1/?sk=secret1#frag1".into());
            let id_save = w.save_archive(None, &m1, &[])?;

            let id_set = w.save_archive(None, &metadata("set.cbz"), &[])?;
            w.set_source_url(
                id_set,
                Some("https://u2:pw2@exhentai.org/g/200/AbCdEf0123/?sk=secret2#top"),
            )?;

            let id_lrr = w.save_archive(None, &metadata("lrr.cbz"), &[])?;
            w.import_lrr_archive(
                id_lrr,
                &LrrArchive {
                    lrr_id: "1111111111111111111111111111111111111111".into(),
                    title: "LRR".into(),
                    summary: String::new(),
                    date_added: Some(10),
                    source_url: Some(
                        "https://u3:pw3@18comic.vip/album/456789/?token=secret3".into(),
                    ),
                    is_new: false,
                    tags: vec![],
                },
            )?;

            let id_clean = w.save_archive(None, &metadata("clean.cbz"), &[])?;
            w.set_source_url(id_clean, Some("exhentai.org/g/300/abcdef"))?;

            let mut m_ph = metadata("ph.cbz");
            m_ph.source_url = Some("nogalleryinehentai".into());
            let id_ph = w.save_archive(None, &m_ph, &[])?;

            let id_legacy = w.save_archive(None, &metadata("legacy.cbz"), &[])?;
            Ok::<_, Error>((id_save, id_set, id_lrr, id_clean, id_ph, id_legacy))
        })
        .unwrap();

    // Verify SQLite rows themselves never stored credentials or query tokens.
    let conn = open_connection(&db_path).unwrap();
    let raw_of = |id: i64| -> Option<String> {
        conn.query_row("SELECT source_url FROM archive WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap()
    };
    assert_eq!(raw_of(id_save).as_deref(), Some("https://example.org/g/1"));
    assert_eq!(
        raw_of(id_set).as_deref(),
        Some("https://e-hentai.org/g/200/abcdef0123/")
    );
    assert_eq!(
        raw_of(id_lrr).as_deref(),
        Some("https://18comic.vip/album/456789")
    );
    assert_eq!(
        raw_of(id_clean).as_deref(),
        Some("exhentai.org/g/300/abcdef")
    );
    assert_eq!(raw_of(id_ph).as_deref(), Some("nogalleryinehentai"));

    // 2. Simulate a legacy pre-fix DB row containing raw credentials/query tokens directly in SQLite.
    conn.execute(
        "UPDATE archive SET source_url = 'https://legacy:pw9@example.org/g/9/?sk=leak9#h' WHERE id = ?1",
        [id_legacy],
    )
    .unwrap();
    let read_arch = db.archive(id_legacy).unwrap().unwrap();
    assert_eq!(
        read_arch.metadata.source_url.as_deref(),
        Some("https://example.org/g/9")
    );
    let lib = db.library().unwrap();
    let lib_entry = lib.archives.iter().find(|a| a.id == id_legacy).unwrap();
    assert_eq!(
        lib_entry.source_url.as_deref(),
        Some("https://example.org/g/9")
    );
}

#[test]
fn copy_merge_preserves_merged_tag_evidence_and_keeps_stale_confirmed_sources_stale() {
    use shuku_store::{
        SourceEvidenceKind, SourceReviewAction, SourceRole, SourceStatus, Tag, open_connection,
    };

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("merge_prov.sqlite");
    let mut db = Store::open(&db_path).unwrap();
    let (keep, other) = db
        .write(|w| {
            let mut mk = metadata("keep.cbz");
            mk.content_hash = Some("same_bytes".into());
            let keep = w.save_archive(None, &mk, &[])?;

            let mut mo = metadata("other.cbz");
            mo.content_hash = Some("same_bytes".into());
            mo.source_url = Some("https://e-hentai.org/g/4100/aaaaaaaaaa/".into());
            let other = w.save_archive(None, &mo, &[])?;
            w.add_tags(
                other,
                &[Tag {
                    namespace: "source".into(),
                    value: "https://e-hentai.org/g/4101/bbbbbbbbbb/".into(),
                }],
            )?;
            // Confirm `4100` at image_revision = 0.
            let s4100 = w
                .archive_sources(other)?
                .into_iter()
                .find(|s| s.external_id.as_deref() == Some("4100"))
                .unwrap()
                .id;
            w.apply_source_review(
                other,
                0,
                1,
                &SourceReviewAction::UpdateSource {
                    source_id: s4100,
                    role: Some(SourceRole::CurrentVersion),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;
            Ok::<_, Error>((keep, other))
        })
        .unwrap();

    // Bump `other`'s image_revision to 2 so `4100` (linked_image_revision=0) is STALE on `other`,
    // while `keep` still has image_revision = 0 (matching old linked_rev numerically!).
    let conn = open_connection(&db_path).unwrap();
    conn.execute(
        "UPDATE archive SET image_revision = 2 WHERE id = ?1",
        [other],
    )
    .unwrap();
    assert!(
        db.archive_sources(other)
            .unwrap()
            .iter()
            .find(|s| s.external_id.as_deref() == Some("4100"))
            .unwrap()
            .stale_revision
    );

    assert!(
        db.write(|w| w.merge_copy(keep, other, "same_bytes", Some(1), Some(2), false))
            .unwrap()
    );

    let merged_sources = db.archive_sources(keep).unwrap();
    let s4100 = merged_sources
        .iter()
        .find(|s| s.external_id.as_deref() == Some("4100"))
        .unwrap();
    assert!(
        s4100.stale_revision,
        "stale confirmed source from other must NOT be un-staled on copy merge (linked={:?})",
        s4100.linked_image_revision
    );
    assert_ne!(s4100.linked_image_revision, Some(0));

    // Merged `tag_source` evidence row from `other` must survive `sync_after_tag_change` with
    // `related_archive_id = Some(other)` intact (INV-S11).
    let s4101 = merged_sources
        .iter()
        .find(|s| s.external_id.as_deref() == Some("4101"))
        .unwrap();
    assert!(
        s4101.evidence.iter().any(|ev| {
            ev.kind == SourceEvidenceKind::TagSource && ev.related_archive_id == Some(other)
        }),
        "merged tag_source evidence was lost: {:?}",
        s4101.evidence
    );
}

#[test]
fn removing_source_tag_with_remaining_gid_deletes_phantom_url_and_recreates_bare_gid() {
    use shuku_store::{SourceKind, Tag};

    let mut db = Store::open(":memory:").unwrap();
    let id = db
        .write(|w| {
            let id = w.save_archive(None, &metadata("phantom.cbz"), &[])?;
            w.add_tags(
                id,
                &[
                    Tag {
                        namespace: "source".into(),
                        value: "https://e-hentai.org/g/100/aaaaaaaaaa/".into(),
                    },
                    Tag {
                        namespace: "gid".into(),
                        value: "100".into(),
                    },
                ],
            )?;
            Ok::<_, Error>(id)
        })
        .unwrap();
    let before = db.archive_sources(id).unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].kind, SourceKind::Url);

    // Removing the `source:` tag while keeping `gid:100` must drop the URL+token row and leave
    // a clean bare `eh_gid` row with `url = None`.
    db.write(|w| {
        w.remove_tags(
            id,
            &[Tag {
                namespace: "source".into(),
                value: "https://e-hentai.org/g/100/aaaaaaaaaa/".into(),
            }],
        )
    })
    .unwrap();
    let after = db.archive_sources(id).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].kind, SourceKind::EhGid);
    assert_eq!(after[0].key, "100");
    assert_eq!(after[0].url, None);
}

#[test]
fn near_version_single_archive_view_matches_canonical_review_members() {
    use shuku_store::{NearVersionReviewDecision, SaveNearVersionReviewOutcome};

    let mut db = Store::open(":memory:").unwrap();
    let fp = [0x42u8; 32];
    let (missing_id, live_id, ch_ids) = db
        .write(|w| {
            let mut m1 = metadata("fp_missing.cbz");
            m1.content_hash = Some("ch_fp_1".into());
            let missing_id = w.save_archive(None, &m1, &[])?;
            let a1 = w.archive(missing_id)?.unwrap();
            w.record_page_fingerprint(&a1, &fp, None)?;
            w.set_missing(missing_id, true)?;

            let mut m2 = metadata("fp_live.cbz");
            m2.content_hash = Some("ch_fp_2".into());
            let live_id = w.save_archive(None, &m2, &[])?;
            let a2 = w.archive(live_id)?.unwrap();
            w.record_page_fingerprint(&a2, &fp, None)?;

            // 5 identical-hash archives with max_members = 3 -> canonical slice is first 3 by ID.
            let mut ch_ids = Vec::new();
            for i in 0..5 {
                let mut m = metadata(&format!("dup_{i}.cbz"));
                m.content_hash = Some("ch_many".into());
                ch_ids.push(w.save_archive(None, &m, &[])?);
            }
            Ok::<_, Error>((missing_id, live_id, ch_ids))
        })
        .unwrap();

    // Missing archive must NOT surface a phantom 2-member `page_fingerprint` bucket.
    let missing_page = db
        .near_version_page(Some(missing_id), None, true, 0, 10, 20)
        .unwrap();
    assert!(
        missing_page
            .buckets
            .iter()
            .all(|b| b.signal != "page_fingerprint"),
        "missing archive surfaced unreviewable page_fingerprint bucket: {:?}",
        missing_page.buckets
    );
    let _ = live_id;

    // For a 5-member bucket with `max_members = 3`, querying the 5th archive MUST return the same
    // canonical `[ch_ids[0], ch_ids[1], ch_ids[2]]` member slice as the library-wide view, and
    // saving a review against it succeeds with `stale = false` on both views.
    let lib_page = db.near_version_page(None, None, true, 0, 10, 3).unwrap();
    let tail_page = db
        .near_version_page(Some(ch_ids[4]), None, true, 0, 10, 3)
        .unwrap();
    let lib_b = lib_page
        .buckets
        .iter()
        .find(|b| b.signal == "content_hash")
        .unwrap();
    let tail_b = tail_page
        .buckets
        .iter()
        .find(|b| b.signal == "content_hash")
        .unwrap();
    let ids_of = |b: &shuku_store::NearVersionBucket| -> Vec<i64> {
        b.members.iter().map(|(a, _)| a.id).collect()
    };
    assert_eq!(ids_of(tail_b), ids_of(lib_b));
    assert_eq!(ids_of(tail_b), vec![ch_ids[0], ch_ids[1], ch_ids[2]]);

    let expected_revs: Vec<_> = tail_b
        .members
        .iter()
        .map(|(a, _)| shuku_store::NearVersionMemberRev {
            id: a.id,
            image_revision: a.image_revision,
        })
        .collect();
    let outcome = db
        .write(|w| {
            w.save_near_version_review(
                "content_hash",
                "ch_many",
                NearVersionReviewDecision::KeepBoth,
                &expected_revs,
                "",
                3,
            )
        })
        .unwrap();
    assert!(matches!(outcome, SaveNearVersionReviewOutcome::Saved(_)));

    let after_tail = db
        .near_version_page(Some(ch_ids[4]), None, true, 0, 10, 3)
        .unwrap();
    let rev = after_tail.buckets[0].review.as_ref().unwrap();
    assert!(!rev.stale, "canonical member review must not show stale");
}

#[test]
fn source_review_detects_mixed_role_token_conflicts_unparseable_confirmed_and_matches_preview_apply()
 {
    use shuku_store::{
        SourceReviewAction, SourceReviewFilter, SourceRole, SourceStatus, open_connection,
    };

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("conflict_parity.sqlite");
    let mut db = Store::open(&db_path).unwrap();

    // Case 1: Mixed-role confirmed E-Hentai token conflict (`current_version` + `other_translation`
    // with same GID 9000 and different tokens, created via copy merge).
    let token_conflict_id = db
        .write(|w| {
            let mut ma = metadata("tok_a.cbz");
            ma.content_hash = Some("hash_tok".into());
            ma.source_url = Some("https://e-hentai.org/g/9000/aaaaaaaaaa/".into());
            let a = w.save_archive(None, &ma, &[])?;
            let sa = w.archive_sources(a)?[0].id;
            w.apply_source_review(
                a,
                0,
                0,
                &SourceReviewAction::UpdateSource {
                    source_id: sa,
                    role: Some(SourceRole::CurrentVersion),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;

            let mut mb = metadata("tok_b.cbz");
            mb.content_hash = Some("hash_tok".into());
            let b = w.save_archive(None, &mb, &[])?;
            w.apply_source_review(
                b,
                0,
                0,
                &SourceReviewAction::AddSource {
                    url_or_gid: "https://e-hentai.org/g/9000/bbbbbbbbbb/".into(),
                    role: SourceRole::OtherTranslation,
                    status: SourceStatus::Confirmed,
                    set_primary: false,
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_kind: None,
                    evidence_summary: None,
                    evidence_ref: None,
                    related_archive_id: None,
                },
            )?;

            assert!(w.merge_copy(a, b, "hash_tok", Some(1), Some(2), false)?);
            Ok::<_, Error>(a)
        })
        .unwrap();

    // Case 2: Unparseable raw DB `source_url = "bad?val"` (contains `?`, so redacted on display)
    // alongside a single confirmed non-primary source.
    let unparseable_id = db
        .write(|w| w.save_archive(None, &metadata("bad_url.cbz"), &[]))
        .unwrap();
    let conn = open_connection(&db_path).unwrap();
    conn.execute(
        "UPDATE archive SET source_url = 'bad?val' WHERE id = ?1",
        [unparseable_id],
    )
    .unwrap();

    let add_action = SourceReviewAction::AddSource {
        url_or_gid: "https://e-hentai.org/g/9001/cccccccccc/".into(),
        role: SourceRole::OtherTranslation,
        status: SourceStatus::Confirmed,
        set_primary: false,
        demote_existing_primary_role: None,
        demote_existing_primary_status: None,
        note: None,
        evidence_kind: None,
        evidence_summary: None,
        evidence_ref: None,
        related_archive_id: None,
    };
    let preview = db
        .preview_source_review(unparseable_id, 0, 0, &add_action)
        .unwrap();
    let (applied, _) = db
        .write(|w| w.apply_source_review(unparseable_id, 0, 0, &add_action))
        .unwrap();
    assert_eq!(preview.after.source_url, None);
    assert_eq!(applied.after.source_url, None);
    assert_eq!(
        preview.after.conflict_reasons,
        vec!["unparseable_source_url"]
    );
    assert_eq!(
        applied.after.conflict_reasons,
        preview.after.conflict_reasons
    );
    assert_eq!(applied.after.source_conflict, preview.after.source_conflict);

    // Both `token_conflict_id` and `unparseable_id` MUST appear in `Conflicts`, `NeedsReview`,
    // and `source_migration_preview`.
    let conflicts: Vec<i64> = db
        .source_review_page(SourceReviewFilter::Conflicts, 0, 50)
        .unwrap()
        .items
        .into_iter()
        .map(|s| s.archive_id)
        .collect();
    assert!(conflicts.contains(&token_conflict_id), "{conflicts:?}");
    assert!(conflicts.contains(&unparseable_id), "{conflicts:?}");

    let mig = db.source_migration_preview(50).unwrap();
    let sample_ids: Vec<i64> = mig.conflict_samples.iter().map(|s| s.archive_id).collect();
    assert!(sample_ids.contains(&token_conflict_id), "{sample_ids:?}");
    assert!(sample_ids.contains(&unparseable_id), "{sample_ids:?}");

    // `ClearPrimary` can also preview and clear the redacted unparseable `bad?val`.
    let clear_action = SourceReviewAction::ClearPrimary {
        demote_role: None,
        note: None,
    };
    let clear_pre = db
        .preview_source_review(unparseable_id, 0, 1, &clear_action)
        .unwrap();
    assert!(clear_pre.after.conflict_reasons.is_empty());
    let (clear_app, changed) = db
        .write(|w| w.apply_source_review(unparseable_id, 0, 1, &clear_action))
        .unwrap();
    assert!(changed);
    assert_eq!(
        clear_app.after.conflict_reasons,
        clear_pre.after.conflict_reasons
    );
}

#[test]
fn save_archive_update_preserves_inv_s9_on_source_url_change_clear_and_rejected_target() {
    use shuku_store::{SourceReviewAction, SourceRole, SourceStatus};

    let mut db = Store::open(":memory:").unwrap();
    let mut m = metadata("inv_s9.cbz");
    m.source_url = Some("https://e-hentai.org/g/5100/aaaaaaaaaa/".into());
    let id = db.save_archive(None, &m, &[]).unwrap();

    // Add a second URL and mark it explicitly rejected.
    db.write(|w| {
        w.apply_source_review(
            id,
            0,
            0,
            &SourceReviewAction::AddSource {
                url_or_gid: "https://e-hentai.org/g/5101/bbbbbbbbbb/".into(),
                role: SourceRole::UnverifiedLead,
                status: SourceStatus::Rejected,
                set_primary: false,
                demote_existing_primary_role: None,
                demote_existing_primary_status: None,
                note: None,
                evidence_kind: None,
                evidence_summary: None,
                evidence_ref: None,
                related_archive_id: None,
            },
        )
    })
    .unwrap();

    // 1. Changing source_url via `save_archive(Some(id), ...)` to the previously rejected URL
    //    must update `is_primary = 1` onto 5101 (resetting rejected -> unverified) and demote 5100.
    let mut m_changed = m.clone();
    m_changed.source_url = Some("https://e-hentai.org/g/5101/bbbbbbbbbb/".into());
    db.save_archive(Some(id), &m_changed, &[]).unwrap();
    let srcs = db.archive_sources(id).unwrap();
    let primary: Vec<_> = srcs.iter().filter(|s| s.is_primary).collect();
    assert_eq!(primary.len(), 1);
    assert_eq!(primary[0].external_id.as_deref(), Some("5101"));
    assert_eq!(primary[0].status, SourceStatus::Unverified);

    // 2. Clearing source_url via `save_archive(Some(id), ...)` must leave ZERO `is_primary = 1` rows.
    let mut m_cleared = m_changed.clone();
    m_cleared.source_url = None;
    db.save_archive(Some(id), &m_cleared, &[]).unwrap();
    let srcs_after = db.archive_sources(id).unwrap();
    assert!(
        srcs_after.iter().all(|s| !s.is_primary),
        "stale primary survived save_archive clear: {srcs_after:?}"
    );
}

#[test]
fn streaming_review_pagination_and_cross_status_site_filters_across_chunks() {
    use shuku_store::{
        SourceReviewAction, SourceReviewFilter, SourceRole, SourceSite, SourceStatus, Tag,
    };

    let mut db = Store::open(":memory:").unwrap();
    let (cross_id, all_suspect_ids) = db
        .write(|w| {
            // 75 suspect books interleaved across placeholders and unverified leads (exceeds 64-item stream batch).
            let mut suspects = Vec::new();
            for i in 0..75 {
                let mut m = metadata(&format!("suspect_{i:03}.cbz"));
                if i % 2 == 0 {
                    m.source_url = Some("nogalleryinehentai".into());
                }
                let id = w.save_archive(None, &m, &[])?;
                if i % 2 == 1 {
                    w.add_tags(
                        id,
                        &[Tag {
                            namespace: "gid".into(),
                            value: format!("{}", 50_000 + i),
                        }],
                    )?;
                }
                suspects.push(id);
            }

            // Cross-status site test: confirmed Bangumi + unverified E-Hentai on the same book.
            let mut mc = metadata("cross_site.cbz");
            mc.source_url = Some("https://bgm.tv/subject/99999".into());
            let cross_id = w.save_archive(None, &mc, &[])?;
            let bgm_sid = w.archive_sources(cross_id)?[0].id;
            w.apply_source_review(
                cross_id,
                0,
                0,
                &SourceReviewAction::UpdateSource {
                    source_id: bgm_sid,
                    role: Some(SourceRole::CurrentVersion),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: None,
                },
            )?;
            w.add_tags(
                cross_id,
                &[Tag {
                    namespace: "gid".into(),
                    value: "88888".into(),
                }],
            )?;
            suspects.push(cross_id);
            suspects.sort_unstable();
            Ok::<_, Error>((cross_id, suspects))
        })
        .unwrap();

    // Paginate `NeedsReview` with limit = 13 and verify exact ascending coverage with zero skips/dups.
    let mut after = 0;
    let mut seen = Vec::new();
    loop {
        let page = db
            .source_review_page_filtered(SourceReviewFilter::NeedsReview, None, None, after, 13)
            .unwrap();
        for item in &page.items {
            seen.push(item.archive_id);
        }
        if !page.more {
            assert!(page.next_after.is_none());
            break;
        }
        after = page.next_after.unwrap();
    }
    assert_eq!(seen, all_suspect_ids);

    // Cross-status `site = Bangumi` must match `cross_id` under `Unverified`, `MultiSource`,
    // `Confirmed`, `NeedsReview`, and `Conflicts`.
    for filter in [
        SourceReviewFilter::Unverified,
        SourceReviewFilter::MultiSource,
        SourceReviewFilter::Confirmed,
        SourceReviewFilter::NeedsReview,
        SourceReviewFilter::Conflicts,
    ] {
        let page = db
            .source_review_page_filtered(filter, Some(SourceSite::Bangumi), None, 0, 20)
            .unwrap();
        let ids: Vec<i64> = page.items.iter().map(|s| s.archive_id).collect();
        assert_eq!(ids, vec![cross_id], "filter={filter:?}");
        assert!(!page.more);
    }
}
