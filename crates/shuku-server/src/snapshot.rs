//! 搜索和列表页读的内存快照：索引、列表元数据、阅读进度、预计算统计和分类本数。

use crate::{App, Result, db::Database, lock, now_ms};
use arc_swap::ArcSwap;
use shuku_index::{Index, ParsedQuery, Query, ReadCondition, Term};
use shuku_store::{
    Category, EditionGroup, LibraryArchive, LibraryTag, Progress, Reader, Series, Tag, Writer,
};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::sync::{Notify, watch};

#[cfg(not(test))]
const REFRESH_DELAY: Duration = Duration::from_secs(10);
#[cfg(test)]
const REFRESH_DELAY: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub(crate) reading_revision: i64,
    // 只有最新一次提交可用单本进度替代重取列表。跨过多个版本时必须重新加载。
    patch: Option<ReadingPatch>,
    pub(crate) index: Arc<Index>,
    listing: Arc<Listing>,
    timing: Timing,
    db_stamp: crate::db::DbStamp,
    progress: Arc<ProgressSets>,
    categories: Arc<Vec<Category>>,
    category_counts: Arc<Vec<u64>>,
    read_categories: Arc<Vec<ReadCategory>>,
    editions: Arc<EditionState>,
}

pub(crate) struct EditionState {
    groups: Vec<EditionGroup>,
    by_archive: HashMap<i64, usize>,
}

impl EditionState {
    fn new(groups: Vec<EditionGroup>, listing: &Listing) -> Self {
        let mut filtered = Vec::with_capacity(groups.len());
        let mut by_archive = HashMap::new();
        for group in groups {
            let members: Vec<i64> = group
                .members
                .into_iter()
                .filter(|&id| listing.archive(id).is_some())
                .collect();
            if members.len() < 2 {
                continue;
            }
            let primary_id = if members.contains(&group.primary_id) {
                group.primary_id
            } else {
                members[0]
            };
            let idx = filtered.len();
            for &id in &members {
                by_archive.insert(id, idx);
            }
            filtered.push(EditionGroup {
                id: group.id,
                primary_id,
                members,
            });
        }
        Self {
            groups: filtered,
            by_archive,
        }
    }

    fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    fn group_of(&self, archive_id: i64) -> Option<&EditionGroup> {
        let &idx = self.by_archive.get(&archive_id)?;
        Some(&self.groups[idx])
    }

    fn index_members(&self) -> impl Iterator<Item = (i64, i64, bool)> + '_ {
        self.groups.iter().flat_map(|g| {
            g.members
                .iter()
                .map(move |&id| (id, g.id, id == g.primary_id))
        })
    }
}

#[derive(Clone, Copy, serde::Serialize)]
pub(crate) struct Timing {
    built_at: i64,
    archives: usize,
    read_ms: u64,
    build_ms: u64,
}

#[derive(serde::Serialize)]
pub(crate) struct NamespaceCount {
    #[serde(rename = "namespace")]
    pub(crate) name: String,
    pub(crate) tags: usize,
    pub(crate) uses: usize,
}

struct Listing {
    tags: Vec<LibraryTag>,
    archives: Vec<LibraryArchive>,
    /// Next volume archive ID in `series.volumes` order, parallel to `archives`.
    next_volume: Vec<Option<i64>>,
    series: Vec<Series>,
    series_units: Vec<Option<crate::series::SeriesUnit>>,
    namespaces: Vec<NamespaceCount>,
    used_tags: usize,
    marked_new: usize,
}

impl Listing {
    fn new(
        tags: Vec<LibraryTag>,
        archives: Vec<LibraryArchive>,
        series: Vec<Series>,
        series_units: Vec<Option<crate::series::SeriesUnit>>,
    ) -> Self {
        let mut uses = vec![0_usize; tags.len()];
        let mut marked_new = 0;
        for archive in &archives {
            marked_new += usize::from(archive.is_new);
            for &pos in &archive.tags {
                uses[pos as usize] += 1;
            }
        }
        let mut map: HashMap<String, NamespaceCount> = HashMap::new();
        let mut used_tags = 0;
        for (tag, &count) in tags.iter().zip(&uses).filter(|(_, c)| **c > 0) {
            used_tags += 1;
            let entry = map
                .entry(tag.tag.namespace.to_lowercase())
                .or_insert_with(|| NamespaceCount {
                    name: tag.tag.namespace.clone(),
                    tags: 0,
                    uses: 0,
                });
            entry.tags += 1;
            entry.uses += count;
        }
        let mut namespaces: Vec<_> = map.into_values().collect();
        namespaces.sort_by(|a, b| b.uses.cmp(&a.uses).then_with(|| a.name.cmp(&b.name)));
        let mut next_volume = vec![None; archives.len()];
        for s in &series {
            for pair in s.volumes.windows(2) {
                if let Ok(pos) = archives.binary_search_by_key(&pair[0], |a| a.id) {
                    next_volume[pos] = Some(pair[1]);
                }
            }
        }
        Self {
            tags,
            archives,
            next_volume,
            series,
            series_units,
            namespaces,
            used_tags,
            marked_new,
        }
    }

    fn archive(&self, id: i64) -> Option<&LibraryArchive> {
        let pos = self.archives.binary_search_by_key(&id, |a| a.id).ok()?;
        Some(&self.archives[pos])
    }

    fn archive_with_next(&self, id: i64) -> Option<(&LibraryArchive, Option<i64>)> {
        let pos = self.archives.binary_search_by_key(&id, |a| a.id).ok()?;
        Some((&self.archives[pos], self.next_volume[pos]))
    }
}

// 每次提交只复制涉及的分片。已经开始的搜索继续使用原快照，不必持锁遍历索引。
const SHARDS: usize = 256;
// Separate sharding for per-series and per-edition-group latest archive IDs so group updates
// never CoW archive progress shards.
const SERIES_SHARDS: usize = 64;
const EDITION_SHARDS: usize = 64;

// 相邻 ID 尽量留在同一片。这样全量构建后拼出的阅读筛选列表接近有序，
// 不必在索引里把 256 路交错的文档号重新排序。片数固定，稀疏大 ID 也不会撑大数组。
fn progress_shard(id: i64) -> usize {
    (id as usize / 2048) % SHARDS
}

fn series_shard(id: i64) -> usize {
    (id as usize) % SERIES_SHARDS
}

fn edition_shard(id: i64) -> usize {
    (id as usize) % EDITION_SHARDS
}

#[derive(Clone, Default)]
struct ProgressShard {
    map: HashMap<i64, Progress>,
    read: Vec<i64>,
    reading: Vec<i64>,
    finished: Vec<i64>,
}

#[derive(Clone)]
pub(crate) struct ProgressSets {
    shards: Vec<Arc<ProgressShard>>,
    /// Per-series archive ID with the largest `(client_time, archive_id)` across all visible
    /// members. Stores only the winning `archive_id` in isolated shards so repeated page turns
    /// within the current winning volume perform zero CoW.
    series_latest: Vec<Arc<HashMap<i64, i64>>>,
    /// Per-edition-group archive ID with the largest `(client_time, archive_id)` among visible
    /// members with `client_time > 0`.
    edition_latest: Vec<Arc<HashMap<i64, i64>>>,
    recent: Vec<(i64, i64)>,
    /// 按系列归并后的最近阅读榜（前 `LIST_LIMIT` 个不同作品或单本），存 `(client_time, archive_id, series_id)`。
    /// 构建时先全量按系列归并再截断；增量更新只需在该有界列表内查同系列，未上榜系列的旧值必不大于末位。
    recent_grouped: Vec<(i64, i64, Option<i64>)>,
    /// Edition-deduplicated recent reads `(client_time, archive_id, edition_group_id)` (empty when
    /// no edition groups exist).
    recent_editions: Vec<(i64, i64, Option<i64>)>,
    /// Series + edition deduplicated recent reads `(client_time, archive_id, series_id, edition_group_id)`
    /// (empty when no edition groups exist).
    recent_both: Vec<(i64, i64, Option<i64>, Option<i64>)>,
    pub(crate) new_count: usize,
    // 只跟踪这一组快照的进度访问量，跨 HTTP 阻塞线程和写队列计数。
    #[cfg(test)]
    visits: Arc<std::sync::atomic::AtomicUsize>,
}

fn push_top<T: Ord>(heap: &mut BinaryHeap<Reverse<T>>, item: T) {
    let entry = Reverse(item);
    if heap.len() < crate::api::LIST_LIMIT {
        heap.push(entry);
    } else if let Some(mut oldest) = heap.peek_mut()
        && entry < *oldest
    {
        *oldest = entry;
    }
}

fn promote_recent(list: &mut Vec<(i64, i64)>, old_key: Option<(i64, i64)>, key: (i64, i64)) {
    if let Some(previous) = old_key {
        if previous == key {
            return;
        }
        if let Ok(at) = list.binary_search_by(|k| previous.cmp(k)) {
            list.remove(at);
        }
    }
    let at = list.partition_point(|k| *k > key);
    if at < crate::api::LIST_LIMIT {
        list.insert(at, key);
        list.truncate(crate::api::LIST_LIMIT);
    }
}

fn promote_grouped(
    list: &mut Vec<(i64, i64, Option<i64>)>,
    id: i64,
    group: Option<i64>,
    time: i64,
) {
    let key = (time, id);
    let existing = match group {
        Some(gid) => list.iter().position(|e| e.2 == Some(gid)),
        None => list.iter().position(|e| e.2.is_none() && e.1 == id),
    };
    if let Some(at) = existing {
        if key <= (list[at].0, list[at].1) {
            return;
        }
        list.remove(at);
    }
    let at = list.partition_point(|e| (e.0, e.1) > key);
    if at < crate::api::LIST_LIMIT {
        list.insert(at, (time, id, group));
        list.truncate(crate::api::LIST_LIMIT);
    }
}

/// Update `recent_both` incrementally. Returns `true` if a full rebuild is needed because a book
/// belonging to both a series and an edition group displaced two distinct entries from a full list,
/// or because a removed entry released a series/edition group that may unshadow an older book.
fn promote_both(
    list: &mut Vec<(i64, i64, Option<i64>, Option<i64>)>,
    id: i64,
    series: Option<i64>,
    edition: Option<i64>,
    time: i64,
) -> bool {
    let key = (time, id);
    let was_full = list.len() >= crate::api::LIST_LIMIT;
    let matches = |e: &(i64, i64, Option<i64>, Option<i64>)| {
        series.is_some_and(|s| e.2 == Some(s))
            || edition.is_some_and(|g| e.3 == Some(g))
            || (series.is_none()
                && edition.is_none()
                && e.2.is_none()
                && e.3.is_none()
                && e.1 == id)
    };
    let mut best_existing: Option<(i64, i64)> = None;
    let mut match_count = 0usize;
    let mut releases_group = false;
    for e in list.iter() {
        if matches(e) {
            match_count += 1;
            if (e.2.is_some() && e.2 != series) || (e.3.is_some() && e.3 != edition) {
                releases_group = true;
            }
            let ek = (e.0, e.1);
            if best_existing.is_none_or(|b| ek > b) {
                best_existing = Some(ek);
            }
        }
    }
    if best_existing.is_some_and(|b| key <= b) {
        return false;
    }
    if releases_group || (was_full && match_count > 1) {
        return true;
    }
    list.retain(|e| !matches(e));
    let at = list.partition_point(|e| (e.0, e.1) > key);
    if at < crate::api::LIST_LIMIT {
        list.insert(at, (time, id, series, edition));
        list.truncate(crate::api::LIST_LIMIT);
    }
    false
}

fn build_recent_both(
    standalone_heap: BinaryHeap<Reverse<(i64, i64)>>,
    grouped: HashMap<(Option<i64>, Option<i64>), (i64, i64)>,
) -> Vec<(i64, i64, Option<i64>, Option<i64>)> {
    let mut candidates: Vec<(i64, i64, Option<i64>, Option<i64>)> =
        Vec::with_capacity(standalone_heap.len() + grouped.len());
    for Reverse((time, id)) in standalone_heap {
        candidates.push((time, id, None, None));
    }
    for ((sid, eid), (time, id)) in grouped {
        candidates.push((time, id, sid, eid));
    }
    candidates.sort_unstable_by_key(|a| Reverse((a.0, a.1)));
    let mut out = Vec::with_capacity(crate::api::LIST_LIMIT.min(candidates.len()));
    let mut seen_series = HashSet::new();
    let mut seen_editions = HashSet::new();
    for (time, id, sid, eid) in candidates {
        if sid.is_some_and(|s| seen_series.contains(&s))
            || eid.is_some_and(|e| seen_editions.contains(&e))
        {
            continue;
        }
        if let Some(s) = sid {
            seen_series.insert(s);
        }
        if let Some(e) = eid {
            seen_editions.insert(e);
        }
        out.push((time, id, sid, eid));
        if out.len() >= crate::api::LIST_LIMIT {
            break;
        }
    }
    out
}

impl ProgressSets {
    fn build(map: HashMap<i64, Progress>, listing: &Listing, editions: &EditionState) -> Self {
        let mut sets = Self {
            shards: vec![Arc::default(); SHARDS],
            series_latest: vec![Arc::default(); SERIES_SHARDS],
            edition_latest: vec![Arc::default(); EDITION_SHARDS],
            recent: Vec::new(),
            recent_grouped: Vec::new(),
            recent_editions: Vec::new(),
            recent_both: Vec::new(),
            new_count: listing.marked_new,
            #[cfg(test)]
            visits: Arc::default(),
        };
        let mut recent = BinaryHeap::new();
        let mut recent_grouped = BinaryHeap::new();
        let mut series_latest: HashMap<i64, (i64, i64)> = HashMap::new();
        let has_editions = !editions.is_empty();
        let mut recent_editions = BinaryHeap::new();
        let mut edition_recent_best: HashMap<i64, (i64, i64)> = HashMap::new();
        let mut edition_resume_best: HashMap<i64, (i64, i64)> = HashMap::new();
        let mut both_standalone = BinaryHeap::new();
        let mut both_grouped: HashMap<(Option<i64>, Option<i64>), (i64, i64)> = HashMap::new();

        let mut add = |archive: &LibraryArchive, progress: Progress| {
            let key = (progress.client_time, archive.id);
            push_top(&mut recent, key);
            let sid = archive.series.map(|(s, _)| s);
            if let Some(sid) = sid {
                series_latest
                    .entry(sid)
                    .and_modify(|best| {
                        if key > *best {
                            *best = key;
                        }
                    })
                    .or_insert(key);
            } else {
                push_top(&mut recent_grouped, (key, None));
            }
            if has_editions {
                let eid = editions.group_of(archive.id).map(|g| g.id);
                if let Some(eid) = eid {
                    edition_recent_best
                        .entry(eid)
                        .and_modify(|best| {
                            if key > *best {
                                *best = key;
                            }
                        })
                        .or_insert(key);
                    if progress.client_time > 0 {
                        edition_resume_best
                            .entry(eid)
                            .and_modify(|best| {
                                if key > *best {
                                    *best = key;
                                }
                            })
                            .or_insert(key);
                    }
                } else {
                    push_top(&mut recent_editions, (key, None));
                }
                if sid.is_none() && eid.is_none() {
                    push_top(&mut both_standalone, key);
                } else {
                    both_grouped
                        .entry((sid, eid))
                        .and_modify(|best| {
                            if key > *best {
                                *best = key;
                            }
                        })
                        .or_insert(key);
                }
            }
            sets.insert(archive, progress);
        };
        // 少数书有进度时逐本二分；进度稠密时顺序访问书目，避免按哈希表的随机次序反复二分。
        if map.len() < listing.archives.len() / 16 {
            for (id, progress) in map {
                if let Some(archive) = listing.archive(id) {
                    add(archive, progress);
                }
            }
        } else {
            for archive in &listing.archives {
                if let Some(progress) = map.get(&archive.id) {
                    add(archive, progress.clone());
                }
            }
        }
        for (sid, key) in series_latest {
            push_top(&mut recent_grouped, (key, Some(sid)));
            Arc::make_mut(&mut sets.series_latest[series_shard(sid)]).insert(sid, key.1);
        }
        sets.recent = recent
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(key)| key)
            .collect();
        sets.recent_grouped = recent_grouped
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(((time, id), sid))| (time, id, sid))
            .collect();
        if has_editions {
            for (eid, key) in edition_recent_best {
                push_top(&mut recent_editions, (key, Some(eid)));
            }
            for (eid, key) in edition_resume_best {
                Arc::make_mut(&mut sets.edition_latest[edition_shard(eid)]).insert(eid, key.1);
            }
            sets.recent_editions = recent_editions
                .into_sorted_vec()
                .into_iter()
                .map(|Reverse(((time, id), eid))| (time, id, eid))
                .collect();
            sets.recent_both = build_recent_both(both_standalone, both_grouped);
        }
        sets
    }

    fn rebuild_edition_views(&mut self, listing: &Listing, editions: &EditionState) {
        self.edition_latest = vec![Arc::default(); EDITION_SHARDS];
        if editions.is_empty() {
            self.recent_editions.clear();
            self.recent_both.clear();
            return;
        }
        let mut recent_editions = BinaryHeap::new();
        let mut edition_recent_best: HashMap<i64, (i64, i64)> = HashMap::new();
        let mut edition_resume_best: HashMap<i64, (i64, i64)> = HashMap::new();
        let mut both_standalone = BinaryHeap::new();
        let mut both_grouped: HashMap<(Option<i64>, Option<i64>), (i64, i64)> = HashMap::new();
        for shard in &self.shards {
            for (&id, progress) in &shard.map {
                let Some(archive) = listing.archive(id) else {
                    continue;
                };
                let key = (progress.client_time, id);
                let sid = archive.series.map(|(s, _)| s);
                let eid = editions.group_of(id).map(|g| g.id);
                if let Some(eid) = eid {
                    edition_recent_best
                        .entry(eid)
                        .and_modify(|best| {
                            if key > *best {
                                *best = key;
                            }
                        })
                        .or_insert(key);
                    if progress.client_time > 0 {
                        edition_resume_best
                            .entry(eid)
                            .and_modify(|best| {
                                if key > *best {
                                    *best = key;
                                }
                            })
                            .or_insert(key);
                    }
                } else {
                    push_top(&mut recent_editions, (key, None));
                }
                if sid.is_none() && eid.is_none() {
                    push_top(&mut both_standalone, key);
                } else {
                    both_grouped
                        .entry((sid, eid))
                        .and_modify(|best| {
                            if key > *best {
                                *best = key;
                            }
                        })
                        .or_insert(key);
                }
            }
        }
        for (eid, key) in edition_recent_best {
            push_top(&mut recent_editions, (key, Some(eid)));
        }
        for (eid, key) in edition_resume_best {
            Arc::make_mut(&mut self.edition_latest[edition_shard(eid)]).insert(eid, key.1);
        }
        self.recent_editions = recent_editions
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(((time, id), eid))| (time, id, eid))
            .collect();
        self.recent_both = build_recent_both(both_standalone, both_grouped);
    }

    fn rebuild_recent_both(&mut self, listing: &Listing, editions: &EditionState) {
        let mut both_standalone = BinaryHeap::new();
        let mut both_grouped: HashMap<(Option<i64>, Option<i64>), (i64, i64)> = HashMap::new();
        for shard in &self.shards {
            for (&id, progress) in &shard.map {
                let Some(archive) = listing.archive(id) else {
                    continue;
                };
                let key = (progress.client_time, id);
                let sid = archive.series.map(|(s, _)| s);
                let eid = editions.group_of(id).map(|g| g.id);
                if sid.is_none() && eid.is_none() {
                    push_top(&mut both_standalone, key);
                } else {
                    both_grouped
                        .entry((sid, eid))
                        .and_modify(|best| {
                            if key > *best {
                                *best = key;
                            }
                        })
                        .or_insert(key);
                }
            }
        }
        self.recent_both = build_recent_both(both_standalone, both_grouped);
    }

    fn get(&self, id: i64) -> Option<&Progress> {
        #[cfg(test)]
        self.visits.fetch_add(1, Ordering::Relaxed);
        self.shards[progress_shard(id)].map.get(&id)
    }

    fn series_latest_id(&self, sid: i64) -> Option<i64> {
        #[cfg(test)]
        self.visits.fetch_add(1, Ordering::Relaxed);
        self.series_latest[series_shard(sid)].get(&sid).copied()
    }

    fn edition_latest_id(&self, gid: i64) -> Option<i64> {
        #[cfg(test)]
        self.visits.fetch_add(1, Ordering::Relaxed);
        self.edition_latest[edition_shard(gid)].get(&gid).copied()
    }

    fn iter(&self) -> impl Iterator<Item = (&i64, &Progress)> {
        let rows = self.shards.iter().flat_map(|s| &s.map);
        #[cfg(test)]
        let rows = rows.inspect(|_| {
            self.visits.fetch_add(1, Ordering::Relaxed);
        });
        rows
    }

    fn ids(&self, pick: impl Fn(&ProgressShard) -> &[i64]) -> Vec<i64> {
        let mut ids = Vec::with_capacity(self.shards.iter().map(|s| pick(s).len()).sum());
        for shard in &self.shards {
            ids.extend_from_slice(pick(shard));
        }
        #[cfg(test)]
        self.visits.fetch_add(ids.len(), Ordering::Relaxed);
        ids
    }

    pub(crate) fn read_ids(&self) -> Vec<i64> {
        self.ids(|s| &s.read)
    }
    pub(crate) fn reading_ids(&self) -> Vec<i64> {
        self.ids(|s| &s.reading)
    }
    pub(crate) fn finished_ids(&self) -> Vec<i64> {
        self.ids(|s| &s.finished)
    }

    fn insert(&mut self, archive: &LibraryArchive, progress: Progress) -> Option<Progress> {
        let id = archive.id;
        let shard = Arc::make_mut(&mut self.shards[progress_shard(id)]);
        let reading = |p: &Progress| p.page.saturating_add(1) < archive.page_count;
        let (is_reading, finished) = (reading(&progress), progress.finished);
        let old = shard.map.insert(id, progress);
        if old.is_none() {
            shard.read.push(id);
            self.new_count -= usize::from(archive.is_new);
        }
        let update = |ids: &mut Vec<i64>, was, now| {
            if was == now {
                return;
            }
            if now {
                ids.push(id);
            } else {
                let at = ids.iter().position(|&other| other == id).unwrap();
                ids.swap_remove(at);
            }
        };
        update(
            &mut shard.reading,
            old.as_ref().is_some_and(reading),
            is_reading,
        );
        update(
            &mut shard.finished,
            old.as_ref().is_some_and(|p| p.finished),
            finished,
        );
        old
    }

    // 翻页只接受更晚的时间，手动标记保留原时间。榜内的书只可能前移，榜外只需比较尾项。
    fn promote(
        &mut self,
        archive: &LibraryArchive,
        listing: &Listing,
        editions: &EditionState,
        old: Option<&Progress>,
        time: i64,
    ) {
        let id = archive.id;
        let old_key = old.map(|previous| (previous.client_time, id));
        promote_recent(&mut self.recent, old_key, (time, id));
        let series = archive.series.map(|(sid, _)| sid);
        promote_grouped(&mut self.recent_grouped, id, series, time);
        if let Some(sid) = series {
            let current_best = self.series_latest_id(sid);
            if current_best != Some(id) {
                let beats_current = current_best
                    .and_then(|best_id| self.get(best_id).map(|p| (p.client_time, best_id)))
                    .is_none_or(|best_key| (time, id) > best_key);
                if beats_current {
                    Arc::make_mut(&mut self.series_latest[series_shard(sid)]).insert(sid, id);
                }
            }
        }
        if !editions.is_empty() {
            let eid = editions.group_of(id).map(|g| g.id);
            promote_grouped(&mut self.recent_editions, id, eid, time);
            if promote_both(&mut self.recent_both, id, series, eid, time) {
                self.rebuild_recent_both(listing, editions);
            }
            if time > 0
                && let Some(gid) = eid
            {
                let current_best = self.edition_latest_id(gid);
                if current_best != Some(id) {
                    let beats_current = current_best
                        .and_then(|best_id| self.get(best_id).map(|p| (p.client_time, best_id)))
                        .is_none_or(|best_key| (time, id) > best_key);
                    if beats_current {
                        Arc::make_mut(&mut self.edition_latest[edition_shard(gid)]).insert(gid, id);
                    }
                }
            }
        }
    }
}

pub(crate) struct Item<'a> {
    pub(crate) archive: &'a LibraryArchive,
    pub(crate) progress: Option<&'a Progress>,
    pub(crate) series: Option<&'a Series>,
    pub(crate) series_unit: Option<crate::series::SeriesUnit>,
    next_volume: Option<i64>,
    tags: &'a [LibraryTag],
}

impl Item<'_> {
    pub(crate) fn tags(&self) -> impl Iterator<Item = &Tag> {
        self.archive
            .tags
            .iter()
            .map(|&pos| &self.tags[pos as usize].tag)
    }

    /// 沿用系列页续读规则：最近一本已读完且停在末页时切到系列下一本，否则返回 `None`（留在原书原页）。
    pub(crate) fn series_resume_id(&self) -> Option<i64> {
        let progress = self.progress?;
        if !progress.finished || progress.page.saturating_add(1) < self.archive.page_count {
            return None;
        }
        self.next_volume
    }
}

pub(crate) fn restrict_by_read(
    progress: &ProgressSets,
    query: &mut Query,
    condition: ReadCondition,
) {
    let unread_matches = condition.comparison.matches(0);
    let ids: Vec<i64> = progress
        .iter()
        .filter(|(_, p)| condition.comparison.matches(p.page.saturating_add(1)) != unread_matches)
        .map(|(&id, _)| id)
        .collect();
    if unread_matches == condition.excluded {
        query.include.push(Term::Archives(ids));
    } else {
        query.exclude.push(Term::Archives(ids));
    }
}

fn category_query(category: &Category) -> ParsedQuery {
    let ids = if category.search.is_empty() {
        category.archives.clone()
    } else {
        match shuku_index::parse_query(&category.search) {
            Ok(parsed) => return parsed,
            Err(error) => {
                tracing::warn!(id = category.id, search = %category.search, %error, "分类的搜索语句无法解析");
                Vec::new()
            }
        }
    };
    ParsedQuery {
        query: Query {
            include: vec![Term::Archives(ids)],
            ..Default::default()
        },
        read: Vec::new(),
        degraded: false,
    }
}

pub(crate) fn apply_category_query(
    progress: &ProgressSets,
    query: &mut Query,
    category: &Category,
) -> bool {
    let parsed = category_query(category);
    query.include.extend(parsed.query.include);
    query.exclude.extend(parsed.query.exclude);
    for condition in parsed.read {
        restrict_by_read(progress, query, condition);
    }
    parsed.degraded
}

// 分类的标签、标题等部分随列表重建；只有带 read: 的分类会因翻页改变本数。
struct ReadCategory {
    position: usize,
    query: Query,
    conditions: Vec<ReadCondition>,
}

impl ReadCategory {
    fn matches(&self, pages: u32) -> bool {
        self.conditions
            .iter()
            .all(|c| c.comparison.matches(pages) != c.excluded)
    }

    fn count(&self, index: &Index, ids: Vec<i64>) -> u64 {
        if ids.is_empty() || (self.query.include.is_empty() && self.query.exclude.is_empty()) {
            return ids.len() as u64;
        }
        let mut query = self.query.clone();
        query.include.push(Term::Archives(ids));
        index.search(&query).unwrap().total
    }
}

fn compute_category_counts(
    index: &Index,
    progress: &ProgressSets,
    categories: &[Category],
) -> (Vec<u64>, Vec<ReadCategory>) {
    let mut dynamic = Vec::new();
    let mut counts = Vec::with_capacity(categories.len());
    for (position, category) in categories.iter().enumerate() {
        let ParsedQuery {
            mut query, read, ..
        } = category_query(category);
        query.limit = 0;
        if !read.is_empty() {
            dynamic.push(ReadCategory {
                position,
                query: query.clone(),
                conditions: read.clone(),
            });
            for condition in read {
                restrict_by_read(progress, &mut query, condition);
            }
        }
        counts.push(index.search(&query).unwrap().total);
    }
    (counts, dynamic)
}

impl Snapshot {
    pub(crate) fn load(reader: &Reader, db_stamp: crate::db::DbStamp) -> Result<Self> {
        let start = Instant::now();
        let mut unit_folds: HashMap<i64, crate::series::SeriesUnitFold> = HashMap::new();
        let library = reader.library_with_series(|sid, name, path, title| {
            unit_folds.entry(sid).or_default().push(name, path, title);
        })?;
        let read_ms = start.elapsed().as_millis();
        let index = Arc::new(library.build_index()?);
        let series_units: Vec<_> = library
            .series
            .iter()
            .map(|s| unit_folds.get(&s.id).copied().and_then(|f| f.finish()))
            .collect();
        let listing = Arc::new(Listing::new(
            library.tags,
            library.archives,
            library.series,
            series_units,
        ));
        let editions = Arc::new(EditionState::new(library.edition_groups, &listing));
        let progress = Arc::new(ProgressSets::build(library.progress, &listing, &editions));
        let categories = Arc::new(library.categories);
        let (counts, read_categories) = compute_category_counts(&index, &progress, &categories);
        let elapsed_ms = start.elapsed().as_millis();
        tracing::info!(
            count = listing.archives.len(),
            read_ms,
            elapsed_ms,
            "快照构建完成"
        );
        Ok(Self {
            reading_revision: now_ms(),
            patch: None,
            timing: Timing {
                built_at: now_ms(),
                archives: listing.archives.len(),
                read_ms: read_ms as u64,
                build_ms: (elapsed_ms - read_ms) as u64,
            },
            db_stamp,
            index,
            listing,
            progress,
            categories,
            category_counts: Arc::new(counts),
            read_categories: Arc::new(read_categories),
            editions,
        })
    }

    fn with_parts(&self, progress: Arc<ProgressSets>, categories: Arc<Vec<Category>>) -> Self {
        let (counts, read_categories) =
            compute_category_counts(&self.index, &progress, &categories);
        Self {
            progress,
            categories,
            category_counts: Arc::new(counts),
            read_categories: Arc::new(read_categories),
            ..self.clone()
        }
    }

    pub(crate) fn reading_patch(&self, since: i64) -> Option<(ReadingPatch, &Progress)> {
        let patch = self.patch?;
        if since != self.reading_revision - 1 {
            return None;
        }
        Some((patch, self.progress.get(patch.id)?))
    }

    // When a single archive changes, unchanged category counts imply unchanged membership.
    // Recent order and the affected series's whole-series resume target must also stay unchanged.
    fn patch_to(&self, next: &Self, id: i64) -> Option<ReadingPatch> {
        let archive = self.listing.archive(id)?;
        let series_resume = |snap: &Self| {
            archive
                .series
                .and_then(|(sid, _)| snap.series_with_unit(sid))
                .and_then(|(s, _)| snap.series_resume_target(s))
        };
        let edition_resume = |snap: &Self| {
            snap.editions
                .group_of(id)
                .map(|g| snap.edition_resume_target(g))
        };
        if self.progress.new_count != next.progress.new_count
            || self.category_counts != next.category_counts
            || self
                .progress
                .recent
                .iter()
                .map(|p| p.1)
                .ne(next.progress.recent.iter().map(|p| p.1))
            || self.progress.recent_grouped.iter().map(|p| p.1).ne(next
                .progress
                .recent_grouped
                .iter()
                .map(|p| p.1))
            || self.progress.recent_editions.iter().map(|p| p.1).ne(next
                .progress
                .recent_editions
                .iter()
                .map(|p| p.1))
            || self.progress.recent_both.iter().map(|p| p.1).ne(next
                .progress
                .recent_both
                .iter()
                .map(|p| p.1))
            || series_resume(self) != series_resume(next)
            || edition_resume(self) != edition_resume(next)
            || edition_resume(next) == Some(id)
        {
            return None;
        }
        let pages = archive.page_count;
        let status = |p: &Progress| (p.finished, p.page.saturating_add(1) < pages);
        let filters_changed =
            self.progress.get(id).map(status) != next.progress.get(id).map(status);
        Some(ReadingPatch {
            id,
            filters_changed,
        })
    }

    fn apply_progress(&mut self, updates: HashMap<i64, Progress>) {
        let sets = Arc::make_mut(&mut self.progress);
        let mut pages = Vec::new();
        for (id, progress) in updates {
            let Some(archive) = self.listing.archive(id) else {
                continue;
            };
            let time = progress.client_time;
            let read = progress.page.saturating_add(1);
            let old = sets.insert(archive, progress);
            sets.promote(archive, &self.listing, &self.editions, old.as_ref(), time);
            if !self.read_categories.is_empty() {
                let before = old.map_or(0, |p| p.page.saturating_add(1));
                if before != read {
                    pages.push((id, before, read));
                }
            }
        }
        if pages.is_empty() {
            return;
        }
        for category in self.read_categories.iter() {
            let (mut added, mut removed) = (Vec::new(), Vec::new());
            for &(id, before, after) in &pages {
                match (category.matches(before), category.matches(after)) {
                    (true, false) => removed.push(id),
                    (false, true) => added.push(id),
                    _ => {}
                }
            }
            if added.is_empty() && removed.is_empty() {
                continue;
            }
            let count = &mut Arc::make_mut(&mut self.category_counts)[category.position];
            *count += category.count(&self.index, added);
            *count -= category.count(&self.index, removed);
        }
    }

    pub(crate) fn db_stamp(&self) -> crate::db::DbStamp {
        self.db_stamp
    }

    pub(crate) fn progress_sets(&self) -> &ProgressSets {
        &self.progress
    }
    pub(crate) fn categories(&self) -> &[Category] {
        &self.categories
    }
    pub(crate) fn category_counts(&self) -> &[u64] {
        &self.category_counts
    }
    pub(crate) fn timing(&self) -> Timing {
        self.timing
    }
    pub(crate) fn tag_counts(&self) -> (usize, usize) {
        (self.listing.used_tags, self.listing.namespaces.len())
    }
    pub(crate) fn namespaces(&self) -> &[NamespaceCount] {
        &self.listing.namespaces
    }
    pub(crate) fn archive_count(&self) -> usize {
        self.listing.archives.len()
    }

    pub(crate) fn read_since(&self, since: i64) -> usize {
        self.progress
            .iter()
            .filter(|(_, p)| p.client_time >= since)
            .count()
    }

    pub(crate) fn recently_read(
        &self,
        limit: usize,
        collapse_series: bool,
        collapse_editions: bool,
    ) -> Vec<Item<'_>> {
        let collapse_editions = collapse_editions && !self.editions.is_empty();
        match (collapse_series, collapse_editions) {
            (true, true) => self
                .progress
                .recent_both
                .iter()
                .take(limit)
                .filter_map(|&(_, id, _, _)| self.item(id))
                .collect(),
            (false, true) => self
                .progress
                .recent_editions
                .iter()
                .take(limit)
                .filter_map(|&(_, id, _)| self.item(id))
                .collect(),
            (true, false) => self
                .progress
                .recent_grouped
                .iter()
                .take(limit)
                .filter_map(|&(_, id, _)| self.item(id))
                .collect(),
            (false, false) => self
                .progress
                .recent
                .iter()
                .take(limit)
                .filter_map(|&(_, id)| self.item(id))
                .collect(),
        }
    }

    pub(crate) fn edition_group_of(&self, id: i64) -> Option<&EditionGroup> {
        self.editions.group_of(id)
    }

    /// Most recently read visible edition (`progress.client_time > 0`, tie-break `id DESC`),
    /// falling back to `group.primary_id` when no member has positive `client_time`.
    pub(crate) fn edition_resume_target(&self, group: &EditionGroup) -> i64 {
        self.progress
            .edition_latest_id(group.id)
            .unwrap_or(group.primary_id)
    }

    pub(crate) fn edition_resume_item(&self, group: &EditionGroup) -> Option<Item<'_>> {
        self.item(self.edition_resume_target(group))
    }

    pub(crate) fn item(&self, id: i64) -> Option<Item<'_>> {
        let (archive, next_volume) = self.listing.archive_with_next(id)?;
        let (series, series_unit) = match archive.series.and_then(|(s, _)| self.series_with_unit(s))
        {
            Some((s, unit)) => (Some(s), unit),
            None => (None, None),
        };
        Some(Item {
            archive,
            progress: self.progress.get(id),
            series,
            series_unit,
            next_volume,
            tags: &self.listing.tags,
        })
    }

    pub(crate) fn series_unit(&self, id: i64) -> Option<crate::series::SeriesUnit> {
        self.series_with_unit(id).and_then(|(_, unit)| unit)
    }

    pub(crate) fn series_with_unit(
        &self,
        id: i64,
    ) -> Option<(&Series, Option<crate::series::SeriesUnit>)> {
        let pos = self
            .listing
            .series
            .binary_search_by_key(&id, |s| s.id)
            .ok()?;
        Some((&self.listing.series[pos], self.listing.series_units[pos]))
    }

    /// Computes the whole-series resume target archive ID using the same rule as `nextVolume`:
    /// returns `volumes[0]` when unread; otherwise picks the member with the largest
    /// `(client_time, archive_id)` and advances to the next volume only when it is finished
    /// on its last page and a next volume exists.
    pub(crate) fn series_resume_target(&self, series: &Series) -> Option<i64> {
        let Some(latest_id) = self.progress.series_latest_id(series.id) else {
            return series.volumes.first().copied();
        };
        let latest = self.item(latest_id)?;
        Some(latest.series_resume_id().unwrap_or(latest_id))
    }

    /// Returns the whole-series resume target item for a grouped series list item when that
    /// target differs from `item.archive.id`.
    pub(crate) fn series_resume_item(&self, item: &Item<'_>) -> Option<Item<'_>> {
        let series = item.series?;
        let Some(latest_id) = self.progress.series_latest_id(series.id) else {
            let first_id = *series.volumes.first()?;
            return (first_id != item.archive.id)
                .then(|| self.item(first_id))
                .flatten();
        };
        let target_id = if latest_id == item.archive.id {
            item.series_resume_id()?
        } else {
            let latest = self.item(latest_id)?;
            match latest.series_resume_id() {
                Some(next_id) => next_id,
                None => return Some(latest),
            }
        };
        (target_id != item.archive.id)
            .then(|| self.item(target_id))
            .flatten()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ReadingPatch {
    pub(crate) id: i64,
    pub(crate) filters_changed: bool,
}

#[derive(Default)]
pub(crate) struct ProgressUpdates {
    // 一个事务里同一本书可以有多次翻页；只发布最后一次成功写入的值。
    pub(crate) rows: HashMap<i64, Progress>,
    // 同一批次同时改读完标记和分类时，一起发布，避免读者看到半批结果。
    pub(crate) categories: Option<Vec<Category>>,
}

impl ProgressUpdates {
    pub(crate) fn set_finished(
        &mut self,
        writer: &mut Writer<'_>,
        id: i64,
        finished: bool,
    ) -> Result<Option<Progress>> {
        writer.set_finished(id, finished)?;
        let progress = writer.progress(id)?;
        if let Some(value) = &progress {
            self.rows.insert(id, value.clone());
        }
        Ok(progress)
    }
}

pub(crate) struct Snapshots {
    current: ArcSwap<Snapshot>,
    refresh: Mutex<()>,
    changed: Arc<Notify>,
    published: watch::Sender<Option<i64>>,
}

impl Snapshots {
    pub(crate) fn new(snapshot: Snapshot) -> Self {
        Self {
            published: watch::Sender::new(Some(snapshot.reading_revision)),
            current: ArcSwap::from_pointee(snapshot),
            refresh: Mutex::new(()),
            changed: Arc::new(Notify::new()),
        }
    }

    // 调用者持有 refresh 锁。先发布数据再通知，接到通知的读者一定能看到新版本或更新的版本。
    fn publish(&self, mut next: Snapshot, patch: Option<ReadingPatch>) {
        let revision = self.current.load().reading_revision + 1;
        next.reading_revision = revision;
        next.patch = patch;
        self.current.store(Arc::new(next));
        self.published.send_replace(Some(revision));
    }

    pub(crate) fn stop(&self) {
        // 不让长轮询拖住 HTTP 服务退出。
        self.published.send_replace(None);
        self.changed.notify_waiters();
    }

    pub(crate) async fn wait_for_change(&self, since: i64) -> Option<Arc<Snapshot>> {
        let mut rx = self.published.subscribe();
        // 等待时不持有快照、数据库连接或锁。订阅后先比较当前值，避免在两次请求之间漏掉更新。
        let changed =
            tokio::time::timeout(Duration::from_secs(25), rx.wait_for(|&v| v != Some(since))).await;
        match changed {
            Ok(Ok(value)) if value.is_some() => Some(self.current.load_full()),
            _ => None,
        }
    }

    /// 增量提交和校准共用发布顺序；只在 SQLite 提交成功后发布，不让旧校准覆盖新进度。
    pub(crate) fn write_progress<T>(
        &self,
        database: &Database,
        work: impl FnOnce(&mut Writer<'_>, &mut ProgressUpdates) -> Result<T>,
    ) -> Result<T> {
        let _refresh = lock(&self.refresh);
        let mut updates = ProgressUpdates::default();
        let result = database.write(|w| work(w, &mut updates))?;
        let ProgressUpdates {
            mut rows,
            categories,
        } = updates;
        let current = self.current.load_full();
        if !rows.is_empty() {
            self.changed.notify_one();
            rows.retain(|&id, p| {
                current.listing.archive(id).is_some() && current.progress.get(id) != Some(p)
            });
        }
        if rows.is_empty() && categories.is_none() {
            return Ok(result);
        }
        let single = (rows.len() == 1).then(|| *rows.keys().next().unwrap());
        let mut next = (*current).clone();
        next.apply_progress(rows);
        if let Some(categories) = categories {
            self.publish(
                next.with_parts(next.progress.clone(), Arc::new(categories)),
                None,
            );
        } else {
            let patch = single.and_then(|id| current.patch_to(&next, id));
            self.publish(next, patch);
        }
        Ok(result)
    }
}

impl App {
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.0.snapshots.current.load_full()
    }

    pub async fn refresh(&self) -> Result<()> {
        self.blocking(|app| app.refresh_blocking()).await
    }

    pub(crate) fn listing_changed(&self) {
        self.0.listing_changed.store(true, Ordering::Release);
        self.0.snapshots.changed.notify_one();
    }

    pub(crate) fn refresh_blocking(&self) -> Result<()> {
        let _refresh = lock(&self.0.snapshots.refresh);
        self.0.listing_changed.store(false, Ordering::Release);
        let snapshot = self
            .0
            .database
            .stamp()
            .and_then(|stamp| Snapshot::load(&*self.reader()?, stamp))
            .inspect_err(|_| self.0.listing_changed.store(true, Ordering::Release))?;
        self.0.snapshots.publish(snapshot, None);
        Ok(())
    }

    fn refresh_pending(&self) -> Result<()> {
        if self.0.listing_changed.load(Ordering::Acquire) {
            return self.refresh_blocking();
        }
        let cur = self.snapshot();
        // 锁外从 SQLite 独立重算，翻页无需等全表校准。期间已有提交时丢弃旧结果。
        let raw = self.reader()?.progress()?;
        let progress = ProgressSets::build(raw, &cur.listing, &cur.editions);
        let next = cur.with_parts(Arc::new(progress), cur.categories.clone());
        let changed = next.progress.recent != cur.progress.recent
            || next.progress.recent_grouped != cur.progress.recent_grouped
            || next.progress.recent_editions != cur.progress.recent_editions
            || next.progress.recent_both != cur.progress.recent_both
            || next.progress.new_count != cur.progress.new_count
            || next.category_counts != cur.category_counts
            || next
                .progress
                .shards
                .iter()
                .zip(&cur.progress.shards)
                .any(|(a, b)| a.map != b.map)
            || next.progress.series_latest != cur.progress.series_latest
            || next.progress.edition_latest != cur.progress.edition_latest;
        let _refresh = lock(&self.0.snapshots.refresh);
        if !Arc::ptr_eq(&cur, &self.snapshot()) {
            self.0.snapshots.changed.notify_one();
        } else if changed {
            self.0.snapshots.publish(next, None);
        } else {
            // 校准也替换派生集合，但没有可见变化时不唤醒客户端。
            self.0.snapshots.current.store(Arc::new(next));
        }
        Ok(())
    }

    pub(crate) fn refresh_categories(&self) -> Result<()> {
        let _refresh = lock(&self.0.snapshots.refresh);
        let categories = Arc::new(self.reader()?.categories()?);
        let cur = self.snapshot();
        self.0
            .snapshots
            .current
            .store(Arc::new(cur.with_parts(cur.progress.clone(), categories)));
        Ok(())
    }

    /// Immediately swap only edition-group state, index folding metadata, and edition progress views
    /// without reloading archives or rebuilding the core search index.
    pub(crate) fn refresh_editions(&self) -> Result<()> {
        let _refresh = lock(&self.0.snapshots.refresh);
        let raw = self.reader()?.visible_edition_groups()?;
        let cur = self.snapshot();
        let editions = Arc::new(EditionState::new(raw, &cur.listing));
        let index = Arc::new(cur.index.with_editions(editions.index_members()));
        let mut progress = (*cur.progress).clone();
        progress.rebuild_edition_views(&cur.listing, &editions);
        let next = Snapshot {
            index,
            editions,
            progress: Arc::new(progress),
            ..(*cur).clone()
        };
        self.0.snapshots.publish(next, None);
        Ok(())
    }

    pub(crate) fn spawn_progress_refresher(&self) {
        let app = Arc::downgrade(&self.0);
        let changed = self.0.snapshots.changed.clone();
        tokio::spawn(async move {
            loop {
                let notified = changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let Some(inner) = app.upgrade() else { return };
                if inner.stopping.load(Ordering::Relaxed) {
                    return;
                }
                drop(inner);
                notified.await;
                let Some(inner) = app.upgrade() else { return };
                if inner.stopping.load(Ordering::Relaxed) {
                    return;
                }
                drop(inner);
                tokio::time::sleep(REFRESH_DELAY).await;
                let Some(inner) = app.upgrade() else { return };
                if inner.stopping.load(Ordering::Relaxed) {
                    return;
                }
                if let Err(error) = App(inner).blocking(|app| app.refresh_pending()).await {
                    tracing::error!(%error, "刷新快照失败，稍后重试");
                    changed.notify_one();
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, db};
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::Value;
    use tower::ServiceExt;

    #[test]
    fn home_and_page_turn_do_not_walk_all_progress() {
        let root = tempfile::tempdir().unwrap();
        let config = Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        std::fs::create_dir(&config.content_dir).unwrap();
        std::fs::create_dir(&config.data_dir).unwrap();
        // 稀疏书号覆盖多个分片。除第一本外都有进度，数量超过最近阅读榜的容量。
        shuku_store::open_connection(config.data_dir.join("shuku.sqlite")).unwrap().execute_batch(
            "BEGIN;
             WITH RECURSIVE books(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM books WHERE n<512)
             INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
             SELECT n*n,n||'.cbz','书','',1,1,'q',4,n,1 FROM books;
             INSERT INTO series(id,name,key) VALUES (1,'两卷','volumes');
             UPDATE archive SET series_id=1,volume=id WHERE id>=509*509;
             INSERT INTO progress(archive_id,page,client_time,updated_at)
             SELECT id,0,id,1 FROM archive WHERE id<>1;
             INSERT INTO category(name,search,pinned) VALUES ('读到第二页','read:>=2',0);
             COMMIT;"
        ).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let app = runtime.block_on(App::open(config)).unwrap();
        let before = app.snapshot();
        let visits = &before.progress.visits;
        visits.store(0, Ordering::Relaxed);
        let check = |operation: &str, budget| {
            let n = visits.swap(0, Ordering::Relaxed);
            assert!(n <= budget, "{operation} 访问了 {n} 条进度，预算 {budget}");
        };
        let get = |uri: &str| {
            runtime.block_on(async {
                let response = app
                    .router()
                    .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                serde_json::from_slice::<Value>(&body).unwrap()
            })
        };
        for (uri, limit) in [
            ("/api/search?sort=date&limit=100&group=series", 100),
            ("/api/recent?limit=20", 20),
            ("/api/recent?limit=20&group=series", 20),
        ] {
            assert_eq!(get(uri)["items"].as_array().unwrap().len(), limit);
            check(uri, 4 * limit);
        }
        assert_eq!(get("/api/categories")["new_count"], 1);
        check("分类和新书数", 4);

        // 不驱动单线程运行时，保证后台校准不会抢在检查之前替换分片。写队列有独立线程。
        let (reply, result) = tokio::sync::oneshot::channel();
        app.enqueue(db::Request::Progress(db::ProgressRequest {
            id: 1,
            page: 1,
            client_time: 1_000_000,
            last_page_time: None,
            reply,
        }))
        .unwrap();
        assert!(result.blocking_recv().unwrap().unwrap().accepted);
        let after = app.snapshot();
        assert_eq!(after.progress.new_count, 0);
        assert_eq!(after.recently_read(1, false, false)[0].archive.id, 1);
        assert_eq!(after.category_counts(), [1]);
        check("单本翻页", 16);
        assert!(Arc::ptr_eq(&before.index, &after.index));
        assert!(Arc::ptr_eq(&before.listing, &after.listing));
        let shared: usize = before
            .progress
            .shards
            .iter()
            .zip(&after.progress.shards)
            .filter(|(a, b)| Arc::ptr_eq(a, b))
            .map(|(shard, _)| shard.map.len())
            .sum();
        assert!(
            shared > before.archive_count() / 2,
            "单本翻页只复用了 {shared} 条原进度"
        );
    }

    #[test]
    fn series_search_and_page_turn_do_not_walk_all_volumes() {
        let root = tempfile::tempdir().unwrap();
        let config = Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        std::fs::create_dir(&config.content_dir).unwrap();
        std::fs::create_dir(&config.data_dir).unwrap();
        // 50 series: series 11 has 200 volumes and all others have 21 volumes (1,229 archives).
        // Archive IDs for series `s` live in progress shard `(s + 10)`, so series 11's archives
        // live in shard 21 while `series_shard(11) == 11` is populated by series 1's archives.
        shuku_store::open_connection(config.data_dir.join("shuku.sqlite"))
            .unwrap()
            .execute_batch(
                "BEGIN;
                 WITH RECURSIVE s(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM s WHERE n<50)
                 INSERT INTO series(id,name,key) SELECT n,'系列'||n,'s'||n FROM s;
                 WITH RECURSIVE
                   s(n) AS (VALUES (1) UNION ALL SELECT n+1 FROM s WHERE n<50),
                   v(k) AS (VALUES (1) UNION ALL SELECT k+1 FROM v WHERE k<200)
                 INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,series_id,volume)
                 SELECT (s.n+10)*2048+v.k, s.n||'/'||v.k||'.cbz', '系列'||s.n||' 第'||v.k||'话', '', 1, 1, 'q', 4, s.n*1000+v.k, 0, s.n, v.k
                 FROM s JOIN v ON v.k <= CASE WHEN s.n=11 THEN 200 ELSE 21 END;
                 INSERT INTO progress(archive_id,page,client_time,updated_at,finished)
                 SELECT id,
                        CASE WHEN (series_id=11 AND volume=198) OR (series_id<>11 AND volume=19) THEN 3 ELSE 1 END,
                        volume*100+series_id,
                        1,
                        CASE WHEN (series_id=11 AND volume=198) OR (series_id<>11 AND volume=19) THEN 1 ELSE 0 END
                 FROM archive
                 WHERE (series_id=11 AND volume<=198) OR (series_id<>11 AND volume<=19);
                 COMMIT;",
            )
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let app = runtime.block_on(App::open(config)).unwrap();
        let before = app.snapshot();
        let vol = |sid: i64, v: i64| (sid + 10) * 2048 + v;
        let (v198, v199, v200) = (vol(11, 198), vol(11, 199), vol(11, 200));
        assert_ne!(progress_shard(v199), series_shard(11));
        assert!(!before.progress.shards[series_shard(11)].map.is_empty());

        // Next-volume pointers are precomputed in Listing so `series_resume_id` never scans `series.volumes`.
        assert_eq!(
            before.listing.archive_with_next(v198).unwrap().1,
            Some(v199)
        );
        assert_eq!(
            before.listing.archive_with_next(v199).unwrap().1,
            Some(v200)
        );
        assert_eq!(before.listing.archive_with_next(v200).unwrap().1, None);
        let mut detached = before.item(v198).unwrap();
        detached.series = None;
        assert_eq!(detached.series_resume_id(), Some(v199));

        let visits = &before.progress.visits;
        visits.store(0, Ordering::Relaxed);
        let body = runtime.block_on(async {
            let response = app
                .router()
                .oneshot(
                    Request::get("/api/search?limit=50&group=series")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        });
        assert_eq!(body["items"].as_array().unwrap().len(), 50);
        for item in body["items"].as_array().unwrap() {
            let sid = item["series"]["id"].as_i64().unwrap();
            let expected = if sid == 11 { v199 } else { vol(sid, 20) };
            assert_eq!(item["resume"]["id"].as_i64().unwrap(), expected);
        }
        let search_visits = visits.swap(0, Ordering::Relaxed);
        assert!(
            search_visits <= 4 * 50,
            "group=series search visited {search_visits} progress entries (budget 200)"
        );

        let enqueue = |id: i64, page: u32, client_time: i64| {
            let (reply, result) = tokio::sync::oneshot::channel();
            app.enqueue(db::Request::Progress(db::ProgressRequest {
                id,
                page,
                client_time,
                last_page_time: None,
                reply,
            }))
            .unwrap();
            assert!(result.blocking_recv().unwrap().unwrap().accepted);
            app.snapshot()
        };
        let assert_only_archive_shard_cloned = |prev: &Snapshot, next: &Snapshot, id: i64| {
            let expected = progress_shard(id);
            for (idx, (a, b)) in prev
                .progress
                .shards
                .iter()
                .zip(&next.progress.shards)
                .enumerate()
            {
                assert_eq!(
                    !Arc::ptr_eq(a, b),
                    idx == expected,
                    "progress shard {idx} clone mismatch (expected only {expected})"
                );
            }
        };

        // 1) Cross-chapter winner switch (198 -> 199): clones only archive shard 21 and series shard 11.
        let mid = enqueue(v199, 0, 1_000_000);
        let turn1_visits = visits.swap(0, Ordering::Relaxed);
        assert!(
            turn1_visits <= 16,
            "cross-chapter turn visited {turn1_visits} progress entries (budget 16)"
        );
        assert_eq!(mid.progress.series_latest_id(11), Some(v199));
        assert_only_archive_shard_cloned(&before, &mid, v199);
        for (idx, (a, b)) in before
            .progress
            .series_latest
            .iter()
            .zip(&mid.progress.series_latest)
            .enumerate()
        {
            assert_eq!(
                !Arc::ptr_eq(a, b),
                idx == series_shard(11),
                "series_latest shard {idx} clone mismatch"
            );
        }
        visits.store(0, Ordering::Relaxed);

        // 2) Same-winner page turn without changing recent/recent_grouped order:
        // exercises `patch_to` full series-resume comparison with zero CoW on `series_latest`.
        let after = enqueue(v199, 1, 1_000_001);
        let turn2_visits = visits.swap(0, Ordering::Relaxed);
        assert!(
            turn2_visits <= 16,
            "same-winner page turn visited {turn2_visits} progress entries (budget 16)"
        );
        let (patch, prog) = after.reading_patch(mid.reading_revision).unwrap();
        assert_eq!(
            (patch.id, patch.filters_changed, prog.page),
            (v199, false, 1)
        );
        assert_only_archive_shard_cloned(&mid, &after, v199);
        assert!(
            mid.progress
                .series_latest
                .iter()
                .zip(&after.progress.series_latest)
                .all(|(a, b)| Arc::ptr_eq(a, b)),
            "same-winner page turn must not CoW any series_latest shard"
        );
        visits.store(0, Ordering::Relaxed);

        // 3) Same-winner finish without changing recent order: advances resume target 199 -> 200
        // in O(1), invalidates `patch_to` (`None`), and still performs zero CoW on `series_latest`.
        let after_fin = enqueue(v199, 3, 1_000_002);
        let turn3_visits = visits.swap(0, Ordering::Relaxed);
        assert!(
            turn3_visits <= 16,
            "same-winner finish visited {turn3_visits} progress entries (budget 16)"
        );
        assert!(after_fin.reading_patch(after.reading_revision).is_none());
        assert_eq!(
            after_fin.series_resume_target(after_fin.series_with_unit(11).unwrap().0),
            Some(v200)
        );
        assert_only_archive_shard_cloned(&after, &after_fin, v199);
        assert!(
            after
                .progress
                .series_latest
                .iter()
                .zip(&after_fin.progress.series_latest)
                .all(|(a, b)| Arc::ptr_eq(a, b)),
            "same-winner finish must not CoW any series_latest shard"
        );
    }

    #[test]
    fn promote_both_rebuilds_when_replacing_dual_group_entry_unshadows_edition_book() {
        // D (id=10, series=1, edition=10, t=100) shadows both E (id=11, series=1, t=90)
        // and F (id=12, edition=10, t=80). Promoting E at t=200 releases edition=10, so
        // promote_both must request a rebuild rather than hiding F until the 10s reconciler.
        let mut list = vec![(100, 10, Some(1), Some(10))];
        assert!(promote_both(&mut list, 11, Some(1), None, 200));

        // End-to-end check on Snapshot::apply_progress vs fresh Snapshot::load.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unshadow.sqlite");
        let database = db::Database::open(&path).unwrap();
        shuku_store::open_connection(&path)
            .unwrap()
            .execute_batch(
                "INSERT INTO series(id, key, name) VALUES(1, 's1', 'S1');
                 INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,series_id,volume)
                 VALUES
                   (10,'d.cbz','D','',1,1,'qd',4,1,0,1,1.0),
                   (11,'e.cbz','E','',1,1,'qe',4,2,0,1,2.0),
                   (12,'f.cbz','F','',1,1,'qf',4,3,0,NULL,NULL);
                 INSERT INTO edition_groups(id, primary_archive_id, created_at, updated_at) VALUES(10, 10, 1, 1);
                 INSERT INTO edition_group_member(group_id, archive_id, label, sort_order) VALUES
                   (10, 10, 'raw', 0),
                   (10, 12, 'cn', 1);
                 INSERT INTO progress(archive_id, page, client_time, updated_at, finished) VALUES
                   (10, 1, 100, 100, 0),
                   (11, 1, 90, 90, 0),
                   (12, 1, 80, 80, 0);",
            )
            .unwrap();
        let snap = Snapshot::load(&database.reader().unwrap(), database.stamp().unwrap()).unwrap();
        let before_ids: Vec<i64> = snap
            .recently_read(10, true, true)
            .into_iter()
            .map(|i| i.archive.id)
            .collect();
        assert_eq!(before_ids, vec![10]);

        database
            .write(|w| {
                w.write_progress(11, 2, 200)?;
                Ok(())
            })
            .unwrap();
        let mut updates = HashMap::new();
        updates.insert(
            11,
            shuku_store::Progress {
                page: 2,
                client_time: 200,
                updated_at: 200,
                finished: false,
            },
        );
        let stamp = database.stamp().unwrap();
        let mut incremental = snap.clone();
        incremental.apply_progress(updates);
        let fresh = Snapshot::load(&database.reader().unwrap(), stamp).unwrap();

        let inc_ids: Vec<i64> = incremental
            .recently_read(10, true, true)
            .into_iter()
            .map(|i| i.archive.id)
            .collect();
        let fresh_ids: Vec<i64> = fresh
            .recently_read(10, true, true)
            .into_iter()
            .map(|i| i.archive.id)
            .collect();
        assert_eq!(inc_ids, vec![11, 12]);
        assert_eq!(inc_ids, fresh_ids);
    }
}
