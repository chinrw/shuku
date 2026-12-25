use shuku_index::{
    ArchiveRecord, BuildError, Comparison, DenseArchive, Index, Query, SearchError, Sort, Term,
};
use std::collections::BTreeSet;

use crate::{counts, query, record, sample_library, tagged, volume};

fn ids(index: &Index, q: &Query) -> Vec<i64> {
    index.search(q).unwrap().ids
}

#[test]
fn search_filters_pagination_any_and_dense() {
    let index = sample_library();
    let cases = [
        (Query::default(), vec![5, 3, 4, 2, 1]),
        (query(vec![Term::Tag("artist:alpha".into())]), vec![2, 1]),
        (query(vec![Term::Tag("Language:English".into())]), vec![5]),
        (query(vec![Term::TitleContains("SUMMER".into())]), vec![3]),
        (
            query(vec![
                Term::Tag("language:japanese".into()),
                Term::Tag("female:glasses".into()),
            ]),
            vec![1],
        ),
        (
            query(vec![
                Term::Tag("language:japanese".into()),
                Term::Tag("language:chinese".into()),
            ]),
            vec![],
        ),
        (
            Query {
                include: vec![Term::Tag("female:glasses".into())],
                exclude: vec![Term::Tag("language:chinese".into())],
                ..Query::default()
            },
            vec![1],
        ),
        (query(vec![Term::Tag("parody:none".into())]), vec![]),
        (
            Query {
                exclude: vec![Term::Tag("parody:none".into())],
                ..Query::default()
            },
            vec![5, 3, 4, 2, 1],
        ),
        (
            query(vec![Term::TagPrefix("artist:alpha".into())]),
            vec![4, 2, 1],
        ),
        (query(vec![Term::TagContains("glass".into())]), vec![3, 1]),
        (query(vec![Term::TitleContains("妹妹".into())]), vec![4]),
        (query(vec![Term::TitleContains("少女".into())]), vec![2, 1]),
        (
            Query {
                sort: Sort::DateAddedNewest,
                ..Query::default()
            },
            vec![5, 4, 1, 3, 2],
        ),
    ];
    for (q, expected) in cases {
        let res = index.search(&q).unwrap();
        assert_eq!(
            (res.ids, res.total),
            (expected.clone(), expected.len() as u64),
            "{q:?}"
        );
    }

    // 游标分页、offset 分页、稀疏分页、limit == 0（INV-I7）与非法游标。
    let p1 = index
        .search(&Query {
            limit: 2,
            ..Query::default()
        })
        .unwrap();
    let p2 = index
        .search(&Query {
            limit: 2,
            after: p1.next_after,
            ..Query::default()
        })
        .unwrap();
    let p3 = index
        .search(&Query {
            limit: 2,
            after: p2.next_after,
            ..Query::default()
        })
        .unwrap();
    assert_eq!(
        (p1.ids, p2.ids, p3.ids, p3.next_after, p3.total),
        (vec![5, 3], vec![4, 2], vec![1], None, 5)
    );

    let sparse = Query {
        include: vec![Term::Tag("artist:alpha".into())],
        sort: Sort::DateAddedNewest,
        limit: 1,
        ..Query::default()
    };
    let s1 = index.search(&sparse).unwrap();
    let s2 = index
        .search(&Query {
            after: s1.next_after,
            ..sparse
        })
        .unwrap();
    assert_eq!((s1.ids, s2.ids), (vec![1], vec![2]));

    let at = |offset| {
        index
            .search(&Query {
                limit: 2,
                offset,
                ..Query::default()
            })
            .unwrap()
    };
    assert_eq!(
        (
            at(0).ids,
            at(2).ids,
            at(2).next_after,
            at(4).ids,
            at(4).next_after,
            at(10).ids,
            at(10).total
        ),
        (vec![5, 3], vec![4, 2], Some(2), vec![1], None, vec![], 5)
    );

    let zero = index
        .search(&Query {
            limit: 0,
            ..Query::default()
        })
        .unwrap();
    assert_eq!((zero.ids, zero.total, zero.next_after), (vec![], 5, None));
    assert_eq!(
        index.search(&Query {
            after: Some(99),
            limit: 0,
            ..Query::default()
        }),
        Err(SearchError::UnknownCursor(99))
    );

    // Term::Any 组合。
    let any_idx = Index::build(vec![
        record(1, "A summer", 1, &["season:summer", "language:ja"]),
        record(2, "B winter", 2, &["season:summer", "language:en"]),
        record(3, "C summer", 3, &["language:ja"]),
        record(4, "D winter", 4, &["language:ja"]),
    ])
    .unwrap();
    let any = Term::Any(vec![
        Term::TagContains("SUMMER".into()),
        Term::TitleContains("summer".into()),
    ]);
    for (inc, exc, exp) in [
        (vec![any.clone()], vec![], vec![1, 2, 3]),
        (
            vec![any.clone(), Term::Tag("language:ja".into())],
            vec![],
            vec![1, 3],
        ),
        (vec![], vec![any.clone()], vec![4]),
        (
            vec![Term::Tag("language:ja".into())],
            vec![any.clone()],
            vec![4],
        ),
        (vec![Term::Any(vec![])], vec![], vec![]),
        (vec![], vec![Term::Any(vec![])], vec![1, 2, 3, 4]),
        (
            vec![Term::Any(vec![any, Term::Tag("missing".into())])],
            vec![],
            vec![1, 2, 3],
        ),
    ] {
        let res = any_idx
            .search(&Query {
                include: inc,
                exclude: exc,
                ..Query::default()
            })
            .unwrap();
        assert_eq!((res.ids, res.total), (exp.clone(), exp.len() as u64));
    }

    // 重复 ID、命名空间自然序、random、build_from_dense 边界与重复枢轴/换行/Unicode 大小写。
    assert_eq!(
        Index::build(vec![record(1, "a", 0, &[]), record(1, "b", 0, &[])]).err(),
        Some(BuildError::DuplicateId(1))
    );
    let ns_idx = Index::build(vec![
        record(1, "a", 0, &["artist:unit2", "artist:unit10"]),
        record(2, "b", 0, &["artist:unit3"]),
        record(3, "c", 0, &[]),
    ])
    .unwrap();
    assert_eq!(
        ids(
            &ns_idx,
            &Query {
                sort: Sort::Namespace("artist".into()),
                ..Query::default()
            }
        ),
        [1, 2, 3]
    );

    let r_idx = Index::build(vec![
        record(1, "a", 0, &["artist:alpha"]),
        record(2, "b", 0, &["artist:beta"]),
        record(3, "c", 0, &["artist:alpha"]),
    ])
    .unwrap();
    let alpha = query(vec![Term::Tag("artist:alpha".into())]);
    assert_eq!(
        (0..20)
            .filter_map(|s| r_idx.random(&alpha, s))
            .collect::<BTreeSet<_>>(),
        [1, 3].into()
    );
    assert_eq!(r_idx.random(&query(vec![Term::Tag("x".into())]), 7), None);

    let vocab = [
        "  Unused:Tag ",
        "Artist:Alpha",
        "artist:alpha",
        "language:Japanese",
    ];
    let dense = Index::build_from_dense(
        &vocab,
        &[
            DenseArchive {
                id: 10,
                title: "魔法少女 Vol.2",
                date_added: 200,
                tags: &[1, 2, 3],
                page_count: 24,
                is_new: true,
                has_source: false,
                series: Some((7, 1)),
                edition_group: None,
            },
            DenseArchive {
                id: 20,
                title: "魔法少女 Vol.1",
                date_added: 100,
                tags: &[2],
                page_count: u32::MAX,
                is_new: false,
                has_source: true,
                series: Some((7, 1)),
                edition_group: None,
            },
        ],
    )
    .unwrap();
    assert_eq!(
        ids(
            &dense,
            &Query {
                collapse_series: true,
                ..Query::default()
            }
        ),
        [20]
    );
    assert_eq!(
        ids(
            &dense,
            &query(vec![Term::Pages(Comparison::Equal(u32::MAX))])
        ),
        [20]
    );
    assert!(
        ids(
            &dense,
            &query(vec![Term::Pages(Comparison::Greater(u32::MAX))])
        )
        .is_empty()
    );
    assert_eq!(
        ids(
            &dense,
            &query(vec![Term::Pages(Comparison::AtMost(u32::MAX))])
        ),
        [20, 10]
    );
    assert!(dense.suggest_tags("unused", 10).is_empty());
    assert_eq!(
        Index::build_from_dense(
            &vocab,
            &[DenseArchive {
                id: 1,
                title: "x",
                date_added: 0,
                tags: &[99],
                page_count: 1,
                is_new: false,
                has_source: true,
                series: None,
                edition_group: None,
            }]
        )
        .err(),
        Some(BuildError::InvalidTagIndex(99))
    );

    let edge = Index::build(vec![
        record(1, "魔法少女の秘密", 1, &[]),
        record(2, "魔法少年の少女", 2, &[]),
        record(3, "魔法少女の少女", 3, &[]),
        record(4, "ababa", 4, &[]),
        record(5, "aaa", 5, &[]),
        record(6, "line1\nline2", 6, &[]),
        record(7, "ǅep İstanbul", 7, &["ǅep:tag"]),
    ])
    .unwrap();
    assert_eq!(
        ids(&edge, &query(vec![Term::TitleContains("魔法少女".into())])),
        [3, 1]
    );
    assert!(ids(&edge, &query(vec![Term::TitleContains("aaaa".into())])).is_empty());
    assert_eq!(
        ids(&edge, &query(vec![Term::TitleContains("abab".into())])),
        [4]
    );
    assert_eq!(
        ids(
            &edge,
            &query(vec![Term::TitleContains("line1 line2".into())])
        ),
        [6]
    );
    assert_eq!(
        ids(
            &edge,
            &query(vec![Term::TitleContains("line1\nline2".into())])
        ),
        [6]
    );
    assert_eq!(ids(&edge, &query(vec![Term::Tag("ǆep:tag".into())])), [7]);
}

#[test]
fn facets_suggest_tags_and_similar_contracts() {
    let index = Index::build(vec![
        tagged(1, &["language:japanese", "female:glasses", "artist:alpha"]),
        tagged(2, &["language:japanese", "artist:alpha"]),
        tagged(3, &["language:chinese", "female:glasses", "artist:beta"]),
        tagged(4, &["language:chinese", "female:ponytail", "artist:alpha"]),
        tagged(5, &["language:english"]),
    ])
    .unwrap();
    assert_eq!(
        index.facets(&query(vec![Term::Tag("artist:alpha".into())]), 10),
        counts(&[
            ("artist:alpha", 3),
            ("language:japanese", 2),
            ("female:glasses", 1),
            ("female:ponytail", 1),
            ("language:chinese", 1)
        ])
    );
    assert_eq!(
        index.facets(&Query::default(), 3),
        counts(&[
            ("artist:alpha", 3),
            ("female:glasses", 2),
            ("language:chinese", 2)
        ])
    );
    assert_eq!(index.facets(&Query::default(), usize::MAX).len(), 7);
    assert_eq!(
        index.facets(
            &Query {
                include: vec![Term::Tag("female:glasses".into())],
                exclude: vec![Term::Tag("language:chinese".into())],
                ..Query::default()
            },
            10
        ),
        counts(&[
            ("artist:alpha", 1),
            ("female:glasses", 1),
            ("language:japanese", 1)
        ])
    );
    assert!(
        index
            .facets(
                &query(vec![
                    Term::Tag("language:japanese".into()),
                    Term::Tag("language:chinese".into())
                ]),
                10
            )
            .is_empty()
    );
    assert!(index.facets(&Query::default(), 0).is_empty());

    let tie = Index::build(vec![
        tagged(1, &["z:big", "a:small"]),
        tagged(2, &["z:big", "a:small"]),
        tagged(3, &["z:big", "x:out"]),
    ])
    .unwrap();
    let no_x = Query {
        exclude: vec![Term::Tag("x:out".into())],
        ..Query::default()
    };
    assert_eq!(tie.facets(&no_x, 1), counts(&[("a:small", 2)]));
    assert_eq!(
        tie.facets(&no_x, 2),
        counts(&[("a:small", 2), ("z:big", 2)])
    );

    let mut sparse_recs = vec![
        tagged(1, &["z:pick", "b:tie", "a:tie", "m:once"]),
        tagged(2, &["z:pick", "b:tie", "a:tie"]),
    ];
    sparse_recs.extend((3..=40).map(|id| tagged(id, &["z:pick-not", "a:tie"])));
    let sparse = Index::build(sparse_recs).unwrap();
    let pick = query(vec![Term::Tag("z:pick".into())]);
    assert_eq!(
        sparse.facets(&pick, 10),
        counts(&[("a:tie", 2), ("b:tie", 2), ("z:pick", 2), ("m:once", 1)])
    );
    assert_eq!(
        sparse.facets(&pick, 2),
        counts(&[("a:tie", 2), ("b:tie", 2)])
    );

    let sug = Index::build(vec![
        tagged(1, &["artist:alpha", "female:glasses", "Alps"]),
        tagged(2, &["artist:alpha", "group:alpine"]),
        tagged(3, &["artist:alpha", "group:alpine", "parody:beta"]),
        tagged(4, &["artist:albert"]),
    ])
    .unwrap();
    assert_eq!(
        sug.suggest_tags("AL", 10),
        counts(&[
            ("artist:alpha", 3),
            ("group:alpine", 2),
            ("alps", 1),
            ("artist:albert", 1)
        ])
    );
    assert_eq!(
        sug.suggest_tags("art", 10),
        counts(&[("artist:alpha", 3), ("artist:albert", 1)])
    );
    assert_eq!(
        sug.suggest_tags("artist:alb", 10),
        counts(&[("artist:albert", 1)])
    );
    assert_eq!(sug.suggest_tags("al", 1), counts(&[("artist:alpha", 3)]));
    assert_eq!(sug.suggest_tags("pha", 10), counts(&[("artist:alpha", 3)]));
    assert_eq!(
        sug.suggest_tags("l", 10),
        counts(&[
            ("artist:alpha", 3),
            ("group:alpine", 2),
            ("alps", 1),
            ("artist:albert", 1),
            ("female:glasses", 1)
        ])
    );
    assert!(
        sug.suggest_tags("zzz", 10).is_empty()
            && sug.suggest_tags("  ", 10).is_empty()
            && sug.suggest_tags("al", 0).is_empty()
    );

    // similar：稀有度权重、1/10 & 100 阈值、系列折叠与同卷号标题破平局（INV-I5）。
    let sim = Index::build(vec![
        record(1, "a", 1, &["artist:alpha", "female:glasses", "parody:x"]),
        record(2, "b", 2, &["artist:alpha"]),
        record(3, "c", 3, &["female:glasses", "parody:x"]),
        record(4, "d", 4, &["female:glasses", "parody:x", "other:y"]),
        record(5, "e", 5, &["female:glasses"]),
        record(6, "f", 6, &["parody:x"]),
        record(7, "g", 7, &["female:glasses", "parody:x"]),
        record(8, "h", 8, &["female:glasses", "parody:x"]),
        record(9, "i", 9, &["unrelated"]),
    ])
    .unwrap();
    assert_eq!(
        (sim.similar(1, 10), sim.similar(1, 2)),
        (vec![2, 3, 4, 7, 8, 5, 6], vec![2, 3])
    );
    assert!(
        sim.similar(1, 0).is_empty()
            && sim.similar(42, 10).is_empty()
            && sim.similar(9, 10).is_empty()
    );

    let mut big: Vec<ArchiveRecord> = (1..=1000)
        .map(|id| record(id, &format!("f {id}"), id, &["language:japanese"]))
        .collect();
    big.extend([
        record(1001, "target", 1001, &["language:japanese", "artist:alpha"]),
        record(1002, "same", 1002, &["artist:alpha"]),
    ]);
    let big_idx = Index::build(big).unwrap();
    assert_eq!(big_idx.similar(1001, 10), [1002]);
    assert!(big_idx.similar(1, 10).is_empty());

    let mut small: Vec<ArchiveRecord> = (1..=15)
        .map(|id| record(id, &format!("o {id}"), id, &[]))
        .collect();
    small.extend((16..=20).map(|id| record(id, &format!("t {id}"), id, &["artist:alpha"])));
    assert_eq!(
        Index::build(small).unwrap().similar(16, 10),
        [17, 18, 19, 20]
    );

    let s_idx = Index::build(vec![
        volume(1, "own 1", &["artist:alpha"], 10, 1),
        volume(2, "own 2", &["artist:alpha"], 10, 2),
        volume(3, "other 3", &["artist:alpha"], 20, 3),
        volume(4, "other 2", &["artist:alpha"], 20, 2),
        volume(5, "third 1", &["artist:alpha"], 30, 1),
        volume(6, "third 2", &["artist:alpha", "female:glasses"], 30, 2),
        record(7, "single", 7, &["artist:alpha", "female:glasses"]),
        record(8, "f", 8, &[]),
        record(9, "f", 9, &[]),
        record(10, "f", 10, &[]),
    ])
    .unwrap();
    assert_eq!(
        (s_idx.similar(1, 10), s_idx.similar(7, 10)),
        (vec![4, 7, 5], vec![6, 4, 1])
    );

    for order in [[2, 3], [3, 2]] {
        let mut recs = vec![record(1, "target", 1, &["t", "u"]), record(4, "u", 4, &[])];
        for id in order {
            recs.push(volume(id, if id == 2 { "Z" } else { "A" }, &["t"], 20, 1));
        }
        assert_eq!(Index::build(recs.clone()).unwrap().similar(1, 10), [3]);
        // 同卷号但分数不同，推荐先选高分卷，系列折叠仍按标题选。
        recs.iter_mut()
            .find(|r| r.id == 2)
            .unwrap()
            .tags
            .push("u".into());
        let index = Index::build(recs).unwrap();
        assert_eq!(index.similar(1, 10), [2]);
        let mut grouped = query(vec![Term::Archives(vec![2, 3])]);
        grouped.collapse_series = true;
        assert_eq!(ids(&index, &grouped), [3]);
    }
}

#[test]
fn edition_folding_prefers_primary_or_best_ranked_and_supports_with_editions() {
    let records = vec![
        ArchiveRecord {
            id: 1,
            title: "Work [JP Raw]".into(),
            date_added: 100,
            tags: vec!["language:japanese".into(), "artist:alpha".into()],
            page_count: 20,
            edition_group: Some((10, true)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 2,
            title: "Work [CN Scan A]".into(),
            date_added: 200,
            tags: vec!["language:chinese".into(), "artist:alpha".into()],
            page_count: 22,
            edition_group: Some((10, false)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 3,
            title: "Work [CN Scan B]".into(),
            date_added: 300,
            tags: vec!["language:chinese".into(), "artist:alpha".into()],
            page_count: 24,
            edition_group: Some((10, false)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 4,
            title: "Standalone".into(),
            date_added: 150,
            tags: vec!["language:chinese".into(), "artist:alpha".into()],
            page_count: 15,
            edition_group: None,
            ..Default::default()
        },
    ];
    let index = Index::build(records).unwrap();

    // Full library with collapse_editions=true always prefers primary (id=1) regardless of sort.
    for sort in [Sort::Title, Sort::DateAddedNewest, Sort::Pages] {
        let q = Query {
            sort,
            collapse_editions: true,
            ..Query::default()
        };
        let res = index.search(&q).unwrap();
        assert_eq!(res.total, 2);
        assert!(res.ids.contains(&1));
        assert!(res.ids.contains(&4));
    }

    // Filtered query matching only non-primary editions (2, 3) picks best-ranked under active sort.
    let q_cn_date = Query {
        include: vec![Term::Tag("language:chinese".into())],
        sort: Sort::DateAddedNewest,
        collapse_editions: true,
        ..Query::default()
    };
    assert_eq!(index.search(&q_cn_date).unwrap().ids, vec![3, 4]);

    let q_cn_title = Query {
        include: vec![Term::Tag("language:chinese".into())],
        sort: Sort::Title,
        collapse_editions: true,
        ..Query::default()
    };
    assert_eq!(index.search(&q_cn_title).unwrap().ids, vec![4, 2]);

    // collapse_editions=false returns all matching editions.
    let q_unfolded = Query {
        include: vec![Term::Tag("language:chinese".into())],
        sort: Sort::DateAddedNewest,
        collapse_editions: false,
        ..Query::default()
    };
    assert_eq!(index.search(&q_unfolded).unwrap().ids, vec![3, 2, 4]);

    // with_editions swaps primary to id=2 and then clears edition groups without rebuilding core.
    let switched = index.with_editions([(1, 10, false), (2, 10, true), (3, 10, false)]);
    let q_all = Query {
        sort: Sort::DateAddedNewest,
        collapse_editions: true,
        ..Query::default()
    };
    assert_eq!(switched.search(&q_all).unwrap().ids, vec![2, 4]);

    let cleared = switched.with_editions([]);
    assert_eq!(cleared.search(&q_all).unwrap().ids, vec![3, 2, 4, 1]);
}

#[test]
fn namespace_sort_limit_zero_matches_nonzero_total_with_edition_and_series_collapse() {
    // Edition group 10 has primary id=1 (excluded by tag filter), plus two non-primary editions:
    // - id=2: title "ZZZ" (worse title rank), artist:alpha (best artist rank), in series 99 vol 1
    // - id=3: title "AAA" (best title rank), artist:zeta (worse artist rank), standalone
    // Volume id=4 is also in series 99 vol 2 and matches the tag filter.
    // Under Sort::Namespace("artist") ascending:
    // - collapse_editions picks id=2 (artist:alpha), then collapse_series merges {2, 4} -> total = 1.
    // Under Sort::Namespace("artist") reversed:
    // - collapse_editions picks id=3 (artist:zeta), then collapse_series keeps {3, 4} -> total = 2.
    let index = Index::build(vec![
        ArchiveRecord {
            id: 1,
            title: "Primary Excluded".into(),
            tags: vec!["language:japanese".into(), "artist:mid".into()],
            edition_group: Some((10, true)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 2,
            title: "ZZZ".into(),
            tags: vec!["language:chinese".into(), "artist:alpha".into()],
            series: Some((99, 1)),
            edition_group: Some((10, false)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 3,
            title: "AAA".into(),
            tags: vec!["language:chinese".into(), "artist:zeta".into()],
            edition_group: Some((10, false)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 4,
            title: "Series Vol 2".into(),
            tags: vec!["language:chinese".into(), "artist:mid".into()],
            series: Some((99, 2)),
            ..Default::default()
        },
    ])
    .unwrap();

    for (reverse, expected_total) in [(false, 1u64), (true, 2u64)] {
        let q = Query {
            include: vec![Term::Tag("language:chinese".into())],
            sort: Sort::Namespace("artist".into()),
            reverse,
            limit: 50,
            collapse_editions: true,
            collapse_series: true,
            ..Query::default()
        };
        let full = index.search(&q).unwrap();
        let count_only = index
            .search(&Query {
                limit: 0,
                ..q.clone()
            })
            .unwrap();
        assert_eq!(full.total, expected_total, "reverse={reverse}");
        assert_eq!(count_only.total, full.total, "reverse={reverse}");
        assert!(count_only.ids.is_empty());
        assert_eq!(count_only.next_after, None);
    }
}

#[test]
fn similar_deduplicates_edition_groups_uses_per_query_fast_path_and_sparse_facets_match() {
    // Edition group 10: id=1 (primary) and id=2 (non-primary) share identical rare tags ->
    // similar(1) MUST NOT recommend its own parallel edition id=2!
    // Edition group 20: id=3 (non-primary, title "AAA") and id=4 (primary, title "ZZZ") have equal
    // score -> primary id=4 wins on tie; id=5 (higher score) beats primary when score differs.
    let mut records = vec![
        ArchiveRecord {
            id: 1,
            title: "Work [JP Raw]".into(),
            tags: vec!["artist:rare".into(), "theme:x".into()],
            edition_group: Some((10, true)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 2,
            title: "Work [CN Trans]".into(),
            tags: vec!["artist:rare".into(), "theme:x".into()],
            edition_group: Some((10, false)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 3,
            title: "AAA Peer [NonPrimary]".into(),
            tags: vec!["artist:rare".into()],
            edition_group: Some((20, false)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 4,
            title: "ZZZ Peer [Primary]".into(),
            tags: vec!["artist:rare".into()],
            edition_group: Some((20, true)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 5,
            title: "Other Group High Score".into(),
            tags: vec!["artist:rare".into(), "theme:x".into()],
            edition_group: Some((30, false)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 6,
            title: "Other Group Primary Lower Score".into(),
            tags: vec!["artist:rare".into()],
            edition_group: Some((30, true)),
            ..Default::default()
        },
        // One unrelated series elsewhere in the library to verify per-query fast path still works!
        ArchiveRecord {
            id: 7,
            title: "Series Vol 1".into(),
            tags: vec!["unrelated:series".into()],
            series: Some((50, 1)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 8,
            title: "Series Vol 2".into(),
            tags: vec!["unrelated:series".into()],
            series: Some((50, 2)),
            ..Default::default()
        },
    ];
    // Add 300 filler books with distinct tags so tag vocab > 32 * doc_count (exercises sparse
    // `top_tags_per_doc`) and `artist:rare` is not common.
    for i in 100..400 {
        records.push(ArchiveRecord {
            id: i,
            title: format!("Filler {i:03}"),
            tags: vec![format!("filler:tag{i}")],
            ..Default::default()
        });
    }
    let idx = Index::build(records).unwrap();
    // id=5 (score for artist:rare + theme:x, beats primary id=6 in group 30) comes first;
    // id=4 (primary in group 20, beats id=3 on equal score despite worse title) comes second;
    // id=2 (same edition group 10 as id=1) is excluded!
    assert_eq!(idx.similar(1, 10), vec![5, 4]);

    // Sparse facet query (2 docs matching `theme:x`, >300 distinct tags -> hits FastHashMap path).
    let facets = idx.facets(
        &Query {
            include: vec![Term::Tag("theme:x".into())],
            ..Query::default()
        },
        10,
    );
    assert_eq!(facets, counts(&[("artist:rare", 3), ("theme:x", 3)]));
}

#[test]
fn similar_dual_series_and_edition_group_never_drops_standalone_candidate() {
    // Exact regression for dual `(series, edition_group)` top_scores monotonicity:
    // total = 200, limit = 2, 6 active tags t0..t5:
    // - t0, t1 on {target, E2} (df=2 -> w = ln(100) ~= 4.61; E2 score ~= 9.21, visited in only2)
    // - t2, t3, t4 on {target, X, E1, + 12 fillers} (df=15 -> w = ln(200/15) ~= 2.59;
    //   X and E1 score ~= 7.77, visited first in seen3)
    // - t5 on {target, Y, + 16 fillers} (df=18 -> w = ln(200/18) ~= 2.41;
    //   Y has {t3, t4, t5} -> score ~= 7.59, also in seen3 after X and E1!)
    // X (id=2) is in series S; E1 (id=3) is in edition G (no series); Y (id=4) is standalone;
    // E2 (id=5) is in BOTH edition G AND series S!
    // In seen3, X and E1 must NOT evict/drop standalone Y via a revocable edition-group floor,
    // because E2 later wins edition G and merges with X into series S, leaving [E2, Y]!
    let mut records = vec![
        ArchiveRecord {
            id: 1,
            title: "Target".into(),
            tags: ["t0", "t1", "t2", "t3", "t4", "t5"]
                .into_iter()
                .map(String::from)
                .collect(),
            ..Default::default()
        },
        ArchiveRecord {
            id: 2,
            title: "X Series Vol 1".into(),
            tags: ["t2", "t3", "t4"].into_iter().map(String::from).collect(),
            series: Some((100, 1)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 3,
            title: "E1 Edition NonSeries".into(),
            tags: ["t2", "t3", "t4"].into_iter().map(String::from).collect(),
            edition_group: Some((200, true)),
            ..Default::default()
        },
        ArchiveRecord {
            id: 4,
            title: "Y Standalone".into(),
            tags: ["t3", "t4", "t5"].into_iter().map(String::from).collect(),
            ..Default::default()
        },
        ArchiveRecord {
            id: 5,
            title: "E2 Edition And Series Vol 2".into(),
            tags: ["t0", "t1"].into_iter().map(String::from).collect(),
            series: Some((100, 2)),
            edition_group: Some((200, false)),
            ..Default::default()
        },
    ];
    // Pad tag frequencies to df(t2)=df(t3)=df(t4)=15 and df(t5)=18 across total=200 docs
    // (each filler gets at most 1 active tag so none enters seen2/seen3).
    let mut next_id = 6i64;
    for tag in ["t2", "t3", "t4"] {
        let already = records
            .iter()
            .filter(|r| r.tags.iter().any(|t| t == tag))
            .count();
        for _ in already..15 {
            records.push(ArchiveRecord {
                id: next_id,
                title: format!("Filler {next_id:03}"),
                tags: vec![tag.into()],
                ..Default::default()
            });
            next_id += 1;
        }
    }
    let already_t5 = records
        .iter()
        .filter(|r| r.tags.iter().any(|t| t == "t5"))
        .count();
    for _ in already_t5..18 {
        records.push(ArchiveRecord {
            id: next_id,
            title: format!("Filler {next_id:03}"),
            tags: vec!["t5".into()],
            ..Default::default()
        });
        next_id += 1;
    }
    while records.len() < 200 {
        records.push(ArchiveRecord {
            id: next_id,
            title: format!("Filler {next_id:03}"),
            ..Default::default()
        });
        next_id += 1;
    }

    let idx = Index::build(records.clone()).unwrap();
    assert_eq!(idx.similar(1, 2), vec![5, 4]);

    // Also verify `Index::with_editions` recomputes `groups_with_series` cleanly.
    let stripped: Vec<_> = records
        .into_iter()
        .map(|mut r| {
            r.edition_group = None;
            r
        })
        .collect();
    let re_ed = Index::build(stripped)
        .unwrap()
        .with_editions([(3, 200, true), (5, 200, false)]);
    assert_eq!(re_ed.similar(1, 2), vec![5, 4]);
}
