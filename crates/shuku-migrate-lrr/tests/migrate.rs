use std::collections::HashMap;

use rusqlite::{Connection, types::Value};
use shuku_migrate_lrr::{Error, Report, Result, Source, migrate};
use shuku_store::{Archive, ArchiveMetadata, CompressionMethod, Page, Store, Tag, open_connection};

const PREFIX: &str = "/home/koyomi/lanraragi/content";
const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const C: &str = "cccccccccccccccccccccccccccccccccccccccc";
const D: &str = "dddddddddddddddddddddddddddddddddddddddd";

#[derive(Default)]
struct MemorySource {
    hashes: HashMap<String, HashMap<String, Vec<u8>>>,
    sorted_sets: HashMap<String, Vec<(Vec<u8>, f64)>>,
    extra_keys: Vec<String>,
}

impl MemorySource {
    fn hash(&mut self, key: &str, fields: &[(&str, &[u8])]) {
        let map = fields
            .iter()
            .map(|(k, v)| ((*k).into(), v.to_vec()))
            .collect();
        self.hashes.insert(key.into(), map);
    }
    fn set(&mut self, key: &str, field: &str, value: &[u8]) {
        self.hashes
            .get_mut(key)
            .unwrap()
            .insert(field.into(), value.to_vec());
    }
}

fn glob_match(pat: &str, key: &str) -> bool {
    if let Some(p) = pat.strip_suffix('*') {
        return key.starts_with(p);
    }
    pat.len() == key.len()
        && pat
            .chars()
            .zip(key.chars())
            .all(|(p, k)| p == '?' || p == k)
}

impl Source for MemorySource {
    fn scan(&mut self, pat: &str) -> Result<Vec<Vec<u8>>> {
        let keys = self
            .hashes
            .keys()
            .chain(self.sorted_sets.keys())
            .chain(&self.extra_keys);
        let mut out: Vec<_> = keys
            .filter(|k| glob_match(pat, k))
            .map(|k| k.as_bytes().to_vec())
            .collect();
        out.sort();
        Ok(out)
    }
    fn hash(&mut self, key: &[u8]) -> Result<HashMap<String, Vec<u8>>> {
        Ok(self
            .hashes
            .get(std::str::from_utf8(key).unwrap())
            .cloned()
            .unwrap_or_default())
    }
    fn sorted_set(&mut self, key: &[u8]) -> Result<Vec<(Vec<u8>, f64)>> {
        Ok(self
            .sorted_sets
            .get(std::str::from_utf8(key).unwrap())
            .cloned()
            .unwrap_or_default())
    }
}

fn add_archive(store: &mut Store, path: &str, pages: usize) -> i64 {
    let meta = ArchiveMetadata {
        path: path.into(),
        title: "扫描时的标题".into(),
        summary: String::new(),
        file_size: 1000,
        mtime: 1_700_000_001,
        quick_hash: "quick".into(),
        content_hash: None,
        date_added: 1_700_000_000,
        source_url: None,
        is_new: true,
        lrr_id: None,
    };
    let page = Page {
        entry_name: "1.jpg".into(),
        data_offset: 0,
        compressed_size: 1,
        size: 1,
        method: CompressionMethod::Stored,
        width: 1,
        height: 1,
        animated: false,
    };
    store.save_archive(None, &meta, &vec![page; pages]).unwrap()
}

fn dbl(t: &str) -> Vec<u8> {
    t.bytes().map(char::from).collect::<String>().into_bytes()
}
fn tag(ns: &str, val: &str) -> Tag {
    Tag {
        namespace: ns.into(),
        value: val.into(),
    }
}
fn apply(s: &mut Store, id: i64, p: &str) -> bool {
    s.write(|w| w.apply_lrr_pending(id, p)).unwrap()
}
fn get(s: &Store, id: i64) -> Archive {
    s.archive(id).unwrap().unwrap()
}

fn lrr() -> MemorySource {
    let mut s = MemorySource::default();
    let f = |p: &str| format!("{PREFIX}/{p}").into_bytes();
    let tags = "artist:Alpha, date_added:1600000000, source:https://example.com/g/1, source:https://mirror, 独立 , ,language:japanese";
    s.hash(
        A,
        &[
            ("file", &f("a/one.cbz")),
            ("title", &dbl("漫画")),
            ("summary", "简介".as_bytes()),
            ("tags", tags.as_bytes()),
            ("isnew", b"false"),
            ("progress", b"5"),
            ("lastreadtime", b"1700000000"),
        ],
    );
    s.hash(
        B,
        &[
            ("file", &f("two.zip")),
            ("title", b"Two"),
            ("tags", b""),
            ("isnew", b"true"),
            ("progress", b"0"),
        ],
    );
    s.hash(C, &[("file", b"/elsewhere/missing.zip"), ("title", b"C")]);
    s.hash(D, &[("file", &f("gone.zip")), ("title", b"D")]);
    s.hash(&"x".repeat(40), &[("file", &f("two.zip"))]);
    s.hash(
        "SET_1600000000",
        &[
            ("name", "收藏".as_bytes()),
            ("search", b""),
            ("pinned", b"1"),
            ("archives", format!("[\"{A}\", \"{D}\"]").as_bytes()),
        ],
    );
    s.hash(
        "SET_1600000001",
        &[
            ("name", "动态".as_bytes()),
            ("search", b"artist:alpha"),
            ("pinned", b"0"),
            ("archives", b"[]"),
        ],
    );
    s.sorted_sets.insert(
        "TANK_1600000002".into(),
        vec![
            ("name_系列".into(), 0.0),
            ("summary_合集简介".into(), -1.0),
            ("tags_artist:Alpha,series:X".into(), -2.0),
            ("progress_3".into(), -3.0),
            (D.into(), 3.0),
            (B.into(), 1.0),
            (A.into(), 2.0),
        ],
    );
    s
}

struct Library {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    store: Store,
    one: i64,
    two: i64,
    three: i64,
}

impl Library {
    fn new() -> Self {
        let _dir = tempfile::tempdir().unwrap();
        let path = _dir.path().join("shuku.sqlite");
        let mut store = Store::open(&path).unwrap();
        let (one, two, three) = (
            add_archive(&mut store, "a/one.cbz", 10),
            add_archive(&mut store, "two.zip", 3),
            add_archive(&mut store, "three.zip", 3),
        );
        Self {
            _dir,
            path,
            store,
            one,
            two,
            three,
        }
    }
    fn run(&mut self, src: &mut MemorySource) -> Result<Report> {
        migrate(src, &mut self.store, PREFIX)
    }
    fn conn(&self) -> Connection {
        open_connection(&self.path).unwrap()
    }
}

fn rows(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let cols = stmt.column_count();
    stmt.query_map([], |r| {
        let cells: Vec<String> = (0..cols)
            .map(|i| match r.get::<_, Value>(i)? {
                Value::Null => Ok("NULL".into()),
                Value::Integer(n) => Ok(n.to_string()),
                Value::Real(f) => Ok(f.to_string()),
                Value::Text(s) => Ok(s),
                Value::Blob(b) => Ok(format!("{}B", b.len())),
            })
            .collect::<rusqlite::Result<_>>()?;
        Ok(cells.join("|"))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

#[test]
fn imports_archives_categories_tankoubon_and_missing_members() {
    let mut lib = Library::new();
    let r = migrate(&mut lrr(), &mut lib.store, &format!("{PREFIX}/")).unwrap();
    assert_eq!((r.archives, r.pending, r.undated), (2, 1, 2));
    assert_eq!((r.categories, r.tankoubons, r.missing_members), (2, 1, 0));
    assert_eq!(r.unmatched, ["/elsewhere/missing.zip"]);

    let one = get(&lib.store, lib.one);
    let m = &one.metadata;
    assert_eq!(
        (&*m.title, &*m.summary, m.date_added),
        ("漫画", "简介", 1_600_000_000)
    );
    assert_eq!(
        (m.source_url.as_deref(), m.is_new, m.lrr_id.as_deref()),
        (Some("https://example.com/g/1"), false, Some(A))
    );
    assert_eq!((&*m.path, one.page_count), ("a/one.cbz", 10));
    let mut got_tags: Vec<_> = one
        .tags
        .iter()
        .map(|t| (&*t.namespace, &*t.value))
        .collect();
    got_tags.sort();
    assert_eq!(
        got_tags,
        [
            ("", "独立"),
            ("artist", "Alpha"),
            ("language", "japanese"),
            ("source", "https://mirror")
        ]
    );
    let p = one.progress.unwrap();
    assert_eq!((p.page, p.client_time), (4, 1_700_000_000_000));

    let two = get(&lib.store, lib.two);
    let m2 = &two.metadata;
    assert_eq!(
        (&*m2.title, m2.date_added, m2.is_new),
        ("Two", 1_700_000_001, true)
    );
    assert!(two.tags.is_empty() && two.progress.is_none());
    let m3 = get(&lib.store, lib.three).metadata;
    assert_eq!((&*m3.title, m3.lrr_id), ("扫描时的标题", None));

    let conn = lib.conn();
    let cats = rows(
        &conn,
        "SELECT lrr_id, name, search, pinned FROM category ORDER BY lrr_id",
    );
    assert_eq!(
        cats,
        [
            "SET_1600000000|收藏||1",
            "SET_1600000001|动态|artist:alpha|0"
        ]
    );
    let ca = rows(
        &conn,
        "SELECT c.lrr_id, ca.archive_id FROM category_archive ca JOIN category c ON c.id=ca.category_id",
    );
    assert_eq!(ca, [format!("SET_1600000000|{}", lib.one)]);
    assert_eq!(
        rows(&conn, "SELECT lrr_id, name, summary FROM tankoubon"),
        ["TANK_1600000002|系列|合集简介"]
    );
    let ta = rows(
        &conn,
        "SELECT archive_id, position FROM tankoubon_archive ORDER BY position",
    );
    assert_eq!(ta, [format!("{}|1", lib.two), format!("{}|2", lib.one)]);
    let tt = rows(
        &conn,
        "SELECT t.namespace, t.value FROM tankoubon_tag tt JOIN tag t ON t.id=tt.tag_id ORDER BY t.full",
    );
    assert_eq!(tt, ["artist|Alpha", "series|X"]);

    let mut missing = lrr();
    let list = format!("[\"{A}\", \"{}\"]", "e".repeat(40));
    missing.set("SET_1600000000", "archives", list.as_bytes());
    assert_eq!(lib.run(&mut missing).unwrap().missing_members, 1);
}

#[test]
fn auto_merge_protection_and_undated_copy_mtime() {
    let mut lib = Library::new();
    let (first, later, stamp) = (lib.one, lib.two, 1_550_000_000);
    lib.store.write(|w| w.allow_auto_copy(later)).unwrap();
    for entry in lib.store.scan_entries().unwrap().into_iter().take(2) {
        assert!(lib.store.set_content_hash(&entry, "identical").unwrap());
    }
    assert_eq!(lib.store.automatic_copy_pairs().unwrap(), [(first, later)]);
    lib.run(&mut lrr()).unwrap();
    assert!(lib.store.automatic_copy_pairs().unwrap().is_empty());
    assert!(
        !lib.store
            .write(|w| w.merge_copy(first, later, "identical", None, None, true))
            .unwrap()
    );
    assert_eq!(get(&lib.store, later).metadata.title, "Two");

    lib.store
        .write(|w| w.record_copy(later, "alias.zip", stamp, None))
        .unwrap();
    let mut src = lrr();
    src.set(B, "file", format!("{PREFIX}/alias.zip").as_bytes());
    lib.run(&mut src).unwrap();
    assert_eq!(get(&lib.store, later).metadata.date_added, stamp);
    src.set(B, "tags", b"date_added:1400000000");
    lib.run(&mut src).unwrap();
    assert_eq!(get(&lib.store, later).metadata.date_added, 1_400_000_000);
    assert!(
        lib.store
            .write(|w| w.merge_copy(first, later, "identical", None, None, false))
            .unwrap()
    );
}

#[test]
fn staged_lrr_metadata_progress_and_removed_members() {
    let mut lib = Library::new();
    lib.run(&mut lrr()).unwrap();
    assert_eq!(lib.store.lrr_pending_count().unwrap(), 1);
    let gone = add_archive(&mut lib.store, "gone.zip", 3);
    assert!(
        apply(&mut lib.store, gone, "gone.zip")
            && lib.store.lrr_pending_count().unwrap() == 0
            && !apply(&mut lib.store, gone, "gone.zip")
    );
    let a = get(&lib.store, gone);
    assert_eq!(
        (
            a.metadata.title.as_str(),
            a.metadata.lrr_id.as_deref(),
            a.metadata.date_added
        ),
        ("D", Some(D), 1_700_000_001)
    );
    let conn = lib.conn();
    let cat_sql = "SELECT c.lrr_id, ca.archive_id FROM category_archive ca JOIN category c ON c.id = ca.category_id ORDER BY ca.archive_id";
    assert_eq!(
        rows(&conn, cat_sql),
        [
            format!("SET_1600000000|{}", lib.one),
            format!("SET_1600000000|{gone}")
        ]
    );
    assert_eq!(
        rows(
            &conn,
            "SELECT archive_id, position FROM tankoubon_archive ORDER BY position"
        ),
        [
            format!("{}|1", lib.two),
            format!("{}|2", lib.one),
            format!("{gone}|3")
        ]
    );
    let r = lib.run(&mut lrr()).unwrap();
    assert_eq!(
        (
            r.archives,
            r.pending,
            lib.store.lrr_pending_count().unwrap()
        ),
        (3, 0, 0)
    );

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("shuku.sqlite");
    let mut store = Store::open(&db).unwrap();
    let mut changed = lrr();
    changed.set(
        "SET_1600000000",
        "archives",
        format!("[\"{A}\"]").as_bytes(),
    );
    let r = migrate(&mut changed, &mut store, PREFIX).unwrap();
    assert_eq!((r.archives, r.pending), (0, 3));
    let (one, g2) = (
        add_archive(&mut store, "a/one.cbz", 10),
        add_archive(&mut store, "gone.zip", 3),
    );
    assert!(apply(&mut store, one, "a/one.cbz") && apply(&mut store, g2, "gone.zip"));
    let a = get(&store, one);
    let p = a.progress.unwrap();
    assert_eq!(
        (a.metadata.date_added, p.page, p.client_time),
        (1_600_000_000, 4, 1_700_000_000_000)
    );
    let conn2 = open_connection(&db).unwrap();
    assert_eq!(
        rows(
            &conn2,
            "SELECT c.lrr_id, ca.archive_id FROM category_archive ca JOIN category c ON c.id = ca.category_id"
        ),
        [format!("SET_1600000000|{one}")]
    );
}

#[test]
fn running_again_overwrites_from_lrr_without_duplicating_rows() {
    let mut lib = Library::new();
    assert!(
        lib.store
            .write(|w| w.request_metadata(lib.one, "anilist"))
            .unwrap()
    );
    let requested = lib.store.next_queued_metadata_entry("anilist").unwrap();
    lib.run(&mut lrr()).unwrap();
    assert_eq!(
        lib.store.next_queued_metadata_entry("anilist").unwrap(),
        requested
    );
    let conn = lib.conn();
    let snap = || {
        [
            "SELECT * FROM archive_tag ORDER BY 1, 2",
            "SELECT id, lrr_id, name, search, pinned FROM category ORDER BY id",
            "SELECT * FROM category_archive ORDER BY 1, 2",
            "SELECT id, lrr_id, name, summary FROM tankoubon ORDER BY id",
            "SELECT * FROM tankoubon_archive ORDER BY 1, 2",
            "SELECT * FROM tankoubon_tag ORDER BY 1, 2",
            "SELECT archive_id, page, client_time FROM progress ORDER BY 1",
            "SELECT archive_id, provider, version FROM metadata_queue ORDER BY 1, 2",
            "SELECT path FROM lrr_pending ORDER BY 1",
        ]
        .map(|sql| rows(&conn, sql))
    };
    let first = snap();
    lib.run(&mut lrr()).unwrap();
    assert_eq!(snap(), first);

    let mut changed = lrr();
    changed.set(A, "title", b"New title");
    changed.set(A, "tags", b"artist:Alpha");
    changed.set("SET_1600000000", "name", b"Renamed");
    lib.run(&mut changed).unwrap();
    let one = get(&lib.store, lib.one);
    assert_eq!(
        (one.metadata.title.as_str(), one.tags.as_slice()),
        ("New title", &[tag("artist", "Alpha")][..])
    );
    assert_eq!(
        rows(
            &conn,
            "SELECT name FROM category WHERE lrr_id = 'SET_1600000000'"
        ),
        ["Renamed"]
    );
    assert_eq!(rows(&conn, "SELECT count(*) FROM category"), ["2"]);
}

#[test]
fn malformed_values_and_invariants_l1_through_l6() {
    let bad = [
        (A, "tags", &b"date_added:yesterday"[..]),
        (A, "progress", b"five"),
        (A, "progress", b"-9223372036854775808"),
        (A, "lastreadtime", b"soon"),
        (A, "lastreadtime", b"9223372036854776"),
        ("SET_1600000000", "archives", b"not json"),
    ];
    for (key, field, value) in bad {
        let (mut lib, mut src) = (Library::new(), lrr());
        src.set(key, field, value);
        let err = lib.run(&mut src).unwrap_err();
        assert!(
            matches!(&err, Error::InvalidField { key: k, field: f, .. } if k == key && *f == field),
            "{key} {field}: {err}"
        );
    }

    let mut lib = Library::new();
    lib.store
        .write(|w| -> shuku_store::Result<()> {
            w.queue_metadata(lib.one, "ehentai")?;
            w.queue_metadata(lib.one, "anilist")
        })
        .unwrap();
    let mut src = lrr();
    src.set(A, "file", format!("{PREFIX}//a/./one.cbz").as_bytes());
    src.set(
        A,
        "tags",
        b"date_added: 1600000000, source:, source:https://bad.org/1 2, source: https://example.com/g/1 , artist:, artist:Bad\nTag, artist : Alpha",
    );
    src.set(C, "file", format!("{PREFIX}/../../etc/passwd").as_bytes());
    src.set(D, "progress", b"3");
    src.set(D, "lastreadtime", b"2000");
    src.hash("SET_short", &[("name", b"Short"), ("search", b"")]);
    let d2 = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    src.hash(
        d2,
        &[
            ("file", format!("{PREFIX}/gone.zip").as_bytes()),
            ("title", b"D"),
            ("progress", b"1"),
            ("lastreadtime", b"1000"),
        ],
    );
    src.hash(
        "SET_long_1234567890",
        &[
            ("name", b"Long"),
            ("search", b""),
            ("archives", format!("[\"{D}\", \"{d2}\"]").as_bytes()),
        ],
    );
    src.sorted_sets.insert(
        "TANK_1".into(),
        vec![("name_短合集".into(), 0.0), (B.into(), 1.0)],
    );
    src.extra_keys.extend([
        "ffffffffffffffffffffffffffffffffffffffff".into(),
        "SET_deleted".into(),
        "TANK_deleted".into(),
    ]);

    let report = lib.run(&mut src).unwrap();
    assert_eq!((report.archives, report.pending), (2, 1));
    assert_eq!(report.unmatched, [format!("{PREFIX}/../../etc/passwd")]);

    let conn = lib.conn();
    assert!(rows(&conn, "SELECT archive_id FROM metadata_queue").is_empty());
    let one = get(&lib.store, lib.one);
    assert_eq!(
        one.metadata.source_url.as_deref(),
        Some("https://example.com/g/1")
    );
    assert_eq!(one.tags, [tag("artist", "Alpha")]);
    let gone = add_archive(&mut lib.store, "gone.zip", 3);
    assert!(apply(&mut lib.store, gone, "gone.zip"));
    let gp = get(&lib.store, gone).progress.unwrap();
    assert_eq!((gp.page, gp.client_time), (2, 2_000_000));
    let cat_sql = format!(
        "SELECT c.lrr_id FROM category_archive ca JOIN category c ON c.id = ca.category_id WHERE ca.archive_id = {gone} ORDER BY c.lrr_id"
    );
    assert_eq!(
        rows(&conn, &cat_sql),
        ["SET_1600000000", "SET_long_1234567890"]
    );
    assert!(migrate(&mut src, &mut lib.store, "").is_err());

    src.hash(
        "0123456789abcdef0123456789abcdef01234567",
        &[
            ("file", format!("{PREFIX}/later.zip").as_bytes()),
            ("title", b"Later"),
        ],
    );
    lib.run(&mut src).unwrap();
    assert_eq!(lib.store.lrr_pending_count().unwrap(), 1);
    src.set(A, "progress", b"-9223372036854775808");
    assert!(lib.run(&mut src).is_err());
    assert_eq!(lib.store.lrr_pending_count().unwrap(), 1);
}

#[test]
fn property_random_lrr_libraries_are_idempotent_and_preserve_newer_progress() {
    let mut s = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = || {
        s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (s ^ (s >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    for run in 0..25_u64 {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("shuku.sqlite");
        let (mut store, mut src, mut scanned) = (
            Store::open(&db).unwrap(),
            MemorySource::default(),
            Vec::new(),
        );
        for idx in 0..4_usize {
            let lrr_id = format!("{idx:040x}");
            let rel = if next() % 2 == 0 {
                format!("sub/{idx}.cbz")
            } else {
                format!("{idx}.zip")
            };
            let (prog, ts) = (
                (next() % 4) as u32,
                1_500_000_000_i64 + (next() % 1000) as i64,
            );
            src.hash(
                &lrr_id,
                &[
                    ("file", format!("{PREFIX}//{rel}").as_bytes()),
                    ("title", &dbl(&format!("卷{idx}-{run}"))),
                    ("tags", b"date_added: 1600000000, source:, artist : Tester"),
                    ("progress", prog.to_string().as_bytes()),
                    ("lastreadtime", ts.to_string().as_bytes()),
                ],
            );
            if next() % 2 == 0 {
                let aid = add_archive(&mut store, &rel, 8);
                store
                    .write(|w| w.write_progress(aid, 5, 1_800_000_000_000))
                    .unwrap();
                scanned.push((aid, 1_800_000_000_000_i64));
            }
        }
        src.hash(
            &format!("SET_r{run}"),
            &[
                ("name", b"C"),
                ("search", b""),
                ("archives", format!("[\"{:040x}\"]", 0).as_bytes()),
            ],
        );
        let r1 = migrate(&mut src, &mut store, PREFIX).unwrap();
        let conn = open_connection(&db).unwrap();
        let snap1 = rows(
            &conn,
            "SELECT archive_id, page, client_time FROM progress ORDER BY 1",
        );
        let r2 = migrate(&mut src, &mut store, PREFIX).unwrap();
        let snap2 = rows(
            &conn,
            "SELECT archive_id, page, client_time FROM progress ORDER BY 1",
        );
        assert_eq!(
            ((r1.archives, r1.pending), snap1),
            ((r2.archives, r2.pending), snap2)
        );
        for (aid, shuku_ts) in scanned {
            let p = get(&store, aid).progress.unwrap();
            assert_eq!((p.page, p.client_time), (5, shuku_ts));
        }
    }
}

#[test]
fn duplicate_path_records_are_equivalent_across_scan_and_migrate_orders() {
    let setup = || {
        let mut src = MemorySource::default();
        let path = format!("{PREFIX}/dup.cbz");
        let r1 = "1111111111111111111111111111111111111111";
        let r2 = "2222222222222222222222222222222222222222";
        src.hash(
            r1,
            &[
                ("file", path.as_bytes()),
                ("title", b"Old"),
                ("progress", b"5"),
                ("lastreadtime", b"2000"),
            ],
        );
        src.hash(
            r2,
            &[
                ("file", path.as_bytes()),
                ("title", b"New"),
                ("progress", b"2"),
                ("lastreadtime", b"1000"),
            ],
        );
        src.hash(
            "SET_1",
            &[
                ("name", b"C1"),
                ("search", b""),
                ("archives", format!("[\"{r1}\"]").as_bytes()),
            ],
        );
        src.hash(
            "SET_2",
            &[
                ("name", b"C2"),
                ("search", b""),
                ("archives", format!("[\"{r2}\"]").as_bytes()),
            ],
        );
        src.sorted_sets.insert(
            "TANK_1".into(),
            vec![("name_T".into(), 0.0), (r2.into(), 1.0), (r1.into(), 3.0)],
        );
        src
    };
    let dump = |db: &std::path::Path| {
        let c = open_connection(db).unwrap();
        [
            "SELECT title, summary, lrr_id FROM archive ORDER BY id",
            "SELECT c.lrr_id, ca.archive_id FROM category_archive ca JOIN category c ON c.id=ca.category_id ORDER BY 1, 2",
            "SELECT t.lrr_id, ta.archive_id, ta.position FROM tankoubon_archive ta JOIN tankoubon t ON t.id=ta.tankoubon_id ORDER BY 1, 2",
            "SELECT archive_id, page, client_time, finished FROM progress ORDER BY 1",
        ]
        .map(|sql| rows(&c, sql))
    };

    // 路径 1：先扫后迁
    let dir1 = tempfile::tempdir().unwrap();
    let db1 = dir1.path().join("shuku.sqlite");
    let mut s1 = Store::open(&db1).unwrap();
    add_archive(&mut s1, "dup.cbz", 8);
    migrate(&mut setup(), &mut s1, PREFIX).unwrap();

    // 路径 2：先迁后扫
    let dir2 = tempfile::tempdir().unwrap();
    let db2 = dir2.path().join("shuku.sqlite");
    let mut s2 = Store::open(&db2).unwrap();
    migrate(&mut setup(), &mut s2, PREFIX).unwrap();
    let id2 = add_archive(&mut s2, "dup.cbz", 8);
    assert!(apply(&mut s2, id2, "dup.cbz"));

    assert_eq!(dump(&db1), dump(&db2));
    assert_eq!(
        rows(
            &open_connection(&db1).unwrap(),
            "SELECT position FROM tankoubon_archive"
        ),
        ["1"]
    );
    let p = get(&s1, 1).progress.unwrap();
    assert_eq!((p.page, p.client_time), (4, 2_000_000));
}

#[test]
fn duplicate_path_preserves_finished_when_older_record_reached_last_page() {
    let setup = || {
        let mut src = MemorySource::default();
        let path = format!("{PREFIX}/finished-dup.cbz");
        let old_id = "1111111111111111111111111111111111111111";
        let new_id = "2222222222222222222222222222222222222222";
        src.hash(
            old_id,
            &[
                ("file", path.as_bytes()),
                ("title", b"FinishedOld"),
                ("progress", b"8"),
                ("lastreadtime", b"1000"),
            ],
        );
        src.hash(
            new_id,
            &[
                ("file", path.as_bytes()),
                ("title", b"ReReadNew"),
                ("progress", b"2"),
                ("lastreadtime", b"2000"),
            ],
        );
        src
    };

    // 路径 1：先扫后迁
    let dir1 = tempfile::tempdir().unwrap();
    let db1 = dir1.path().join("shuku.sqlite");
    let mut s1 = Store::open(&db1).unwrap();
    add_archive(&mut s1, "finished-dup.cbz", 8);
    migrate(&mut setup(), &mut s1, PREFIX).unwrap();

    // 路径 2：先迁后扫
    let dir2 = tempfile::tempdir().unwrap();
    let db2 = dir2.path().join("shuku.sqlite");
    let mut s2 = Store::open(&db2).unwrap();
    migrate(&mut setup(), &mut s2, PREFIX).unwrap();
    let id2 = add_archive(&mut s2, "finished-dup.cbz", 8);
    assert!(apply(&mut s2, id2, "finished-dup.cbz"));

    for store in [&s1, &s2] {
        let p = get(store, 1).progress.unwrap();
        assert_eq!((p.page, p.client_time, p.finished), (1, 2_000_000, true));
    }
}

#[test]
fn preview_and_duplicate_imports_preserve_real_sources_and_reviewed_decisions() {
    use shuku_migrate_lrr::preview;
    use shuku_store::{SourceReviewAction, SourceRole, SourceStatus};

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("shuku.sqlite");
    let mut store = Store::open(&db).unwrap();

    // 4 scanned archives before LRR migration:
    // - one: empty source_url, will receive primary + secondary lead from LRR
    // - two: ALREADY has a real non-placeholder source_url (must NOT be overwritten!)
    // - three: empty, will receive `nogalleryinehentai` placeholder + `source:example.org/gallery/99` lead
    // - four: empty, has two duplicate-path LRR entries with competing real sources (neither lost!)
    let one = add_archive(&mut store, "a/one.cbz", 10);
    let two = add_archive(&mut store, "b/two.cbz", 10);
    let three = add_archive(&mut store, "c/three.cbz", 10);
    let four = add_archive(&mut store, "d/four.cbz", 10);
    store
        .write(|w| w.set_source_url(two, Some("https://e-hentai.org/g/300/cccc/")))
        .unwrap();

    let mut src = MemorySource::default();
    let f = |p: &str| format!("{PREFIX}/{p}").into_bytes();
    let d1 = "1111111111111111111111111111111111111111";
    let d2 = "2222222222222222222222222222222222222222";
    src.hash(
        A,
        &[
            ("file", &f("a/one.cbz")),
            ("title", b"One"),
            (
                "tags",
                b"source:exhentai.org/g/100/aaaa/, source:exhentai.org/g/200/bbbb/, gid:200",
            ),
        ],
    );
    src.hash(
        B,
        &[
            ("file", &f("b/two.cbz")),
            ("title", b"Two"),
            ("tags", b"source:exhentai.org/g/301/dddd/"),
        ],
    );
    src.hash(
        C,
        &[
            ("file", &f("c/three.cbz")),
            ("title", b"Three"),
            (
                "tags",
                b"source:nogalleryinehentai, source:example.org/gallery/99",
            ),
        ],
    );
    src.hash(
        d1,
        &[
            ("file", &f("d/four.cbz")),
            ("title", b"FourA"),
            ("tags", b"source:https://e-hentai.org/g/401/aaaa/"),
        ],
    );
    src.hash(
        d2,
        &[
            ("file", &f("d/four.cbz")),
            ("title", b"FourB"),
            ("tags", b"source:https://e-hentai.org/g/402/bbbb/"),
        ],
    );

    // 1. Read-only `preview()` reports exact counts, conflicts, and skip reasons without writing.
    let pre = preview(&mut src, &store, PREFIX).unwrap();
    assert_eq!(pre.matched_archives, 4);
    assert_eq!(pre.pending_archives, 0);
    assert_eq!(pre.primary_sources_to_set, 2); // one + four
    assert_eq!(pre.source_conflicts, 1); // two already had 300/cccc
    assert_eq!(
        pre.skipped_reasons.get("placeholder_nogalleryinehentai"),
        Some(&1)
    );
    assert_eq!(
        pre.skipped_reasons.get("preserved_existing_primary"),
        Some(&1)
    );
    assert!(pre.secondary_leads_to_add >= 4);
    assert!(store.archive_sources(one).unwrap().is_empty());

    // 2. First migrate: preserves real source on `two`, records `three`'s placeholder + lead,
    //    and coalesces `four`'s duplicate-path competing sources.
    migrate(&mut src, &mut store, PREFIX).unwrap();
    assert_eq!(
        get(&store, two).metadata.source_url.as_deref(),
        Some("https://e-hentai.org/g/300/cccc/")
    );
    let two_srcs = store.archive_sources(two).unwrap();
    assert_eq!(two_srcs.len(), 2);
    assert!(
        two_srcs
            .iter()
            .any(|s| s.external_id.as_deref() == Some("300") && s.is_primary)
    );
    assert!(
        two_srcs
            .iter()
            .any(|s| s.external_id.as_deref() == Some("301") && !s.is_primary)
    );

    assert_eq!(
        get(&store, three).metadata.source_url.as_deref(),
        Some("nogalleryinehentai")
    );
    let three_srcs = store.archive_sources(three).unwrap();
    assert_eq!(three_srcs.len(), 1);
    assert_eq!(three_srcs[0].key, "https://example.org/gallery/99");
    assert!(!three_srcs[0].is_primary);

    let four_srcs = store.archive_sources(four).unwrap();
    assert_eq!(four_srcs.len(), 2);
    assert!(
        four_srcs
            .iter()
            .any(|s| s.external_id.as_deref() == Some("401") && s.is_primary)
    );
    assert!(
        four_srcs
            .iter()
            .any(|s| s.external_id.as_deref() == Some("402") && !s.is_primary)
    );

    // All imported sources start strictly unverified (zero auto-confirmation).
    let conn = open_connection(&db).unwrap();
    assert_eq!(
        rows(
            &conn,
            "SELECT count(*) FROM archive_source WHERE status != 'unverified'"
        ),
        ["0"]
    );

    // 3. Duplicate LRR import is strictly idempotent: zero duplicate archive_source/evidence rows!
    let snap = |c: &Connection| {
        [
            "SELECT archive_id, site, kind, canonical_key, role, status, is_primary FROM archive_source ORDER BY archive_id, kind, canonical_key",
            "SELECT source_id, kind, dedup_key FROM archive_source_evidence ORDER BY source_id, kind, dedup_key",
            "SELECT id, source_url, source_version FROM archive ORDER BY id",
        ]
        .map(|sql| rows(c, sql))
    };
    let after_first = snap(&conn);
    migrate(&mut src, &mut store, PREFIX).unwrap();
    assert_eq!(snap(&conn), after_first);

    // 4. Human reviews archive `one` (swaps primary 100 -> 200 confirmed, demotes 100 to confirmed
    //    historical) and rejects competing lead 301 on `two`.
    let one_srcs = store.archive_sources(one).unwrap();
    let s200 = one_srcs
        .iter()
        .find(|s| s.external_id.as_deref() == Some("200"))
        .unwrap()
        .id;
    let s301 = two_srcs
        .iter()
        .find(|s| s.external_id.as_deref() == Some("301"))
        .unwrap()
        .id;
    let one_ver = match store.archive_source_snapshot(one).unwrap() {
        shuku_store::ArchiveSourceState::Found(s) => s.source_version,
        _ => unreachable!(),
    };
    let two_ver = match store.archive_source_snapshot(two).unwrap() {
        shuku_store::ArchiveSourceState::Found(s) => s.source_version,
        _ => unreachable!(),
    };
    store
        .write(|w| {
            w.apply_source_review(
                one,
                0,
                one_ver,
                &SourceReviewAction::UpdateSource {
                    source_id: s200,
                    role: Some(SourceRole::CurrentVersion),
                    status: Some(SourceStatus::Confirmed),
                    set_primary: Some(true),
                    demote_existing_primary_role: Some(SourceRole::RevisionOrHistorical),
                    demote_existing_primary_status: Some(SourceStatus::Confirmed),
                    note: None,
                    evidence_summary: Some("verified current 200".into()),
                },
            )?;
            w.apply_source_review(
                two,
                0,
                two_ver,
                &SourceReviewAction::UpdateSource {
                    source_id: s301,
                    role: None,
                    status: Some(SourceStatus::Rejected),
                    set_primary: Some(false),
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: None,
                    evidence_summary: Some("wrong LRR candidate".into()),
                },
            )?;
            Ok::<_, shuku_store::Error>(())
        })
        .unwrap();

    // `preview()` after review reports `preserved_reviewed_decision` and `already_tracked`.
    let pre_after_review = preview(&mut src, &store, PREFIX).unwrap();
    assert!(
        pre_after_review
            .skipped_reasons
            .get("preserved_reviewed_decision")
            .copied()
            .unwrap_or(0)
            >= 3
    );
    assert!(
        pre_after_review
            .skipped_reasons
            .get("already_tracked")
            .copied()
            .unwrap_or(0)
            >= 1
    );

    // 5. Third LRR import + reopening Store (restart) preserves all reviewed decisions & creates zero duplicates!
    let before_reimport = snap(&conn);
    migrate(&mut src, &mut store, PREFIX).unwrap();
    assert_eq!(snap(&conn), before_reimport);
    drop(store);

    let reopened = Store::open(&db).unwrap();
    assert_eq!(
        get(&reopened, one).metadata.source_url.as_deref(),
        Some("https://e-hentai.org/g/200/bbbb/")
    );
    let one_final = reopened.archive_sources(one).unwrap();
    assert!(one_final.iter().any(|s| {
        s.external_id.as_deref() == Some("200")
            && s.is_primary
            && s.status == SourceStatus::Confirmed
            && s.role == SourceRole::CurrentVersion
    }));
    assert!(one_final.iter().any(|s| {
        s.external_id.as_deref() == Some("100")
            && !s.is_primary
            && s.status == SourceStatus::Confirmed
            && s.role == SourceRole::RevisionOrHistorical
    }));
    let two_final = reopened.archive_sources(two).unwrap();
    assert!(two_final.iter().any(|s| {
        s.external_id.as_deref() == Some("301") && s.status == SourceStatus::Rejected
    }));
}

#[test]
fn lrr_fixes_unparseable_dup_coalescing_duplicate_date_added_and_preview_parity() {
    use shuku_migrate_lrr::preview;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("parity.sqlite");
    let mut store = Store::open(&db).unwrap();

    // 1. `unv_promo`: already has an unverified non-primary source row (via `source:` tag, no
    //    `source_url` / no primary); LRR provides that same URL as primary -> `apply_lrr_sources`
    //    promotes it to primary, so `preview()` MUST report `primary_sources_to_set == 1`.
    // 2. `fold_gid`: empty book; LRR has `source:https://e-hentai.org/g/700/aaaa/` +
    //    `source:https://e-hentai.org/g/701/bbbb/` + `gid:701` -> `gid:701` folds into `701/bbbb`,
    //    so `preview()` MUST report `secondary_leads_to_add == 1` (not 2!).
    // 3. `dup_unparseable`: duplicate-path records with two distinct unparseable non-placeholder
    //    source strings (`legacy-a`, `legacy-b`) + duplicate `date_added:` tags -> neither
    //    unparseable source is silently dropped, and NO `date_added:` tag leaks into `archive.tags`!
    let unv_promo = add_archive(&mut store, "p/unv.cbz", 8);
    let fold_gid = add_archive(&mut store, "p/fold.cbz", 8);
    let dup_unp = add_archive(&mut store, "p/unp.cbz", 8);

    store
        .write(|w| {
            w.add_tags(
                unv_promo,
                &[tag("source", "https://e-hentai.org/g/600/aaaaaaaaaa/")],
            )
        })
        .unwrap();
    assert!(get(&store, unv_promo).metadata.source_url.is_none());
    assert!(!store.archive_sources(unv_promo).unwrap()[0].is_primary);

    let mut src = MemorySource::default();
    let f = |p: &str| format!("{PREFIX}/{p}").into_bytes();
    let u1 = "1111111111111111111111111111111111111111";
    let u2 = "2222222222222222222222222222222222222222";
    src.hash(
        A,
        &[
            ("file", &f("p/unv.cbz")),
            ("title", b"UnvPromo"),
            ("tags", b"source:https://e-hentai.org/g/600/aaaaaaaaaa/"),
        ],
    );
    src.hash(
        B,
        &[
            ("file", &f("p/fold.cbz")),
            ("title", b"FoldGid"),
            (
                "tags",
                b"source:https://e-hentai.org/g/700/aaaaaaaaaa/, source:https://e-hentai.org/g/701/bbbbbbbbbb/, gid:701",
            ),
        ],
    );
    src.hash(
        u1,
        &[
            ("file", &f("p/unp.cbz")),
            ("title", b"Unp1"),
            (
                "tags",
                b"date_added:1700000100, date_added:1700000200, source:legacy-a, artist:alpha",
            ),
        ],
    );
    src.hash(
        u2,
        &[
            ("file", &f("p/unp.cbz")),
            ("title", b"Unp2"),
            (
                "tags",
                b"date_added:1700000300, date_added:1700000400, source:legacy-b, artist:beta",
            ),
        ],
    );

    let pre = preview(&mut src, &store, PREFIX).unwrap();
    assert_eq!(pre.matched_archives, 3);
    assert_eq!(pre.primary_sources_to_set, 2); // unv_promo promoted + fold_gid primary
    assert_eq!(pre.secondary_leads_to_add, 1); // ONLY 701/bbbb (gid:701 folded!)
    assert_eq!(pre.skipped_reasons.get("already_tracked"), Some(&1)); // gid:701 folded
    assert_eq!(pre.skipped_reasons.get("invalid_source_url"), Some(&1)); // legacy-a
    assert_eq!(pre.skipped_reasons.get("invalid_source_tag"), Some(&1)); // legacy-b preserved as source: tag

    migrate(&mut src, &mut store, PREFIX).unwrap();

    // Verify actual DB state matches preview 1:1.
    assert_eq!(
        get(&store, unv_promo).metadata.source_url.as_deref(),
        Some("https://e-hentai.org/g/600/aaaaaaaaaa/")
    );
    assert!(store.archive_sources(unv_promo).unwrap()[0].is_primary);
    assert_eq!(store.archive_sources(fold_gid).unwrap().len(), 2); // 700 primary + 701 secondary (gid:701 folded!)

    let unp_arch = get(&store, dup_unp);
    assert_eq!(unp_arch.metadata.source_url.as_deref(), Some("legacy-a"));
    assert_eq!(unp_arch.metadata.date_added, 1_700_000_300);
    assert!(
        unp_arch
            .tags
            .iter()
            .any(|t| t.namespace == "source" && t.value == "legacy-b"),
        "competing unparseable source must be preserved as source: tag: {:?}",
        unp_arch.tags
    );
    assert!(
        !unp_arch
            .tags
            .iter()
            .any(|t| t.namespace.eq_ignore_ascii_case("date_added")),
        "duplicate date_added tag leaked into archive.tags: {:?}",
        unp_arch.tags
    );
}
