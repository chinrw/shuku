use shuku_store::{
    Archive, ArchiveMetadata, CompressionMethod, LrrArchive, LrrPending, Page, Store, Tag,
};

/// 零依赖 SplitMix64 伪随机数生成器，保证属性测试 100% 可复现。
#[derive(Clone)]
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

    pub fn usize(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    pub fn bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }

    pub fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }
}

pub fn metadata(path: &str) -> ArchiveMetadata {
    ArchiveMetadata {
        path: path.into(),
        title: "漫画 10".into(),
        summary: "测试摘要".into(),
        file_size: 1000,
        mtime: 1_700_000_001,
        quick_hash: "quick".into(),
        content_hash: None,
        date_added: 1_700_000_000,
        source_url: None,
        is_new: true,
        lrr_id: None,
    }
}

pub fn pages() -> Vec<Page> {
    let mk = |name: &str, off, comp, size, method, w, h| Page {
        entry_name: name.into(),
        data_offset: off,
        compressed_size: comp,
        size,
        method,
        width: w,
        height: h,
        animated: false,
    };
    vec![
        mk("2.jpg", 42, 100, 100, CompressionMethod::Stored, 800, 1200),
        mk(
            "10.jpg",
            184,
            200,
            300,
            CompressionMethod::Deflate,
            900,
            1300,
        ),
    ]
}

pub fn tag(ns: &str, val: &str) -> Tag {
    Tag {
        namespace: ns.into(),
        value: val.into(),
    }
}

pub fn save(store: &mut Store, path: &str, ps: &[Page]) -> i64 {
    store.save_archive(None, &metadata(path), ps).unwrap()
}

pub fn get(store: &Store, id: i64) -> Archive {
    store.archive(id).unwrap().unwrap()
}

pub fn store_with_two() -> (Store, i64, i64) {
    let mut store = Store::open(":memory:").unwrap();
    let a = save(&mut store, "one.cbz", &pages());
    let b = save(&mut store, "two.cbz", &pages());
    (store, a, b)
}

pub fn lrr_pending(lrr_id: &str, progress: Option<(u32, i64)>) -> LrrPending {
    LrrPending {
        archive: LrrArchive {
            lrr_id: lrr_id.into(),
            title: "T".into(),
            summary: String::new(),
            date_added: Some(10),
            source_url: None,
            is_new: false,
            tags: vec![],
        },
        progress,
        categories: vec![],
        tankoubons: vec![],
        max_page: None,
    }
}
