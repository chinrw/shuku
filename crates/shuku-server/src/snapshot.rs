//! 搜索和列表页读的内存快照：索引、列表元数据、阅读进度、预计算统计和分类本数。

use crate::{App, Result, lock, now_ms};
use shuku_index::{Index, Query, ReadCondition, Term};
use shuku_store::{Category, LibraryArchive, LibraryTag, Progress, Reader, Series, Tag};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

#[cfg(not(test))]
const REFRESH_DELAY: Duration = Duration::from_secs(10);
#[cfg(test)]
const REFRESH_DELAY: Duration = Duration::from_millis(100);

pub(crate) struct Snapshot {
    pub(crate) index: Arc<Index>,
    listing: Arc<Listing>,
    timing: Timing,
    db_stamp: crate::db::DbStamp,
    progress: Arc<ProgressSets>,
    categories: Arc<Vec<Category>>,
    category_counts: Arc<Vec<u64>>,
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
    series: Vec<Series>,
    namespaces: Vec<NamespaceCount>,
    used_tags: usize,
    marked_new: usize,
}

impl Listing {
    fn new(tags: Vec<LibraryTag>, archives: Vec<LibraryArchive>, series: Vec<Series>) -> Self {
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
        Self {
            tags,
            archives,
            series,
            namespaces,
            used_tags,
            marked_new,
        }
    }

    fn archive(&self, id: i64) -> Option<&LibraryArchive> {
        let pos = self.archives.binary_search_by_key(&id, |a| a.id).ok()?;
        Some(&self.archives[pos])
    }
}

pub(crate) struct ProgressSets {
    recent: Vec<i64>,
    pub(crate) new_count: usize,
    pub(crate) map: HashMap<i64, Progress>,
    pub(crate) read_ids: Vec<i64>,
    pub(crate) finished_ids: Vec<i64>,
    pub(crate) reading_ids: Vec<i64>,
}

impl ProgressSets {
    fn build(map: HashMap<i64, Progress>, listing: &Listing) -> Self {
        let (mut read_ids, mut finished_ids, mut reading_ids) =
            (Vec::with_capacity(map.len()), Vec::new(), Vec::new());
        let mut new_count = listing.marked_new;
        let mut recent = BinaryHeap::new();
        for (&id, progress) in &map {
            let Some(archive) = listing.archive(id) else {
                continue;
            };
            new_count -= usize::from(archive.is_new);
            read_ids.push(id);
            if progress.finished {
                finished_ids.push(id);
            }
            if progress.page.saturating_add(1) < archive.page_count {
                reading_ids.push(id);
            }
            // 堆顶是保留的记录中最旧的一本。同一时刻翻过的书按 ID 倒序。
            let key = Reverse((progress.client_time, id));
            if recent.len() < crate::api::LIST_LIMIT {
                recent.push(key);
            } else if let Some(mut oldest) = recent.peek_mut()
                && key < *oldest
            {
                *oldest = key;
            }
        }
        Self {
            map,
            new_count,
            recent: recent
                .into_sorted_vec()
                .into_iter()
                .map(|Reverse((_, id))| id)
                .collect(),
            read_ids,
            finished_ids,
            reading_ids,
        }
    }
}

pub(crate) struct Item<'a> {
    pub(crate) archive: &'a LibraryArchive,
    pub(crate) progress: Option<&'a Progress>,
    pub(crate) series: Option<&'a Series>,
    tags: &'a [LibraryTag],
}

impl Item<'_> {
    pub(crate) fn tags(&self) -> impl Iterator<Item = &Tag> {
        self.archive
            .tags
            .iter()
            .map(|&pos| &self.tags[pos as usize].tag)
    }
}

pub(crate) fn restrict_by_read(
    progress: &HashMap<i64, Progress>,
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

pub(crate) fn apply_category_query(
    progress: &HashMap<i64, Progress>,
    query: &mut Query,
    category: &Category,
) -> std::result::Result<bool, ()> {
    if category.search.is_empty() {
        query
            .include
            .push(Term::Archives(category.archives.clone()));
        return Ok(false);
    }
    match shuku_index::parse_query(&category.search) {
        Ok(parsed) => {
            query.include.extend(parsed.query.include);
            query.exclude.extend(parsed.query.exclude);
            for cond in &parsed.read {
                restrict_by_read(progress, query, *cond);
            }
            Ok(parsed.degraded)
        }
        Err(error) => {
            tracing::warn!(id = category.id, search = %category.search, %error, "分类的搜索语句无法解析");
            query.include.push(Term::Archives(Vec::new()));
            Err(())
        }
    }
}

fn compute_category_counts(
    index: &Index,
    progress: &HashMap<i64, Progress>,
    categories: &[Category],
) -> Vec<u64> {
    categories
        .iter()
        .map(|category| {
            let mut query = Query {
                limit: 0,
                ..Default::default()
            };
            if apply_category_query(progress, &mut query, category).is_err() {
                return 0;
            }
            index.search(&query).map_or(0, |r| r.total)
        })
        .collect()
}

impl Snapshot {
    pub(crate) fn load(reader: &Reader, db_stamp: crate::db::DbStamp) -> Result<Self> {
        let start = Instant::now();
        let library = reader.library()?;
        let read_ms = start.elapsed().as_millis();
        let index = Arc::new(library.build_index()?);
        let listing = Arc::new(Listing::new(library.tags, library.archives, library.series));
        let progress = Arc::new(ProgressSets::build(library.progress, &listing));
        let categories = Arc::new(library.categories);
        let category_counts = Arc::new(compute_category_counts(&index, &progress.map, &categories));
        let elapsed_ms = start.elapsed().as_millis();
        tracing::info!(
            count = listing.archives.len(),
            read_ms,
            elapsed_ms,
            "快照构建完成"
        );
        Ok(Self {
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
            category_counts,
        })
    }

    fn with_parts(&self, progress: Arc<ProgressSets>, categories: Arc<Vec<Category>>) -> Self {
        let category_counts = Arc::new(compute_category_counts(
            &self.index,
            &progress.map,
            &categories,
        ));
        Self {
            index: self.index.clone(),
            listing: self.listing.clone(),
            timing: self.timing,
            db_stamp: self.db_stamp,
            progress,
            categories,
            category_counts,
        }
    }

    pub(crate) fn db_stamp(&self) -> crate::db::DbStamp {
        self.db_stamp
    }

    pub(crate) fn progress(&self) -> &HashMap<i64, Progress> {
        &self.progress.map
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
            .map
            .iter()
            .filter(|(id, p)| p.client_time >= since && self.listing.archive(**id).is_some())
            .count()
    }

    pub(crate) fn recently_read(&self, limit: usize) -> Vec<Item<'_>> {
        self.progress
            .recent
            .iter()
            .take(limit)
            .filter_map(|&id| self.item(id))
            .collect()
    }

    pub(crate) fn item(&self, id: i64) -> Option<Item<'_>> {
        let archive = self.listing.archive(id)?;
        Some(Item {
            archive,
            progress: self.progress.map.get(&id),
            series: archive.series.and_then(|(s, _)| self.series(s)),
            tags: &self.listing.tags,
        })
    }

    pub(crate) fn series(&self, id: i64) -> Option<&Series> {
        let pos = self
            .listing
            .series
            .binary_search_by_key(&id, |s| s.id)
            .ok()?;
        Some(&self.listing.series[pos])
    }
}

impl App {
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.0.snapshot.load_full()
    }

    pub async fn refresh(&self) -> Result<()> {
        self.blocking(|app| app.refresh_blocking()).await
    }

    pub(crate) fn progress_changed(&self) {
        self.0.changed.notify_one();
    }

    pub(crate) fn listing_changed(&self) {
        self.0.listing_changed.store(true, Ordering::Release);
        self.0.changed.notify_one();
    }

    pub(crate) fn refresh_blocking(&self) -> Result<()> {
        let _refresh = lock(&self.0.refresh_lock);
        self.0.listing_changed.store(false, Ordering::Release);
        let snapshot = self
            .0
            .database
            .stamp()
            .and_then(|stamp| Snapshot::load(&*self.reader()?, stamp))
            .inspect_err(|_| self.0.listing_changed.store(true, Ordering::Release))?;
        self.0.snapshot.store(Arc::new(snapshot));
        Ok(())
    }

    fn refresh_pending(&self) -> Result<()> {
        if self.0.listing_changed.load(Ordering::Acquire) {
            return self.refresh_blocking();
        }
        let _refresh = lock(&self.0.refresh_lock);
        let raw = self.reader()?.progress()?;
        let cur = self.snapshot();
        let next = cur.with_parts(
            Arc::new(ProgressSets::build(raw, &cur.listing)),
            cur.categories.clone(),
        );
        self.0.snapshot.store(Arc::new(next));
        Ok(())
    }

    pub(crate) fn refresh_categories(&self) -> Result<()> {
        let _refresh = lock(&self.0.refresh_lock);
        let categories = Arc::new(self.reader()?.categories()?);
        let cur = self.snapshot();
        self.0
            .snapshot
            .store(Arc::new(cur.with_parts(cur.progress.clone(), categories)));
        Ok(())
    }

    pub(crate) fn spawn_progress_refresher(&self) {
        let app = Arc::downgrade(&self.0);
        let changed = self.0.changed.clone();
        tokio::spawn(async move {
            loop {
                changed.notified().await;
                tokio::time::sleep(REFRESH_DELAY).await;
                let Some(inner) = app.upgrade() else { return };
                if let Err(error) = App(inner).blocking(|app| app.refresh_pending()).await {
                    tracing::error!(%error, "刷新快照失败，稍后重试");
                    changed.notify_one();
                }
            }
        });
    }
}
