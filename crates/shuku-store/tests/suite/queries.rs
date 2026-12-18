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
