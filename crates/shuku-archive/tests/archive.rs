use std::fmt::Debug;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use shuku_archive::*;
use tempfile::TempDir;
use zip::CompressionMethod::{Deflated, Stored};
use zip::write::SimpleFileOptions;

// --- 极简零依赖属性测试引擎（SplitMix64 + 贪心缩减） ---

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn pick(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
    fn bit(&mut self) -> bool {
        (self.next() & 1) == 1
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

fn shrink_u64(v: u64) -> Vec<u64> {
    [0, v / 2, v.saturating_sub(1)]
        .into_iter()
        .filter(|&x| x < v)
        .collect()
}

fn shrink_vec<T: Clone>(xs: &[T]) -> Vec<Vec<T>> {
    if xs.len() <= 1 {
        return vec![];
    }
    let mut out = vec![xs[..xs.len() / 2].to_vec(), xs[xs.len() / 2..].to_vec()];
    out.extend((0..xs.len().min(6)).map(|i| [&xs[..i], &xs[i + 1..]].concat()));
    out
}

fn prop<T: Debug>(
    tag: &str,
    seed: u64,
    cases: usize,
    mk: impl Fn(&mut Rng) -> T,
    shrink: impl Fn(&T) -> Vec<T>,
    f: impl Fn(&T) -> std::result::Result<(), String>,
) {
    let mut m = Rng(seed);
    for case in 0..cases {
        let inp = mk(&mut Rng(m.next()));
        if let Err(mut err) = f(&inp) {
            let (mut best, mut n) = (inp, 0);
            's: while n < 128 {
                for c in shrink(&best) {
                    if let Err(e) = f(&c) {
                        (best, err, n) = (c, e, n + 1);
                        continue 's;
                    }
                }
                break;
            }
            panic!("{tag} failed (case={case}, shrinks={n}): {err}\nmin: {best:?}");
        }
    }
}

macro_rules! check {
    ($c:expr) => {
        if !($c) {
            return Err(stringify!($c).into());
        }
    };
}

// --- 共享夹具与紧凑断言 ---

fn is_corrupt<T>(r: Result<T>) -> bool {
    matches!(r, Err(Error::CorruptEntry { .. }))
}
fn b3(b: &[u8]) -> String {
    blake3::hash(b).to_hex().to_string()
}
fn names(ps: &[Page]) -> Vec<&str> {
    ps.iter().map(|p| p.entry_name.as_str()).collect()
}
fn dims(ps: &[Page]) -> Vec<(&str, u32, u32)> {
    ps.iter()
        .map(|p| (p.entry_name.as_str(), p.width, p.height))
        .collect()
}
fn open(p: &Path) -> File {
    File::open(p).unwrap()
}
fn truncate(p: &Path, len: u64) {
    OpenOptions::new()
        .write(true)
        .open(p)
        .unwrap()
        .set_len(len)
        .unwrap();
}
fn set_mtime(p: &Path, t: SystemTime) {
    let f = OpenOptions::new()
        .write(true)
        .open(p)
        .or_else(|_| File::open(p));
    f.unwrap().set_modified(t).unwrap();
}
fn dummy_page(size: u64) -> Page {
    Page {
        entry_name: "1.bmp".into(),
        data_offset: 0,
        compressed_size: 16,
        size,
        method: CompressionMethod::Deflate,
        width: 0,
        height: 0,
        animated: false,
    }
}

fn bmp(w: u32, h: u32) -> Vec<u8> {
    let sz = 54 + (w * 3).next_multiple_of(4) * h;
    let mut b = vec![0; sz as usize];
    b[..2].copy_from_slice(b"BM");
    for (o, v) in [(2, sz), (10, 54), (14, 40), (18, w), (22, h)] {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    (b[26], b[28]) = (1, 24);
    b
}

fn seg(dst: &mut Vec<u8>, m: u8, body: &[u8]) {
    dst.extend([0xFF, m]);
    dst.extend(((body.len() + 2) as u16).to_be_bytes());
    dst.extend_from_slice(body);
}

fn jpeg_stray(r: &mut Rng, w: u16, h: u16, sof_m: u8) -> Vec<u8> {
    let (mut jpg, ns) = (vec![0xFF, 0xD8], [0xE0_u8, 0xE1, 0xE2, 0xDB, 0xC4]);
    for _ in 0..(1 + r.pick(4)) {
        jpg.extend((0..(1 + r.pick(16))).map(|_| (r.next() % 255) as u8));
        if r.next().is_multiple_of(3) {
            jpg.extend([0xFF, 0x00]);
        }
        jpg.resize(jpg.len() + r.pick(3), 0xFF);
        let len = r.pick(128);
        let body = r.bytes(len);
        seg(&mut jpg, ns[r.pick(5)], &body);
    }
    let mut sof = [8, 0, 0, 0, 0, 3, 1, 0x22, 0];
    sof[1..3].copy_from_slice(&h.to_be_bytes());
    sof[3..5].copy_from_slice(&w.to_be_bytes());
    seg(&mut jpg, sof_m, &sof);
    seg(&mut jpg, 0xDA, &[0; 6]);
    jpg
}

fn gen_img(r: &mut Rng, junk: bool) -> (&'static str, Vec<u8>, (u32, u32)) {
    const GIF0: &[u8] = b"GIF89a\0\0\x64\0\0\0\0;";
    const PNG0: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x32\0\0\0\0\x08\x02\0\0\0\0\0\0\0";
    match r.pick(if junk { 7 } else { 6 }) {
        0 => {
            let (w, h) = (1 + r.pick(16) as u32, 1 + r.pick(16) as u32);
            ("bmp", bmp(w, h), (w, h))
        }
        1 | 2 => {
            let (w, h) = ((1 + r.pick(4000)) as u16, (1 + r.pick(4000)) as u16);
            let m = [0xC2, 0xC0][usize::from(r.bit())];
            ("jpg", jpeg_stray(r, w, h, m), (w.into(), h.into()))
        }
        3 => ("bmp", bmp([10, 0][usize::from(r.bit())], 0), (0, 0)),
        4 => ("gif", GIF0.to_vec(), (0, 0)),
        5 => ("png", PNG0.to_vec(), (0, 0)),
        _ => {
            let l = r.pick(48);
            ("jpg", r.bytes(l), (0, 0))
        }
    }
}

fn write_zip<S: AsRef<str>, B: AsRef<[u8]>>(p: &Path, es: &[(S, zip::CompressionMethod, B)]) {
    let mut z = zip::ZipWriter::new(File::create(p).unwrap());
    for (n, m, b) in es {
        let opt = SimpleFileOptions::default().compression_method(*m);
        z.start_file(n.as_ref(), opt).unwrap();
        z.write_all(b.as_ref()).unwrap();
    }
    z.finish().unwrap();
}

fn temp_file(b: &[u8]) -> (TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("book");
    fs::write(&p, b).unwrap();
    (d, p)
}

fn temp_zip(es: &[(&str, zip::CompressionMethod, &[u8])]) -> (TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("book.zip");
    write_zip(&p, es);
    (d, p)
}

fn temp_folder(files: &[(&str, &[u8])]) -> (TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().join("book");
    fs::create_dir(&b).unwrap();
    for (n, bytes) in files {
        let t = b.join(n);
        if let Some(p) = t.parent() {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(t, bytes).unwrap();
    }
    (d, b)
}

fn patch(path: &Path, idx: usize, loff: usize, coff: usize, val: &[u8]) {
    let mut z = zip::ZipArchive::new(open(path)).unwrap();
    let e = z.by_index_raw(idx).unwrap();
    let (l, c) = (e.header_start() as usize, e.central_header_start() as usize);
    let mut b = fs::read(path).unwrap();
    b[l + loff..l + loff + val.len()].copy_from_slice(val);
    b[c + coff..c + coff + val.len()].copy_from_slice(val);
    fs::write(path, b).unwrap();
}

fn check_a4(
    ps: &[Page],
    br: &[BrokenPage],
    want: impl Fn(&str) -> (u32, u32),
) -> std::result::Result<(), String> {
    let bn: Vec<_> = br.iter().map(|b| b.entry_name.as_str()).collect();
    for p in ps {
        let z = p.width == 0;
        check!(z == (p.height == 0) && z == bn.contains(&p.entry_name.as_str()));
        check!((p.width, p.height) == want(&p.entry_name));
    }
    Ok(())
}

// --- ZIP 与页面清单测试 ---

#[test]
fn lists_images_in_case_insensitive_natural_order_and_ignores_junk() {
    let img = bmp(7, 11);
    let ok = "10.jpg 2.jpg b1.PNG A2.jpeg a1.GIF c.webp d.avif e.jxl f.bmp";
    let bad = "__MACOSX/1.jpg f/__MACOSX/1.jpg Thumbs.db f/.DS_Store ._1.jpg f/._2.jpg a.txt b.svg";
    let mut es: Vec<_> = ok.split(' ').map(|n| (n, Stored, img.as_slice())).collect();
    es.extend(bad.split(' ').map(|n| (n, Stored, &b"j"[..])));
    let (_d, p) = temp_zip(&es);
    let ps = list_pages(&p).unwrap();
    let exp = "2.jpg 10.jpg a1.GIF A2.jpeg b1.PNG c.webp d.avif e.jxl f.bmp";
    assert_eq!(names(&ps), exp.split(' ').collect::<Vec<_>>());
    let len = img.len() as u64;
    for pg in ps {
        assert_eq!(
            (pg.width, pg.height, pg.size, pg.compressed_size),
            (7, 11, len, len)
        );
        assert_eq!(pg.method, CompressionMethod::Stored);
    }
}

#[test]
fn reads_stored_and_deflated_pages_using_recorded_offsets_without_the_directory() {
    let (a, b) = (bmp(17, 29), bmp(31, 43));
    let (_d, p) = temp_zip(&[("2.jpg", Stored, &a), ("10.jpg", Deflated, &b)]);
    let orig = fs::read(&p).unwrap();
    let ps = list_pages(&p).unwrap();
    assert_eq!(dims(&ps), [("2.jpg", 17, 29), ("10.jpg", 31, 43)]);
    assert_eq!(
        (ps[0].method, ps[1].method),
        (CompressionMethod::Stored, CompressionMethod::Deflate)
    );
    assert!(ps[1].compressed_size < ps[1].size);
    let off = ps[0].data_offset as usize;
    assert_eq!(&orig[off..off + a.len()], a);
    assert_eq!(read_page(&p, &ps[0]).unwrap(), a);
    assert_eq!(read_page(&p, &ps[1]).unwrap(), b);
    truncate(&p, ps[1].data_offset + ps[1].compressed_size);
    assert_eq!(read_page(&p, &ps[0]).unwrap(), a);
    assert_eq!(read_page(&p, &ps[1]).unwrap(), b);
}

#[test]
fn recognizes_zip_by_magic_and_distinguishes_corrupt_zip_from_other_formats() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("not-a-zip.rar");
    write_zip(&p, &[("1.bmp", Stored, &bmp(2, 3))]);
    assert_eq!(list_pages(&p).unwrap().len(), 1);
    write_zip(&p, &[] as &[(&str, _, &[u8])]);
    assert!(list_pages(&p).unwrap().is_empty());
    let p = d.path().join("looks.zip");
    let bads: &[&[u8]] = &[
        b"",
        b"PK",
        b"7z\xbc\xaf\x27\x1c",
        b"Rar!\x1a\x07\0",
        b"%PDF-1.7",
        b"no",
    ];
    for bad in bads {
        fs::write(&p, bad).unwrap();
        assert!(matches!(list_pages(&p), Err(Error::UnsupportedFormat)));
    }
    fs::write(&p, b"PK\x03\x04broken zip").unwrap();
    assert!(matches!(list_pages(&p), Err(Error::Zip(_))));
    assert!(matches!(
        list_pages(d.path().join("missing")),
        Err(Error::Io(_))
    ));
}

#[test]
fn reading_a_page_reports_truncation_after_the_manifest_was_built() {
    let (_d, p) = temp_zip(&[]);
    for m in [Stored, Deflated] {
        write_zip(&p, &[("1.bmp", m, &bmp(17, 29))]);
        let pg = &list_pages(&p).unwrap()[0];
        truncate(&p, pg.data_offset + pg.compressed_size - 1);
        assert!(read_page(&p, pg).is_err());
    }
}

#[test]
fn unsupported_compression_and_encryption_are_explicit_errors() {
    let (_d, p) = temp_zip(&[("1.bmp", Stored, &bmp(2, 3))]);
    patch(&p, 0, 8, 10, &12_u16.to_le_bytes());
    let bz = zip::CompressionMethod::BZIP2;
    assert!(matches!(list_pages(&p), Err(Error::UnsupportedCompression(m)) if m == bz));
    write_zip(&p, &[("1.bmp", Stored, &bmp(2, 3))]);
    patch(&p, 0, 6, 8, &1_u16.to_le_bytes());
    assert!(matches!(
        list_pages(&p),
        Err(Error::Zip(zip::result::ZipError::UnsupportedArchive(_)))
    ));
}

#[test]
fn broken_images_stay_in_the_list_and_corrupt_entry_ranges_fail() {
    let (_d, p) = temp_zip(&[]);
    let img = bmp(2, 3);
    for m in [Stored, Deflated] {
        write_zip(
            &p,
            &[
                ("1.bmp", m, &b"not img"[..]),
                ("2.bmp", m, &img),
                ("3.jpg", m, b""),
            ],
        );
        let (ps, br) = list_pages_with_broken(&p).unwrap();
        assert_eq!(
            dims(&ps),
            [("1.bmp", 0, 0), ("2.bmp", 2, 3), ("3.jpg", 0, 0)]
        );
        assert!(br.iter().all(|b| !b.reason.is_empty()));
        let bn: Vec<_> = br.iter().map(|b| b.entry_name.as_str()).collect();
        assert_eq!(bn, ["1.bmp", "3.jpg"]);
        assert_eq!(read_page(&p, &ps[0]).unwrap(), b"not img");
    }
    write_zip(&p, &[("1.bmp", Stored, &img)]);
    patch(&p, 0, 22, 24, &(img.len() as u32 + 1).to_le_bytes());
    assert!(is_corrupt(list_pages(&p)));
    write_zip(&p, &[("1.bmp", Deflated, &img)]);
    patch(&p, 0, 18, 20, &1_000_000_u32.to_le_bytes());
    assert!(is_corrupt(list_pages(&p)));
}

#[test]
fn dimensions_do_not_require_decompressing_pixels() {
    let img = bmp(7, 11);
    let mut comp = vec![0, 26, 0, 229, 255];
    comp.extend_from_slice(&img[..26]);
    comp.push(7);
    let (_d, p) = temp_zip(&[("1.bmp", Stored, &comp)]);
    patch(&p, 0, 8, 10, &8_u16.to_le_bytes());
    patch(&p, 0, 22, 24, &(img.len() as u32).to_le_bytes());
    let ps = list_pages(&p).unwrap();
    assert_eq!((ps[0].width, ps[0].height), (7, 11));
    assert!(read_page(&p, &ps[0]).is_err());
}

#[test]
fn dimensions_can_follow_large_jpeg_metadata_in_stored_and_deflated_entries() {
    let mut jpg = vec![0xff, 0xd8];
    for _ in 0..2 {
        jpg.extend_from_slice(&[0xff, 0xe1, 0xff, 0xff]);
        jpg.resize(jpg.len() + 65_533, 0);
    }
    seg(
        &mut jpg,
        0xc0,
        &[8, 9, 0x29, 4, 0xd2, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0],
    );
    let (_d, p) = temp_zip(&[("1.jpg", Stored, &jpg), ("2.jpg", Deflated, &jpg)]);
    for pg in list_pages(&p).unwrap() {
        assert_eq!((pg.width, pg.height), (1234, 2345));
        assert_eq!(read_page(&p, &pg).unwrap(), jpg);
    }
}

#[test]
fn dimensions_skip_stray_bytes_between_jpeg_segments() {
    let mut jpg = vec![0xff, 0xd8, 0xff, 0xe2, 0x03, 0xa2];
    jpg.resize(jpg.len() + 928, 7);
    jpg.extend_from_slice(&[0x0c, 0x37, 0xff, 0xe2, 0x03, 0xa2]);
    jpg.resize(jpg.len() + 928, 7);
    seg(
        &mut jpg,
        0xc0,
        &[
            8, 8, 0x31, 0x0b, 0xb8, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1,
        ],
    );
    jpg.extend_from_slice(&[0xff, 0xda, 0, 2, 0xff, 0xd9]);
    assert!(imagesize::blob_size(&jpg).is_err());
    let (_d, p) = temp_zip(&[("1.jpg", Stored, &jpg), ("2.jpg", Deflated, &jpg)]);
    assert_eq!(
        dims(&list_pages(&p).unwrap()),
        [("1.jpg", 3000, 2097), ("2.jpg", 3000, 2097)]
    );
}

#[test]
fn deflated_page_size_mismatch_is_an_error() {
    let (_d, p) = temp_zip(&[]);
    let img = bmp(17, 29);
    for sz in [img.len() as u32 - 1, img.len() as u32 + 1] {
        write_zip(&p, &[("1.bmp", Deflated, &img)]);
        patch(&p, 0, 22, 24, &sz.to_le_bytes());
        assert!(is_corrupt(read_page(&p, &list_pages(&p).unwrap()[0])));
    }
}

#[test]
fn natural_order_compares_numbers_without_integer_overflow() {
    let img = bmp(2, 3);
    let raw = "第100000000000000000000话.bmp 第99999999999999999999话.bmp 第0002话.bmp 第2话.bmp 第1话.bmp";
    let es: Vec<_> = raw
        .split(' ')
        .map(|n| (n, Stored, img.as_slice()))
        .collect();
    let (_d, p) = temp_zip(&es);
    let exp = "第1话.bmp 第0002话.bmp 第2话.bmp 第99999999999999999999话.bmp 第100000000000000000000话.bmp";
    assert_eq!(
        names(&list_pages(&p).unwrap()),
        exp.split(' ').collect::<Vec<_>>()
    );
}

#[test]
fn a_named_entry_is_found_case_insensitively_preferring_the_shortest_path() {
    let (_d, p) = temp_zip(&[
        ("extra/deeper/ComicInfo.xml", Stored, b"deep"),
        ("book/comicinfo.XML", Deflated, b"<ComicInfo/>"),
        ("NotComicInfo.xml", Stored, b"other"),
    ]);
    let got = read_named_entry(&p, "ComicInfo.xml", 1024).unwrap();
    assert_eq!(got, Some(b"<ComicInfo/>".to_vec()));
    assert_eq!(read_named_entry(&p, "missing.xml", 1024).unwrap(), None);
    let (_d2, p2) = temp_zip(&[
        ("deeper/key.xml", Stored, b"deep"),
        ("a/\u{212A}ey.xml", Deflated, b"kelvin"),
    ]);
    assert_eq!(
        read_named_entry(&p2, "key.xml", 1024).unwrap(),
        Some(b"kelvin".to_vec())
    );
    let insp = inspect_zip_file(&mut open(&p2), Some(("key.xml", 1024))).unwrap();
    assert_eq!(insp.named_entry.unwrap().unwrap(), Some(b"kelvin".to_vec()));
}

#[test]
fn a_named_entry_over_the_limit_is_rejected() {
    let (_d, p) = temp_zip(&[("ComicInfo.xml", Deflated, &[b'a'; 100])]);
    assert!(read_named_entry(&p, "ComicInfo.xml", 99).is_err());
    assert!(
        read_named_entry(&p, "ComicInfo.xml", 100)
            .unwrap()
            .is_some()
    );
}

/// 历史缺陷 `2785189` + INV-A3：随机篡改 `uncompressed_size`，超 256 MiB 必报 `CorruptEntry`。
#[test]
fn prop_declared_page_size_cap_enforced_at_256_mib() {
    let (_d, p) = temp_zip(&[]);
    let (img, cap, umax) = (bmp(4, 5), MAX_PAGE_SIZE, u64::from(u32::MAX));
    let mk = |r: &mut Rng| {
        let sz = match r.pick(6) {
            0 => cap + 1,
            1 => umax,
            2 => cap,
            3 => cap + 1 + r.next() % (umax - cap),
            4 => r.next() % (cap + 1),
            _ => img.len() as u64,
        };
        (sz, r.bit())
    };
    let sh = |&(sz, st): &(u64, bool)| shrink_u64(sz).into_iter().map(|v| (v, st)).collect();
    let run = |&(sz, st): &(u64, bool)| {
        write_zip(&p, &[("1.bmp", [Deflated, Stored][usize::from(st)], &img)]);
        patch(&p, 0, 22, 24, &(sz as u32).to_le_bytes());
        let (l, ch, mut f) = (
            list_pages_with_broken(&p),
            content_hash(&p).unwrap(),
            open(&p),
        );
        let (vps, fp) = (
            verified_page_set(&p, &ch),
            fingerprint_zip_file(&mut f, None),
        );
        if sz > cap {
            check!(is_corrupt(l) && is_corrupt(vps) && is_corrupt(fp));
            check!(is_corrupt(read_zip_page(&mut f, &dummy_page(sz))));
        } else {
            check!(!(st && sz != img.len() as u64) || is_corrupt(l));
        }
        Ok(())
    };
    prop("page_size_cap", 0x2785_1890_0001, 50, mk, sh, run);
}

/// 历史缺陷 `ecf82af` + INV-A4：ZIP 混合有效图、杂字节 JPEG、零宽高图与坏数据。
#[test]
fn prop_zip_dimensions_obey_a4_biconditional_and_jpeg_stray_fallback() {
    let (_d, p) = temp_zip(&[]);
    let mk = |r: &mut Rng| {
        (0..(1 + r.pick(8)))
            .map(|i| {
                let (ext, data, d) = gen_img(r, true);
                (
                    format!("{i}.{ext}"),
                    [Deflated, Stored][usize::from(r.bit())],
                    data,
                    d,
                )
            })
            .collect::<Vec<_>>()
    };
    type ZipSpec = (String, zip::CompressionMethod, Vec<u8>, (u32, u32));
    let run = |xs: &Vec<ZipSpec>| {
        let es: Vec<_> = xs
            .iter()
            .map(|(n, m, b, _)| (n.as_str(), *m, b.as_slice()))
            .collect();
        write_zip(&p, &es);
        let (ps, br) = list_pages_with_broken(&p).map_err(|e| e.to_string())?;
        check_a4(&ps, &br, |n| xs.iter().find(|s| s.0 == n).unwrap().3)
    };
    prop(
        "zip_a4_jpeg",
        0xecf8_2af0_a401,
        32,
        mk,
        |xs| shrink_vec(xs),
        run,
    );
}

/// 历史缺陷 `ecf82af`：200 份随机杂字节/渐进式/零宽高/畸形 JPEG 端到端走后备解析。
#[test]
fn prop_jpeg_stray_bytes_progressive_and_invalid() {
    let (mut r, sm) = (
        Rng(0x9e37_79b9_7f4a_7c15),
        [0xC0_u8, 0xC1, 0xC2, 0xC3, 0xC9],
    );
    let (mut es, mut want) = (Vec::new(), Vec::new());
    for i in 0..200 {
        let (w, h) = ((1 + r.pick(65535)) as u16, (1 + r.pick(65535)) as u16);
        let (m, cm) = (sm[r.pick(5)], [Deflated, Stored][usize::from(i % 2 == 0)]);
        let jpg = jpeg_stray(&mut r, w, h, m);
        assert!(imagesize::blob_size(&jpg).is_err());
        es.push((format!("v{i}.jpg"), cm, jpg));
        want.push((format!("v{i}.jpg"), (w.into(), h.into())));
        if i < 20 {
            let fl = r.pick(64);
            es.push((format!("z{i}.jpg"), cm, jpeg_stray(&mut r, 0, h, m)));
            es.push((format!("f{i}.jpg"), cm, r.bytes(fl)));
            want.extend([(format!("z{i}.jpg"), (0, 0)), (format!("f{i}.jpg"), (0, 0))]);
        }
    }
    let bads: &[&[u8]] = &[
        b"\x89PNG\r\n",
        &[0xFF, 0xD8, 0xFF, 0xC0, 0, 1],
        &[0xFF, 0xD8, 1, 0xFF, 0xC0, 0, 5, 8, 0, 1, 0, 1],
        &[
            0xFF, 0xD8, 1, 0xFF, 0xDA, 0, 2, 0xFF, 0xC0, 0, 9, 8, 0, 1, 0, 1, 0, 0,
        ],
    ];
    for (i, b) in bads.iter().enumerate() {
        es.push((format!("b{i}.jpg"), Stored, b.to_vec()));
        want.push((format!("b{i}.jpg"), (0, 0)));
    }
    let (_d, p) = temp_zip(&[]);
    write_zip(&p, &es);
    let (ps, br) = list_pages_with_broken(&p).unwrap();
    check_a4(&ps, &br, |n| want.iter().find(|x| x.0 == n).unwrap().1).unwrap();
}

#[test]
fn prop_inspect_zip_file_matches_separate_calls() {
    let (_d, p) = temp_zip(&[]);
    let img = bmp(5, 7);
    let run = |&(cnt, mode): &(usize, usize)| {
        let mut es: Vec<_> = (0..cnt)
            .map(|i| {
                (
                    format!("{i}.bmp"),
                    [Deflated, Stored][usize::from(i % 2 == 0)],
                    img.clone(),
                )
            })
            .collect();
        if mode == 1 {
            es.push(("ComicInfo.xml".into(), Stored, b"<ComicInfo/>".to_vec()));
        }
        if mode == 2 {
            es.push(("a/b/ComicInfo.xml".into(), Stored, b"deep".to_vec()));
            es.push(("x/comicinfo.XML".into(), Deflated, b"short".to_vec()));
        }
        if mode == 3 {
            es.push(("ComicInfo.xml".into(), Deflated, vec![b'x'; 200]));
        }
        write_zip(&p, &es);
        let (ps, br) = list_pages_with_broken(&p).map_err(|e| e.to_string())?;
        let insp = inspect_zip_file(&mut open(&p), Some(("ComicInfo.xml", 64)))
            .map_err(|e| e.to_string())?;
        check!(insp.pages == ps && insp.broken == br);
        let ok = match (insp.named_entry, read_named_entry(&p, "ComicInfo.xml", 64)) {
            (Some(Ok(a)), Ok(b)) => a == b,
            (Some(Err(Error::CorruptEntry { .. })), Err(Error::CorruptEntry { .. })) => true,
            _ => false,
        };
        check!(ok);
        Ok(())
    };
    prop(
        "inspect_zip",
        0x1a5b_ec70_0001,
        24,
        |r| (r.pick(6), r.pick(4)),
        |_| vec![],
        run,
    );
}

#[test]
fn prop_is_image_matches_to_lowercase_reference() {
    let toks: Vec<_> = "a A ._ __MACOSX / \\ . jpg PNG jfif AvIf JXL svg İ 第"
        .split(' ')
        .collect();
    let exts = [
        "jpg", "jpeg", "jfif", "png", "gif", "webp", "avif", "jxl", "bmp",
    ];
    let mk = |r: &mut Rng| {
        (0..(1 + r.pick(5)))
            .map(|_| toks[r.pick(toks.len())])
            .collect::<String>()
    };
    let run = |name: &String| {
        let lo = name.to_lowercase();
        let junk = lo
            .split(['/', '\\'])
            .any(|p| p == "__macosx" || p.starts_with("._"));
        let want = !junk && lo.rsplit_once('.').is_some_and(|(_, e)| exts.contains(&e));
        check!(is_image(name) == want);
        Ok(())
    };
    prop("is_image", 0xfeed_face_0001, 200, mk, |_| vec![], run);
}

// --- 文件夹书测试 ---

#[test]
fn folder_pages_are_its_images_in_natural_order() {
    let (a, b, s) = (bmp(4, 6), bmp(5, 7), bmp(1, 1));
    let (_d, book) = temp_folder(&[
        ("10.bmp", &a),
        ("2.BMP", &b),
        ("empty.jpg", b""),
        (".1.bmp", &s),
        ("._3.bmp", &s),
        ("info.txt", b"t"),
        ("sub/1.bmp", &s),
    ]);
    let (ps, br) = list_folder_pages_with_broken(&book).unwrap();
    assert_eq!(
        dims(&ps),
        [("2.BMP", 5, 7), ("10.bmp", 4, 6), ("empty.jpg", 0, 0)]
    );
    assert_eq!((br.len(), br[0].entry_name.as_str()), (1, "empty.jpg"));
    for p in &ps {
        assert_eq!((p.method, p.data_offset), (CompressionMethod::Stored, 0));
        assert_eq!(
            read_page(&book, p).unwrap(),
            fs::read(book.join(&p.entry_name)).unwrap()
        );
    }
    let id = identity(&book).unwrap();
    assert_eq!(id.size, (a.len() + b.len()) as u64);
    let mt = |n| fs::metadata(book.join(n)).unwrap().modified().unwrap();
    let newest = ["10.bmp", "2.BMP", "empty.jpg", ""]
        .map(mt)
        .into_iter()
        .max()
        .unwrap();
    assert_eq!(id.newest, newest);
}

#[test]
fn quick_fingerprint_follows_names_and_sizes_and_survives_moving_the_folder() {
    let (d, book) = temp_folder(&[("1.bmp", &bmp(4, 6)), ("2.bmp", &bmp(5, 7))]);
    let (q, f) = (
        folder_quick_hash(&book).unwrap(),
        folder_content_hash(&book).unwrap(),
    );
    let moved = d.path().join("moved");
    fs::rename(&book, &moved).unwrap();
    assert_eq!(folder_quick_hash(&moved).unwrap(), q);
    assert_eq!(folder_content_hash(&moved).unwrap(), f);
    let mut chg = bmp(5, 7);
    *chg.last_mut().unwrap() = 0xff;
    fs::write(moved.join("2.bmp"), chg).unwrap();
    assert_ne!(folder_quick_hash(&moved).unwrap(), q);
    assert_ne!(folder_content_hash(&moved).unwrap(), f);
    let q2 = folder_quick_hash(&moved).unwrap();
    fs::write(moved.join("3.bmp"), bmp(1, 1)).unwrap();
    assert_ne!(folder_quick_hash(&moved).unwrap(), q2);
}

#[test]
fn folder_pages_only_read_plain_file_names_of_the_recorded_size() {
    let (d, book) = temp_folder(&[("1.bmp", &bmp(4, 6))]);
    fs::write(d.path().join("secret.bmp"), bmp(1, 1)).unwrap();
    let mut pg = list_folder_pages_with_broken(&book).unwrap().0.remove(0);
    for bad in [pg.size + 1, MAX_PAGE_SIZE + 1] {
        pg.size = bad;
        assert!(is_corrupt(read_page(&book, &pg)));
    }
    pg.size = bmp(4, 6).len() as u64;
    for name in "../secret.bmp .. . ./1.bmp 1.bmp/ a/1.bmp"
        .split(' ')
        .chain([""])
    {
        pg.entry_name = name.into();
        assert!(is_corrupt(read_page(&book, &pg)), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_page_replaced_by_a_symlink_is_not_followed() {
    let (d, book) = temp_folder(&[("1.bmp", &bmp(4, 6))]);
    fs::write(d.path().join("secret.bmp"), bmp(4, 6)).unwrap();
    let ps = list_folder_pages_with_broken(&book).unwrap().0;
    fs::remove_file(book.join("1.bmp")).unwrap();
    std::os::unix::fs::symlink(d.path().join("secret.bmp"), book.join("1.bmp")).unwrap();
    assert!(read_page(&book, &ps[0]).is_err());
    assert!(list_folder_pages_with_broken(&book).unwrap().0.is_empty());
}

#[test]
fn identity_changes_on_rename_even_next_to_a_future_timestamp() {
    let (_d, book) = temp_folder(&[("1.bmp", &bmp(4, 6)), ("2.bmp", &bmp(4, 6))]);
    set_mtime(
        &book.join("2.bmp"),
        SystemTime::now() + Duration::from_secs(86_400 * 365),
    );
    let before = identity(&book).unwrap();
    fs::rename(book.join("1.bmp"), book.join("3.bmp")).unwrap();
    set_mtime(&book, SystemTime::now() + Duration::from_secs(5));
    let after = identity(&book).unwrap();
    assert_eq!((after.size, after.newest), (before.size, before.newest));
    assert_ne!(after.modified, before.modified);
}

#[test]
fn names_equal_in_natural_order_are_ordered_by_their_exact_spelling() {
    let img = bmp(1, 1);
    let es: Vec<_> = "a.bmp 1.bmp A.bmp 01.bmp"
        .split(' ')
        .map(|n| (n, img.as_slice()))
        .collect();
    let (_d, book) = temp_folder(&es);
    assert_eq!(
        names(&list_folder_pages_with_broken(&book).unwrap().0),
        ["01.bmp", "1.bmp", "A.bmp", "a.bmp"]
    );
}

#[test]
fn identity_changes_when_pages_are_renamed_or_swapped_within_the_same_second() {
    let (_d, book) = temp_folder(&[("1.bmp", &bmp(4, 6)), ("2.bmp", &bmp(6, 4))]);
    let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let pin = || {
        for n in ["1.bmp", "2.bmp", ""] {
            set_mtime(&book.join(n), t);
        }
    };
    pin();
    let before = identity(&book).unwrap();
    fs::rename(book.join("1.bmp"), book.join("tmp.bmp")).unwrap();
    fs::rename(book.join("2.bmp"), book.join("1.bmp")).unwrap();
    fs::rename(book.join("tmp.bmp"), book.join("2.bmp")).unwrap();
    pin();
    let after = identity(&book).unwrap();
    assert_eq!(after.size, before.size);
    assert_ne!(after.modified, before.modified);
}

#[test]
fn zips_named_like_images_are_not_folder_pages() {
    let (_d, book) = temp_folder(&[("1.bmp", &bmp(4, 6))]);
    write_zip(&book.join("cover.jpg"), &[("1.bmp", Stored, &bmp(1, 1))]);
    let (ps, br) = list_folder_pages_with_broken(&book).unwrap();
    assert_eq!((ps.len(), br.len()), (1, 0));
    assert_eq!(identity(&book).unwrap().size, bmp(4, 6).len() as u64);
}

#[cfg(unix)]
#[test]
fn backslashes_are_ordinary_characters_in_unix_page_names() {
    let (_d, book) = temp_folder(&[("a\\b.bmp", &bmp(4, 6))]);
    let ps = list_folder_pages_with_broken(&book).unwrap().0;
    assert_eq!(ps[0].entry_name, "a\\b.bmp");
    assert_eq!(read_page(&book, &ps[0]).unwrap(), bmp(4, 6));
}

/// 历史缺陷 `9cc4ff8`/`c7b051c`/`624e92f` + INV-A4 + 融合接口一致性。
#[test]
fn prop_folder_identity_hashes_a4_and_zip_exclusion() {
    let t = UNIX_EPOCH + Duration::from_secs(1_710_000_000);
    let mk = |r: &mut Rng| {
        (0..(2 + r.pick(10)))
            .map(|i| {
                let (ext, data, d) = gen_img(r, false);
                (
                    format!("{}{i}.{ext}", ["", "0", "p", "P", "第"][r.pick(5)]),
                    data,
                    d,
                )
            })
            .collect::<Vec<_>>()
    };
    let run = |es: &Vec<(String, Vec<u8>, (u32, u32))>| {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        for (book, rev) in [(&a, false), (&b, true)] {
            fs::create_dir(book).unwrap();
            let it: Vec<_> = if rev {
                es.iter().rev().collect()
            } else {
                es.iter().collect()
            };
            for (n, data, _) in it {
                fs::write(book.join(n), data).unwrap();
                set_mtime(&book.join(n), t);
            }
            fs::write(book.join(".hidden.bmp"), bmp(2, 2)).unwrap();
            fs::write(book.join("._apple.jpg"), bmp(2, 2)).unwrap();
            write_zip(&book.join("fake.jpg"), &[("1.bmp", Stored, &bmp(3, 3))]);
            write_zip(&book.join("empty_zip.png"), &[] as &[(&str, _, &[u8])]);
            set_mtime(book, t);
        }
        let (ia, ib) = (identity(&a).unwrap(), identity(&b).unwrap());
        let tot: u64 = es.iter().map(|e| e.1.len() as u64).sum();
        check!(ia == ib && ia.size == tot);
        let (pa, ba) = list_folder_pages_with_broken(&a).unwrap();
        check!(pa == list_folder_pages_with_broken(&b).unwrap().0 && pa.len() == es.len());
        check_a4(&pa, &ba, |n| es.iter().find(|e| e.0 == n).unwrap().2)?;
        let (qh, ch) = (
            folder_quick_hash(&a).unwrap(),
            folder_content_hash(&a).unwrap(),
        );
        check!(qh == folder_quick_hash(&b).unwrap() && ch == folder_content_hash(&b).unwrap());
        let insp = inspect_folder(&a).unwrap();
        let vps = verified_page_set(&a, &ch).unwrap().unwrap();
        let fp = fingerprint_folder(&a, Some(&qh)).unwrap().unwrap();
        check!(insp.quick_hash == qh && insp.pages == pa && fp.quick_hash == qh);
        check!(fp.content_hash == ch && (fp.page_count, fp.page_signature) == vps);
        let first = &es[0].0;
        let rn = a.join(format!("r_{first}"));
        fs::rename(a.join(first), &rn).unwrap();
        set_mtime(&rn, t);
        set_mtime(&a, t);
        check!(identity(&a).unwrap().modified != ia.modified);
        let mut fl = es[0].1.clone();
        fl[0] ^= if (fl[0] ^ 1) == b'P' { 3 } else { 1 };
        fs::write(b.join(first), &fl).unwrap();
        check!(folder_quick_hash(&b).unwrap() != qh && folder_content_hash(&b).unwrap() != ch);
        Ok(())
    };
    prop(
        "folder",
        0x9cc4_ff80_c7b0_51c0,
        20,
        mk,
        |xs| shrink_vec(xs),
        run,
    );
}

#[test]
fn prop_unix_seconds_is_monotone_and_floors_pre_1970_timestamps() {
    assert_eq!(unix_seconds(UNIX_EPOCH), 0);
    assert_eq!(unix_seconds(UNIX_EPOCH - Duration::new(0, 1)), -1);
    assert_eq!(unix_seconds(UNIX_EPOCH - Duration::new(1, 0)), -1);
    assert_eq!(unix_seconds(UNIX_EPOCH - Duration::new(1, 1)), -2);
    let (mut r, mut ts) = (Rng(0x5555_aaaa_1234_5678), vec![UNIX_EPOCH]);
    for _ in 0..200 {
        let d = Duration::new(r.next() % (86_400 * 365 * 80), r.pick(1_000_000_000) as u32);
        ts.extend(UNIX_EPOCH.checked_add(d));
        ts.extend(UNIX_EPOCH.checked_sub(d));
    }
    ts.sort();
    for w in ts.windows(2) {
        assert!(unix_seconds(w[0]) <= unix_seconds(w[1]));
        assert_eq!(w[0] < UNIX_EPOCH, unix_seconds(w[0]) < 0);
    }
}

#[test]
fn pre_1970_timestamps_work_across_file_and_folder_apis() {
    let (_d, book) = temp_folder(&[("1.bmp", &bmp(3, 4)), ("2.bmp", &bmp(5, 6))]);
    let old = UNIX_EPOCH - Duration::new(10_000, 500_000_000);
    for n in ["1.bmp", "2.bmp", ""] {
        set_mtime(&book.join(n), old);
    }
    let fid = identity(book.join("1.bmp")).unwrap();
    assert_eq!(fid.modified, unix_seconds(fid.newest));
    assert!(fid.modified < 0 && identity(&book).unwrap().newest < UNIX_EPOCH);
    let qh = inspect_folder(&book).unwrap().quick_hash;
    assert_eq!(
        fingerprint_folder(&book, Some(&qh))
            .unwrap()
            .unwrap()
            .page_count,
        2
    );
}

// --- 指纹与入库前查重测试 ---

#[test]
fn handle_variants_match_path_variants_regardless_of_handle_position() {
    let data: Vec<u8> = (0..200_000).map(|i| (i % 253) as u8).collect();
    let (_d, p) = temp_file(&data);
    let mut f = open(&p);
    assert_eq!(quick_hash_file(&mut f).unwrap(), quick_hash(&p).unwrap());
    f.seek(SeekFrom::Start(1234)).unwrap();
    f.read_exact(&mut [0; 16]).unwrap();
    assert_eq!(
        content_hash_file(&mut f).unwrap(),
        content_hash(&p).unwrap()
    );
    assert_eq!(quick_hash_file(&mut f).unwrap(), quick_hash(&p).unwrap());
}

#[test]
fn full_fingerprint_hashes_all_bytes_and_preserves_io_errors() {
    let (_d, p) = temp_file(b"");
    let e0 = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
    let e1 = "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85";
    for (b, w) in [(&b""[..], e0), (b"abc", e1)] {
        fs::write(&p, b).unwrap();
        assert_eq!(content_hash(&p).unwrap(), w);
    }
    let big: Vec<_> = (0..1_000_000).map(|i| (i % 251) as u8).collect();
    fs::write(&p, &big).unwrap();
    assert_eq!(content_hash(&p).unwrap(), b3(&big));
    fs::remove_file(&p).unwrap();
    assert!(matches!(content_hash(&p), Err(Error::Io(_))));
}

#[test]
fn quick_fingerprint_has_a_defined_encoding_for_short_and_overlapping_samples() {
    let (_d, p) = temp_file(b"abc");
    assert_eq!(quick_hash(&p).unwrap(), b3(b"\x03\0\0\0\0\0\0\0abcabc"));
    let cs = [
        (0_u64, 0),
        (65535, 131070),
        (65536, 131072),
        (65537, 131072),
        (131072, 131072),
        (131073, 131072),
    ];
    for (sz, n) in cs {
        fs::write(&p, vec![b'x'; sz as usize]).unwrap();
        let mut inp = sz.to_le_bytes().to_vec();
        inp.extend(vec![b'x'; n]);
        assert_eq!(quick_hash(&p).unwrap(), b3(&inp));
    }
    fs::remove_file(&p).unwrap();
    assert!(matches!(quick_hash(&p), Err(Error::Io(_))));
}

#[test]
fn quick_fingerprint_samples_only_the_ends_but_also_includes_file_size() {
    let mut b = [vec![b'a'; 65_536], vec![b'b'], vec![b'c'; 65_536]].concat();
    let (_d, p) = temp_file(&b);
    let (q, full) = (quick_hash(&p).unwrap(), content_hash(&p).unwrap());
    b[65_536] = b'd';
    fs::write(&p, &b).unwrap();
    assert_eq!(quick_hash(&p).unwrap(), q);
    assert_ne!(content_hash(&p).unwrap(), full);
    for pos in [0, 65_535, 65_537, b.len() - 1] {
        let prev = b[pos];
        b[pos] = b'e';
        fs::write(&p, &b).unwrap();
        assert_ne!(quick_hash(&p).unwrap(), q);
        b[pos] = prev;
    }
    b.push(b'c');
    fs::write(&p, &b).unwrap();
    assert_ne!(quick_hash(&p).unwrap(), q);
}

/// 历史缺陷 `14af3c7`/`1723858`/`499f8fc`：任意长度与初始 Seek 偏移下文件句柄与路径版哈希恒等。
#[test]
fn prop_arbitrary_seek_position_preserves_file_fingerprints() {
    let (_d, p) = temp_file(b"");
    let mk = |r: &mut Rng| {
        let l = match r.pick(6) {
            0 => 0,
            1 => r.pick(256),
            2 => 65_535 + r.pick(4),
            3 => 65_537 + r.pick(65_535),
            4 => 131_071 + r.pick(4),
            _ => 131_073 + r.pick(32_768),
        };
        (l, r.next() % (l as u64 + 1025), r.next())
    };
    let sh = |&(l, s, k): &(usize, u64, u64)| {
        shrink_u64(l as u64)
            .into_iter()
            .map(|v| (v as usize, s, k))
            .collect()
    };
    let run = |&(len, pos, seed): &(usize, u64, u64)| {
        let data = Rng(seed).bytes(len);
        fs::write(&p, &data).unwrap();
        let n = len.min(65_536);
        let mut qh = blake3::Hasher::new();
        qh.update(&(len as u64).to_le_bytes());
        qh.update(&data[..n]);
        qh.update(&data[len - n..]);
        let (wq, wc) = (qh.finalize().to_hex().to_string(), b3(&data));
        let mut f = open(&p);
        f.seek(SeekFrom::Start(pos)).unwrap();
        check!(quick_hash_file(&mut f).unwrap() == wq && quick_hash(&p).unwrap() == wq);
        f.seek(SeekFrom::Start(pos)).unwrap();
        check!(content_hash_file(&mut f).unwrap() == wc && content_hash(&p).unwrap() == wc);
        Ok(())
    };
    prop("seek_hash", 0x14af_3c70_1723_8580, 48, mk, sh, run);
}

/// INV-A5（`commit cc43caeb` 契约）：完好 ZIP 单遍并行与手动页 SHA-256 严格一致；CRC32 损坏（含 Stored 位翻转）必被拒收。
#[test]
fn prop_crc32_integrity_enforced_in_serial_and_parallel_page_fingerprints() {
    let (_d, p) = temp_zip(&[]);
    let mk = |r: &mut Rng| {
        let mut xs: Vec<_> = (0..(1 + r.pick(12)))
            .map(|i| {
                let d = match r.pick(4) {
                    0 => vec![],
                    1 => bmp(2 + r.pick(8) as u32, 2 + r.pick(8) as u32),
                    2 => {
                        let l = 1 + r.pick(4096);
                        r.bytes(l)
                    }
                    _ => vec![r.next() as u8; 70_000],
                };
                (i, r.bit(), r.bit(), d)
            })
            .collect();
        if !xs.iter().any(|x| x.2) {
            xs[0].2 = true;
        }
        xs
    };
    let run = |xs: &Vec<(usize, bool, bool, Vec<u8>)>| {
        let mut es: Vec<_> = xs
            .iter()
            .map(|(i, st, _, d)| {
                (
                    format!("{i}.bmp"),
                    [Deflated, Stored][usize::from(*st)],
                    d.as_slice(),
                )
            })
            .collect();
        es.push(("notes.txt".into(), Stored, b"skip"));
        write_zip(&p, &es);
        let ps = list_pages_with_broken(&p).map_err(|e| e.to_string())?.0;
        let mut man: Vec<[u8; 32]> = ps
            .iter()
            .map(|pg| Sha256::digest(read_page(&p, pg).unwrap()).into())
            .collect();
        let want = (xs.len(), page_set_signature(&mut man));
        let (ch, qh) = (content_hash(&p).unwrap(), quick_hash(&p).unwrap());
        let vps = verified_page_set(&p, &ch)
            .map_err(|e| e.to_string())?
            .ok_or("vps")?;
        let vps_s = verified_page_set_serial(&p, &ch)
            .map_err(|e| e.to_string())?
            .ok_or("vps_s")?;
        let fp = fingerprint_zip_file(&mut open(&p), Some(&qh))
            .map_err(|e| e.to_string())?
            .ok_or("fp")?;
        check!(vps == want && vps_s == want && fp.quick_hash == qh && fp.content_hash == ch);
        check!((fp.page_count, fp.page_signature) == want);
        for (idx, (_, st, bad, d)) in xs.iter().enumerate() {
            if *bad {
                if *st && !d.is_empty() {
                    let mut b = fs::read(&p).unwrap();
                    let off = ps
                        .iter()
                        .find(|g| g.entry_name == format!("{idx}.bmp"))
                        .unwrap()
                        .data_offset as usize;
                    b[off + d.len() - 1] ^= 1;
                    fs::write(&p, b).unwrap();
                } else {
                    patch(&p, idx, 14, 16, &0xDEAD_BEEF_u32.to_le_bytes());
                }
            }
        }
        let ch2 = content_hash(&p).unwrap();
        let ev = verified_page_set(&p, &ch2);
        let evs = verified_page_set_serial(&p, &ch2);
        let ef = fingerprint_zip_file(&mut open(&p), None);
        check!(matches!(ev, Err(ref e) if e.is_format_error()) && is_corrupt(ev));
        check!(matches!(evs, Err(ref e) if e.is_format_error()) && is_corrupt(evs));
        check!(matches!(ef, Err(ref e) if e.is_format_error()) && is_corrupt(ef));
        Ok(())
    };
    prop("inv_a5", 0xa500_c2c3_2001, 24, mk, |xs| shrink_vec(xs), run);
}

#[test]
fn prop_page_set_signature_is_permutation_invariant_and_keeps_duplicates() {
    let mk = |r: &mut Rng| {
        let ds: Vec<[u8; 32]> = (0..(1 + r.pick(16)))
            .map(|_| {
                let mut d = [0_u8; 32];
                for c in d.as_chunks_mut::<8>().0 {
                    c.copy_from_slice(&r.next().to_le_bytes());
                }
                d
            })
            .collect();
        (ds, r.next())
    };
    let run = |(ds, seed): &(Vec<[u8; 32]>, u64)| {
        let (mut a, mut b, mut r) = (ds.clone(), ds.clone(), Rng(*seed));
        for i in (1..b.len()).rev() {
            let j = r.pick(i + 1);
            b.swap(i, j);
        }
        let sig = page_set_signature(&mut a);
        check!(sig == page_set_signature(&mut b));
        let mut dup = ds.clone();
        dup.push(ds[0]);
        check!(page_set_signature(&mut dup) != sig);
        Ok(())
    };
    prop("multiset", 0x5167_cafe_babe, 80, mk, |_| vec![], run);
}

#[test]
fn zip_page_fingerprint_handles_empty_mixed_and_large_deflate_entries() {
    let (big, mid) = (vec![b'A'; 120_000], vec![0x5A; 80_000]);
    let (_d, p) = temp_zip(&[
        ("0.jpg", Stored, b""),
        ("1.jpg", Deflated, b""),
        ("2.jpg", Stored, b"stored"),
        ("3.jpg", Deflated, &big),
        ("4.png", Stored, &mid),
        ("notes.txt", Stored, b"skip"),
    ]);
    let (ch, qh) = (content_hash(&p).unwrap(), quick_hash(&p).unwrap());
    let vps = verified_page_set(&p, &ch).unwrap().unwrap();
    let vps_serial = verified_page_set_serial(&p, &ch).unwrap().unwrap();
    let fp = fingerprint_zip_file(&mut open(&p), Some(&qh))
        .unwrap()
        .unwrap();
    assert_eq!(vps_serial, vps);
    assert_eq!((fp.page_count, fp.page_signature), vps);
    assert_eq!(fp.page_count, 5);
}

#[test]
fn zip_and_folder_fingerprints_return_none_on_mismatched_expectations() {
    let (_d, zp) = temp_zip(&[("1.bmp", Stored, &bmp(3, 3))]);
    assert!(verified_page_set(&zp, &"0".repeat(64)).unwrap().is_none());
    assert!(
        verified_page_set_serial(&zp, &"0".repeat(64))
            .unwrap()
            .is_none()
    );
    assert!(
        fingerprint_zip_file(&mut open(&zp), Some("wrong"))
            .unwrap()
            .is_none()
    );
    let (_d2, fp) = temp_folder(&[("1.bmp", &bmp(3, 3))]);
    assert!(verified_page_set(&fp, &"0".repeat(64)).unwrap().is_none());
    assert!(
        verified_page_set_serial(&fp, &"0".repeat(64))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        verified_page_set_serial(&fp, &folder_content_hash(&fp).unwrap()).unwrap(),
        verified_page_set(&fp, &folder_content_hash(&fp).unwrap()).unwrap()
    );
    assert!(fingerprint_folder(&fp, Some("wrong")).unwrap().is_none());
}

#[test]
fn read_page_rejects_oversized_or_mismatched_crafted_pages() {
    let (_d, zp) = temp_zip(&[("1.bmp", Stored, &bmp(2, 2))]);
    let mut pg = list_pages(&zp).unwrap().remove(0);
    pg.compressed_size += 1;
    assert!(is_corrupt(read_zip_page(&mut open(&zp), &pg)));
    pg.size = MAX_PAGE_SIZE + 1;
    assert!(is_corrupt(read_zip_page(&mut open(&zp), &pg)));
}

#[test]
fn corrupt_deflate_stream_reports_corrupt_entry_not_io_error() {
    let img = bmp(7, 11);
    let mut bad = vec![0, 26, 0, 229, 255];
    bad.extend_from_slice(&img[..26]);
    bad.push(7);
    let trunc = bad[..bad.len() - 1].to_vec();
    let assert_corrupt = |p: &Path| {
        let (ps, br) = list_pages_with_broken(p).unwrap();
        let corrupt_pg = ps
            .iter()
            .find(|g| (g.width, g.height) == (7, 11))
            .expect("corrupt deflate page listed");
        assert!(br.is_empty());
        let ch = content_hash(p).unwrap();
        for res in [
            read_page(p, corrupt_pg).map(|_| ()),
            read_zip_page(&mut open(p), corrupt_pg).map(|_| ()),
            probe_page_animated(p, corrupt_pg).map(|_| ()),
            verified_page_set(p, &ch).map(|_| ()),
            verified_page_set_serial(p, &ch).map(|_| ()),
            fingerprint_zip_file(&mut open(p), None).map(|_| ()),
        ] {
            let err = res.unwrap_err();
            assert!(matches!(err, Error::CorruptEntry { .. }), "{err:?}");
            assert!(err.is_format_error());
        }
    };
    let (_d, p) = temp_zip(&[]);
    for stream in [&bad, &trunc] {
        write_zip(&p, &[("1.bmp", Stored, stream.as_slice())]);
        patch(&p, 0, 8, 10, &8_u16.to_le_bytes());
        patch(&p, 0, 22, 24, &(img.len() as u32).to_le_bytes());
        assert_corrupt(&p);
    }
    let big = bmp(300, 300);
    write_zip(
        &p,
        &[
            ("0.bmp", Stored, &big),
            ("1.bmp", Stored, &big),
            ("2.bmp", Stored, &big),
            ("3.bmp", Stored, &bad),
        ],
    );
    patch(&p, 3, 8, 10, &8_u16.to_le_bytes());
    patch(&p, 3, 22, 24, &(img.len() as u32).to_le_bytes());
    assert_corrupt(&p);
}

fn jxl_container_at(jxlc_offset: usize) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&[0, 0, 0, 12, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A]);
    b.extend_from_slice(&[
        0, 0, 0, 20, b'f', b't', b'y', b'p', b'j', b'x', b'l', b' ', 0, 0, 0, 0, b'j', b'x', b'l',
        b' ',
    ]);
    let pad = (jxlc_offset - b.len()) as u32;
    b.extend_from_slice(&pad.to_be_bytes());
    b.extend_from_slice(b"free");
    b.resize(jxlc_offset, 0);
    // jxlc 裸码流：div8=1, height_div8=2 (24), ratio=0, width_div8=1 (16), all_default=1
    let mut codestream = [0_u8; 16];
    codestream[0..4].copy_from_slice(&[0xFF, 0x0A, 0x05, 0x42]);
    b.extend_from_slice(&((8 + codestream.len()) as u32).to_be_bytes());
    b.extend_from_slice(b"jxlc");
    b.extend_from_slice(&codestream);
    b
}

#[test]
fn jxl_container_across_4096_boundary_and_large_deflate_jpeg_fallback_succeed() {
    let jxl_box = jxl_container_at(4095);
    let jxl_payload = jxl_container_at(4095 - 8);
    let jxl_prefix = jxl_container_at(16_383 - 8);
    let jxl_win = jxl_container_at(20_479 - 8);
    for jxl in [&jxl_box, &jxl_payload, &jxl_prefix, &jxl_win] {
        let s = imagesize::blob_size(jxl).unwrap();
        assert_eq!((s.width, s.height), (16, 24));
    }
    let (_d, p) = temp_zip(&[
        ("1.jxl", Deflated, &jxl_box),
        ("2.jxl", Stored, &jxl_box),
        ("3.jxl", Deflated, &jxl_payload),
        ("4.jxl", Stored, &jxl_payload),
        ("5.jxl", Deflated, &jxl_prefix),
        ("6.jxl", Deflated, &jxl_win),
    ]);
    let (ps, br) = list_pages_with_broken(&p).unwrap();
    assert!(br.is_empty());
    assert_eq!(
        dims(&ps),
        [
            ("1.jxl", 16, 24),
            ("2.jxl", 16, 24),
            ("3.jxl", 16, 24),
            ("4.jxl", 16, 24),
            ("5.jxl", 16, 24),
            ("6.jxl", 16, 24),
        ]
    );
    let (_df, book) = temp_folder(&[("1.jxl", &jxl_box), ("2.jxl", &jxl_payload)]);
    let (fps, fbr) = list_folder_pages_with_broken(&book).unwrap();
    assert!(fbr.is_empty());
    assert_eq!(dims(&fps), [("1.jxl", 16, 24), ("2.jxl", 16, 24)]);

    // 超过 16 KiB 前缀缓存的 EXIF 后紧跟杂字节 + SOF（触发 Deflate JPEG 重扫回退）与超大坏 JPEG
    let mut big_stray = vec![0xFF, 0xD8];
    for _ in 0..2 {
        big_stray.extend_from_slice(&[0xFF, 0xE1, 0xFF, 0xFF]);
        big_stray.resize(big_stray.len() + 65_533, 0);
    }
    big_stray.extend_from_slice(&[0x0C, 0x37]);
    seg(
        &mut big_stray,
        0xC0,
        &[8, 0, 40, 0, 30, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0],
    );
    assert!(imagesize::blob_size(&big_stray).is_err());
    let mut big_bad = vec![0_u8; 2 * 1024 * 1024];
    big_bad[0] = 0xFF;
    big_bad[1] = 0xD8;
    write_zip(
        &p,
        &[
            ("1.jpg", Deflated, &big_stray),
            ("2.jpg", Deflated, &big_bad),
        ],
    );
    let (ps, br) = list_pages_with_broken(&p).unwrap();
    assert_eq!(dims(&ps), [("1.jpg", 30, 40), ("2.jpg", 0, 0)]);
    assert_eq!(br.len(), 1);
    assert_eq!(br[0].entry_name, "2.jpg");
}

fn vp8x_webp(w: u32, h: u32, flags: u8) -> Vec<u8> {
    let mut b = Vec::with_capacity(44);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&36_u32.to_le_bytes());
    b.extend_from_slice(b"WEBPVP8X");
    b.extend_from_slice(&10_u32.to_le_bytes());
    b.push(flags);
    b.extend_from_slice(&[0, 0, 0]);
    let (wm1, hm1) = (w - 1, h - 1);
    b.extend_from_slice(&[wm1 as u8, (wm1 >> 8) as u8, (wm1 >> 16) as u8]);
    b.extend_from_slice(&[hm1 as u8, (hm1 >> 8) as u8, (hm1 >> 16) as u8]);
    b.extend_from_slice(b"ANIM");
    b.extend_from_slice(&6_u32.to_le_bytes());
    b.extend_from_slice(&[0; 6]);
    b
}

fn png_with_chunks(w: u32, h: u32, extra_before_idat: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut push_chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&[0; 4]);
    };
    let mut ihdr = [0_u8; 13];
    ihdr[..4].copy_from_slice(&w.to_be_bytes());
    ihdr[4..8].copy_from_slice(&h.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 2;
    push_chunk(b"IHDR", &ihdr);
    for (kind, data) in extra_before_idat {
        push_chunk(kind, data);
    }
    push_chunk(b"IDAT", &[1, 2, 3, 4]);
    push_chunk(b"IEND", &[]);
    out
}

#[test]
fn detects_animated_webp_gif_and_apng_across_zip_and_folder_and_header_probes() {
    let anim_webp = vp8x_webp(320, 240, 0x02);
    let static_webp = vp8x_webp(320, 240, 0x10);
    let gif = b"GIF89a\x20\x00\x10\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff,\x00\x00\x00\x00\x20\x00\x10\x00\x00\x02\x02D\x01\x00;";
    let big_text = vec![b'a'; 6000];
    let apng_small = png_with_chunks(40, 50, &[(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0])]);
    let apng_after_6k = png_with_chunks(
        40,
        50,
        &[(b"tEXt", &big_text), (b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0])],
    );
    let static_png_after_6k = png_with_chunks(40, 50, &[(b"tEXt", &big_text)]);
    let static_bmp = bmp(16, 20);
    let broken_gif = b"GIF89a\0\0\x64\0\0\0\0;";

    assert!(is_animated(&anim_webp));
    assert!(!is_animated(&static_webp));
    assert!(is_animated(gif));
    assert!(is_animated(&apng_small));
    assert!(is_animated(&apng_after_6k));
    assert!(!is_animated(&static_png_after_6k));
    assert!(!is_animated(&static_bmp));

    let expected = [
        ("01-anim.webp", 320, 240, true),
        ("02-static.webp", 320, 240, false),
        ("03-anim.gif", 32, 16, true),
        ("04-apng.png", 40, 50, true),
        ("05-apng-6k.png", 40, 50, true),
        ("06-png-6k.png", 40, 50, false),
        ("07-static.bmp", 16, 20, false),
        ("08-broken.gif", 0, 0, false),
    ];

    for method in [Stored, Deflated] {
        let (_d, p) = temp_zip(&[
            ("01-anim.webp", method, &anim_webp),
            ("02-static.webp", method, &static_webp),
            ("03-anim.gif", method, gif),
            ("04-apng.png", method, &apng_small),
            ("05-apng-6k.png", method, &apng_after_6k),
            ("06-png-6k.png", method, &static_png_after_6k),
            ("07-static.bmp", method, &static_bmp),
            ("08-broken.gif", method, broken_gif),
        ]);
        let (ps, br) = list_pages_with_broken(&p).unwrap();
        assert_eq!(br.len(), 1);
        assert_eq!(br[0].entry_name, "08-broken.gif");
        let got: Vec<_> = ps
            .iter()
            .map(|pg| (pg.entry_name.as_str(), pg.width, pg.height, pg.animated))
            .collect();
        assert_eq!(got, expected, "method={method:?}");
        for pg in &ps[..7] {
            assert_eq!(
                probe_page_animated(&p, pg).unwrap(),
                pg.animated,
                "probe_page_animated mismatch for {} ({method:?})",
                pg.entry_name
            );
        }
    }

    let (_df, book) = temp_folder(&[
        ("01-anim.webp", &anim_webp),
        ("02-static.webp", &static_webp),
        ("03-anim.gif", gif),
        ("04-apng.png", &apng_small),
        ("05-apng-6k.png", &apng_after_6k),
        ("06-png-6k.png", &static_png_after_6k),
        ("07-static.bmp", &static_bmp),
        ("08-broken.gif", broken_gif),
    ]);
    let insp = inspect_folder(&book).unwrap();
    let got: Vec<_> = insp
        .pages
        .iter()
        .map(|pg| (pg.entry_name.as_str(), pg.width, pg.height, pg.animated))
        .collect();
    assert_eq!(got, expected);
    for pg in &insp.pages[..7] {
        assert_eq!(
            probe_page_animated(&book, pg).unwrap(),
            pg.animated,
            "folder probe mismatch for {}",
            pg.entry_name
        );
    }
}

#[test]
fn detects_deflate_and_stored_apng_past_16kib_prefix_boundary() {
    // 24 KiB tEXt chunk before acTL/IDAT exceeds `DeflateHeaderReader`'s 16 KiB prefix cap.
    let huge_text = vec![b'z'; 24 * 1024];
    let apng_past_16k = png_with_chunks(
        64,
        96,
        &[(b"tEXt", &huge_text), (b"acTL", &[0, 0, 0, 3, 0, 0, 0, 0])],
    );
    let static_png_past_16k = png_with_chunks(64, 96, &[(b"tEXt", &huge_text)]);
    assert!(is_animated(&apng_past_16k));
    assert!(!is_animated(&static_png_past_16k));

    for method in [Stored, Deflated] {
        let (_d, p) = temp_zip(&[
            ("01-apng-24k.png", method, &apng_past_16k),
            ("02-static-24k.png", method, &static_png_past_16k),
        ]);
        let (ps, br) = list_pages_with_broken(&p).unwrap();
        assert!(br.is_empty());
        assert_eq!(
            ps.iter()
                .map(|pg| (pg.entry_name.as_str(), pg.width, pg.height, pg.animated))
                .collect::<Vec<_>>(),
            vec![
                ("01-apng-24k.png", 64, 96, true),
                ("02-static-24k.png", 64, 96, false),
            ],
            "method={method:?}"
        );
        for pg in &ps {
            assert_eq!(
                probe_page_animated(&p, pg).unwrap(),
                pg.animated,
                "probe_page_animated mismatch past 16 KiB for {} ({method:?})",
                pg.entry_name
            );
        }
    }
}

#[test]
fn windows_backslash_zip_entries_filter_junk_skip_dirs_and_find_named_entries() {
    let img1 = bmp(5, 7);
    let img2 = bmp(9, 11);
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("win.zip");
    {
        let mut z = zip::ZipWriter::new(File::create(&p).unwrap());
        let stored = SimpleFileOptions::default().compression_method(Stored);
        let deflated = SimpleFileOptions::default().compression_method(Deflated);
        z.start_file("sub\\", stored).unwrap();
        z.start_file("__MACOSX\\01.bmp", stored).unwrap();
        z.write_all(&img1).unwrap();
        z.start_file("sub\\._01.bmp", stored).unwrap();
        z.write_all(&img1).unwrap();
        z.start_file("sub\\10.bmp", deflated).unwrap();
        z.write_all(&img2).unwrap();
        z.start_file("sub\\2.bmp", stored).unwrap();
        z.write_all(&img1).unwrap();
        z.start_file("deep\\nested\\ComicInfo.xml", stored).unwrap();
        z.write_all(b"<deep/>").unwrap();
        z.start_file("sub\\comicinfo.XML", deflated).unwrap();
        z.write_all(b"<short/>").unwrap();
        z.finish().unwrap();
    }

    let (ps, br) = list_pages_with_broken(&p).unwrap();
    assert!(br.is_empty());
    assert_eq!(dims(&ps), [("sub\\2.bmp", 5, 7), ("sub\\10.bmp", 9, 11)]);
    assert_eq!(
        read_named_entry(&p, "ComicInfo.xml", 1024).unwrap(),
        Some(b"<short/>".to_vec())
    );
    let insp = inspect_zip_file(&mut open(&p), Some(("ComicInfo.xml", 1024))).unwrap();
    assert_eq!(insp.pages, ps);
    assert_eq!(
        insp.named_entry.unwrap().unwrap(),
        Some(b"<short/>".to_vec())
    );
    let named = inspect_named_entries(&p, "ComicInfo.xml", 1024).unwrap();
    assert_eq!(
        named.members,
        vec!["deep\\nested\\ComicInfo.xml", "sub\\comicinfo.XML"]
    );
    let ch = content_hash(&p).unwrap();
    let vps = verified_page_set(&p, &ch).unwrap().unwrap();
    let vps_serial = verified_page_set_serial(&p, &ch).unwrap().unwrap();
    let fp = fingerprint_zip_file(&mut open(&p), None).unwrap().unwrap();
    assert_eq!(vps, vps_serial);
    assert_eq!((fp.page_count, fp.page_signature), vps);
    assert_eq!(fp.page_count, 2);
}

#[test]
fn read_named_entry_rejects_non_zip_with_unsupported_format() {
    let (_d, p) = temp_file(b"");
    for bad in [
        &b""[..],
        b"Rar!\x1a\x07\0",
        b"%PDF-1.7",
        b"not a zip archive",
    ] {
        fs::write(&p, bad).unwrap();
        assert!(matches!(
            read_named_entry(&p, "ComicInfo.xml", 1024),
            Err(Error::UnsupportedFormat)
        ));
        assert!(matches!(
            inspect_named_entries(&p, "ComicInfo.xml", 1024),
            Err(Error::UnsupportedFormat)
        ));
    }
}

#[test]
fn verified_page_set_handles_empty_image_zips_and_replaced_corrupt_files() {
    // ZIP with zero image pages still hashes cleanly in single-pass mode.
    let (_d, empty_img_zip) = temp_zip(&[("notes.txt", Stored, b"hello")]);
    let ch = content_hash(&empty_img_zip).unwrap();
    let expected_sig = page_set_signature(&mut []);
    assert_eq!(
        verified_page_set(&empty_img_zip, &ch).unwrap(),
        Some((0, expected_sig))
    );
    assert_eq!(
        verified_page_set_serial(&empty_img_zip, &ch).unwrap(),
        Some((0, expected_sig))
    );

    // If the file on disk was replaced with non-ZIP or truncated/corrupt bytes after `expected`
    // was recorded, both parallel and serial `verified_page_set` return `Ok(None)`.
    let stale_hash = "f".repeat(64);
    let (_d2, non_zip) = temp_file(b"not a zip anymore");
    assert_eq!(verified_page_set(&non_zip, &stale_hash).unwrap(), None);
    assert_eq!(
        verified_page_set_serial(&non_zip, &stale_hash).unwrap(),
        None
    );

    let (_d3, corrupt_zip) = temp_zip(&[("1.bmp", Stored, &bmp(4, 4))]);
    patch(&corrupt_zip, 0, 14, 16, &0xDEAD_BEEF_u32.to_le_bytes());
    assert_eq!(verified_page_set(&corrupt_zip, &stale_hash).unwrap(), None);
    assert_eq!(
        verified_page_set_serial(&corrupt_zip, &stale_hash).unwrap(),
        None
    );
    // When `expected` actually matches the corrupt ZIP, the CRC32 corruption is still reported.
    let corrupt_ch = content_hash(&corrupt_zip).unwrap();
    assert!(is_corrupt(verified_page_set(&corrupt_zip, &corrupt_ch)));
    assert!(is_corrupt(verified_page_set_serial(
        &corrupt_zip,
        &corrupt_ch
    )));
}
