//! In-memory search index for Shuku.

mod natural;
mod ngram;
mod parser;
mod similar;

pub use parser::{ParseError, ParsedQuery, ReadCondition, parse_query};

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use roaring::RoaringBitmap;

use crate::ngram::{
    FastBuildHasher, FastHashMap, TagIndex, TitleChunk, TitleIndex, TitleKeys, par_chunks,
    par_sort_unstable_by, prefix_u64, process_title_chunk, shard_str, union_bitmaps, worker_count,
};

pub type ArchiveId = i64;
pub const DEFAULT_LIMIT: usize = 50;

/// 索引最多容纳 `u32::MAX` 本归档（内部编号 `0..u32::MAX`），防 `len as u32` 回绕（INV-I4）。
const MAX_ENTRIES: usize = u32::MAX as usize;
const DENSE_DIVISOR: u64 = 64;
const FACET_DIVISOR: u64 = 16;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveRecord {
    pub id: ArchiveId,
    pub title: String,
    pub date_added: i64,
    pub tags: Vec<String>,
    pub page_count: u32,
    pub is_new: bool,
    pub has_source: bool,
    pub series: Option<(i64, u32)>,
    /// Optional `(edition_group_id, is_primary)` membership for parallel edition folding.
    pub edition_group: Option<(i64, bool)>,
}

/// 已按词表编码的归档视图，供 [`Index::build_from_dense`] 零拷贝构建索引。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DenseArchive<'a> {
    pub id: ArchiveId,
    pub title: &'a str,
    pub date_added: i64,
    pub tags: &'a [u32],
    pub page_count: u32,
    pub is_new: bool,
    pub has_source: bool,
    pub series: Option<(i64, u32)>,
    /// Optional `(edition_group_id, is_primary)` membership for parallel edition folding.
    pub edition_group: Option<(i64, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Less(u32),
    AtMost(u32),
    Equal(u32),
    AtLeast(u32),
    Greater(u32),
}

impl Comparison {
    pub fn matches(self, value: u32) -> bool {
        match self {
            Self::Less(b) => value < b,
            Self::AtMost(b) => value <= b,
            Self::Equal(b) => value == b,
            Self::AtLeast(b) => value >= b,
            Self::Greater(b) => value > b,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Term {
    Tag(String),
    TagPrefix(String),
    TagContains(String),
    TitleContains(String),
    Any(Vec<Term>),
    Archives(Vec<ArchiveId>),
    Pages(Comparison),
    New,
    Untagged,
    MissingSource,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Title,
    DateAddedNewest,
    Pages,
    Namespace(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub include: Vec<Term>,
    pub exclude: Vec<Term>,
    pub sort: Sort,
    pub reverse: bool,
    pub after: Option<ArchiveId>,
    pub offset: usize,
    /// 为 `0` 时仅统计 `total`，返回空 `ids` 且 `next_after` 为 `None`。
    pub limit: usize,
    pub collapse_series: bool,
    pub collapse_editions: bool,
}

impl Default for Query {
    fn default() -> Self {
        Self {
            include: Vec::new(),
            exclude: Vec::new(),
            sort: Sort::default(),
            reverse: false,
            after: None,
            offset: 0,
            limit: DEFAULT_LIMIT,
            collapse_series: false,
            collapse_editions: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    pub ids: Vec<ArchiveId>,
    pub total: u64,
    pub next_after: Option<ArchiveId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagCount {
    pub tag: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error("archive id {0} appears more than once")]
    DuplicateId(ArchiveId),
    #[error("the index holds at most u32::MAX archives")]
    TooManyArchives,
    #[error("the index holds at most u32::MAX distinct tags")]
    TooManyTags,
    #[error("tag index {0} is out of bounds")]
    InvalidTagIndex(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SearchError {
    #[error("cursor archive {0} is not in the index")]
    UnknownCursor(ArchiveId),
}

struct SortOrder {
    order: Vec<u32>,
    rank: Vec<u32>,
}

impl SortOrder {
    fn new(order: Vec<u32>) -> Self {
        let mut rank = vec![0; order.len()];
        for (pos, &doc) in order.iter().enumerate() {
            rank[doc as usize] = pos as u32;
        }
        Self { order, rank }
    }

    #[inline]
    fn rank(&self, doc: u32, reverse: bool) -> usize {
        let r = self.rank[doc as usize] as usize;
        if reverse { self.order.len() - 1 - r } else { r }
    }
}

struct MetaRow {
    id: ArchiveId,
    date_added: i64,
    page_count: u32,
    is_new: bool,
    has_source: bool,
    series: Option<(i64, u32)>,
    edition_group: Option<(i64, bool)>,
}

struct DocMeta {
    ids: Vec<ArchiveId>,
    doc_of: FastHashMap<ArchiveId, u32>,
    dates: Vec<i64>,
    page_counts: Vec<u32>,
    new_docs: Vec<u32>,
    missing_source_docs: Vec<u32>,
    series_docs: Vec<u32>,
    doc_series: FastHashMap<u32, (i64, u32)>,
    edition_docs: Vec<u32>,
    doc_edition: FastHashMap<u32, (i64, bool)>,
}

pub(crate) struct IndexCore {
    pub(crate) ids: Vec<ArchiveId>,
    pub(crate) doc_of: FastHashMap<ArchiveId, u32>,
    tags: TagIndex,
    pub(crate) tag_docs: Vec<RoaringBitmap>,
    tags_by_size: Vec<u32>,
    doc_tag_start: Vec<usize>,
    doc_tags: Vec<u32>,
    title_index: TitleIndex,
    pub(crate) by_title: SortOrder,
    by_date: SortOrder,
    by_pages: SortOrder,
    by_namespace: Mutex<HashMap<String, Arc<SortOrder>>>,
    page_counts: Vec<u32>,
    all_docs: RoaringBitmap,
    new_docs: RoaringBitmap,
    missing_source_docs: RoaringBitmap,
    untagged_docs: RoaringBitmap,
    pub(crate) series_docs: RoaringBitmap,
    collapsed_all: OnceLock<RoaringBitmap>,
    pub(crate) doc_series: FastHashMap<u32, (i64, u32)>,
    #[cfg(test)]
    series_visits: AtomicUsize,
    #[cfg(test)]
    tag_bitmaps: AtomicUsize,
}

pub(crate) type FastHashSet<T> = HashSet<T, FastBuildHasher>;

pub(crate) struct EditionIndex {
    pub(crate) docs: RoaringBitmap,
    pub(crate) doc_edition: FastHashMap<u32, (i64, bool)>,
    pub(crate) groups_with_series: FastHashSet<i64>,
    all_have_primary: bool,
    collapsed_editions_all: OnceLock<RoaringBitmap>,
    collapsed_both_all: OnceLock<RoaringBitmap>,
}

impl EditionIndex {
    fn from_parts(
        edition_docs: Vec<u32>,
        doc_edition: FastHashMap<u32, (i64, bool)>,
        series_docs: &RoaringBitmap,
    ) -> Self {
        let mut docs = RoaringBitmap::from_sorted_iter(edition_docs).unwrap();
        docs.optimize();
        let mut group_has_primary: FastHashMap<i64, bool> = FastHashMap::default();
        let mut groups_with_series = FastHashSet::default();
        for (&doc, &(gid, is_primary)) in &doc_edition {
            let entry = group_has_primary.entry(gid).or_insert(false);
            *entry |= is_primary;
            if series_docs.contains(doc) {
                groups_with_series.insert(gid);
            }
        }
        let all_have_primary = group_has_primary.values().all(|&has| has);
        Self {
            docs,
            doc_edition,
            groups_with_series,
            all_have_primary,
            collapsed_editions_all: OnceLock::new(),
            collapsed_both_all: OnceLock::new(),
        }
    }
}

pub struct Index {
    pub(crate) core: Arc<IndexCore>,
    pub(crate) editions: Arc<EditionIndex>,
}

impl Index {
    pub fn build(records: impl IntoIterator<Item = ArchiveRecord>) -> Result<Self, BuildError> {
        let records: Vec<ArchiveRecord> = records.into_iter().collect();
        let meta = collect_meta(records.len(), |i| {
            let r = &records[i];
            MetaRow {
                id: r.id,
                date_added: r.date_added,
                page_count: r.page_count,
                is_new: r.is_new,
                has_source: r.has_source,
                series: r.series,
                edition_group: r.edition_group,
            }
        })?;
        let n = records.len();
        let threads = if n < 4_096 { 1 } else { worker_count(n) };
        let est = if threads == 1 {
            0
        } else {
            (n * 10 / (threads * threads)).max(64)
        };

        let (title_index, by_title, by_pages, by_date, shard_tags) = {
            let per_worker = par_chunks(n, threads, |lo, hi| {
                let slice = &records[lo..hi];
                let titles: Vec<&str> = slice.iter().map(|r| r.title.as_str()).collect();
                let tc = process_title_chunk(&titles, lo as u32, threads);
                let mut tb: TagShardBuckets<'_> =
                    (0..threads).map(|_| Vec::with_capacity(est)).collect();
                for (off, rec) in slice.iter().enumerate() {
                    let doc = (lo + off) as u32;
                    for tag in &rec.tags {
                        let norm = normalize_tag_cow(tag);
                        tb[shard_str(norm.as_ref(), threads)].push((norm, doc));
                    }
                }
                (tc, tb)
            });
            let (mut chunks, worker_tags): (Vec<TitleChunk>, Vec<TagShardBuckets<'_>>) =
                per_worker.into_iter().unzip();
            let title_keys = TitleKeys::take_from(&mut chunks, n);
            let (ids, dates, pages, tags_ref) = (
                meta.ids.as_slice(),
                meta.dates.as_slice(),
                meta.page_counts.as_slice(),
                &worker_tags,
            );
            let (by_title, by_pages, by_date, shard_tags) = if threads == 1 {
                let bt = build_title_order(&title_keys, ids, 1);
                let bp = build_pages_order(pages, &bt, 1);
                let bd = build_date_order(dates, ids, 1);
                (bt, bp, bd, vec![reduce_tag_shard(tags_ref, 0)])
            } else {
                std::thread::scope(|s2| {
                    let h_tp = s2.spawn(move || {
                        let bt = build_title_order(&title_keys, ids, 2);
                        let bp = build_pages_order(pages, &bt, 2);
                        (bt, bp)
                    });
                    let h_date = s2.spawn(move || build_date_order(dates, ids, 2));
                    let th: Vec<_> = (0..threads)
                        .map(|b| s2.spawn(move || reduce_tag_shard(tags_ref, b)))
                        .collect();
                    let st = th.into_iter().map(|h| h.join().unwrap()).collect();
                    let (bt, bp) = h_tp.join().unwrap();
                    (bt, bp, h_date.join().unwrap(), st)
                })
            };
            drop(worker_tags);
            (
                TitleIndex::finish(chunks, n, threads),
                by_title,
                by_pages,
                by_date,
                shard_tags,
            )
        };
        drop(records);

        let total_tags: usize = shard_tags.iter().map(Vec::len).sum();
        check_capacity(total_tags, BuildError::TooManyTags)?;
        let (sorted_names, tag_docs) = merge_sorted_tag_shards(shard_tags, total_tags);
        Ok(finish_index(
            meta,
            title_index,
            by_title,
            by_date,
            by_pages,
            sorted_names,
            tag_docs,
        ))
    }

    /// 从共享标签词表与密集标签下标直接构建索引，语义与 [`Index::build`] 完全一致。
    pub fn build_from_dense<'a, S: AsRef<str> + Sync>(
        tag_names: &[S],
        archives: &[DenseArchive<'a>],
    ) -> Result<Self, BuildError> {
        let meta = collect_meta(archives.len(), |i| {
            let a = &archives[i];
            MetaRow {
                id: a.id,
                date_added: a.date_added,
                page_count: a.page_count,
                is_new: a.is_new,
                has_source: a.has_source,
                series: a.series,
                edition_group: a.edition_group,
            }
        })?;
        let mut used = vec![0u32; tag_names.len()];
        for archive in archives {
            for &tid in archive.tags {
                let slot = used
                    .get_mut(tid as usize)
                    .ok_or(BuildError::InvalidTagIndex(tid))?;
                *slot = slot.saturating_add(1);
            }
        }

        let mut remap = vec![u32::MAX; tag_names.len()];
        let (sorted_names, mut postings) = if is_sorted_normalized(tag_names) {
            let (mut names, mut posts) = (Vec::new(), Vec::new());
            for (raw_id, &count) in used.iter().enumerate() {
                if count > 0 {
                    check_capacity(names.len() + 1, BuildError::TooManyTags)?;
                    remap[raw_id] = names.len() as u32;
                    names.push(tag_names[raw_id].as_ref().to_owned());
                    posts.push(Vec::with_capacity(count as usize));
                }
            }
            (names, posts)
        } else {
            let mut map: FastHashMap<String, Vec<usize>> = FastHashMap::default();
            for (raw_id, &count) in used.iter().enumerate() {
                if count > 0 {
                    map.entry(normalize_tag_cow(tag_names[raw_id].as_ref()).into_owned())
                        .or_default()
                        .push(raw_id);
                }
            }
            check_capacity(map.len(), BuildError::TooManyTags)?;
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
            let (mut names, mut posts) = (
                Vec::with_capacity(entries.len()),
                Vec::with_capacity(entries.len()),
            );
            for (new_id, (name, raw_ids)) in entries.into_iter().enumerate() {
                let mut cap = 0usize;
                for raw_id in raw_ids {
                    remap[raw_id] = new_id as u32;
                    cap += used[raw_id] as usize;
                }
                names.push(name);
                posts.push(Vec::with_capacity(cap));
            }
            (names, posts)
        };
        for (i, archive) in archives.iter().enumerate() {
            let doc = i as u32;
            for &raw_tid in archive.tags {
                let list = &mut postings[remap[raw_tid as usize] as usize];
                if list.last() != Some(&doc) {
                    list.push(doc);
                }
            }
        }

        let n = archives.len();
        let threads = worker_count(n);
        let raw_titles: Vec<&str> = archives.iter().map(|a| a.title).collect();
        let (mut chunks, tag_docs) = std::thread::scope(|s| {
            let h_tags = s.spawn(|| {
                let t_workers = worker_count(postings.len());
                let results = par_chunks(postings.len(), t_workers, |lo, hi| {
                    postings[lo..hi]
                        .iter()
                        .map(|docs| {
                            let mut bm =
                                RoaringBitmap::from_sorted_iter(docs.iter().copied()).unwrap();
                            bm.optimize();
                            bm
                        })
                        .collect::<Vec<_>>()
                });
                results.into_iter().flatten().collect::<Vec<_>>()
            });
            let chunks = par_chunks(n, threads, |lo, hi| {
                process_title_chunk(&raw_titles[lo..hi], lo as u32, threads)
            });
            (chunks, h_tags.join().unwrap())
        });
        drop(postings);

        let title_keys = TitleKeys::take_from(&mut chunks, n);
        let (title_index, (by_title, by_pages), by_date) = std::thread::scope(|s| {
            let h_ti = s.spawn(|| TitleIndex::finish(chunks, n, threads));
            let h_tp = s.spawn(|| {
                let bt = build_title_order(&title_keys, &meta.ids, threads.min(4));
                let bp = build_pages_order(&meta.page_counts, &bt, threads.min(4));
                (bt, bp)
            });
            let bd = build_date_order(&meta.dates, &meta.ids, threads.min(4));
            (h_ti.join().unwrap(), h_tp.join().unwrap(), bd)
        });
        drop(title_keys);
        Ok(finish_index(
            meta,
            title_index,
            by_title,
            by_date,
            by_pages,
            sorted_names,
            tag_docs,
        ))
    }

    /// Share the immutable core index while replacing only the lightweight edition-group folding table.
    pub fn with_editions(&self, members: impl IntoIterator<Item = (ArchiveId, i64, bool)>) -> Self {
        let mut edition_docs = Vec::new();
        let mut doc_edition = FastHashMap::default();
        for (archive_id, group_id, is_primary) in members {
            if let Some(&doc) = self.core.doc_of.get(&archive_id) {
                edition_docs.push(doc);
                doc_edition.insert(doc, (group_id, is_primary));
            }
        }
        edition_docs.sort_unstable();
        edition_docs.dedup();
        Self {
            core: self.core.clone(),
            editions: Arc::new(EditionIndex::from_parts(
                edition_docs,
                doc_edition,
                &self.core.series_docs,
            )),
        }
    }

    pub fn search(&self, query: &Query) -> Result<SearchResult, SearchError> {
        let cursor_doc = match query.after {
            None => None,
            Some(id) => Some(
                *self
                    .core
                    .doc_of
                    .get(&id)
                    .ok_or(SearchError::UnknownCursor(id))?,
            ),
        };
        let mut matches = self.evaluate(query);
        let do_editions = query.collapse_editions && !self.editions.docs.is_empty();
        let do_series = query.collapse_series && !self.core.series_docs.is_empty();
        let mut cached_ns_order: Option<Arc<SortOrder>> = None;

        if !matches.is_empty() && (do_editions || do_series) {
            if matches.len() == self.core.ids.len() as u64
                && (!do_editions || self.editions.all_have_primary)
            {
                // Full-library representative sets are identical across pages (every group's
                // primary is present in `all_docs`), so reuse cached bitmaps.
                matches = match (do_editions, do_series) {
                    (true, true) => {
                        Cow::Borrowed(self.editions.collapsed_both_all.get_or_init(|| {
                            let mut all = self.core.all_docs.clone();
                            self.collapse_editions(&mut all, &self.core.by_title, false);
                            self.collapse_series(&mut all);
                            all
                        }))
                    }
                    (true, false) => {
                        Cow::Borrowed(self.editions.collapsed_editions_all.get_or_init(|| {
                            let mut all = self.core.all_docs.clone();
                            self.collapse_editions(&mut all, &self.core.by_title, false);
                            all
                        }))
                    }
                    (false, true) => Cow::Borrowed(self.core.collapsed_all.get_or_init(|| {
                        let mut all = self.core.all_docs.clone();
                        self.collapse_series(&mut all);
                        all
                    })),
                    (false, false) => matches,
                };
            } else {
                if do_editions {
                    let order = match &query.sort {
                        Sort::Title => &self.core.by_title,
                        Sort::DateAddedNewest => &self.core.by_date,
                        Sort::Pages => &self.core.by_pages,
                        Sort::Namespace(ns) if query.limit > 0 || do_series => {
                            cached_ns_order = self.namespace_order(ns);
                            cached_ns_order.as_deref().unwrap_or(&self.core.by_title)
                        }
                        Sort::Namespace(_) => &self.core.by_title,
                    };
                    self.collapse_editions(matches.to_mut(), order, query.reverse);
                }
                if do_series {
                    self.collapse_series(matches.to_mut());
                }
            }
        }
        let total = matches.len();
        if query.limit == 0 || total == 0 {
            return Ok(SearchResult {
                ids: Vec::new(),
                total,
                next_after: None,
            });
        }
        let order = match &query.sort {
            Sort::Title => &self.core.by_title,
            Sort::DateAddedNewest => &self.core.by_date,
            Sort::Pages => &self.core.by_pages,
            Sort::Namespace(ns) => {
                if cached_ns_order.is_none() {
                    cached_ns_order = self.namespace_order(ns);
                }
                cached_ns_order.as_deref().unwrap_or(&self.core.by_title)
            }
        };
        let start = cursor_doc.map_or(0, |doc| order.rank(doc, query.reverse) + 1);
        let mut page = self.page(
            matches.as_ref(),
            order,
            query.reverse,
            start,
            query.offset,
            query.limit.saturating_add(1),
        );
        let next_after = if page.len() > query.limit {
            page.truncate(query.limit);
            page.last().map(|&doc| self.core.ids[doc as usize])
        } else {
            None
        };
        Ok(SearchResult {
            ids: page
                .into_iter()
                .map(|doc| self.core.ids[doc as usize])
                .collect(),
            total,
            next_after,
        })
    }

    pub fn facets(&self, query: &Query, limit: usize) -> Vec<TagCount> {
        if limit == 0 {
            return Vec::new();
        }
        let matches = self.evaluate(query);
        if matches.is_empty() {
            return Vec::new();
        }
        let limit = limit.min(self.core.tags.len());
        let top = if matches.len() * FACET_DIVISOR < self.core.ids.len() as u64 {
            self.top_tags_per_doc(matches.as_ref(), limit)
        } else {
            self.top_tags_by_size(matches.as_ref(), limit)
        };
        top.into_sorted()
            .into_iter()
            .map(|(count, tag)| TagCount {
                tag: self.core.tags.name(tag as usize).to_owned(),
                count,
            })
            .collect()
    }

    pub fn suggest_tags(&self, prefix: &str, limit: usize) -> Vec<TagCount> {
        let prefix = normalize_tag_cow(prefix);
        if prefix.is_empty() || limit == 0 {
            return Vec::new();
        }
        self.core
            .tags
            .suggest(prefix.as_ref(), limit, &self.core.tags_by_size)
            .into_iter()
            .map(|tag| TagCount {
                tag: self.core.tags.name(tag).to_owned(),
                count: self.core.tag_docs[tag].len(),
            })
            .collect()
    }

    pub fn random(&self, query: &Query, seed: u64) -> Option<ArchiveId> {
        let matches = self.evaluate(query);
        let count = matches.len();
        if count == 0 {
            return None;
        }
        Some(self.core.ids[matches.select((seed % count) as u32)? as usize])
    }

    fn collapse_editions(&self, matches: &mut RoaringBitmap, order: &SortOrder, reverse: bool) {
        let members = &*matches & &self.editions.docs;
        if members.is_empty() {
            return;
        }
        // Prefer the group's primary archive whenever it is in `matches`; otherwise pick the
        // best-ranked matched member under the active sort order.
        let mut best_by_group: FastHashMap<i64, (bool, usize, u32)> = FastHashMap::default();
        for doc in &members {
            let (group_id, is_primary) = self.editions.doc_edition[&doc];
            let cand = (!is_primary, order.rank(doc, reverse), doc);
            best_by_group
                .entry(group_id)
                .and_modify(|best| *best = (*best).min(cand))
                .or_insert(cand);
        }
        *matches -= &members;
        matches.extend(best_by_group.into_values().map(|(_, _, doc)| doc));
    }

    fn collapse_series(&self, matches: &mut RoaringBitmap) {
        let members = &*matches & &self.core.series_docs;
        #[cfg(test)]
        self.core
            .series_visits
            .fetch_add(members.len() as usize, Ordering::Relaxed);
        if members.is_empty() {
            return;
        }
        let mut first: FastHashMap<i64, (u32, u32, u32)> = FastHashMap::default();
        for doc in &members {
            let (series, volume) = self.core.doc_series[&doc];
            let cand = (volume, self.core.by_title.rank[doc as usize], doc);
            first
                .entry(series)
                .and_modify(|best| *best = (*best).min(cand))
                .or_insert(cand);
        }
        *matches -= &members;
        matches.extend(first.into_values().map(|(_, _, doc)| doc));
    }

    pub(crate) fn tags_of(&self, doc: u32) -> &[u32] {
        let i = doc as usize;
        &self.core.doc_tags[self.core.doc_tag_start[i]..self.core.doc_tag_start[i + 1]]
    }

    fn top_tags_per_doc(&self, matches: &RoaringBitmap, limit: usize) -> TopTags {
        let mut top = TopTags::new(limit);
        let doc_count = matches.len() as usize;
        if doc_count <= 256 && doc_count.saturating_mul(32) < self.core.tags.len() {
            let mut counts: FastHashMap<u32, u32> = FastHashMap::with_capacity_and_hasher(
                doc_count.saturating_mul(16),
                FastBuildHasher,
            );
            for doc in matches {
                for &tag in self.tags_of(doc) {
                    *counts.entry(tag).or_insert(0) += 1;
                }
            }
            for (tag, count) in counts {
                top.offer(u64::from(count), tag);
            }
            return top;
        }
        let mut counts = vec![0u32; self.core.tags.len()];
        let mut seen = Vec::new();
        for doc in matches {
            for &tag in self.tags_of(doc) {
                if counts[tag as usize] == 0 {
                    seen.push(tag);
                }
                counts[tag as usize] += 1;
            }
        }
        for tag in seen {
            top.offer(u64::from(counts[tag as usize]), tag);
        }
        top
    }

    fn top_tags_by_size(&self, matches: &RoaringBitmap, limit: usize) -> TopTags {
        let mut top = TopTags::new(limit);
        for &tag in &self.core.tags_by_size {
            let docs = &self.core.tag_docs[tag as usize];
            if top.weakest().is_some_and(|weakest| docs.len() < weakest) {
                break;
            }
            let count = docs.intersection_len(matches);
            if count > 0 {
                top.offer(count, tag);
            }
        }
        top
    }

    fn evaluate(&self, query: &Query) -> Cow<'_, RoaringBitmap> {
        let mut result: Cow<'_, RoaringBitmap> = match query.include.as_slice() {
            [] => Cow::Borrowed(&self.core.all_docs),
            [single] => self.term_docs(single, None),
            many => {
                let mut fast = Vec::with_capacity(many.len());
                let mut deferred = Vec::new();
                for term in many {
                    if term_priority(term) <= 1 {
                        let bm = self.term_docs(term, None);
                        if bm.is_empty() {
                            return Cow::Owned(RoaringBitmap::new());
                        }
                        fast.push(bm);
                    } else {
                        deferred.push(term);
                    }
                }
                let mut acc = if fast.is_empty() {
                    None
                } else {
                    fast.sort_unstable_by_key(|bm| bm.len());
                    let mut it = fast.into_iter();
                    let mut cur = it.next().unwrap();
                    for rhs in it {
                        intersect_into(&mut cur, rhs);
                        if cur.is_empty() {
                            return Cow::Owned(RoaringBitmap::new());
                        }
                    }
                    Some(cur)
                };
                deferred.sort_unstable_by_key(|t| term_priority(t));
                for term in deferred {
                    let next = match &acc {
                        None => self.term_docs(term, None),
                        Some(m) => self.term_docs_intersected(term, m.as_ref()),
                    };
                    if next.is_empty() {
                        return Cow::Owned(RoaringBitmap::new());
                    }
                    acc = Some(next);
                }
                acc.unwrap_or(Cow::Borrowed(&self.core.all_docs))
            }
        };

        for term in &query.exclude {
            if result.is_empty() {
                break;
            }
            match term {
                Term::Pages(cmp) if result.len() <= 65_536 => {
                    let kept = result
                        .iter()
                        .filter(|&d| !cmp.matches(self.core.page_counts[d as usize]));
                    result = Cow::Owned(RoaringBitmap::from_sorted_iter(kept).unwrap());
                }
                _ => {
                    let sub = self.term_docs(term, Some(result.as_ref()));
                    if !sub.is_empty() {
                        *result.to_mut() -= sub.as_ref();
                    }
                }
            }
        }
        result
    }

    fn term_docs_intersected<'a>(
        &'a self,
        term: &Term,
        mask: &RoaringBitmap,
    ) -> Cow<'a, RoaringBitmap> {
        if let Term::Pages(cmp) = term
            && mask.len() <= 65_536
        {
            let kept = mask
                .iter()
                .filter(|&d| cmp.matches(self.core.page_counts[d as usize]));
            return Cow::Owned(RoaringBitmap::from_sorted_iter(kept).unwrap());
        }
        let rhs = self.term_docs(term, Some(mask));
        match term {
            Term::TagPrefix(_) | Term::TagContains(_) | Term::TitleContains(_) | Term::Any(_) => {
                rhs
            }
            _ => match rhs {
                Cow::Borrowed(b) => Cow::Owned(b & mask),
                Cow::Owned(mut b) => {
                    b &= mask;
                    Cow::Owned(b)
                }
            },
        }
    }

    // 小分类配宽泛词条时，逐本查标签比先合并全库数万个倒排表再取交集便宜。
    // 稀有词或大命中集仍走倒排路径。
    fn masked_tag_docs(
        &self,
        mask: Option<&RoaringBitmap>,
        candidates: u64,
        matches: impl Fn(usize) -> bool,
    ) -> Option<RoaringBitmap> {
        let mask = mask?;
        let size = mask.len();
        if size > 1_024 || size * 4 >= candidates {
            return None;
        }
        let docs = mask
            .iter()
            .filter(|&doc| self.tags_of(doc).iter().any(|&tag| matches(tag as usize)));
        Some(RoaringBitmap::from_sorted_iter(docs).unwrap())
    }

    fn term_docs<'a>(
        &'a self,
        term: &Term,
        mask: Option<&RoaringBitmap>,
    ) -> Cow<'a, RoaringBitmap> {
        match term {
            Term::Tag(name) => match self.core.tags.exact(normalize_tag_cow(name).as_ref()) {
                Some(i) => Cow::Borrowed(&self.core.tag_docs[i]),
                None => Cow::Owned(RoaringBitmap::new()),
            },
            Term::TagPrefix(prefix) => {
                let (lo, hi) = self
                    .core
                    .tags
                    .prefix_range(normalize_tag_cow(prefix).as_ref());
                if let Some(docs) =
                    self.masked_tag_docs(mask, (hi - lo) as u64, |t| (lo..hi).contains(&t))
                {
                    return Cow::Owned(docs);
                }
                let bitmaps: Vec<_> = (lo..hi).map(|i| &self.core.tag_docs[i]).collect();
                #[cfg(test)]
                self.core
                    .tag_bitmaps
                    .fetch_add(bitmaps.len(), Ordering::Relaxed);
                union_bitmaps(&bitmaps, mask)
            }
            Term::TagContains(needle) => {
                let needle = normalize_tag_cow(needle);
                if needle.is_empty() {
                    let mut all_tagged = &self.core.all_docs - &self.core.untagged_docs;
                    if let Some(m) = mask {
                        all_tagged &= m;
                    }
                    return Cow::Owned(all_tagged);
                }
                let Some((candidates, exact)) = self.core.tags.candidate_ranks(&needle) else {
                    return Cow::Owned(RoaringBitmap::new());
                };
                let finder = memchr::memmem::Finder::new(needle.as_bytes());
                let contains = |t| finder.find(self.core.tags.name_bytes(t)).is_some();
                if let Some(docs) = self.masked_tag_docs(mask, candidates.len(), contains) {
                    return Cow::Owned(docs);
                }
                let bitmaps: Vec<_> = candidates
                    .iter()
                    .map(|r| self.core.tags_by_size[r as usize] as usize)
                    .filter(|&t| exact || contains(t))
                    .map(|i| &self.core.tag_docs[i])
                    .collect();
                #[cfg(test)]
                self.core
                    .tag_bitmaps
                    .fetch_add(bitmaps.len(), Ordering::Relaxed);
                union_bitmaps(&bitmaps, mask)
            }
            Term::TitleContains(needle) => {
                self.core
                    .title_index
                    .search(&scan_text(needle), &self.core.all_docs, mask)
            }
            Term::Any(terms) => match terms.as_slice() {
                [] => Cow::Owned(RoaringBitmap::new()),
                [only] => match (mask, self.term_docs(only, mask)) {
                    (Some(m), Cow::Borrowed(b)) => Cow::Owned(b & m),
                    (Some(m), Cow::Owned(mut b)) => {
                        b &= m;
                        Cow::Owned(b)
                    }
                    (None, bm) => bm,
                },
                many => {
                    let mut docs = RoaringBitmap::new();
                    for child in many {
                        docs |= self.term_docs(child, mask).as_ref();
                    }
                    if let Some(m) = mask {
                        docs &= m;
                    }
                    Cow::Owned(docs)
                }
            },
            Term::Archives(ids) => {
                let mut docs: Vec<u32> = ids
                    .iter()
                    .filter_map(|id| self.core.doc_of.get(id).copied())
                    .collect();
                docs.sort_unstable();
                docs.dedup();
                Cow::Owned(RoaringBitmap::from_sorted_iter(docs).unwrap())
            }
            Term::Pages(cmp) => self.pages_docs(*cmp),
            Term::New => Cow::Borrowed(&self.core.new_docs),
            Term::Untagged => Cow::Borrowed(&self.core.untagged_docs),
            Term::MissingSource => Cow::Borrowed(&self.core.missing_source_docs),
        }
    }

    fn pages_docs(&self, cmp: Comparison) -> Cow<'_, RoaringBitmap> {
        let n = self.core.ids.len();
        if n == 0 {
            return Cow::Owned(RoaringBitmap::new());
        }
        let bound = |target: u32| {
            self.core
                .by_pages
                .order
                .partition_point(|&doc| self.core.page_counts[doc as usize] < target)
        };
        let (lo, hi) = match cmp {
            Comparison::Less(b) => (0, bound(b)),
            Comparison::AtMost(b) => (0, b.checked_add(1).map_or(n, bound)),
            Comparison::Equal(b) => (bound(b), b.checked_add(1).map_or(n, bound)),
            Comparison::AtLeast(b) => (bound(b), n),
            Comparison::Greater(b) => (b.checked_add(1).map_or(n, bound), n),
        };
        let matched = hi - lo;
        if matched == 0 {
            return Cow::Owned(RoaringBitmap::new());
        }
        if matched == n {
            return Cow::Borrowed(&self.core.all_docs);
        }
        if matched <= n / 8 {
            let mut docs = self.core.by_pages.order[lo..hi].to_vec();
            docs.sort_unstable();
            return Cow::Owned(RoaringBitmap::from_sorted_iter(docs).unwrap());
        }
        if n - matched <= n / 8 {
            let mut excl = Vec::with_capacity(n - matched);
            excl.extend_from_slice(&self.core.by_pages.order[..lo]);
            excl.extend_from_slice(&self.core.by_pages.order[hi..]);
            excl.sort_unstable();
            let mut docs = self.core.all_docs.clone();
            docs -= RoaringBitmap::from_sorted_iter(excl).unwrap();
            return Cow::Owned(docs);
        }
        let docs = (0..n as u32).filter(|&d| cmp.matches(self.core.page_counts[d as usize]));
        Cow::Owned(RoaringBitmap::from_sorted_iter(docs).unwrap())
    }

    fn namespace_order(&self, namespace: &str) -> Option<Arc<SortOrder>> {
        let prefix = format!("{}:", normalize_tag_cow(namespace));
        let (lo, hi) = self.core.tags.prefix_range(&prefix);
        if lo == hi {
            return None;
        }
        if let Some(order) = self
            .core
            .by_namespace
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&prefix)
        {
            return Some(order.clone());
        }

        let val_count = hi - lo;
        let (mut key_bytes, mut key_start, mut prefixes) = (
            Vec::new(),
            Vec::with_capacity(val_count + 1),
            Vec::with_capacity(val_count),
        );
        for tag in lo..hi {
            let start = key_bytes.len();
            key_start.push(start);
            natural::push_natural_key(&mut key_bytes, &self.core.tags.name(tag)[prefix.len()..]);
            prefixes.push(prefix_u64(&key_bytes[start..]));
        }
        key_start.push(key_bytes.len());
        let mut val_order: Vec<u32> = (0..val_count as u32).collect();
        let val_slice = |i: usize| &key_bytes[key_start[i]..key_start[i + 1]];
        par_sort_unstable_by(&mut val_order, worker_count(val_count), |&a, &b| {
            let (a, b) = (a as usize, b as usize);
            prefixes[a]
                .cmp(&prefixes[b])
                .then_with(|| val_slice(a).cmp(val_slice(b)))
        });
        let mut value_rank = vec![0u32; val_count];
        let mut rank = 0u32;
        for (pos, &idx) in val_order.iter().enumerate() {
            if pos > 0 && val_slice(idx as usize) != val_slice(val_order[pos - 1] as usize) {
                rank += 1;
            }
            value_rank[idx as usize] = rank;
        }
        drop(key_bytes);

        let n = self.core.ids.len();
        let threads = worker_count(n);
        let (lo_u32, hi_u32) = (lo as u32, hi as u32);
        let parts = par_chunks(n, threads, |start, end| {
            let mut out = Vec::with_capacity(end - start);
            for doc in start..end {
                let mut best = u32::MAX;
                for &tag in &self.core.doc_tags
                    [self.core.doc_tag_start[doc]..self.core.doc_tag_start[doc + 1]]
                {
                    if tag >= lo_u32 && tag < hi_u32 {
                        best = best.min(value_rank[(tag - lo_u32) as usize]);
                    }
                }
                out.push((
                    (u64::from(best) << 32) | u64::from(self.core.by_title.rank[doc]),
                    doc as u32,
                ));
            }
            out
        });
        let mut entries: Vec<(u64, u32)> = parts.into_iter().flatten().collect();
        par_sort_unstable_by(&mut entries, threads, |a, b| a.0.cmp(&b.0));
        let order = Arc::new(SortOrder::new(
            entries.into_iter().map(|(_, d)| d).collect(),
        ));
        Some(
            self.core
                .by_namespace
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(prefix)
                .or_insert(order)
                .clone(),
        )
    }

    fn page(
        &self,
        matches: &RoaringBitmap,
        order: &SortOrder,
        reverse: bool,
        start: usize,
        skip: usize,
        take: usize,
    ) -> Vec<u32> {
        let total = self.core.ids.len();
        if matches.len() == total as u64 {
            let begin = start.saturating_add(skip);
            if begin >= total {
                return Vec::new();
            }
            let end = begin.saturating_add(take).min(total);
            return if reverse {
                order.order[total - end..total - begin]
                    .iter()
                    .rev()
                    .copied()
                    .collect()
            } else {
                order.order[begin..end].to_vec()
            };
        }
        if matches.len() * DENSE_DIVISOR >= total as u64 {
            return if reverse {
                collect_dense_page(
                    order.order.iter().rev().copied(),
                    matches,
                    start,
                    skip,
                    take,
                )
            } else {
                collect_dense_page(order.order.iter().copied(), matches, start, skip, take)
            };
        }
        if start == 0 && skip == 0 && take > 0 && matches.len() > (take as u64).saturating_mul(4) {
            let mut heap: BinaryHeap<(usize, u32)> = BinaryHeap::with_capacity(take);
            for doc in matches.iter() {
                let r = order.rank(doc, reverse);
                if heap.len() < take {
                    heap.push((r, doc));
                } else if let Some(mut worst) = heap.peek_mut()
                    && r < worst.0
                {
                    *worst = (r, doc);
                }
            }
            return heap.into_sorted_vec().into_iter().map(|(_, d)| d).collect();
        }
        let mut ranked: Vec<(usize, u32)> = matches
            .iter()
            .filter_map(|doc| {
                let r = order.rank(doc, reverse);
                (r >= start).then_some((r, doc))
            })
            .collect();
        let end = skip.saturating_add(take);
        if ranked.len() > end {
            ranked.select_nth_unstable_by_key(end, |&(r, _)| r);
            ranked.truncate(end);
        }
        ranked.sort_unstable_by_key(|&(r, _)| r);
        ranked.into_iter().skip(skip).map(|(_, d)| d).collect()
    }
}

type TagShardBuckets<'a> = Vec<Vec<(Cow<'a, str>, u32)>>;

fn collect_meta(n: usize, mut get: impl FnMut(usize) -> MetaRow) -> Result<DocMeta, BuildError> {
    check_capacity(n, BuildError::TooManyArchives)?;
    let mut ids = Vec::with_capacity(n);
    let mut doc_of = FastHashMap::with_capacity_and_hasher(n, FastBuildHasher);
    let mut dates = Vec::with_capacity(n);
    let mut page_counts = Vec::with_capacity(n);
    let mut missing_source_docs = Vec::new();
    let (mut new_docs, mut series_docs, mut doc_series) =
        (Vec::new(), Vec::new(), FastHashMap::default());
    let (mut edition_docs, mut doc_edition) = (Vec::new(), FastHashMap::default());
    for i in 0..n {
        let doc = i as u32;
        let row = get(i);
        if doc_of.insert(row.id, doc).is_some() {
            return Err(BuildError::DuplicateId(row.id));
        }
        ids.push(row.id);
        dates.push(row.date_added);
        page_counts.push(row.page_count);
        if row.is_new {
            new_docs.push(doc);
        }
        if !row.has_source {
            missing_source_docs.push(doc);
        }
        if let Some(s) = row.series {
            series_docs.push(doc);
            doc_series.insert(doc, s);
        }
        if let Some(e) = row.edition_group {
            edition_docs.push(doc);
            doc_edition.insert(doc, e);
        }
    }
    Ok(DocMeta {
        ids,
        doc_of,
        dates,
        page_counts,
        new_docs,
        missing_source_docs,
        series_docs,
        doc_series,
        edition_docs,
        doc_edition,
    })
}

fn reduce_tag_shard(
    per_worker: &[TagShardBuckets<'_>],
    shard: usize,
) -> Vec<(String, RoaringBitmap)> {
    let mut lists: FastHashMap<&str, Vec<u32>> = FastHashMap::default();
    for worker in per_worker {
        for (name, doc) in &worker[shard] {
            let entry = lists.entry(name.as_ref()).or_default();
            if entry.last() != Some(doc) {
                entry.push(*doc);
            }
        }
    }
    let mut out: Vec<_> = lists
        .into_iter()
        .map(|(name, docs)| {
            let mut bm = RoaringBitmap::from_sorted_iter(docs).unwrap();
            bm.optimize();
            (name.to_owned(), bm)
        })
        .collect();
    out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    out
}

fn merge_sorted_tag_shards(
    shards: Vec<Vec<(String, RoaringBitmap)>>,
    total: usize,
) -> (Vec<String>, Vec<RoaringBitmap>) {
    if shards.len() == 1 {
        return shards.into_iter().next().unwrap().into_iter().unzip();
    }
    let mut iters: Vec<_> = shards.into_iter().map(IntoIterator::into_iter).collect();
    let mut head_bm: Vec<Option<RoaringBitmap>> = vec![None; iters.len()];
    let mut heap: BinaryHeap<Reverse<(String, usize)>> = BinaryHeap::with_capacity(iters.len());
    for (idx, it) in iters.iter_mut().enumerate() {
        if let Some((name, bm)) = it.next() {
            head_bm[idx] = Some(bm);
            heap.push(Reverse((name, idx)));
        }
    }
    let (mut names, mut docs) = (Vec::with_capacity(total), Vec::with_capacity(total));
    while let Some(Reverse((name, idx))) = heap.pop() {
        names.push(name);
        docs.push(head_bm[idx].take().unwrap());
        if let Some((next_name, next_bm)) = iters[idx].next() {
            head_bm[idx] = Some(next_bm);
            heap.push(Reverse((next_name, idx)));
        }
    }
    (names, docs)
}

fn finish_index(
    meta: DocMeta,
    title_index: TitleIndex,
    by_title: SortOrder,
    by_date: SortOrder,
    by_pages: SortOrder,
    sorted_names: Vec<String>,
    tag_docs: Vec<RoaringBitmap>,
) -> Index {
    let n = meta.ids.len();
    let mut tags_by_size: Vec<u32> = (0..sorted_names.len() as u32).collect();
    tags_by_size.sort_by_key(|&tag| Reverse(tag_docs[tag as usize].len()));
    let (tags, (doc_tag_start, doc_tags)) = std::thread::scope(|s| {
        let h = s.spawn(|| doc_tag_table(n, &tag_docs));
        (
            TagIndex::build(&sorted_names, &tags_by_size),
            h.join().unwrap(),
        )
    });
    let mut untagged_docs = RoaringBitmap::from_sorted_iter(
        (0..n as u32).filter(|&d| doc_tag_start[d as usize] == doc_tag_start[d as usize + 1]),
    )
    .unwrap();
    untagged_docs.optimize();
    let mut all_docs = RoaringBitmap::new();
    all_docs.insert_range(0..n as u32);
    all_docs.optimize();
    let mut new_docs = RoaringBitmap::from_sorted_iter(meta.new_docs).unwrap();
    new_docs.optimize();
    let mut missing_source_docs =
        RoaringBitmap::from_sorted_iter(meta.missing_source_docs).unwrap();
    missing_source_docs.optimize();
    let mut series_docs = RoaringBitmap::from_sorted_iter(meta.series_docs).unwrap();
    series_docs.optimize();

    let editions = Arc::new(EditionIndex::from_parts(
        meta.edition_docs,
        meta.doc_edition,
        &series_docs,
    ));
    Index {
        core: Arc::new(IndexCore {
            ids: meta.ids,
            doc_of: meta.doc_of,
            tags,
            tag_docs,
            tags_by_size,
            doc_tag_start,
            doc_tags,
            title_index,
            by_title,
            by_date,
            by_pages,
            by_namespace: Mutex::new(HashMap::new()),
            page_counts: meta.page_counts,
            all_docs,
            new_docs,
            missing_source_docs,
            untagged_docs,
            series_docs,
            collapsed_all: OnceLock::new(),
            doc_series: meta.doc_series,
            #[cfg(test)]
            series_visits: AtomicUsize::new(0),
            #[cfg(test)]
            tag_bitmaps: AtomicUsize::new(0),
        }),
        editions,
    }
}

fn build_title_order(keys: &TitleKeys, ids: &[ArchiveId], threads: usize) -> SortOrder {
    let mut by_title: Vec<u32> = (0..ids.len() as u32).collect();
    par_sort_unstable_by(&mut by_title, threads, |&a, &b| {
        let (a, b) = (a as usize, b as usize);
        keys.prefixes[a]
            .cmp(&keys.prefixes[b])
            .then_with(|| keys.slice(a).cmp(keys.slice(b)))
            .then(ids[a].cmp(&ids[b]))
    });
    SortOrder::new(by_title)
}

fn build_date_order(dates: &[i64], ids: &[ArchiveId], threads: usize) -> SortOrder {
    let mut by_date: Vec<u32> = (0..ids.len() as u32).collect();
    par_sort_unstable_by(&mut by_date, threads, |&a, &b| {
        let (a, b) = (a as usize, b as usize);
        dates[b].cmp(&dates[a]).then(ids[b].cmp(&ids[a]))
    });
    SortOrder::new(by_date)
}

fn build_pages_order(page_counts: &[u32], by_title: &SortOrder, threads: usize) -> SortOrder {
    let max_pages = page_counts.iter().copied().max().unwrap_or(0);
    if max_pages <= 65_535 {
        let buckets = max_pages as usize + 1;
        let mut counts = vec![0usize; buckets + 1];
        for &p in page_counts {
            counts[p as usize + 1] += 1;
        }
        for i in 0..buckets {
            counts[i + 1] += counts[i];
        }
        let mut by_pages = vec![0u32; page_counts.len()];
        for &doc in &by_title.order {
            let p = page_counts[doc as usize] as usize;
            by_pages[counts[p]] = doc;
            counts[p] += 1;
        }
        return SortOrder::new(by_pages);
    }
    let mut by_pages: Vec<u32> = (0..page_counts.len() as u32).collect();
    par_sort_unstable_by(&mut by_pages, threads, |&a, &b| {
        let (a, b) = (a as usize, b as usize);
        page_counts[a]
            .cmp(&page_counts[b])
            .then(by_title.rank[a].cmp(&by_title.rank[b]))
    });
    SortOrder::new(by_pages)
}

fn collect_dense_page(
    docs: impl Iterator<Item = u32>,
    matches: &RoaringBitmap,
    start: usize,
    skip: usize,
    take: usize,
) -> Vec<u32> {
    docs.skip(start)
        .filter(|&doc| matches.contains(doc))
        .skip(skip)
        .take(take)
        .collect()
}

fn term_priority(term: &Term) -> u8 {
    match term {
        Term::Tag(_) | Term::Archives(_) => 0,
        Term::New | Term::Untagged | Term::MissingSource => 1,
        Term::TagPrefix(_) | Term::TagContains(_) => 2,
        Term::TitleContains(_) => 3,
        Term::Any(_) => 4,
        Term::Pages(_) => 5,
    }
}

fn intersect_into<'a>(acc: &mut Cow<'a, RoaringBitmap>, rhs: Cow<'a, RoaringBitmap>) {
    match acc {
        Cow::Borrowed(a) => match rhs {
            Cow::Owned(mut b) => {
                b &= *a;
                *acc = Cow::Owned(b);
            }
            Cow::Borrowed(b) => *acc = Cow::Owned(*a & b),
        },
        Cow::Owned(a) => *a &= rhs.as_ref(),
    }
}

#[inline]
fn check_capacity(len: usize, err: BuildError) -> Result<(), BuildError> {
    if len > MAX_ENTRIES { Err(err) } else { Ok(()) }
}

fn is_sorted_normalized<S: AsRef<str>>(names: &[S]) -> bool {
    let mut prev: Option<&str> = None;
    for item in names {
        let s = item.as_ref();
        if !matches!(normalize_tag_cow(s), Cow::Borrowed(b) if b.len() == s.len()) {
            return false;
        }
        if prev.is_some_and(|p| p >= s) {
            return false;
        }
        prev = Some(s);
    }
    true
}

fn doc_tag_table(doc_count: usize, tag_docs: &[RoaringBitmap]) -> (Vec<usize>, Vec<u32>) {
    let mut start = vec![0; doc_count + 1];
    for docs in tag_docs {
        for doc in docs {
            start[doc as usize + 1] += 1;
        }
    }
    for doc in 0..doc_count {
        start[doc + 1] += start[doc];
    }
    let mut tags = vec![0; start[doc_count]];
    let mut next = start.clone();
    for (tag, docs) in (0u32..).zip(tag_docs) {
        for doc in docs {
            tags[next[doc as usize]] = tag;
            next[doc as usize] += 1;
        }
    }
    (start, tags)
}

struct TopTags {
    limit: usize,
    heap: BinaryHeap<Reverse<(u64, Reverse<u32>)>>,
}

impl TopTags {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            heap: BinaryHeap::with_capacity(limit),
        }
    }

    fn weakest(&self) -> Option<u64> {
        (self.heap.len() >= self.limit)
            .then(|| self.heap.peek().map(|Reverse((c, _))| *c))
            .flatten()
    }

    fn offer(&mut self, count: u64, tag: u32) {
        let cand = Reverse((count, Reverse(tag)));
        if self.heap.len() < self.limit {
            self.heap.push(cand);
        } else if let Some(mut weakest) = self.heap.peek_mut()
            && cand < *weakest
        {
            *weakest = cand;
        }
    }

    fn into_sorted(self) -> Vec<(u64, u32)> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse((c, Reverse(t)))| (c, t))
            .collect()
    }
}

fn normalize_tag_cow(name: &str) -> Cow<'_, str> {
    let trimmed = name.trim();
    if trimmed.is_ascii() {
        return if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(trimmed.to_ascii_lowercase())
        } else {
            Cow::Borrowed(trimmed)
        };
    }
    let fixed = trimmed.chars().all(|c| {
        let mut lc = c.to_lowercase();
        lc.next() == Some(c) && lc.next().is_none()
    });
    if fixed {
        Cow::Borrowed(trimmed)
    } else {
        Cow::Owned(trimmed.to_lowercase())
    }
}

fn scan_text(text: &str) -> String {
    text.to_lowercase().replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::{ArchiveRecord, BuildError, Index, MAX_ENTRIES, Query, Term, check_capacity};

    #[test]
    fn grouped_pages_and_small_categories_avoid_repeating_library_wide_work() {
        // 每两本一组，只有第二卷带标签。精确核对结果，不能靠复用错误的代表卷通过预算。
        let index = Index::build((1..=256).map(|id| ArchiveRecord {
            id,
            title: format!("卷{id}"),
            series: Some(((id - 1) / 2, (id % 2 == 0) as u32)),
            tags: if id % 2 == 0 {
                vec![format!("artist:作者{id}")]
            } else {
                vec![]
            },
            ..Default::default()
        }))
        .unwrap();
        let mut q = Query {
            collapse_series: true,
            limit: 2,
            ..Default::default()
        };
        assert_eq!(index.search(&q).unwrap().ids, [1, 3]);
        index.core.series_visits.store(0, Ordering::Relaxed);
        q.offset = 2;
        assert_eq!(index.search(&q).unwrap().ids, [5, 7]);
        assert_eq!(
            index.core.series_visits.load(Ordering::Relaxed),
            0,
            "全库翻页不应重新折叠系列"
        );

        q.offset = 0;
        for term in [
            Term::TagPrefix("artist:".into()),
            Term::TagContains("作者".into()),
        ] {
            q.include = vec![term, Term::Archives(vec![1, 2, 4, 5])];
            assert_eq!(index.search(&q).unwrap().ids, [2, 4]);
            let combined = index.core.tag_bitmaps.swap(0, Ordering::Relaxed);
            assert!(
                combined <= 4,
                "4 本书的分类不应合并 {combined} 个标签倒排表"
            );
        }
    }

    #[test]
    fn capacity_checks_reject_overflow_above_u32_max() {
        assert_eq!(
            check_capacity(MAX_ENTRIES, BuildError::TooManyArchives),
            Ok(())
        );
        assert_eq!(
            check_capacity(MAX_ENTRIES + 1, BuildError::TooManyArchives),
            Err(BuildError::TooManyArchives)
        );
        assert_eq!(
            check_capacity(MAX_ENTRIES + 1, BuildError::TooManyTags),
            Err(BuildError::TooManyTags)
        );
    }

    #[test]
    fn title_search_matches_unicode_final_sigma() {
        let index = Index::build(vec![ArchiveRecord {
            id: 1,
            title: "ΧΑΟΣ".into(),
            tags: Vec::new(),
            page_count: 1,
            date_added: 0,
            is_new: false,
            has_source: false,
            series: None,
            edition_group: None,
        }])
        .unwrap();
        for needle in ["ΧΑΟΣ", "χαος", "ΟΣ"] {
            let query = Query {
                include: vec![Term::TitleContains(needle.into())],
                limit: 10,
                ..Default::default()
            };
            assert_eq!(index.search(&query).unwrap().ids, vec![1], "{needle}");
        }
    }
}
