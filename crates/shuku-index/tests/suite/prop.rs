//! 零外部依赖确定性属性测试引擎（SplitMix64 + 结构化收缩）。

use std::fmt::Debug;

#[derive(Clone, Copy)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    pub fn usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            0
        } else {
            (self.next_u64() % bound as u64) as usize
        }
    }
    pub fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.usize(hi - lo)
    }
    pub fn bool(&mut self, num: u32, den: u32) -> bool {
        (self.next_u64() % u64::from(den)) < u64::from(num)
    }
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.usize(items.len())]
    }
    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.usize(i + 1);
            slice.swap(i, j);
        }
    }
}

pub fn shrink_vec<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    let mut out = Vec::new();
    if items.len() > 2 {
        let mid = items.len() / 2;
        out.push(items[..mid].to_vec());
        out.push(items[mid..].to_vec());
    }
    for i in 0..items.len() {
        let mut next = Vec::with_capacity(items.len() - 1);
        next.extend_from_slice(&items[..i]);
        next.extend_from_slice(&items[i + 1..]);
        out.push(next);
    }
    out
}

pub fn shrink_string(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    shrink_vec(&chars)
        .into_iter()
        .map(|v| v.into_iter().collect())
        .collect()
}

pub fn forall<T: Debug>(
    name: &str,
    default_seed: u64,
    cases: usize,
    mut generate: impl FnMut(&mut Rng) -> T,
    mut shrink: impl FnMut(&T) -> Vec<T>,
    mut check: impl FnMut(&T) -> Result<(), String>,
) {
    let seed = std::env::var("SHUKU_PROP_SEED")
        .ok()
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(default_seed);
    let mut rng = Rng::new(seed);
    for case in 0..cases {
        let mut input = generate(&mut rng);
        let Err(mut err) = check(&input) else {
            continue;
        };
        let mut steps = 0usize;
        while steps < 256 {
            let Some((cand, e)) = shrink(&input)
                .into_iter()
                .find_map(|c| check(&c).err().map(|e| (c, e)))
            else {
                break;
            };
            input = cand;
            err = e;
            steps += 1;
        }
        panic!(
            "属性测试失败 [{name}] (seed=0x{seed:016x}, case={case}, shrinks={steps}): {err}\n  最小反例: {input:?}"
        );
    }
}
