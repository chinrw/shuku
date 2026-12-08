//! 紧凑 n-gram 倒排索引、区间最小值树（RMQ）与并行辅助。
//! 全部数据结构零外部依赖、零 `unsafe`，保持与暴力扫描 100% 语义等价。

use std::borrow::Cow;
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasher, Hash, Hasher};

use memchr::memmem;
use roaring::{MultiOps, RoaringBitmap};

const FX_K: u64 = 0x517c_c1b7_2722_0a95;

#[derive(Default, Clone, Copy)]
pub(crate) struct FastBuildHasher;

pub(crate) struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        let mut h = self.0;
        while bytes.len() >= 8 {
            let w = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            h = (h.rotate_left(5) ^ w).wrapping_mul(FX_K);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let w = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64;
            h = (h.rotate_left(5) ^ w).wrapping_mul(FX_K);
            bytes = &bytes[4..];
        }
        for &b in bytes {
            h = (h.rotate_left(5) ^ b as u64).wrapping_mul(FX_K);
        }
        self.0 = h;
    }
}

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;
    #[inline]
    fn build_hasher(&self) -> FastHasher {
        FastHasher(0)
    }
}

pub(crate) type FastHashMap<K, V> = HashMap<K, V, FastBuildHasher>;

pub(crate) fn worker_count(items: usize) -> usize {
    if items < 2_048 {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(8)
    }
}

/// 将 `[0..n)` 均分为至多 `threads` 段并发执行；单线程或空集时零线程开销。
pub(crate) fn par_chunks<R: Send>(
    n: usize,
    threads: usize,
    f: impl Fn(usize, usize) -> R + Sync,
) -> Vec<R> {
    if threads <= 1 || n == 0 {
        return vec![f(0, n)];
    }
    let chunk = n.div_ceil(threads);
    let f_ref = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                let (lo, hi) = ((t * chunk).min(n), ((t + 1) * chunk).min(n));
                s.spawn(move || f_ref(lo, hi))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

/// 零依赖并行归并排序，小切片自动退化为 `sort_unstable_by`。
pub(crate) fn par_sort_unstable_by<T, F>(slice: &mut [T], threads: usize, cmp: F)
where
    T: Send + Sync + Copy,
    F: Fn(&T, &T) -> Ordering + Send + Sync + Copy,
{
    if threads <= 1 || slice.len() < 4_096 {
        slice.sort_unstable_by(cmp);
        return;
    }
    let chunk = slice.len().div_ceil(threads);
    std::thread::scope(|s| {
        for part in slice.chunks_mut(chunk) {
            s.spawn(move || part.sort_unstable_by(cmp));
        }
    });
    let mut aux = vec![slice[0]; slice.len()];
    let (mut width, mut from_slice) = (chunk, true);
    while width < slice.len() {
        let (src, dst): (&[T], &mut [T]) = if from_slice {
            (&*slice, &mut aux)
        } else {
            (&aux, &mut *slice)
        };
        let step = width * 2;
        std::thread::scope(|s| {
            for (i, out) in dst.chunks_mut(step).enumerate() {
                let start = i * step;
                let (mid, end) = (
                    (start + width).min(src.len()),
                    (start + step).min(src.len()),
                );
                let (left, right) = (&src[start..mid], &src[mid..end]);
                s.spawn(move || {
                    let (mut a, mut b, mut k) = (0, 0, 0);
                    while a < left.len() && b < right.len() {
                        if cmp(&left[a], &right[b]) != Ordering::Greater {
                            out[k] = left[a];
                            a += 1;
                        } else {
                            out[k] = right[b];
                            b += 1;
                        }
                        k += 1;
                    }
                    if a < left.len() {
                        out[k..].copy_from_slice(&left[a..]);
                    } else if b < right.len() {
                        out[k..].copy_from_slice(&right[b..]);
                    }
                });
            }
        });
        from_slice = !from_slice;
        width = step;
    }
    if !from_slice {
        slice.copy_from_slice(&aux);
    }
}

#[inline]
const fn gram_char1(c: char) -> u64 {
    c as u64
}
#[inline]
const fn gram_char2(c0: char, c1: char) -> u64 {
    (1u64 << 42) | ((c0 as u64) << 21) | (c1 as u64)
}
#[inline]
const fn gram_ascii3(b0: u8, b1: u8, b2: u8) -> u64 {
    (2u64 << 42) | ((b0 as u64) << 14) | ((b1 as u64) << 7) | (b2 as u64)
}
#[inline]
fn shard_of(key: u64, shards: usize) -> usize {
    if shards <= 1 {
        0
    } else {
        (key.wrapping_mul(FX_K) >> 32) as usize % shards
    }
}
#[inline]
pub(crate) fn shard_str(s: &str, shards: usize) -> usize {
    if shards <= 1 {
        return 0;
    }
    let mut h = FastHasher(0);
    h.write(s.as_bytes());
    (h.finish() >> 32) as usize % shards
}

/// 高效合并多个位图；小批直接 `|=`，大批用 `MultiOps::union` 避免二次拷贝。
pub(crate) fn union_bitmaps<'a>(
    bitmaps: &[&'a RoaringBitmap],
    mask: Option<&RoaringBitmap>,
) -> Cow<'a, RoaringBitmap> {
    let mut acc = match bitmaps {
        [] => return Cow::Owned(RoaringBitmap::new()),
        [single] => {
            return match mask {
                None => Cow::Borrowed(single),
                Some(m) => Cow::Owned(*single & m),
            };
        }
        [a, b] => *a | *b,
        many if many.len() <= 8 => {
            let mut acc = many[0] | many[1];
            for &bm in &many[2..] {
                acc |= bm;
            }
            acc
        }
        many => {
            let total: u64 = many.iter().map(|b| b.len()).sum();
            if total == 0 {
                return Cow::Owned(RoaringBitmap::new());
            }
            if total <= 4_096 {
                let mut docs = Vec::with_capacity(total as usize);
                for bm in many {
                    docs.extend(bm.iter());
                }
                docs.sort_unstable();
                docs.dedup();
                RoaringBitmap::from_sorted_iter(docs).unwrap()
            } else {
                many.iter().copied().union()
            }
        }
    };
    if let Some(m) = mask {
        acc &= m;
    }
    Cow::Owned(acc)
}

fn reduce_pairs_to_map<'a, K: Eq + Hash + Copy + 'a>(
    chunks: impl IntoIterator<Item = &'a [(K, u32)]>,
) -> FastHashMap<K, RoaringBitmap> {
    let mut lists: FastHashMap<K, Vec<u32>> = FastHashMap::default();
    for chunk in chunks {
        for &(key, doc) in chunk {
            let entry = lists.entry(key).or_default();
            if entry.last() != Some(&doc) {
                entry.push(doc);
            }
        }
    }
    let mut out = FastHashMap::with_capacity_and_hasher(lists.len(), FastBuildHasher);
    for (key, mut docs) in lists {
        docs.dedup();
        let mut bm = RoaringBitmap::from_sorted_iter(docs).unwrap();
        bm.optimize();
        out.insert(key, bm);
    }
    out
}

fn reduce_sharded_grams(
    per_worker: &[Vec<Vec<(u64, u32)>>],
    shards: usize,
) -> FastHashMap<u64, RoaringBitmap> {
    let maps = par_chunks(shards, shards, |lo, hi| {
        let mut out = FastHashMap::default();
        for b in lo..hi {
            out.extend(reduce_pairs_to_map(
                per_worker.iter().map(|w| w[b].as_slice()),
            ));
        }
        out
    });
    if maps.len() == 1 {
        return maps.into_iter().next().unwrap();
    }
    let total: usize = maps.iter().map(HashMap::len).sum();
    let mut merged = FastHashMap::with_capacity_and_hasher(total, FastBuildHasher);
    for m in maps {
        merged.extend(m);
    }
    merged
}

const INLINE_POSTING_MAX: usize = 16;

/// 分片线程局部倒排桶：稀疏 gram（<=16 条）内联/小向量存储避免 `RoaringBitmap` 堆分配放大，稠密自动升级位图。
enum ChunkPosting {
    One(u32),
    Small(Vec<u32>),
    Bitmap(RoaringBitmap),
}

impl ChunkPosting {
    #[inline]
    fn push(&mut self, doc: u32) {
        match self {
            Self::One(first) => {
                if *first != doc {
                    *self = Self::Small(vec![*first, doc]);
                }
            }
            Self::Small(docs) => {
                if docs.last() != Some(&doc) {
                    if docs.len() < INLINE_POSTING_MAX {
                        docs.push(doc);
                    } else {
                        let mut bm = RoaringBitmap::from_sorted_iter(docs.iter().copied()).unwrap();
                        let _ = bm.try_push(doc);
                        *self = Self::Bitmap(bm);
                    }
                }
            }
            Self::Bitmap(bm) => {
                let _ = bm.try_push(doc);
            }
        }
    }

    fn into_bitmap(self) -> RoaringBitmap {
        match self {
            Self::One(doc) => {
                let mut bm = RoaringBitmap::new();
                let _ = bm.try_push(doc);
                bm
            }
            Self::Small(docs) => RoaringBitmap::from_sorted_iter(docs).unwrap(),
            Self::Bitmap(bm) => bm,
        }
    }

    fn merge_into(self, dst: &mut RoaringBitmap) {
        match self {
            Self::One(doc) => {
                dst.insert(doc);
            }
            Self::Small(docs) => {
                dst.extend(docs);
            }
            Self::Bitmap(bm) => {
                *dst |= bm;
            }
        }
    }
}

#[inline]
fn push_chunk_posting<K: Eq + Hash>(map: &mut FastHashMap<K, ChunkPosting>, key: K, doc: u32) {
    match map.entry(key) {
        std::collections::hash_map::Entry::Occupied(mut e) => e.get_mut().push(doc),
        std::collections::hash_map::Entry::Vacant(e) => {
            e.insert(ChunkPosting::One(doc));
        }
    }
}

/// 合并多个线程局部倒排映射：优先以最大映射为底表并逐表消费释放，最后压缩容器。
fn merge_chunk_postings<K: Eq + Hash>(
    maps: Vec<FastHashMap<K, ChunkPosting>>,
) -> FastHashMap<K, RoaringBitmap> {
    let mut non_empty: Vec<_> = maps.into_iter().filter(|m| !m.is_empty()).collect();
    if non_empty.is_empty() {
        return FastHashMap::default();
    }
    let best = non_empty
        .iter()
        .enumerate()
        .max_by_key(|(_, m)| m.len())
        .map_or(0, |(i, _)| i);
    let seed = non_empty.swap_remove(best);
    let mut acc = FastHashMap::with_capacity_and_hasher(seed.len(), FastBuildHasher);
    for (key, posting) in seed {
        acc.insert(key, posting.into_bitmap());
    }
    for m in non_empty {
        for (key, posting) in m {
            match acc.entry(key) {
                std::collections::hash_map::Entry::Occupied(mut e) => {
                    posting.merge_into(e.get_mut());
                }
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(posting.into_bitmap());
                }
            }
        }
    }
    for bm in acc.values_mut() {
        bm.optimize();
    }
    acc
}

fn merge_sharded_postings(
    mut per_shard: Vec<Vec<FastHashMap<u64, ChunkPosting>>>,
) -> FastHashMap<u64, RoaringBitmap> {
    if per_shard.is_empty() {
        return FastHashMap::default();
    }
    if per_shard.len() == 1 {
        return merge_chunk_postings(per_shard.pop().unwrap());
    }
    let maps: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = per_shard
            .into_iter()
            .map(|shard_maps| s.spawn(move || merge_chunk_postings(shard_maps)))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let total: usize = maps.iter().map(HashMap::len).sum();
    let mut merged = FastHashMap::with_capacity_and_hasher(total, FastBuildHasher);
    for m in maps {
        merged.extend(m);
    }
    merged
}

fn intersect_sets(sets: &mut [&RoaringBitmap], mask: Option<&RoaringBitmap>) -> RoaringBitmap {
    sets.sort_unstable_by_key(|bm| bm.len());
    let (mut acc, rest) = match mask {
        Some(m) => (
            if m.len() < sets[0].len() {
                m & sets[0]
            } else {
                sets[0] & m
            },
            &sets[1..],
        ),
        None if sets.len() == 1 => return sets[0].clone(),
        None => (sets[0] & sets[1], &sets[2..]),
    };
    for &bm in rest {
        if acc.is_empty() {
            break;
        }
        acc &= bm;
    }
    acc
}

/// 迭代式区间最小值树（支持任意长度 n）。
struct MinRmq {
    n: usize,
    tree: Vec<u32>,
}

impl MinRmq {
    fn build(ranks: &[u32]) -> Self {
        let n = ranks.len();
        let mut tree = vec![u32::MAX; 2 * n];
        if n > 0 {
            tree[n..].copy_from_slice(ranks);
            for i in (1..n).rev() {
                tree[i] = tree[i << 1].min(tree[(i << 1) | 1]);
            }
        }
        Self { n, tree }
    }

    #[inline]
    fn query(&self, mut lo: usize, mut hi: usize) -> u32 {
        let mut best = u32::MAX;
        lo += self.n;
        hi += self.n;
        while lo < hi {
            if (lo & 1) == 1 {
                best = best.min(self.tree[lo]);
                lo += 1;
            }
            if (hi & 1) == 1 {
                hi -= 1;
                best = best.min(self.tree[hi]);
            }
            lo >>= 1;
            hi >>= 1;
        }
        best
    }
}

/// 扁平标签存储 + 前缀 RMQ + 标签 n-gram 倒排索引（位图存 `size_rank` 按热门度升序）。
pub(crate) struct TagIndex {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
    value_offsets: Vec<usize>,
    tags_by_value: Vec<u32>,
    value_pos_of_rank: Vec<u32>,
    full_rmq: MinRmq,
    value_rmq: MinRmq,
    grams: FastHashMap<u64, RoaringBitmap>,
}

impl TagIndex {
    pub(crate) fn build(sorted_names: &[String], tags_by_size: &[u32]) -> Self {
        let tag_count = sorted_names.len();
        let mut bytes = Vec::with_capacity(sorted_names.iter().map(String::len).sum());
        let mut offsets = Vec::with_capacity(tag_count + 1);
        let mut value_offsets = Vec::with_capacity(tag_count);
        for name in sorted_names {
            let start = bytes.len();
            offsets.push(start);
            let colon = name.as_bytes().iter().position(|&b| b == b':');
            value_offsets.push(colon.map_or(start, |c| start + c + 1));
            bytes.extend_from_slice(name.as_bytes());
        }
        offsets.push(bytes.len());

        let mut size_rank = vec![0u32; tag_count];
        for (rank, &tag) in tags_by_size.iter().enumerate() {
            size_rank[tag as usize] = rank as u32;
        }

        let threads = worker_count(tag_count).min(4);
        let (full_rmq, (tags_by_value, value_pos_of_rank, value_rmq), grams) =
            std::thread::scope(|s| {
                let h_full = s.spawn(|| MinRmq::build(&size_rank));
                let h_val = s.spawn(|| {
                    let mut by_val: Vec<u32> = (0..tag_count as u32).collect();
                    let val = |t: u32| &bytes[value_offsets[t as usize]..offsets[t as usize + 1]];
                    par_sort_unstable_by(&mut by_val, threads, |&a, &b| {
                        val(a).cmp(val(b)).then(a.cmp(&b))
                    });
                    let mut ranks = Vec::with_capacity(tag_count);
                    let mut pos_of_rank = vec![0u32; tag_count];
                    for (pos, &tag) in by_val.iter().enumerate() {
                        let r = size_rank[tag as usize];
                        ranks.push(r);
                        pos_of_rank[r as usize] = pos as u32;
                    }
                    (by_val, pos_of_rank, MinRmq::build(&ranks))
                });
                let shards = threads.max(1);
                let per_worker = par_chunks(tag_count, shards, |lo, hi| {
                    let mut buckets: Vec<Vec<(u64, u32)>> =
                        (0..shards).map(|_| Vec::new()).collect();
                    for (off, &tag) in tags_by_size[lo..hi].iter().enumerate() {
                        let rank = (lo + off) as u32;
                        let slice = &bytes[offsets[tag as usize]..offsets[tag as usize + 1]];
                        let mut push = |g: u64| buckets[shard_of(g, shards)].push((g, rank));
                        if slice.is_ascii() {
                            for &b in slice {
                                push(gram_char1(b as char));
                            }
                            for w in slice.windows(2) {
                                push(gram_char2(w[0] as char, w[1] as char));
                            }
                            for w in slice.windows(3) {
                                push(gram_ascii3(w[0], w[1], w[2]));
                            }
                        } else {
                            let mut prev: Option<char> = None;
                            for c in std::str::from_utf8(slice).unwrap().chars() {
                                push(gram_char1(c));
                                if let Some(p) = prev {
                                    push(gram_char2(p, c));
                                }
                                prev = Some(c);
                            }
                            for w in slice.windows(3) {
                                if w[0].is_ascii() && w[1].is_ascii() && w[2].is_ascii() {
                                    push(gram_ascii3(w[0], w[1], w[2]));
                                }
                            }
                        }
                    }
                    buckets
                });
                let grams = if tag_count == 0 {
                    FastHashMap::default()
                } else {
                    reduce_sharded_grams(&per_worker, shards)
                };
                (h_full.join().unwrap(), h_val.join().unwrap(), grams)
            });

        Self {
            bytes,
            offsets,
            value_offsets,
            tags_by_value,
            value_pos_of_rank,
            full_rmq,
            value_rmq,
            grams,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.value_offsets.len()
    }
    #[inline]
    pub(crate) fn name(&self, tag: usize) -> &str {
        std::str::from_utf8(self.name_bytes(tag)).unwrap()
    }
    #[inline]
    pub(crate) fn name_bytes(&self, tag: usize) -> &[u8] {
        &self.bytes[self.offsets[tag]..self.offsets[tag + 1]]
    }
    #[inline]
    pub(crate) fn value_bytes(&self, tag: usize) -> &[u8] {
        &self.bytes[self.value_offsets[tag]..self.offsets[tag + 1]]
    }

    pub(crate) fn exact(&self, normalized: &str) -> Option<usize> {
        let target = normalized.as_bytes();
        let pos = partition_point_idx(self.len(), |i| self.name_bytes(i) < target);
        (pos < self.len() && self.name_bytes(pos) == target).then_some(pos)
    }

    pub(crate) fn prefix_range(&self, prefix: &str) -> (usize, usize) {
        prefix_range_by(self.len(), prefix.as_bytes(), |i| self.name_bytes(i))
    }

    pub(crate) fn contains_tags(&self, needle: &str, tags_by_size: &[u32]) -> Vec<usize> {
        if needle.is_empty() {
            return (0..self.len()).collect();
        }
        let Some((cands, exact)) = self.candidate_ranks(needle) else {
            return Vec::new();
        };
        if exact {
            return cands
                .iter()
                .map(|r| tags_by_size[r as usize] as usize)
                .collect();
        }
        let finder = memmem::Finder::new(needle.as_bytes());
        cands
            .iter()
            .map(|r| tags_by_size[r as usize] as usize)
            .filter(|&tag| finder.find(self.name_bytes(tag)).is_some())
            .collect()
    }

    pub(crate) fn suggest(&self, prefix: &str, limit: usize, tags_by_size: &[u32]) -> Vec<usize> {
        if prefix.is_empty() || limit == 0 || self.len() == 0 {
            return Vec::new();
        }
        let mut found = Vec::with_capacity(limit.min(32));
        let (f_lo, f_hi) = self.prefix_range(prefix);
        let (v_lo, v_hi) = prefix_range_by(self.tags_by_value.len(), prefix.as_bytes(), |i| {
            self.value_bytes(self.tags_by_value[i] as usize)
        });

        let mut heap: BinaryHeap<Reverse<(u32, bool, usize, usize)>> = BinaryHeap::new();
        if f_lo < f_hi {
            heap.push(Reverse((
                self.full_rmq.query(f_lo, f_hi),
                false,
                f_lo,
                f_hi,
            )));
        }
        if v_lo < v_hi {
            heap.push(Reverse((
                self.value_rmq.query(v_lo, v_hi),
                true,
                v_lo,
                v_hi,
            )));
        }
        let mut last_rank = u32::MAX;
        while found.len() < limit {
            let Some(Reverse((rank, is_val, lo, hi))) = heap.pop() else {
                break;
            };
            let (pos, rmq) = if is_val {
                (
                    self.value_pos_of_rank[rank as usize] as usize,
                    &self.value_rmq,
                )
            } else {
                (tags_by_size[rank as usize] as usize, &self.full_rmq)
            };
            if lo < pos {
                heap.push(Reverse((rmq.query(lo, pos), is_val, lo, pos)));
            }
            if pos + 1 < hi {
                heap.push(Reverse((rmq.query(pos + 1, hi), is_val, pos + 1, hi)));
            }
            if rank != last_rank {
                last_rank = rank;
                found.push(tags_by_size[rank as usize] as usize);
            }
        }

        if found.len() < limit
            && let Some((cands, _)) = self.candidate_ranks(prefix)
        {
            let target = prefix.as_bytes();
            let finder = memmem::Finder::new(target);
            for rank in cands.iter() {
                let tag = tags_by_size[rank as usize] as usize;
                let value = self.value_bytes(tag);
                if !self.name_bytes(tag).starts_with(target)
                    && !value.starts_with(target)
                    && finder.find(value).is_some()
                {
                    found.push(tag);
                    if found.len() == limit {
                        break;
                    }
                }
            }
        }
        found
    }

    fn candidate_ranks(&self, needle: &str) -> Option<(Cow<'_, RoaringBitmap>, bool)> {
        let mut chars = needle.chars();
        let c0 = chars.next()?;
        let (c1, c2, c3) = (chars.next(), chars.next(), chars.next());
        let Some(c1) = c1 else {
            return self
                .grams
                .get(&gram_char1(c0))
                .map(|b| (Cow::Borrowed(b), true));
        };
        let Some(c2) = c2 else {
            return self
                .grams
                .get(&gram_char2(c0, c1))
                .map(|b| (Cow::Borrowed(b), true));
        };
        if c3.is_none() && c0.is_ascii() && c1.is_ascii() && c2.is_ascii() {
            return self
                .grams
                .get(&gram_ascii3(c0 as u8, c1 as u8, c2 as u8))
                .map(|b| (Cow::Borrowed(b), true));
        }
        let (mut sets, _) = collect_required_grams(needle, &self.grams, true)?;
        let acc = intersect_sets(&mut sets, None);
        (!acc.is_empty()).then_some((Cow::Owned(acc), false))
    }
}

/// 提取长串 `needle`（>= 3 字符）的所有必现 gram 位图；任一缺失返回 `None`。
/// 同时返回是否满足「全部相邻对均为非 ASCII 触及 2-gram 且全部内部枢轴均为非 ASCII」。
fn collect_required_grams<'a>(
    needle: &str,
    grams: &'a FastHashMap<u64, RoaringBitmap>,
    fallback_ascii_char2: bool,
) -> Option<(Vec<&'a RoaringBitmap>, bool)> {
    let bytes = needle.as_bytes();
    let is_ascii = needle.is_ascii();
    let mut all_non_ascii_pivots = !is_ascii;
    let mut sets = Vec::new();
    if is_ascii {
        for w in bytes.windows(3) {
            sets.push(grams.get(&gram_ascii3(w[0], w[1], w[2]))?);
        }
    } else {
        let mut chars = needle.chars();
        let mut prev = chars.next().unwrap();
        for (idx, cur) in chars.enumerate() {
            if !prev.is_ascii() || !cur.is_ascii() {
                sets.push(grams.get(&gram_char2(prev, cur))?);
            } else {
                all_non_ascii_pivots = false;
            }
            if idx > 0 && prev.is_ascii() {
                all_non_ascii_pivots = false;
            }
            prev = cur;
        }
        for w in bytes.windows(3) {
            if w[0].is_ascii() && w[1].is_ascii() && w[2].is_ascii() {
                sets.push(grams.get(&gram_ascii3(w[0], w[1], w[2]))?);
            }
        }
        if sets.is_empty() && fallback_ascii_char2 {
            let mut chars = needle.chars();
            let mut prev = chars.next().unwrap();
            for cur in chars {
                sets.push(grams.get(&gram_char2(prev, cur))?);
                prev = cur;
            }
        }
    }
    Some((sets, all_non_ascii_pivots))
}

/// 标题倒排索引（非 ASCII 1/2-gram + ASCII 3-gram + 唯一枢轴精确短路）。
pub(crate) struct TitleIndex {
    titles: Vec<u8>,
    title_start: Vec<usize>,
    grams: FastHashMap<u64, RoaringBitmap>,
    dup_non_ascii: FastHashMap<char, RoaringBitmap>,
    dup_ascii2: FastHashMap<u16, RoaringBitmap>,
}

pub(crate) struct TitleChunk {
    titles: Vec<u8>,
    title_lens: Vec<u32>,
    keys: Vec<u8>,
    key_lens: Vec<u32>,
    key_prefixes: Vec<u64>,
    gram_shards: Vec<FastHashMap<u64, ChunkPosting>>,
    dup_non_ascii: FastHashMap<char, ChunkPosting>,
    dup_ascii2: FastHashMap<u16, ChunkPosting>,
}

pub(crate) fn process_title_chunk(
    raw_titles: &[&str],
    doc_offset: u32,
    shards: usize,
) -> TitleChunk {
    let n = raw_titles.len();
    let shard_count = shards.max(1);
    let est: usize = raw_titles.iter().map(|t| t.len() + 1).sum();
    let mut titles = Vec::with_capacity(est);
    let mut title_lens = Vec::with_capacity(n);
    let mut keys = Vec::with_capacity(est + n * 16);
    let mut key_lens = Vec::with_capacity(n);
    let mut key_prefixes = Vec::with_capacity(n);
    let mut gram_shards: Vec<FastHashMap<u64, ChunkPosting>> =
        (0..shard_count).map(|_| FastHashMap::default()).collect();
    let mut dup_non_ascii: FastHashMap<char, ChunkPosting> = FastHashMap::default();
    let mut dup_ascii2: FastHashMap<u16, ChunkPosting> = FastHashMap::default();
    let (mut doc_grams, mut seen_c, mut seen_a2) = (
        Vec::with_capacity(128),
        Vec::with_capacity(32),
        Vec::with_capacity(64),
    );

    for (i, &raw) in raw_titles.iter().enumerate() {
        let doc = doc_offset + i as u32;
        let k_start = keys.len();
        crate::natural::push_natural_key(&mut keys, raw);
        key_lens.push((keys.len() - k_start) as u32);
        key_prefixes.push(prefix_u64(&keys[k_start..]));

        let t_start = titles.len();
        titles.reserve(raw.len() + 1);
        if raw.is_ascii() {
            for &b in raw.as_bytes() {
                titles.push(if b == b'\n' {
                    b' '
                } else {
                    b.to_ascii_lowercase()
                });
            }
        } else {
            // 与 `scan_text()` 一致使用整串 `str::to_lowercase()`，保留希腊词尾 Σ -> ς 等上下文规则。
            for &b in raw.to_lowercase().as_bytes() {
                titles.push(if b == b'\n' { b' ' } else { b });
            }
        }
        let t_end = titles.len();
        titles.push(b'\n');
        title_lens.push((t_end - t_start + 1) as u32);

        // 先在线程局部小缓冲去重单标题 gram，再按递增 doc 写入内联/压缩分片桶。
        let slice = &titles[t_start..t_end];
        doc_grams.clear();
        seen_a2.clear();
        if !slice.is_ascii() {
            seen_c.clear();
            let mut prev: Option<char> = None;
            for c in std::str::from_utf8(slice).unwrap().chars() {
                if !c.is_ascii() {
                    doc_grams.push(gram_char1(c));
                    if seen_c.contains(&c) {
                        push_chunk_posting(&mut dup_non_ascii, c, doc);
                    } else {
                        seen_c.push(c);
                    }
                }
                if let Some(p) = prev
                    && (!p.is_ascii() || !c.is_ascii())
                {
                    doc_grams.push(gram_char2(p, c));
                }
                prev = Some(c);
            }
        }
        for w in slice.windows(2) {
            if w[0].is_ascii() && w[1].is_ascii() {
                let pair = ((w[0] as u16) << 8) | (w[1] as u16);
                if seen_a2.contains(&pair) {
                    push_chunk_posting(&mut dup_ascii2, pair, doc);
                } else {
                    seen_a2.push(pair);
                }
            }
        }
        for w in slice.windows(3) {
            if w[0].is_ascii() && w[1].is_ascii() && w[2].is_ascii() {
                doc_grams.push(gram_ascii3(w[0], w[1], w[2]));
            }
        }
        doc_grams.sort_unstable();
        doc_grams.dedup();
        for &g in &doc_grams {
            push_chunk_posting(&mut gram_shards[shard_of(g, shard_count)], g, doc);
        }
    }

    TitleChunk {
        titles,
        title_lens,
        keys,
        key_lens,
        key_prefixes,
        gram_shards,
        dup_non_ascii,
        dup_ascii2,
    }
}

#[inline]
pub(crate) fn prefix_u64(bytes: &[u8]) -> u64 {
    let mut buf = [0u8; 8];
    let n = bytes.len().min(8);
    buf[..n].copy_from_slice(&bytes[..n]);
    u64::from_be_bytes(buf)
}

pub(crate) struct TitleKeys {
    bytes: Vec<u8>,
    start: Vec<usize>,
    pub(crate) prefixes: Vec<u64>,
}

impl TitleKeys {
    pub(crate) fn take_from(chunks: &mut [TitleChunk], doc_count: usize) -> Self {
        let mut bytes = Vec::with_capacity(chunks.iter().map(|c| c.keys.len()).sum());
        let mut start = Vec::with_capacity(doc_count + 1);
        let mut prefixes = Vec::with_capacity(doc_count);
        for chunk in chunks.iter_mut() {
            let mut cursor = bytes.len();
            bytes.extend_from_slice(&chunk.keys);
            chunk.keys = Vec::new();
            for len in std::mem::take(&mut chunk.key_lens) {
                start.push(cursor);
                cursor += len as usize;
            }
            prefixes.extend_from_slice(&chunk.key_prefixes);
            chunk.key_prefixes = Vec::new();
        }
        start.push(bytes.len());
        Self {
            bytes,
            start,
            prefixes,
        }
    }

    #[inline]
    pub(crate) fn slice(&self, doc: usize) -> &[u8] {
        &self.bytes[self.start[doc]..self.start[doc + 1]]
    }
}

impl TitleIndex {
    pub(crate) fn finish(chunks: Vec<TitleChunk>, doc_count: usize, shards: usize) -> Self {
        let shard_count = shards.max(1);
        let mut titles = Vec::with_capacity(chunks.iter().map(|c| c.titles.len()).sum());
        let mut title_start = Vec::with_capacity(doc_count + 1);
        let mut per_shard: Vec<Vec<FastHashMap<u64, ChunkPosting>>> = (0..shard_count)
            .map(|_| Vec::with_capacity(chunks.len()))
            .collect();
        let (mut all_c, mut all_a) = (
            Vec::with_capacity(chunks.len()),
            Vec::with_capacity(chunks.len()),
        );
        for chunk in chunks {
            let mut cursor = titles.len();
            titles.extend_from_slice(&chunk.titles);
            for len in chunk.title_lens {
                title_start.push(cursor);
                cursor += len as usize;
            }
            for (b, shard_map) in chunk.gram_shards.into_iter().enumerate() {
                per_shard[b].push(shard_map);
            }
            all_c.push(chunk.dup_non_ascii);
            all_a.push(chunk.dup_ascii2);
        }
        title_start.push(titles.len());

        let (grams, dup_non_ascii, dup_ascii2) = if shard_count <= 1 {
            (
                merge_sharded_postings(per_shard),
                merge_chunk_postings(all_c),
                merge_chunk_postings(all_a),
            )
        } else {
            std::thread::scope(|s| {
                let hc = s.spawn(move || merge_chunk_postings(all_c));
                let ha = s.spawn(move || merge_chunk_postings(all_a));
                let grams = merge_sharded_postings(per_shard);
                (grams, hc.join().unwrap(), ha.join().unwrap())
            })
        };
        Self {
            titles,
            title_start,
            grams,
            dup_non_ascii,
            dup_ascii2,
        }
    }

    #[inline]
    fn title_bytes(&self, doc: u32) -> &[u8] {
        &self.titles[self.title_start[doc as usize]..self.title_start[doc as usize + 1] - 1]
    }

    pub(crate) fn search<'a>(
        &'a self,
        needle: &str,
        all_docs: &'a RoaringBitmap,
        mask: Option<&RoaringBitmap>,
    ) -> Cow<'a, RoaringBitmap> {
        if needle.is_empty() {
            return mask.map_or(Cow::Borrowed(all_docs), |m| Cow::Owned(m.clone()));
        }
        if let Some(m) = mask {
            if m.is_empty() {
                return Cow::Owned(RoaringBitmap::new());
            }
            if m.len() <= 64 {
                return Cow::Owned(self.verify_subset(m, needle));
            }
        }

        let mut chars = needle.chars();
        let c0 = chars.next().unwrap();
        let (c1, c2, c3) = (chars.next(), chars.next(), chars.next());
        let Some(c1) = c1 else {
            return if !c0.is_ascii() {
                self.borrow_gram(gram_char1(c0), mask)
            } else {
                Cow::Owned(self.linear_scan(needle, mask))
            };
        };
        let Some(c2) = c2 else {
            return if !c0.is_ascii() || !c1.is_ascii() {
                self.borrow_gram(gram_char2(c0, c1), mask)
            } else {
                Cow::Owned(self.linear_scan(needle, mask))
            };
        };
        if c3.is_none() && c0.is_ascii() && c1.is_ascii() && c2.is_ascii() {
            return self.borrow_gram(gram_ascii3(c0 as u8, c1 as u8, c2 as u8), mask);
        }

        let Some((mut sets, all_non_ascii_pivots)) =
            collect_required_grams(needle, &self.grams, false)
        else {
            return Cow::Owned(RoaringBitmap::new());
        };
        if sets.is_empty() {
            return Cow::Owned(self.linear_scan(needle, mask));
        }
        let mut candidates = intersect_sets(&mut sets, mask);
        if candidates.is_empty() {
            return Cow::Owned(candidates);
        }

        // 唯一枢轴定理：仅对含重复枢轴的嫌疑标题做 `memmem` 校验。
        let bytes = needle.as_bytes();
        if all_non_ascii_pivots || needle.is_ascii() {
            let mut suspect = RoaringBitmap::new();
            if all_non_ascii_pivots {
                let count = needle.chars().count();
                for pivot in needle.chars().skip(1).take(count.saturating_sub(2)) {
                    if let Some(dups) = self.dup_non_ascii.get(&pivot) {
                        suspect |= dups & &candidates;
                    }
                }
            } else {
                for w in bytes[1..bytes.len() - 1].windows(2) {
                    let pair = ((w[0] as u16) << 8) | (w[1] as u16);
                    if let Some(dups) = self.dup_ascii2.get(&pair) {
                        suspect |= dups & &candidates;
                    }
                }
            }
            if !suspect.is_empty() {
                let finder = memmem::Finder::new(bytes);
                for doc in suspect.iter() {
                    if finder.find(self.title_bytes(doc)).is_none() {
                        candidates.remove(doc);
                    }
                }
            }
            return Cow::Owned(candidates);
        }
        Cow::Owned(self.verify_subset(&candidates, needle))
    }

    fn borrow_gram<'a>(
        &'a self,
        gram: u64,
        mask: Option<&RoaringBitmap>,
    ) -> Cow<'a, RoaringBitmap> {
        match self.grams.get(&gram) {
            None => Cow::Owned(RoaringBitmap::new()),
            Some(bm) => mask.map_or(Cow::Borrowed(bm), |m| Cow::Owned(bm & m)),
        }
    }

    fn verify_subset(&self, subset: &RoaringBitmap, needle: &str) -> RoaringBitmap {
        let finder = memmem::Finder::new(needle.as_bytes());
        let docs = subset
            .iter()
            .filter(|&doc| finder.find(self.title_bytes(doc)).is_some());
        RoaringBitmap::from_sorted_iter(docs).unwrap()
    }

    fn linear_scan(&self, needle: &str, mask: Option<&RoaringBitmap>) -> RoaringBitmap {
        let doc_count = self.title_start.len().saturating_sub(1);
        if let Some(m) = mask
            && m.len() * 4 < doc_count as u64
        {
            return self.verify_subset(m, needle);
        }
        let finder = memmem::Finder::new(needle.as_bytes());
        let mut matched = Vec::new();
        let (mut doc, mut pos) = (0usize, 0usize);
        while pos < self.titles.len() {
            let Some(rel) = finder.find(&self.titles[pos..]) else {
                break;
            };
            let hit = pos + rel;
            let mut step = 1usize;
            while doc + step < doc_count && self.title_start[doc + step] <= hit {
                doc += step;
                step <<= 1;
            }
            let hi = (doc + step).min(doc_count);
            doc += self.title_start[doc..hi].partition_point(|&s| s <= hit) - 1;
            if mask.is_none_or(|m| m.contains(doc as u32)) {
                matched.push(doc as u32);
            }
            doc += 1;
            pos = self.title_start[doc];
        }
        RoaringBitmap::from_sorted_iter(matched).unwrap()
    }
}

#[inline]
fn partition_point_idx(len: usize, mut pred: impl FnMut(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, len);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if pred(mid) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn prefix_range_by<'a>(
    len: usize,
    target: &[u8],
    get: impl Fn(usize) -> &'a [u8],
) -> (usize, usize) {
    let lo = partition_point_idx(len, |i| get(i) < target);
    let hi = lo + partition_point_idx(len - lo, |j| get(lo + j).starts_with(target));
    (lo, hi)
}
