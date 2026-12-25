//! 按标签推荐相似的归档。

use std::collections::{BTreeSet, hash_map::Entry};

use roaring::RoaringBitmap;

use crate::ngram::FastHashMap;
use crate::{ArchiveId, DENSE_DIVISOR, Index};

const COMMON_DIVISOR: u64 = 10;
const COMMON_MIN: u64 = 100;
const SCORE_EPS: f64 = 1e-9;

impl Index {
    /// 和归档 `id` 最相似的至多 `limit` 本，最相似的在前。
    pub fn similar(&self, id: ArchiveId, limit: usize) -> Vec<ArchiveId> {
        let Some(&doc) = self.core.doc_of.get(&id) else {
            return Vec::new();
        };
        if limit == 0 {
            return Vec::new();
        }
        let total = self.core.ids.len() as u64;
        // 保持与 `self.tags_of(doc)` 相同的标签顺序，保证浮点求和位级等价。
        let active: Vec<(usize, f64)> = self
            .tags_of(doc)
            .iter()
            .filter_map(|&tag| {
                let len = self.core.tag_docs[tag as usize].len();
                let common = len * COMMON_DIVISOR > total && len > COMMON_MIN;
                (!common && len != total).then(|| (tag as usize, (total as f64 / len as f64).ln()))
            })
            .collect();
        if active.is_empty() {
            return Vec::new();
        }

        let has_series = !self.core.series_docs.is_empty();
        let has_editions = !self.editions.docs.is_empty();
        let own_series = has_series
            .then(|| self.core.doc_series.get(&doc).map(|&(s, _)| s))
            .flatten();
        let own_edition = has_editions
            .then(|| self.editions.doc_edition.get(&doc).map(|&(g, _)| g))
            .flatten();

        // 仅有一个有效标签：所有候选同分，大位图走按查询判定（而非全局禁用）的标题序快路径。
        if active.len() == 1 {
            let docs = &self.core.tag_docs[active[0].0];
            if docs.len() * DENSE_DIVISOR >= total {
                let no_series = !has_series || docs.is_disjoint(&self.core.series_docs);
                let no_editions = !has_editions || docs.is_disjoint(&self.editions.docs);
                if no_series && no_editions {
                    return self
                        .core
                        .by_title
                        .order
                        .iter()
                        .copied()
                        .filter(|&other| other != doc && docs.contains(other))
                        .take(limit)
                        .map(|other| self.core.ids[other as usize])
                        .collect();
                }
                let grouped = self.grouped_in(docs, !no_series, !no_editions);
                if grouped.len().saturating_mul(2) < docs.len() {
                    let mut acc = SimilarAcc::new(
                        self,
                        doc,
                        own_series,
                        own_edition,
                        has_series,
                        has_editions,
                        limit,
                    );
                    for other in &grouped {
                        acc.offer(other, active[0].1);
                    }
                    let mut taken = 0usize;
                    for &other in &self.core.by_title.order {
                        if other != doc && docs.contains(other) && !grouped.contains(other) {
                            acc.offer(other, active[0].1);
                            taken += 1;
                            if taken >= limit {
                                break;
                            }
                        }
                    }
                    return acc.finish(limit);
                }
            }
            let mut acc = SimilarAcc::new(
                self,
                doc,
                own_series,
                own_edition,
                has_series,
                has_editions,
                limit,
            );
            for other in docs {
                acc.offer(other, active[0].1);
            }
            return acc.finish(limit);
        }

        // 3 层 RoaringBitmap 重合级联（>=1 / >=2 / >=3 个共有标签）+ 精确权重上界剪枝。
        let mut by_weight = active.clone();
        by_weight.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));

        let last = by_weight.len() - 1;
        let mut seen1 = self.core.tag_docs[by_weight[0].0].clone();
        let (mut seen2, mut seen3) = (RoaringBitmap::new(), RoaringBitmap::new());
        let track3 = by_weight.len() >= 3;
        for (i, &(tag, _)) in by_weight.iter().enumerate().skip(1) {
            let bm = &self.core.tag_docs[tag];
            if track3 && !seen2.is_empty() {
                seen3 |= &seen2 & bm;
            }
            seen2 |= &seen1 & bm;
            if i < last {
                seen1 |= bm;
            }
        }
        drop(seen1);

        let mut acc = SimilarAcc::new(
            self,
            doc,
            own_series,
            own_edition,
            has_series,
            has_editions,
            limit,
        );
        if track3 && !seen3.is_empty() {
            score_subset(self, &seen3, &active, doc, &mut acc);
            if acc.has_limit_above(by_weight[0].1 + by_weight[1].1 + SCORE_EPS) {
                return acc.finish(limit);
            }
        }
        if seen3.is_empty() {
            if !seen2.is_empty() {
                score_subset(self, &seen2, &active, doc, &mut acc);
            }
        } else {
            let only2 = &seen2 - &seen3;
            if !only2.is_empty() {
                score_subset(self, &only2, &active, doc, &mut acc);
            }
        }
        if acc.has_limit_above(by_weight[0].1 + SCORE_EPS) {
            return acc.finish(limit);
        }

        for &(tag, weight) in &by_weight {
            if acc.has_limit_above(weight + SCORE_EPS) {
                break;
            }
            let bm = &self.core.tag_docs[tag];
            if bm.len() > 2_048 && bm.len() * DENSE_DIVISOR >= total {
                let no_series = !has_series || bm.is_disjoint(&self.core.series_docs);
                let no_editions = !has_editions || bm.is_disjoint(&self.editions.docs);
                if no_series && no_editions {
                    let mut taken = 0usize;
                    for &other in &self.core.by_title.order {
                        if other != doc && bm.contains(other) && !seen2.contains(other) {
                            acc.offer(other, weight);
                            taken += 1;
                            if taken >= limit {
                                break;
                            }
                        }
                    }
                    continue;
                }
                let grouped = self.grouped_in(bm, !no_series, !no_editions);
                if grouped.len().saturating_mul(2) < bm.len() {
                    for other in &grouped {
                        if other != doc && !seen2.contains(other) {
                            acc.offer(other, weight);
                        }
                    }
                    let mut taken = 0usize;
                    for &other in &self.core.by_title.order {
                        if other != doc
                            && bm.contains(other)
                            && !seen2.contains(other)
                            && !grouped.contains(other)
                        {
                            acc.offer(other, weight);
                            taken += 1;
                            if taken >= limit {
                                break;
                            }
                        }
                    }
                    continue;
                }
            }
            for other in bm {
                if other != doc && !seen2.contains(other) {
                    acc.offer(other, weight);
                }
            }
        }
        acc.finish(limit)
    }

    fn grouped_in(
        &self,
        bm: &RoaringBitmap,
        overlap_series: bool,
        overlap_editions: bool,
    ) -> RoaringBitmap {
        match (overlap_series, overlap_editions) {
            (true, true) => (bm & &self.core.series_docs) | (bm & &self.editions.docs),
            (true, false) => bm & &self.core.series_docs,
            (false, true) => bm & &self.editions.docs,
            (false, false) => RoaringBitmap::new(),
        }
    }

    fn title_rank(&self, doc: u32) -> u32 {
        self.core.by_title.rank[doc as usize]
    }
}

fn score_subset(
    index: &Index,
    subset: &RoaringBitmap,
    active: &[(usize, f64)],
    self_doc: u32,
    acc: &mut SimilarAcc<'_>,
) {
    if subset.len() <= 256 {
        for other in subset {
            if other == self_doc {
                continue;
            }
            let mut s = 0.0;
            for &(tag, w) in active {
                if index.core.tag_docs[tag].contains(other) {
                    s += w;
                }
            }
            acc.offer(other, s);
        }
        return;
    }
    let docs: Vec<u32> = subset.iter().collect();
    let mut scores = vec![0.0f64; docs.len()];
    for &(tag, w) in active {
        let mut idx = 0usize;
        for other in &index.core.tag_docs[tag] & subset {
            while docs[idx] < other {
                idx += 1;
            }
            scores[idx] += w;
        }
    }
    for (other, score) in docs.into_iter().zip(scores) {
        if other != self_doc {
            acc.offer(other, score);
        }
    }
}

struct SimilarAcc<'a> {
    index: &'a Index,
    doc: u32,
    own_series: Option<i64>,
    own_edition: Option<i64>,
    has_series: bool,
    has_editions: bool,
    limit: usize,
    compact_at: usize,
    candidates: Vec<(f64, u32)>,
    best_volume: FastHashMap<i64, (f64, u32, u32)>,
    best_edition: FastHashMap<i64, (f64, bool, u32, bool)>,
    /// 维护已见、两两必不合并的候选中得分最高的至多 `limit` 项 `(score.to_bits(), kind, key)`：
    /// `kind = 0`（独立归档）、`kind = 1`（纯系列卷）、`kind = 2`（整组均不属于任何系列的纯版本组）。
    /// 含系列成员的版本组永不进入 `top_scores`，因此该集合及其最小阈值严格单调不降，
    /// 供 O(1) 剪枝与独立候选早退安全使用。
    top_scores: BTreeSet<(u64, u8, u64)>,
}

impl<'a> SimilarAcc<'a> {
    fn new(
        index: &'a Index,
        doc: u32,
        own_series: Option<i64>,
        own_edition: Option<i64>,
        has_series: bool,
        has_editions: bool,
        limit: usize,
    ) -> Self {
        Self {
            index,
            doc,
            own_series,
            own_edition,
            has_series,
            has_editions,
            limit,
            compact_at: limit.saturating_mul(8).max(256),
            candidates: Vec::new(),
            best_volume: FastHashMap::default(),
            best_edition: FastHashMap::default(),
            top_scores: BTreeSet::new(),
        }
    }

    #[inline]
    fn track_score(&mut self, kind: u8, key: u64, old_score: Option<f64>, new_score: f64) {
        let new_bits = new_score.to_bits();
        if let Some(old) = old_score {
            let old_bits = old.to_bits();
            if old_bits == new_bits {
                return;
            }
            self.top_scores.remove(&(old_bits, kind, key));
        }
        if self.top_scores.len() < self.limit {
            self.top_scores.insert((new_bits, kind, key));
        } else if let Some(&(min_bits, ..)) = self.top_scores.first()
            && new_bits > min_bits
        {
            self.top_scores.pop_first();
            self.top_scores.insert((new_bits, kind, key));
        }
    }

    fn compact_candidates(&mut self) {
        let index = self.index;
        let order = |a: &(f64, u32), b: &(f64, u32)| {
            b.0.total_cmp(&a.0)
                .then(index.title_rank(a.1).cmp(&index.title_rank(b.1)))
        };
        if self.candidates.len() > self.limit {
            self.candidates.select_nth_unstable_by(self.limit, order);
            self.candidates.truncate(self.limit);
        }
    }

    #[inline]
    fn offer(&mut self, other: u32, score: f64) {
        if other == self.doc {
            return;
        }
        let other_series = if self.has_series {
            self.index.core.doc_series.get(&other).copied()
        } else {
            None
        };
        if let Some((series, _)) = other_series
            && Some(series) == self.own_series
        {
            return;
        }
        if self.has_editions
            && let Some(&(gid, is_primary)) = self.index.editions.doc_edition.get(&other)
        {
            if Some(gid) == self.own_edition {
                return;
            }
            let in_series = other_series.is_some();
            let pure_edition = !self.index.editions.groups_with_series.contains(&gid);
            match self.best_edition.entry(gid) {
                Entry::Vacant(e) => {
                    e.insert((score, is_primary, other, in_series));
                    if pure_edition {
                        self.track_score(2, gid as u64, None, score);
                    }
                }
                Entry::Occupied(mut e) => {
                    let (bs, bp, b, _) = *e.get();
                    if bs
                        .total_cmp(&score)
                        .then((!is_primary).cmp(&(!bp)))
                        .then(self.index.title_rank(other).cmp(&self.index.title_rank(b)))
                        .is_lt()
                    {
                        e.insert((score, is_primary, other, in_series));
                        if pure_edition {
                            self.track_score(2, gid as u64, Some(bs), score);
                        }
                    }
                }
            }
            return;
        }
        if let Some((series, volume)) = other_series {
            match self.best_volume.entry(series) {
                Entry::Vacant(e) => {
                    e.insert((score, volume, other));
                    self.track_score(1, series as u64, None, score);
                }
                Entry::Occupied(mut e) => {
                    let (bs, bv, b) = *e.get();
                    if bs
                        .total_cmp(&score)
                        .then(volume.cmp(&bv))
                        .then(self.index.title_rank(other).cmp(&self.index.title_rank(b)))
                        .is_lt()
                    {
                        e.insert((score, volume, other));
                        self.track_score(1, series as u64, Some(bs), score);
                    }
                }
            }
            return;
        }
        // Standalone candidate: skip immediately if strictly below the guaranteed top-limit floor.
        if self.top_scores.len() >= self.limit
            && self
                .top_scores
                .first()
                .is_some_and(|&(min_bits, ..)| score.to_bits() < min_bits)
        {
            return;
        }
        self.candidates.push((score, other));
        self.track_score(0, u64::from(other), None, score);
        if self.candidates.len() >= self.compact_at {
            self.compact_candidates();
        }
    }

    #[inline]
    fn has_limit_above(&self, threshold: f64) -> bool {
        self.top_scores.len() >= self.limit
            && self
                .top_scores
                .first()
                .is_some_and(|&(bits, ..)| f64::from_bits(bits) > threshold)
    }

    fn finish(mut self, limit: usize) -> Vec<ArchiveId> {
        // Fold winning edition representatives into `best_volume` (if they also belong to a series)
        // or directly into `candidates`.
        for (score, _, other, in_series) in self.best_edition.into_values() {
            if in_series && let Some(&(series, volume)) = self.index.core.doc_series.get(&other) {
                match self.best_volume.entry(series) {
                    Entry::Vacant(e) => {
                        e.insert((score, volume, other));
                    }
                    Entry::Occupied(mut e) => {
                        let (bs, bv, b) = *e.get();
                        if bs
                            .total_cmp(&score)
                            .then(volume.cmp(&bv))
                            .then(self.index.title_rank(other).cmp(&self.index.title_rank(b)))
                            .is_lt()
                        {
                            e.insert((score, volume, other));
                        }
                    }
                }
            } else {
                self.candidates.push((score, other));
            }
        }
        self.candidates
            .extend(self.best_volume.into_values().map(|(s, _, o)| (s, o)));
        let order = |a: &(f64, u32), b: &(f64, u32)| {
            b.0.total_cmp(&a.0)
                .then(self.index.title_rank(a.1).cmp(&self.index.title_rank(b.1)))
        };
        if self.candidates.len() > limit {
            self.candidates.select_nth_unstable_by(limit, order);
            self.candidates.truncate(limit);
        }
        self.candidates.sort_unstable_by(order);
        self.candidates
            .into_iter()
            .map(|(_, o)| self.index.core.ids[o as usize])
            .collect()
    }
}
