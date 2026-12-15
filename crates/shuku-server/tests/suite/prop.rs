#![allow(
    dead_code,
    reason = "shared property-test RNG helpers may not all be used"
)]

/// 零依赖确定性伪随机生成器（SplitMix64）与轻量性质测试驱动。
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn from_env() -> Self {
        let seed = std::env::var("SHUKU_PROP_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0x5EED_C0DE_5412_8891);
        Self(seed)
    }

    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn usize(&mut self, upper: usize) -> usize {
        if upper == 0 {
            return 0;
        }
        (self.next_u64() % upper as u64) as usize
    }

    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        debug_assert!(lo <= hi);
        let span = (hi as i128 - lo as i128 + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }

    pub fn bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }

    pub fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }

    pub fn ascii_ident(&mut self, max_len: usize) -> String {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_-";
        let len = 1 + self.usize(max_len.max(1));
        (0..len).map(|_| *self.pick(ALPHABET) as char).collect()
    }
}

pub fn check(name: &str, cases: usize, mut prop: impl FnMut(&mut Rng, usize)) {
    let base = Rng::from_env().0;
    for case in 0..cases {
        let seed = base ^ (case as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rng = Rng::new(seed);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| prop(&mut rng, case)));
        if let Err(err) = res {
            eprintln!("property {name} failed at case={case} seed={seed:#x} (base={base:#x})");
            std::panic::resume_unwind(err);
        }
    }
}
