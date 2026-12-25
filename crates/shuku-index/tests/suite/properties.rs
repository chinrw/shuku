//! 零依赖确定性属性测试：覆盖历史 bug（#8）与形式化不变量（#13 I1–I7）。

use shuku_index::{ArchiveRecord, Index, ParseError, Query, Sort, Term, parse_query};
use std::cmp::Ordering;

use crate::build_dense_from_records;
use crate::suite::prop::{Rng, forall, shrink_string, shrink_vec};
use crate::suite::random::{Naive, natural_cmp_big};

fn quote_tag(ns: &str, val: &str) -> String {
    let mut out = String::from("\"");
    if ns.eq_ignore_ascii_case("pages") || ns.eq_ignore_ascii_case("read") {
        out.push('\\');
    }
    for ch in format!("{ns}:{val}").chars() {
        if matches!(ch, '\\' | '"' | '*' | '%' | '?' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn gen_tag_val(rng: &mut Rng) -> String {
    const ABC: &[char] = &[
        'a', 'B', '0', '3', '9', '\\', '"', '-', '$', '*', '%', '?', '_', ':', '=', '<', '>', '!',
        '+', ' ', '少', '女', 'の', 'ǅ',
    ];
    let s: String = (0..rng.range(1, 14)).map(|_| *rng.pick(ABC)).collect();
    let t = s.trim();
    if t.is_empty() { "a".into() } else { t.into() }
}

fn shrink_ns_val((ns, val): &(String, String)) -> Vec<(String, String)> {
    shrink_string(val)
        .into_iter()
        .filter_map(|v| (!v.trim().is_empty()).then(|| (ns.clone(), v.trim().into())))
        .collect()
}

#[test]
fn prop_bug20_and_inv_i6_tag_escaping_roundtrip() {
    // 网页生成的词条应精确往返，包括通配符、比较符和保留命名空间。
    forall(
        "web_tag_term_roundtrip",
        0x2026_0001,
        500,
        |rng| {
            (
                (*rng.pick(&[
                    "artist", "other", "rating", "female", "parody", "角色", "pages", "read",
                ]))
                .into(),
                gen_tag_val(rng),
            )
        },
        shrink_ns_val,
        |(ns, val)| {
            let (full, q) = (format!("{ns}:{val}"), quote_tag(ns, val));
            let p = parse_query(&q).map_err(|e| format!("{q:?} -> {e}"))?;
            if p.degraded
                || !p.read.is_empty()
                || p.query.include != [Term::Tag(full)]
                || !p.query.exclude.is_empty()
            {
                return Err(format!("往返不一致: q={q:?}, parsed={p:?}"));
            }
            Ok(())
        },
    );

    // INV-I6：集中覆盖容易被解析成数值条件的标签。
    forall(
        "inv_i6_universal_searchable",
        0x2026_0002,
        500,
        |rng| {
            let ns: String = (*rng.pick(&[
                "pages", "PAGES", "read", "READ", "artist", "other", "rating",
            ]))
            .into();
            let val = if rng.bool(1, 3) {
                format!(
                    "{}{}",
                    rng.pick(&["=", "<", ">", ">=", "<=", "!=", "+", "-", ""]),
                    rng.pick(&["3", "20", "0", "LOVE", "abc", "_x*", r"a\b"])
                )
            } else {
                gen_tag_val(rng)
            };
            (ns, val)
        },
        shrink_ns_val,
        |(ns, val)| {
            let (full, q) = (format!("{ns}:{val}"), quote_tag(ns, val));
            let p = parse_query(&q).map_err(|e| format!("{q:?} -> {e}"))?;
            if p.degraded || !p.read.is_empty() || p.query.include != [Term::Tag(full)] {
                return Err(format!("INV-I6 违背: q={q:?}, parsed={p:?}"));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_parser_fuzz_and_escaped_spaces_commas() {
    const FUZZ: &[char] = &[
        'a', '0', '\\', '"', ',', '-', '$', '*', '%', '?', '_', ':', '=', '<', '>', '!', '+', ' ',
        '\t', '\n', '少', '女',
    ];
    forall(
        "parse_query_fuzz_no_panic",
        0x2026_0003,
        600,
        |rng| {
            (0..rng.range(0, 24))
                .map(|_| *rng.pick(FUZZ))
                .collect::<String>()
        },
        |s| shrink_string(s),
        |input| {
            let _ = parse_query(input);
            Ok(())
        },
    );

    // 转义空格与逗号在多词条拼接中完整保留（历史 bug bbb5bed / 1723858）。
    forall(
        "escaped_spaces_and_commas_preserved",
        0x2026_0004,
        300,
        |rng| {
            (0..rng.range(1, 5))
                .map(|_| {
                    let core = *rng.pick(&["foo", "bar", "少 女", "a,b", "x-y"]);
                    format!(
                        "{}{core}{}",
                        if rng.bool(1, 2) { " " } else { "" },
                        if rng.bool(1, 2) { " " } else { "" }
                    )
                })
                .collect::<Vec<_>>()
        },
        |v| {
            shrink_vec(v)
                .into_iter()
                .filter(|x| !x.is_empty())
                .collect()
        },
        |terms| {
            let q = terms
                .iter()
                .map(|t| {
                    let mut s = String::new();
                    for ch in t.chars() {
                        if matches!(
                            ch,
                            '\\' | '"' | ',' | '-' | '$' | '*' | '%' | '?' | '_' | ' '
                        ) {
                            s.push('\\');
                        }
                        s.push(ch);
                    }
                    s
                })
                .collect::<Vec<_>>()
                .join(", ");
            let p = parse_query(&q).map_err(|e| format!("{q:?} -> {e}"))?;
            let want: Vec<Term> = terms
                .iter()
                .map(|t| {
                    Term::Any(vec![
                        Term::TagContains(t.clone()),
                        Term::TitleContains(t.clone()),
                    ])
                })
                .collect();
            if p.degraded || p.query.include != want {
                return Err(format!(
                    "q={q:?}, actual={:?}, want={want:?}",
                    p.query.include
                ));
            }
            Ok(())
        },
    );

    for bad in [
        "rating:>=3",
        "rating:!=0",
        "pages:!=1",
        "read:>-1",
        "pages:+2",
    ] {
        assert_eq!(
            parse_query(bad),
            Err(ParseError::UnsupportedNumericCondition(bad.into()))
        );
    }
}

#[test]
fn prop_inv_i1_natural_order_strict_total_order_and_arbitrary_precision() {
    const TOKENS: &[&str] = &[
        "0",
        "00",
        "00000000000000000000",
        "000000000000000000007",
        "1",
        "2",
        "9",
        "10",
        "99999999999999999999",
        "100000000000000000000",
        "200000000000000000000",
        "1000000000000000000000",
        "a",
        "A",
        "b",
        ":",
        "/",
        " ",
        "Vol.",
        "第",
        "话",
        "\0",
    ];
    forall(
        "inv_i1_natural_order",
        0x2026_0005,
        200,
        |rng| {
            (0..rng.range(2, 18))
                .map(|_| {
                    (0..rng.range(1, 5))
                        .map(|_| *rng.pick(TOKENS))
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
        },
        |v| shrink_vec(v).into_iter().filter(|x| x.len() >= 2).collect(),
        |titles| {
            let mut records: Vec<_> = titles
                .iter()
                .enumerate()
                .map(|(i, t)| ArchiveRecord {
                    id: i as i64 * 5 + 1,
                    title: t.clone(),
                    ..Default::default()
                })
                .collect();
            let actual = Index::build(records.clone())
                .unwrap()
                .search(&Query::default())
                .unwrap()
                .ids;
            records.sort_by(|a, b| natural_cmp_big(&a.title, &b.title).then(a.id.cmp(&b.id)));
            let expected: Vec<i64> = records.iter().map(|r| r.id).collect();
            if actual != expected {
                return Err(format!("actual={actual:?} != expected={expected:?}"));
            }
            for i in 0..titles.len().min(6) {
                for j in 0..titles.len().min(6) {
                    let ab = natural_cmp_big(&titles[i], &titles[j]);
                    if ab != natural_cmp_big(&titles[j], &titles[i]).reverse() {
                        return Err("违反反对称性".into());
                    }
                    if ab == Ordering::Less {
                        for k in 0..titles.len().min(6) {
                            if natural_cmp_big(&titles[j], &titles[k]) == Ordering::Less
                                && natural_cmp_big(&titles[i], &titles[k]) != Ordering::Less
                            {
                                return Err("违反传递性".into());
                            }
                        }
                    }
                }
            }
            Ok(())
        },
    );
}

#[test]
fn prop_inv_i2_title_contains_adversarial_repeated_pivots() {
    const CHARS: &[char] = &['a', 'b', 'A', '魔', '法', '少', '女', 'の', ' ', '\n', 'ǅ'];
    forall(
        "inv_i2_title_contains_exactness",
        0x2026_0006,
        250,
        |rng| {
            let titles = (0..rng.range(1, 20))
                .map(|_| {
                    (0..rng.range(0, 14))
                        .map(|_| *rng.pick(CHARS))
                        .collect::<String>()
                })
                .collect::<Vec<_>>();
            let needle: String = (0..rng.range(0, 7)).map(|_| *rng.pick(CHARS)).collect();
            (titles, needle)
        },
        |(ts, n)| {
            shrink_string(n)
                .into_iter()
                .map(|s| (ts.clone(), s))
                .chain(
                    shrink_vec(ts)
                        .into_iter()
                        .filter(|v| !v.is_empty())
                        .map(|v| (v, n.clone())),
                )
                .collect()
        },
        |(titles, needle)| {
            let recs: Vec<_> = titles
                .iter()
                .enumerate()
                .map(|(i, t)| ArchiveRecord {
                    id: i as i64 + 1,
                    title: t.clone(),
                    ..Default::default()
                })
                .collect();
            let naive = Naive::new(&recs);
            let idx = Index::build(recs).unwrap();
            let q = Query {
                include: vec![Term::TitleContains(needle.clone())],
                limit: 100,
                ..Query::default()
            };
            let (actual, expected) = (idx.search(&q).unwrap().ids, naive.search(&q));
            if actual != expected {
                return Err(format!(
                    "needle={needle:?}: actual={actual:?} != expected={expected:?}"
                ));
            }
            Ok(())
        },
    );
}

#[test]
fn prop_shrinking_library_search_collapse_facets_suggest_similar_and_dense() {
    const TAGS: &[&str] = &[
        "artist:ab2",
        "artist:ab10",
        "artist:007",
        "artist:7",
        "Artist:Alpha",
        " female:glasses ",
        "female:sunglasses",
        "language:中文",
        "plain",
        "other:<3",
    ];
    const TITLES: &[&str] = &[
        "魔法少女 Vol.2",
        "魔法少女 Vol.0010",
        "魔法少年の少女",
        "Summer\nDiary",
        "ababa",
    ];

    forall(
        "small_library_full_oracle_equivalence",
        0x2026_0007,
        150,
        |rng| {
            let mut has_primary = [false; 5];
            (0..rng.range(1, 28))
                .map(|i| {
                    let edition_group = rng.bool(1, 3).then(|| {
                        let gid = rng.range(1, 4);
                        let is_primary = !has_primary[gid] && rng.bool(1, 2);
                        if is_primary {
                            has_primary[gid] = true;
                        }
                        (gid as i64, is_primary)
                    });
                    ArchiveRecord {
                        id: (i as i64 + 1) * 11,
                        title: (*rng.pick(TITLES)).into(),
                        date_added: rng.range(0, 5) as i64,
                        tags: (0..rng.range(0, 5))
                            .map(|_| (*rng.pick(TAGS)).into())
                            .collect(),
                        page_count: *rng.pick(&[0, 1, 2, 10, u32::MAX]),
                        is_new: rng.bool(1, 2),
                        has_source: false,
                        series: rng
                            .bool(1, 2)
                            .then(|| (rng.range(1, 5) as i64, rng.range(0, 3) as u32)),
                        edition_group,
                    }
                })
                .collect::<Vec<_>>()
        },
        |recs| {
            shrink_vec(recs)
                .into_iter()
                .filter(|v| !v.is_empty())
                .collect()
        },
        |records| {
            let naive = Naive::new(records);
            let mut shuffled = records.clone();
            Rng::new(records.len() as u64 ^ 0xCAFE).shuffle(&mut shuffled);
            let idx = Index::build(shuffled.clone()).unwrap();
            let dense = build_dense_from_records(&shuffled);

            for sort in [
                Sort::Title,
                Sort::DateAddedNewest,
                Sort::Pages,
                Sort::Namespace("artist".into()),
            ] {
                for collapse_series in [false, true] {
                    for collapse_editions in [false, true] {
                        for reverse in [false, true] {
                            let q = Query {
                                sort: sort.clone(),
                                collapse_series,
                                collapse_editions,
                                reverse,
                                limit: 5,
                                ..Query::default()
                            };
                            let (exp, res, dres) = (
                                naive.search(&q),
                                idx.search(&q).unwrap(),
                                dense.search(&q).unwrap(),
                            );
                            if res != dres
                                || res.total != exp.len() as u64
                                || res.ids != exp[..exp.len().min(5)]
                            {
                                return Err(format!(
                                    "search 不一致 {q:?}: res={res:?}, dres={dres:?}, exp={exp:?}"
                                ));
                            }
                            let cnt = idx
                                .search(&Query {
                                    limit: 0,
                                    ..q.clone()
                                })
                                .unwrap();
                            if cnt.total != exp.len() as u64
                                || !cnt.ids.is_empty()
                                || cnt.next_after.is_some()
                            {
                                return Err(format!(
                                    "limit=0 不一致 {q:?}: cnt={cnt:?}, exp_len={}",
                                    exp.len()
                                ));
                            }
                        }
                    }
                }
            }
            if idx.facets(&Query::default(), 6) != naive.facets(&Query::default(), 6) {
                return Err("facets 不一致".into());
            }
            for p in ["a", "glass", "ab", "中", "zz", "<3", "plain"] {
                if idx.suggest_tags(p, 5) != naive.suggest_tags(p, 5) {
                    return Err(format!("suggest_tags({p:?}) 不一致"));
                }
            }
            for r in records.iter().take(4) {
                if idx.similar(r.id, 6) != naive.similar(r.id, 6) {
                    return Err(format!("similar({}) 不一致", r.id));
                }
            }
            Ok(())
        },
    );
}
