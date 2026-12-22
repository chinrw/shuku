use super::prop::{metadata, pages, save, tag};
use shuku_index::{ArchiveRecord, Index, Query, Sort, Term};
use shuku_store::{Error, Store};

#[test]
fn exports_index_records_with_and_without_tags() {
    let mut store = Store::open(":memory:").unwrap();
    assert!(store.library().unwrap().index_records().next().is_none());
    let first = save(&mut store, "first.cbz", &pages());
    let second = save(&mut store, "second.cbz", &[]);
    store
        .write(|w| w.set_source_url(second, Some("example.org/book")))
        .unwrap();
    store
        .replace_tags(first, &[tag("Artist", "ÄLPHA,\nBeta"), tag("", "独立")])
        .unwrap();
    let lib = store.library().unwrap();
    let records: Vec<_> = lib.index_records().collect();
    assert_eq!(
        records,
        vec![
            ArchiveRecord {
                id: first,
                title: "漫画 10".into(),
                date_added: 1_700_000_000,
                tags: vec!["artist:älpha,\nbeta".into(), "独立".into()],
                page_count: 2,
                is_new: true,
                has_source: false,
                series: None,
                edition_group: None,
            },
            ArchiveRecord {
                id: second,
                title: "漫画 10".into(),
                date_added: 1_700_000_000,
                tags: Vec::new(),
                page_count: 0,
                is_new: true,
                has_source: true,
                series: None,
                edition_group: None,
            },
        ]
    );
    let q = Query::default();
    assert_eq!(
        lib.build_index().unwrap().search(&q).unwrap(),
        Index::build(records).unwrap().search(&q).unwrap()
    );
}

#[test]
fn ten_thousand_archives_with_ten_tags_build_the_same_index() {
    let mut store = Store::open(":memory:").unwrap();
    let mut direct_records = Vec::with_capacity(10_000);
    store
        .write(|w| {
            for n in 0..10_000 {
                let mut a = metadata(&format!("{n}.cbz"));
                a.title = format!("漫画 {}", 10_000 - n);
                a.date_added = i64::from(n % 19);
                let id = w.save_archive(None, &a, &[])?;
                let mut tags = vec![
                    tag("Artist", &format!("Name{}", n % 127)),
                    tag("language", if n % 2 == 0 { "日本語" } else { "中文" }),
                    tag("group", &format!("G{}", n % 31)),
                ];
                for slot in 0..7 {
                    tags.push(tag("", &format!("Topic{slot}-{}", (n * (slot + 3)) % 97)));
                }
                w.replace_tags(id, &tags)?;
                let raw_tags = tags
                    .iter()
                    .map(|t| {
                        if t.namespace.is_empty() {
                            t.value.clone()
                        } else {
                            format!("{}:{}", t.namespace, t.value)
                        }
                    })
                    .collect();
                direct_records.push(ArchiveRecord {
                    id,
                    title: a.title,
                    date_added: a.date_added,
                    tags: raw_tags,
                    ..Default::default()
                });
            }
            Ok::<_, Error>(())
        })
        .unwrap();

    let lib = store.library().unwrap();
    let exported: Vec<_> = lib.index_records().collect();
    assert_eq!(exported.len(), 10_000);
    for (act, exp) in exported.iter().zip(&direct_records) {
        assert_eq!(
            (act.id, &act.title, act.date_added),
            (exp.id, &exp.title, exp.date_added)
        );
        let mut a_tags = act.tags.clone();
        let mut e_tags: Vec<_> = exp.tags.iter().map(|t| t.to_lowercase()).collect();
        a_tags.sort();
        e_tags.sort();
        assert_eq!(a_tags, e_tags);
    }

    let direct = Index::build(direct_records).unwrap();
    let from_store = Index::build(exported).unwrap();
    let from_dense = lib.build_index().unwrap();
    let conditions = [
        (vec![], vec![]),
        (vec![Term::Tag("ARTIST:NAME42".into())], vec![]),
        (vec![Term::TagPrefix("artist:name1".into())], vec![]),
        (vec![Term::TagContains("TOPIC3-".into())], vec![]),
        (vec![Term::TitleContains("漫画 10".into())], vec![]),
        (vec![], vec![Term::Tag("language:中文".into())]),
        (
            vec![
                Term::Tag("language:中文".into()),
                Term::Tag("language:日本語".into()),
            ],
            vec![],
        ),
        (
            vec![
                Term::Tag("group:g0".into()),
                Term::TagPrefix("artist:name".into()),
            ],
            vec![Term::TagContains("topic1-2".into())],
        ),
        (vec![Term::Tag("missing".into())], vec![]),
    ];
    for sort in [Sort::Title, Sort::DateAddedNewest] {
        for (include, exclude) in &conditions {
            let mut q = Query {
                include: include.clone(),
                exclude: exclude.clone(),
                sort: sort.clone(),
                limit: 37,
                ..Query::default()
            };
            loop {
                let exp = direct.search(&q).unwrap();
                assert_eq!(from_store.search(&q).unwrap(), exp, "{q:?}");
                assert_eq!(from_dense.search(&q).unwrap(), exp, "{q:?}");
                let Some(next) = exp.next_after else { break };
                q.after = Some(next);
            }
        }
    }
}
