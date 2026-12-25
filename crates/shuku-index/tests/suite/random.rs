//! 用固定种子生成 2000 本随机书库和 400 条随机查询，与暴力实现对比搜索、分页、
//! 标签统计、标签补全、相似推荐以及 `build_from_dense` 等价性。

use std::cell::RefCell;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeSet, HashMap};

use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use shuku_index::{
    ArchiveId, ArchiveRecord, Comparison, Index, Query, Sort, TagCount, Term, parse_query,
};

use crate::build_dense_from_records;

const SEED: u64 = 0x5348_554b_5500;
const ARCHIVES: i64 = 2_000;
const QUERIES: usize = 400;
const PAGES_PER_QUERY: usize = 5;

const NAMESPACES: &[&str] = &["artist", "female", "language", "parody", ""];
const TAG_VALUES: &[&str] = &[
    "alpha",
    "alpine",
    "beta",
    "glasses",
    "sunglasses",
    "ponytail",
    "japanese",
    "chinese",
    "full color",
    "ab",
    "ab2",
    "ab10",
];
const TITLE_PARTS: &[&str] = &[
    "魔法", "少女", "妹妹", "的", "秘密", "Summer", "diary", "Vol.", " ", "第", "话", "2", "10",
    "007", "a", "B",
];

#[test]
fn index_matches_a_brute_force_scan() {
    let mut rng = StdRng::seed_from_u64(SEED);
    let tags: Vec<String> = NAMESPACES
        .iter()
        .flat_map(|&ns| {
            TAG_VALUES.iter().map(move |&v| {
                if ns.is_empty() {
                    v.into()
                } else {
                    format!("{ns}:{v}")
                }
            })
        })
        .collect();
    let mut records: Vec<ArchiveRecord> = (0..ARCHIVES)
        .map(|i| ArchiveRecord {
            id: i * 3 + 7,
            title: (0..rng.random_range(1..=5))
                .map(|_| TITLE_PARTS[rng.random_range(..TITLE_PARTS.len())])
                .collect(),
            date_added: rng.random_range(0..50),
            tags: (0..rng.random_range(0..=6))
                .map(|_| random_tag(&mut rng, &tags))
                .collect(),
            page_count: rng.random_range(0..30),
            is_new: rng.random_bool(0.3),
            has_source: rng.random_bool(0.7),
            series: rng
                .random_bool(0.3)
                .then(|| (rng.random_range(0..20), rng.random_range(0..5))),
            edition_group: None,
        })
        .collect();
    // Assign records to parallel edition groups (each with >= 2 members and 1 primary),
    // explicitly including mixed groups where some members also belong to series while others
    // are standalone so dual `(series, edition_group)` logic is stressed against `Naive`.
    let mut group_id = 1i64;
    let mut idx = 0usize;
    while idx + 2 < records.len() && group_id <= 60 {
        let size = if rng.random_bool(0.35) && idx + 3 <= records.len() {
            3
        } else {
            2
        };
        let primary_offset = rng.random_range(0..size);
        for off in 0..size {
            records[idx + off].edition_group = Some((group_id, off == primary_offset));
        }
        // Force a slice of edition groups to mix a standalone member and a series member.
        if group_id % 3 == 0 {
            records[idx].series = None;
            records[idx + 1].series = Some((rng.random_range(0..20), rng.random_range(0..5)));
        }
        group_id += 1;
        idx += size + rng.random_range(2..=5);
    }
    let naive = Naive::new(&records);
    records.shuffle(&mut rng);
    let index = Index::build(records.clone()).unwrap();
    let dense = build_dense_from_records(&records);

    for step in 0..QUERIES {
        let query = random_query(&mut rng, &tags, &naive);
        let expected = naive.search(&query);

        check_pages(&index, &query, &expected);
        check_offsets(&index, &query, &expected);
        check_cursor_before_match(&mut rng, &index, &naive, &query, &expected);
        let count_only = index
            .search(&Query {
                limit: 0,
                ..query.clone()
            })
            .unwrap();
        assert_eq!(
            (
                count_only.total,
                count_only.ids.len(),
                count_only.next_after
            ),
            (expected.len() as u64, 0, None),
            "limit=0 mismatch for {query:?}"
        );
        assert_eq!(
            dense.search(&query).unwrap(),
            index.search(&query).unwrap(),
            "{query:?}"
        );

        let picked = index.random(&query, step as u64 * 17 + 3);
        let uncollapsed: BTreeSet<ArchiveId> = naive.matching(&query).map(|r| r.id).collect();
        if uncollapsed.is_empty() {
            assert_eq!(picked, None, "{query:?}");
        } else {
            assert!(uncollapsed.contains(&picked.unwrap()), "{query:?}");
        }

        let limit = match rng.random_range(0..10) {
            0 => usize::MAX,
            1 => 60,
            _ => rng.random_range(0..=12),
        };
        let exp_facets = naive.facets(&query, limit);
        assert_eq!(index.facets(&query, limit), exp_facets, "{query:?}");
        assert_eq!(dense.facets(&query, limit), exp_facets, "{query:?}");
    }

    // 200 轮标签补全 + 100 本相似作品对比暴力 oracle。
    for _ in 0..200 {
        let prefix = match rng.random_range(0..5) {
            0 => "zz".into(),
            1 => {
                let tag = &tags[rng.random_range(..tags.len())];
                random_case(&mut rng, &tag[..1])
            }
            2 => {
                let tag = &tags[rng.random_range(..tags.len())];
                let end = rng.random_range(1..=tag.len());
                random_case(&mut rng, &tag[..end])
            }
            3 => {
                let tag = &tags[rng.random_range(..tags.len())];
                let start = rng.random_range(0..tag.len());
                let end = rng.random_range(start + 1..=tag.len());
                random_case(&mut rng, &tag[start..end])
            }
            _ => "  ".into(),
        };
        let limit = rng.random_range(0..=15);
        let exp = naive.suggest_tags(&prefix, limit);
        assert_eq!(index.suggest_tags(&prefix, limit), exp, "{prefix:?}");
        assert_eq!(dense.suggest_tags(&prefix, limit), exp, "{prefix:?}");
    }
    for step in 0..150 {
        let target = naive.records[rng.random_range(..naive.records.len())].id;
        let limit = if step < 50 {
            rng.random_range(1..=4)
        } else {
            rng.random_range(0..=20)
        };
        let exp = naive.similar(target, limit);
        assert_eq!(
            index.similar(target, limit),
            exp,
            "similar({target}, {limit})"
        );
        assert_eq!(
            dense.similar(target, limit),
            exp,
            "dense similar({target}, {limit})"
        );
    }
}

#[test]
fn grouped_tag_search_matches_scan_across_mask_sizes() {
    // 每个系列的首卷没有标签。先缓存全集代表卷，再筛选时必须能选出后续卷。
    let mut records: Vec<_> = (0..1_100)
        .map(|i| ArchiveRecord {
            id: i + 1,
            title: format!("卷{i}"),
            series: Some((i / 10, (i % 10) as u32)),
            tags: if i % 10 == 0 {
                vec![]
            } else {
                (0..5).map(|j| format!("Artist:作者{i}-{j}")).collect()
            },
            ..Default::default()
        })
        .collect();
    let naive = Naive::new(&records);
    let mut rng = StdRng::seed_from_u64(SEED);
    records.shuffle(&mut rng);
    let index = build_dense_from_records(&records);
    for size in [None, Some(1), Some(50), Some(1_024), Some(1_025), None] {
        for text in [
            "",
            "ARTIST:",
            "作者",
            "artist",
            "-artist:",
            "-作者",
            "artist:作者52-",
        ] {
            let mut q = parse_query(text).unwrap().query;
            if let Some(n) = size {
                q.include
                    .push(Term::Archives(records[..n].iter().map(|r| r.id).collect()));
            }
            q.collapse_series = true;
            q.reverse = rng.random_bool(0.5);
            q.limit = 23;
            let expected = naive.search(&q);
            check_pages(&index, &q, &expected);
            check_offsets(&index, &q, &expected);
        }
    }
}

fn check_pages(index: &Index, query: &Query, expected: &[ArchiveId]) {
    let (mut start, mut after) = (0, None);
    for _ in 0..PAGES_PER_QUERY {
        let page = index
            .search(&Query {
                after,
                ..query.clone()
            })
            .unwrap();
        let end = (start + query.limit).min(expected.len());
        assert_eq!(
            (page.total, &page.ids[..]),
            (expected.len() as u64, &expected[start..end]),
            "{query:?}"
        );
        if end == expected.len() {
            assert_eq!(page.next_after, None, "{query:?}");
            return;
        }
        assert_eq!(page.next_after, page.ids.last().copied(), "{query:?}");
        after = page.next_after;
        start = end;
    }
}

fn check_offsets(index: &Index, query: &Query, expected: &[ArchiveId]) {
    for n in 0..PAGES_PER_QUERY {
        let offset = n * query.limit;
        let page = index
            .search(&Query {
                offset,
                ..query.clone()
            })
            .unwrap();
        let (start, end) = (
            offset.min(expected.len()),
            (offset + query.limit).min(expected.len()),
        );
        assert_eq!(
            (page.total, &page.ids[..]),
            (expected.len() as u64, &expected[start..end]),
            "{query:?}"
        );
        let more = end < expected.len();
        assert_eq!(
            page.next_after,
            more.then(|| expected[end - 1]),
            "{query:?}"
        );
        if !more {
            return;
        }
    }
}

fn check_cursor_before_match(
    rng: &mut StdRng,
    index: &Index,
    naive: &Naive,
    query: &Query,
    expected: &[ArchiveId],
) {
    let (order, rank) = naive.order(&query.sort, query.reverse);
    let Some(&target) = expected.get(rng.random_range(0..expected.len().max(1))) else {
        return;
    };
    if rank[&target] == 0 {
        return;
    }
    let cursor = order[rank[&target] - 1];
    let want: Vec<ArchiveId> = expected
        .iter()
        .copied()
        .filter(|id| rank[id] > rank[&cursor])
        .take(query.limit)
        .collect();
    let res = index
        .search(&Query {
            after: Some(cursor),
            ..query.clone()
        })
        .unwrap();
    assert_eq!(
        (res.ids, res.total),
        (want, expected.len() as u64),
        "{query:?} after {cursor}"
    );
}

fn random_query(rng: &mut StdRng, tags: &[String], naive: &Naive) -> Query {
    Query {
        include: (0..rng.random_range(0..=3))
            .map(|_| random_term(rng, tags, naive, 2))
            .collect(),
        exclude: (0..rng.random_range(0..=2))
            .map(|_| random_term(rng, tags, naive, 2))
            .collect(),
        sort: match rng.random_range(0..5) {
            0 => Sort::Title,
            1 => Sort::DateAddedNewest,
            2 => Sort::Pages,
            3 => Sort::Namespace("missing".into()),
            _ => {
                let ns = NAMESPACES[rng.random_range(..NAMESPACES.len())];
                Sort::Namespace(random_case(rng, ns))
            }
        },
        reverse: rng.random_bool(0.3),
        after: None,
        offset: 0,
        limit: if rng.random_bool(0.8) {
            rng.random_range(1..=8)
        } else {
            rng.random_range(1..=60)
        },
        collapse_series: rng.random_bool(0.5),
        collapse_editions: rng.random_bool(0.5),
    }
}

fn random_term(rng: &mut StdRng, tags: &[String], naive: &Naive, depth: u32) -> Term {
    match rng.random_range(0..if depth == 0 { 9 } else { 10 }) {
        0 if rng.random_bool(0.1) => Term::Tag("missing:tag".into()),
        0 => Term::Tag(random_tag(rng, tags)),
        1 => {
            let tag = &tags[rng.random_range(..tags.len())];
            let end = rng.random_range(0..=tag.len());
            Term::TagPrefix(random_case(rng, &tag[..end]))
        }
        2 => {
            let tag = &tags[rng.random_range(..tags.len())];
            let s = rng.random_range(0..tag.len());
            let e = rng.random_range(s + 1..=tag.len());
            Term::TagContains(random_case(rng, &tag[s..e]))
        }
        3 => {
            let title: Vec<char> = naive.records[rng.random_range(..naive.records.len())]
                .title
                .chars()
                .collect();
            let s = rng.random_range(0..title.len());
            let e = rng.random_range(s + 1..=title.len().min(s + 4));
            Term::TitleContains(random_case(rng, &title[s..e].iter().collect::<String>()))
        }
        4 => {
            let mut ids: Vec<ArchiveId> = naive
                .records
                .iter()
                .filter(|_| rng.random_bool(0.2))
                .map(|r| r.id)
                .collect();
            ids.push(ArchiveId::MAX);
            Term::Archives(ids)
        }
        5 => {
            let b = rng.random_range(0..32);
            Term::Pages(match rng.random_range(0..5) {
                0 => Comparison::Less(b),
                1 => Comparison::AtMost(b),
                2 => Comparison::Equal(b),
                3 => Comparison::AtLeast(b),
                _ => Comparison::Greater(b),
            })
        }
        6 => Term::New,
        7 => Term::Untagged,
        8 => Term::MissingSource,
        _ => Term::Any(
            (0..rng.random_range(0..=3))
                .map(|_| random_term(rng, tags, naive, depth - 1))
                .collect(),
        ),
    }
}

fn random_tag(rng: &mut StdRng, tags: &[String]) -> String {
    let x: f64 = rng.random();
    random_case(
        rng,
        &tags[((x * x * tags.len() as f64) as usize).min(tags.len() - 1)],
    )
}

fn random_case(rng: &mut StdRng, text: &str) -> String {
    text.chars()
        .map(|c| {
            if rng.random_bool(0.3) {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect()
}

type CachedOrder = (Vec<ArchiveId>, HashMap<ArchiveId, usize>);

pub struct NaiveRecord {
    pub id: ArchiveId,
    pub title: String,
    title_tokens: Vec<Token>,
    pub tags: BTreeSet<String>,
    pub page_count: u32,
    pub is_new: bool,
    pub has_source: bool,
    pub series: Option<(i64, u32)>,
    pub edition_group: Option<(i64, bool)>,
}

pub struct Naive {
    pub records: Vec<NaiveRecord>,
    dates: HashMap<ArchiveId, i64>,
    by_title_ids: Vec<ArchiveId>,
    title_rank: HashMap<ArchiveId, usize>,
    tag_counts: Vec<(String, u64)>,
    orders: RefCell<HashMap<(String, bool), CachedOrder>>,
}

impl Naive {
    pub fn new(records: &[ArchiveRecord]) -> Self {
        let mut recs: Vec<NaiveRecord> = records
            .iter()
            .map(|r| NaiveRecord {
                id: r.id,
                title: r.title.to_lowercase().replace('\n', " "),
                title_tokens: natural_tokens(&r.title),
                tags: r.tags.iter().map(|t| normalize(t)).collect(),
                page_count: r.page_count,
                is_new: r.is_new,
                has_source: r.has_source,
                series: r.series,
                edition_group: r.edition_group,
            })
            .collect();
        let dates: HashMap<_, _> = records.iter().map(|r| (r.id, r.date_added)).collect();
        recs.sort_by(|a, b| cmp_tokens(&a.title_tokens, &b.title_tokens).then(a.id.cmp(&b.id)));
        let by_title_ids: Vec<_> = recs.iter().map(|r| r.id).collect();
        let title_rank: HashMap<_, _> = by_title_ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        let mut counts: HashMap<String, u64> = HashMap::new();
        for r in &recs {
            for t in &r.tags {
                *counts.entry(t.clone()).or_default() += 1;
            }
        }
        let mut tag_counts: Vec<_> = counts.into_iter().collect();
        tag_counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        Self {
            records: recs,
            dates,
            by_title_ids,
            title_rank,
            tag_counts,
            orders: RefCell::new(HashMap::new()),
        }
    }

    pub fn order(&self, sort: &Sort, reverse: bool) -> CachedOrder {
        let key = (
            match sort {
                Sort::Title => "t".into(),
                Sort::DateAddedNewest => "d".into(),
                Sort::Pages => "p".into(),
                Sort::Namespace(ns) => format!("n:{}", normalize(ns)),
            },
            reverse,
        );
        if let Some(cached) = self.orders.borrow().get(&key) {
            return cached.clone();
        }
        let mut ids = match sort {
            Sort::Title => self.by_title_ids.clone(),
            Sort::DateAddedNewest => {
                let mut o: Vec<_> = self.records.iter().map(|r| r.id).collect();
                o.sort_by_key(|&id| Reverse((self.dates[&id], id)));
                o
            }
            Sort::Pages => {
                let mut o: Vec<_> = self.records.iter().collect();
                o.sort_by_key(|r| (r.page_count, self.title_rank[&r.id]));
                o.into_iter().map(|r| r.id).collect()
            }
            Sort::Namespace(ns) => {
                let prefix = format!("{}:", normalize(ns));
                let vals: Vec<_> = self
                    .records
                    .iter()
                    .map(|r| {
                        let best = r
                            .tags
                            .iter()
                            .filter(|t| t.starts_with(&prefix))
                            .map(|t| natural_tokens(&t[prefix.len()..]))
                            .min_by(|a, b| cmp_tokens(a, b));
                        (best, self.title_rank[&r.id], r.id)
                    })
                    .collect();
                let mut idx: Vec<usize> = (0..vals.len()).collect();
                idx.sort_by(|&a, &b| {
                    match (&vals[a].0, &vals[b].0) {
                        (Some(x), Some(y)) => cmp_tokens(x, y),
                        (Some(_), None) => Ordering::Less,
                        (None, Some(_)) => Ordering::Greater,
                        (None, None) => Ordering::Equal,
                    }
                    .then(vals[a].1.cmp(&vals[b].1))
                });
                idx.into_iter().map(|i| vals[i].2).collect()
            }
        };
        if reverse {
            ids.reverse();
        }
        let rank: HashMap<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        self.orders
            .borrow_mut()
            .insert(key, (ids.clone(), rank.clone()));
        (ids, rank)
    }

    pub fn matching(&self, query: &Query) -> impl Iterator<Item = &NaiveRecord> {
        self.records.iter().filter(|r| {
            query.include.iter().all(|t| matches(r, t))
                && !query.exclude.iter().any(|t| matches(r, t))
        })
    }

    pub fn search(&self, query: &Query) -> Vec<ArchiveId> {
        let mut matched: BTreeSet<_> = self.matching(query).map(|r| r.id).collect();
        let (ordered_ids, order_rank) = self.order(&query.sort, query.reverse);
        if query.collapse_editions {
            let mut best: HashMap<i64, (bool, usize, ArchiveId)> = HashMap::new();
            let current = matched.clone();
            for r in self.records.iter().filter(|r| current.contains(&r.id)) {
                if let Some((gid, is_primary)) = r.edition_group {
                    matched.remove(&r.id);
                    let cand = (!is_primary, order_rank[&r.id], r.id);
                    let entry = best.entry(gid).or_insert(cand);
                    *entry = (*entry).min(cand);
                }
            }
            matched.extend(best.into_values().map(|(_, _, id)| id));
        }
        if query.collapse_series {
            let mut first: HashMap<i64, (u32, usize, ArchiveId)> = HashMap::new();
            let current = matched.clone();
            for r in self.records.iter().filter(|r| current.contains(&r.id)) {
                if let Some((s, v)) = r.series {
                    matched.remove(&r.id);
                    let cand = (v, self.title_rank[&r.id], r.id);
                    let best = first.entry(s).or_insert(cand);
                    *best = (*best).min(cand);
                }
            }
            matched.extend(first.into_values().map(|(_, _, id)| id));
        }
        ordered_ids
            .into_iter()
            .filter(|id| matched.contains(id))
            .collect()
    }

    pub fn facets(&self, query: &Query, limit: usize) -> Vec<TagCount> {
        let mut counts: HashMap<&str, u64> = HashMap::new();
        for r in self.matching(query) {
            for t in &r.tags {
                *counts.entry(t).or_default() += 1;
            }
        }
        let mut out: Vec<_> = counts.into_iter().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        out.into_iter()
            .take(limit)
            .map(|(t, count)| TagCount {
                tag: t.into(),
                count,
            })
            .collect()
    }

    pub fn suggest_tags(&self, prefix: &str, limit: usize) -> Vec<TagCount> {
        let prefix = normalize(prefix);
        if prefix.is_empty() || limit == 0 {
            return Vec::new();
        }
        fn value(name: &str) -> &str {
            name.split_once(':').map_or(name, |(_, v)| v)
        }
        let starts = |n: &str| n.starts_with(&prefix) || value(n).starts_with(&prefix);
        let to_tc = |(t, c): &(String, u64)| TagCount {
            tag: t.clone(),
            count: *c,
        };
        let mut out: Vec<_> = self
            .tag_counts
            .iter()
            .filter(|(n, _)| starts(n))
            .take(limit)
            .map(to_tc)
            .collect();
        if out.len() < limit {
            out.extend(
                self.tag_counts
                    .iter()
                    .filter(|(n, _)| !starts(n) && value(n).contains(prefix.as_str()))
                    .take(limit - out.len())
                    .map(to_tc),
            );
        }
        out
    }

    pub fn similar(&self, id: ArchiveId, limit: usize) -> Vec<ArchiveId> {
        let Some(target) = self
            .records
            .iter()
            .find(|r| r.id == id)
            .filter(|_| limit > 0)
        else {
            return Vec::new();
        };
        let total = self.records.len() as u64;
        let freq: HashMap<&str, u64> = self
            .tag_counts
            .iter()
            .map(|(t, c)| (t.as_str(), *c))
            .collect();
        let active: Vec<(&str, f64)> = target
            .tags
            .iter()
            .filter_map(|t| {
                let c = freq[t.as_str()];
                (!(c * 10 > total && c > 100) && c != total)
                    .then(|| (t.as_str(), (total as f64 / c as f64).ln()))
            })
            .collect();
        let own_s = target.series.map(|(s, _)| s);
        let own_e = target.edition_group.map(|(g, _)| g);
        let (mut best_ed, mut best_vol, mut cands) = (
            HashMap::<i64, (f64, bool, usize, Option<(i64, u32)>, ArchiveId)>::new(),
            HashMap::<i64, (f64, u32, usize, ArchiveId)>::new(),
            Vec::new(),
        );
        for other in &self.records {
            if other.id == id {
                continue;
            }
            if other.series.is_some_and(|(s, _)| Some(s) == own_s) {
                continue;
            }
            if other.edition_group.is_some_and(|(g, _)| Some(g) == own_e) {
                continue;
            }
            let score: f64 = active
                .iter()
                .filter(|&&(t, _)| other.tags.contains(t))
                .map(|&(_, w)| w)
                .sum();
            if score == 0.0 {
                continue;
            }
            let rank = self.title_rank[&other.id];
            if let Some((g, is_primary)) = other.edition_group {
                best_ed
                    .entry(g)
                    .and_modify(|b| {
                        if b.0
                            .total_cmp(&score)
                            .then((!is_primary).cmp(&(!b.1)))
                            .then(rank.cmp(&b.2))
                            .is_lt()
                        {
                            *b = (score, is_primary, rank, other.series, other.id);
                        }
                    })
                    .or_insert((score, is_primary, rank, other.series, other.id));
                continue;
            }
            match other.series {
                None => cands.push((score, rank, other.id)),
                Some((s, v)) => {
                    best_vol
                        .entry(s)
                        .and_modify(|b| {
                            if b.0
                                .total_cmp(&score)
                                .then(v.cmp(&b.1))
                                .then(rank.cmp(&b.2))
                                .is_lt()
                            {
                                *b = (score, v, rank, other.id);
                            }
                        })
                        .or_insert((score, v, rank, other.id));
                }
            }
        }
        for (score, _, rank, series, oid) in best_ed.into_values() {
            match series {
                None => cands.push((score, rank, oid)),
                Some((s, v)) => {
                    best_vol
                        .entry(s)
                        .and_modify(|b| {
                            if b.0
                                .total_cmp(&score)
                                .then(v.cmp(&b.1))
                                .then(rank.cmp(&b.2))
                                .is_lt()
                            {
                                *b = (score, v, rank, oid);
                            }
                        })
                        .or_insert((score, v, rank, oid));
                }
            }
        }
        cands.extend(best_vol.into_values().map(|(s, _, r, id)| (s, r, id)));
        cands.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        cands.into_iter().take(limit).map(|(_, _, id)| id).collect()
    }
}

fn matches(r: &NaiveRecord, term: &Term) -> bool {
    match term {
        Term::Tag(n) => r.tags.contains(&normalize(n)),
        Term::TagPrefix(p) => {
            let p = normalize(p);
            r.tags.iter().any(|t| t.starts_with(&p))
        }
        Term::TagContains(n) => {
            let n = normalize(n);
            r.tags.iter().any(|t| t.contains(&n))
        }
        Term::TitleContains(n) => r.title.contains(&n.to_lowercase().replace('\n', " ")),
        Term::Any(ts) => ts.iter().any(|t| matches(r, t)),
        Term::Archives(ids) => ids.contains(&r.id),
        Term::Pages(cmp) => cmp.matches(r.page_count),
        Term::New => r.is_new,
        Term::Untagged => r.tags.is_empty(),
        Term::MissingSource => !r.has_source,
    }
}

fn normalize(name: &str) -> String {
    name.trim().to_lowercase()
}

#[derive(Clone, PartialEq, Eq)]
pub enum Token {
    Number(String),
    Char(char),
}

pub fn natural_cmp_big(a: &str, b: &str) -> Ordering {
    cmp_tokens(&natural_tokens(a), &natural_tokens(b))
}

fn cmp_tokens(a: &[Token], b: &[Token]) -> Ordering {
    for (x, y) in a.iter().zip(b) {
        let ord = match (x, y) {
            (Token::Number(x), Token::Number(y)) => x.len().cmp(&y.len()).then_with(|| x.cmp(y)),
            (Token::Char(x), Token::Char(y)) => x.cmp(y),
            (Token::Number(_), Token::Char(y)) => '0'.cmp(y),
            (Token::Char(x), Token::Number(_)) => x.cmp(&'0'),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

pub fn natural_tokens(title: &str) -> Vec<Token> {
    let (mut tokens, mut digits) = (Vec::new(), String::new());
    let flush = |tokens: &mut Vec<Token>, digits: &mut String| {
        if !digits.is_empty() {
            let sig = digits.trim_start_matches('0');
            tokens.push(Token::Number(if sig.is_empty() { "0" } else { sig }.into()));
            digits.clear();
        }
    };
    for c in title.to_lowercase().chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            flush(&mut tokens, &mut digits);
            tokens.push(Token::Char(c));
        }
    }
    flush(&mut tokens, &mut digits);
    tokens
}
