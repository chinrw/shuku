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
        let Some(&doc) = self.doc_of.get(&id) else {
            return Vec::new();
        };
        if limit == 0 {
            return Vec::new();
        }
        let total = self.ids.len() as u64;
        // 保持与 `self.tags_of(doc)` 相同的标签顺序，保证浮点求和位级等价。
        let active: Vec<(usize, f64)> = self
            .tags_of(doc)
            .iter()
            .filter_map(|&tag| {
                let len = self.tag_docs[tag as usize].len();
                let common = len * COMMON_DIVISOR > total && len > COMMON_MIN;
                (!common && len != total).then(|| (tag as usize, (total as f64 / len as f64).ln()))
            })
            .collect();
        if active.is_empty() {
            return Vec::new();
        }

        let has_series = !self.series_docs.is_empty();
        let own_series = has_series
            .then(|| self.doc_series.get(&doc).map(|&(s, _)| s))
            .flatten();

        // 仅有一个有效标签：所有候选同分，无系列时大位图直接沿标题序取前 limit 本。
        if active.len() == 1 {
            let docs = &self.tag_docs[active[0].0];
            if !has_series && docs.len() * DENSE_DIVISOR >= total {
                return self
                    .by_title
                    .order
                    .iter()
                    .copied()
                    .filter(|&other| other != doc && docs.contains(other))
                    .take(limit)
                    .map(|other| self.ids[other as usize])
                    .collect();
            }
            let mut acc = SimilarAcc::new(self, doc, own_series, has_series, limit);
            for other in docs {
                acc.offer(other, active[0].1);
            }
            return acc.finish(limit);
        }

        // 3 层 RoaringBitmap 重合级联（>=1 / >=2 / >=3 个共有标签）+ 精确权重上界剪枝。
        let mut by_weight = active.clone();
        by_weight.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));

        let last = by_weight.len() - 1;
        let mut seen1 = self.tag_docs[by_weight[0].0].clone();
        let (mut seen2, mut seen3) = (RoaringBitmap::new(), RoaringBitmap::new());
        let track3 = by_weight.len() >= 3;
        for (i, &(tag, _)) in by_weight.iter().enumerate().skip(1) {
            let bm = &self.tag_docs[tag];
            if track3 && !seen2.is_empty() {
                seen3 |= &seen2 & bm;
            }
            seen2 |= &seen1 & bm;
            if i < last {
                seen1 |= bm;
            }
        }
        drop(seen1);

        let mut acc = SimilarAcc::new(self, doc, own_series, has_series, limit);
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
            let bm = &self.tag_docs[tag];
            if !has_series && bm.len() > 2_048 && bm.len() * DENSE_DIVISOR >= total {
                let mut taken = 0usize;
                for &other in &self.by_title.order {
                    if other != doc && bm.contains(other) && !seen2.contains(other) {
                        acc.offer(other, weight);
                        taken += 1;
                        if taken >= limit {
                            break;
                        }
                    }
                }
            } else {
                for other in bm {
                    if other != doc && !seen2.contains(other) {
                        acc.offer(other, weight);
                    }
                }
            }
        }
        acc.finish(limit)
    }

    fn title_rank(&self, doc: u32) -> u32 {
        self.by_title.rank[doc as usize]
    }

    fn tags_of(&self, doc: u32) -> &[u32] {
        &self.doc_tags[self.doc_tag_start[doc as usize]..self.doc_tag_start[doc as usize + 1]]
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
                if index.tag_docs[tag].contains(other) {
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
        for other in &index.tag_docs[tag] & subset {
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
    has_series: bool,
    limit: usize,
    candidates: Vec<(f64, u32)>,
    best_volume: FastHashMap<i64, (f64, u32, u32)>,
    /// 维护已见候选中得分最高的至多 `limit` 项 `(score.to_bits(), is_series, id)`，使剪枝阈值查询降为 O(1)。
    top_scores: BTreeSet<(u64, u8, u64)>,
}

impl<'a> SimilarAcc<'a> {
    fn new(
        index: &'a Index,
        doc: u32,
        own_series: Option<i64>,
        has_series: bool,
        limit: usize,
    ) -> Self {
        Self {
            index,
            doc,
            own_series,
            has_series,
            limit,
            candidates: Vec::new(),
            best_volume: FastHashMap::default(),
            top_scores: BTreeSet::new(),
        }
    }

    #[inline]
    fn track_score(&mut self, is_series: u8, key: u64, old_score: Option<f64>, new_score: f64) {
        let new_bits = new_score.to_bits();
        if let Some(old) = old_score {
            let old_bits = old.to_bits();
            if old_bits == new_bits {
                return;
            }
            self.top_scores.remove(&(old_bits, is_series, key));
        }
        if self.top_scores.len() < self.limit {
            self.top_scores.insert((new_bits, is_series, key));
        } else if let Some(&(min_bits, ..)) = self.top_scores.first()
            && new_bits > min_bits
        {
            self.top_scores.pop_first();
            self.top_scores.insert((new_bits, is_series, key));
        }
    }

    #[inline]
    fn offer(&mut self, other: u32, score: f64) {
        if other == self.doc {
            return;
        }
        if !self.has_series {
            self.candidates.push((score, other));
            self.track_score(0, u64::from(other), None, score);
            return;
        }
        match self.index.doc_series.get(&other) {
            None => {
                self.candidates.push((score, other));
                self.track_score(0, u64::from(other), None, score);
            }
            Some(&(series, _)) if Some(series) == self.own_series => {}
            Some(&(series, volume)) => match self.best_volume.entry(series) {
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
            },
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
            .map(|(_, o)| self.index.ids[o as usize])
            .collect()
    }
}
