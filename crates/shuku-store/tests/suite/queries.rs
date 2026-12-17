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
