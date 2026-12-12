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
