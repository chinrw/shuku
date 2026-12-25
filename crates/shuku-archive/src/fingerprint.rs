//! 文件快速指纹、完整内容指纹与入库前页集合查重。

use std::{
    fs::{File, Metadata},
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use sha2::{Digest, Sha256};

use crate::{
    CompressionMethod, Error, Page, Result, TrackIo, corrupt, folder, folder_quick_hash, identity,
    is_image, read_up_to, validate_zip_entry,
};

pub(crate) const QUICK_SAMPLE_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveFingerprints {
    pub quick_hash: String,
    pub content_hash: String,
    pub page_count: usize,
    pub page_signature: [u8; 32],
}

/// 计算 BLAKE3(size_le64 || head || tail)，首尾各取最多 64 KiB。
pub fn quick_hash(path: impl AsRef<Path>) -> Result<String> {
    quick_hash_file(&mut File::open(path)?)
}

pub(crate) fn quick_hash_from_head(f: &mut File, size: u64, buf: &mut [u8]) -> Result<String> {
    let (cap, n) = (
        QUICK_SAMPLE_LEN as u64,
        size.min(QUICK_SAMPLE_LEN as u64) as usize,
    );
    let mut h = blake3::Hasher::new();
    h.update(&size.to_le_bytes());
    h.update(&buf[..n]);
    if size <= cap {
        h.update(&buf[..n]);
    } else if size < cap * 2 {
        let rem = (size - cap) as usize;
        h.update(&buf[rem..n]);
        f.read_exact(&mut buf[..rem])?;
        h.update(&buf[..rem]);
    } else {
        f.seek(SeekFrom::Start(size - n as u64))?;
        f.read_exact(&mut buf[..n])?;
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_hex().to_string())
}

pub fn quick_hash_file(file: &mut File) -> Result<String> {
    let size = file.metadata()?.len();
    let n = size.min(QUICK_SAMPLE_LEN as u64) as usize;
    let mut buf = [0_u8; QUICK_SAMPLE_LEN];
    if n > 0 {
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut buf[..n])?;
    }
    quick_hash_from_head(file, size, &mut buf)
}

fn hash_blake3(r: impl Read) -> Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(r)?;
    Ok(h.finalize().to_hex().to_string())
}

pub fn content_hash(path: impl AsRef<Path>) -> Result<String> {
    content_hash_file(&mut File::open(path)?)
}

pub fn content_hash_file(file: &mut File) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    hash_blake3(file)
}

/// 固定长度的页摘要按字节排序后再做一次 SHA-256（不去重）。
pub fn page_set_signature(digests: &mut [[u8; 32]]) -> [u8; 32] {
    digests.sort_unstable();
    let mut sig = Sha256::new();
    for d in digests {
        sig.update(d);
    }
    sig.finalize().into()
}

pub(crate) fn hash_stream(
    r: impl Read,
    name: &str,
    size: u64,
    buf: &mut [u8],
    b3: Option<&mut blake3::Hasher>,
    sha: Option<&mut Sha256>,
    crc: Option<&mut flate2::Crc>,
) -> Result<()> {
    hash_stream_sink(r, name, size, buf, b3, sha, crc, None)
}

pub(crate) type ByteSink<'a> = &'a mut dyn FnMut(&[u8]);

#[allow(
    clippy::too_many_arguments,
    reason = "internal single-pass page streaming hash helper"
)]
pub(crate) fn hash_stream_sink(
    r: impl Read,
    name: &str,
    size: u64,
    buf: &mut [u8],
    mut b3: Option<&mut blake3::Hasher>,
    mut sha: Option<&mut Sha256>,
    mut crc: Option<&mut flate2::Crc>,
    mut sink: Option<ByteSink<'_>>,
) -> Result<()> {
    let (mut src, mut len) = (r.take(size.saturating_add(1)), 0_u64);
    loop {
        let n = read_up_to(&mut src, buf)?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        if let Some(b) = b3.as_deref_mut() {
            b.update(chunk);
        }
        if let Some(s) = sha.as_deref_mut() {
            s.update(chunk);
        }
        if let Some(c) = crc.as_deref_mut() {
            c.update(chunk);
        }
        if let Some(f) = sink.as_deref_mut() {
            f(chunk);
        }
        len += n as u64;
    }
    if len != size {
        return Err(corrupt(name, "页面长度与清单不符"));
    }
    Ok(())
}

struct TeeBlake3<'a, R> {
    r: R,
    b3: &'a mut blake3::Hasher,
    fed: u64,
}

impl<R: Read> Read for TeeBlake3<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(buf)?;
        if n > 0 {
            self.b3.update(&buf[..n]);
            self.fed += n as u64;
        }
        Ok(n)
    }
}

fn feed_exact_blake3(
    file: &mut File,
    mut remaining: u64,
    buf: &mut [u8],
    b3: &mut blake3::Hasher,
) -> Result<bool> {
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = read_up_to(file, &mut buf[..want])?;
        if n == 0 {
            return Ok(false);
        }
        b3.update(&buf[..n]);
        remaining -= n as u64;
    }
    Ok(true)
}

/// Hash every page and the entire ZIP file in a single sequential pass when entries are
/// non-overlapping (the 100% normal ZIP case). Returns `None` if entries overlap or file size
/// shrank unexpectedly so the caller falls back to separate reads.
fn hash_zip_single_pass(
    file: &mut File,
    size: u64,
    pages: &[(Page, u32)],
) -> Result<Option<(String, Vec<[u8; 32]>)>> {
    if pages
        .windows(2)
        .any(|w| w[0].0.data_offset.saturating_add(w[0].0.compressed_size) > w[1].0.data_offset)
    {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(0))?;
    let mut b3 = blake3::Hasher::new();
    let mut gap_buf = vec![0_u8; QUICK_SAMPLE_LEN];
    let mut page_buf = vec![0_u8; QUICK_SAMPLE_LEN];
    let mut digests = Vec::with_capacity(pages.len());
    let mut pos = 0_u64;

    for (p, crc) in pages {
        if p.data_offset < pos {
            return Ok(None);
        }
        if !feed_exact_blake3(file, p.data_offset - pos, &mut gap_buf, &mut b3)? {
            return Ok(None);
        }
        pos = p.data_offset;
        let mut tee = TeeBlake3 {
            r: file.by_ref().take(p.compressed_size),
            b3: &mut b3,
            fed: 0,
        };
        let digest = hash_page(&mut tee, p, *crc, &mut page_buf)?;
        pos += tee.fed;
        digests.push(digest);
    }
    if pos > size {
        return Ok(None);
    }
    if !feed_exact_blake3(file, size - pos, &mut gap_buf, &mut b3)? {
        return Ok(None);
    }
    Ok(Some((b3.finalize().to_hex().to_string(), digests)))
}

pub(crate) fn hash_page(
    r: impl Read,
    p: &Page,
    expected_crc: u32,
    buf: &mut [u8],
) -> Result<[u8; 32]> {
    hash_page_sink(r, p, expected_crc, buf, None)
}

fn hash_page_sink(
    r: impl Read,
    p: &Page,
    expected_crc: u32,
    buf: &mut [u8],
    sink: Option<ByteSink<'_>>,
) -> Result<[u8; 32]> {
    let (mut sha, mut crc, n, s) = (Sha256::new(), flate2::Crc::new(), &p.entry_name, p.size);
    match p.method {
        CompressionMethod::Stored => {
            hash_stream_sink(r, n, s, buf, None, Some(&mut sha), Some(&mut crc), sink)?
        }
        CompressionMethod::Deflate => {
            let mut d = flate2::read::DeflateDecoder::new(TrackIo::new(r));
            match hash_stream_sink(
                &mut d,
                n,
                s,
                buf,
                None,
                Some(&mut sha),
                Some(&mut crc),
                sink,
            ) {
                Ok(()) => {}
                Err(Error::Io(_)) if !d.get_ref().io_err() => {
                    return Err(corrupt(n, "压缩数据流损坏"));
                }
                Err(e) => return Err(e),
            }
        }
    }
    if crc.sum() != expected_crc {
        return Err(corrupt(n, "页面 CRC32 校验失败"));
    }
    Ok(sha.finalize().into())
}

#[cfg(unix)]
struct SliceAt<'a>(&'a File, u64, u64);

#[cfg(unix)]
impl Read for SliceAt<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let max = self.2.saturating_sub(self.1).min(buf.len() as u64) as usize;
        if max == 0 {
            return Ok(0);
        }
        let n = std::os::unix::fs::FileExt::read_at(self.0, &mut buf[..max], self.1)?;
        self.1 += n as u64;
        Ok(n)
    }
}

#[cfg(unix)]
fn hash_chunk(f: &File, chunk: &[(Page, u32)]) -> Result<Vec<[u8; 32]>> {
    let (mut buf, mut out) = (
        vec![0_u8; QUICK_SAMPLE_LEN],
        Vec::with_capacity(chunk.len()),
    );
    for (p, crc) in chunk {
        let s = SliceAt(f, p.data_offset, p.data_offset + p.compressed_size);
        out.push(hash_page(s, p, *crc, &mut buf)?);
    }
    Ok(out)
}

fn hash_zip_verified(
    file: &mut File,
    before: &Metadata,
    known: Option<String>,
    parallel: bool,
) -> Result<Option<(String, usize, [u8; 32])>> {
    file.rewind()?;
    let size = before.len();
    let mut z = zip::ZipArchive::new(BufReader::new(&mut *file))?;
    let mut pages = Vec::new();
    for i in 0..z.len() {
        let Some(raw) = z.name_for_index(i) else {
            continue;
        };
        let raw = raw?;
        if raw.ends_with('/') || raw.ends_with('\\') || !is_image(&raw) {
            continue;
        }
        let name = raw.into_owned();
        let e = z.by_index_raw(i)?;
        if !e.is_dir() {
            pages.push((validate_zip_entry(&e, name, size)?, e.crc32()));
        }
    }
    drop(z);
    pages.sort_unstable_by_key(|(p, _)| p.data_offset);
    #[cfg(unix)]
    let (content, mut digests) = {
        let f: &File = file;
        let total: u64 = pages.iter().map(|(p, _)| p.compressed_size).sum();
        let par = parallel && pages.len() >= 4 && total >= 256 * 1024;
        let w = if par {
            let cpus = std::thread::available_parallelism().map_or(1, usize::from);
            cpus.min(8).min(pages.len() / 2)
        } else {
            1
        };
        if w <= 1 {
            match known {
                Some(content) => (content, hash_chunk(f, &pages)?),
                None => match hash_zip_single_pass(file, size, &pages)? {
                    Some(res) => res,
                    None => (
                        hash_blake3(SliceAt(file, 0, size))?,
                        hash_chunk(file, &pages)?,
                    ),
                },
            }
        } else {
            std::thread::scope(|s| -> Result<_> {
                let b3 = known
                    .is_none()
                    .then(|| s.spawn(|| hash_blake3(SliceAt(f, 0, size))));
                let step = pages.len().div_ceil(w);
                let hs: Vec<_> = pages
                    .chunks(step)
                    .map(|c| s.spawn(move || hash_chunk(f, c)))
                    .collect();
                let mut digests = Vec::with_capacity(pages.len());
                for h in hs {
                    digests.extend(h.join().unwrap()?);
                }
                let content = known.map_or_else(|| b3.unwrap().join().unwrap(), Ok)?;
                Ok((content, digests))
            })?
        }
    };
    #[cfg(not(unix))]
    let (content, mut digests) = {
        let _ = parallel;
        match known {
            None => match hash_zip_single_pass(file, size, &pages)? {
                Some(res) => res,
                None => {
                    let content = content_hash_file(file)?;
                    let (mut buf, mut ds) = (
                        vec![0_u8; QUICK_SAMPLE_LEN],
                        Vec::with_capacity(pages.len()),
                    );
                    for (p, crc) in &pages {
                        file.seek(SeekFrom::Start(p.data_offset))?;
                        ds.push(hash_page(
                            file.by_ref().take(p.compressed_size),
                            p,
                            *crc,
                            &mut buf,
                        )?);
                    }
                    (content, ds)
                }
            },
            Some(content) => {
                let (mut buf, mut ds) = (
                    vec![0_u8; QUICK_SAMPLE_LEN],
                    Vec::with_capacity(pages.len()),
                );
                for (p, crc) in &pages {
                    file.seek(SeekFrom::Start(p.data_offset))?;
                    ds.push(hash_page(
                        file.by_ref().take(p.compressed_size),
                        p,
                        *crc,
                        &mut buf,
                    )?);
                }
                (content, ds)
            }
        }
    };
    let after = file.metadata()?;
    if before.modified()? != after.modified()? || size != after.len() {
        return Ok(None);
    }
    let sig = page_set_signature(&mut digests);
    Ok(Some((content, digests.len(), sig)))
}

fn verified_page_set_inner(
    path: &Path,
    expected: &str,
    parallel: bool,
) -> Result<Option<(usize, [u8; 32])>> {
    if path.is_dir() {
        let before = identity(path)?;
        let (c, mut pages) = folder::hash_folder_full(path, true)?;
        let ok = c == expected && identity(path)? == before;
        return Ok(ok.then(|| (pages.len(), page_set_signature(&mut pages))));
    }
    let mut file = File::open(path)?;
    let before = file.metadata()?;
    match hash_zip_verified(&mut file, &before, None, parallel) {
        Ok(res) => Ok(res
            .filter(|(c, _, _)| c == expected)
            .map(|(_, n, sig)| (n, sig))),
        Err(e) if e.is_format_error() => {
            let after = file.metadata()?;
            if before.modified()? != after.modified()?
                || before.len() != after.len()
                || content_hash_file(&mut file)? != expected
            {
                return Ok(None);
            }
            Err(e)
        }
        Err(e) => Err(e),
    }
}

pub fn verified_page_set(path: &Path, expected: &str) -> Result<Option<(usize, [u8; 32])>> {
    verified_page_set_inner(path, expected, true)
}

/// 单线程顺序计算页面指纹，供外层已做书级并发的批量补算避免线程嵌套爆炸。
pub fn verified_page_set_serial(
    path: impl AsRef<Path>,
    expected: &str,
) -> Result<Option<(usize, [u8; 32])>> {
    verified_page_set_inner(path.as_ref(), expected, false)
}

pub fn fingerprint_zip_file(
    file: &mut File,
    expected_quick_hash: Option<&str>,
) -> Result<Option<ArchiveFingerprints>> {
    let before = file.metadata()?;
    let quick_hash = quick_hash_file(file)?;
    if expected_quick_hash.is_some_and(|e| e != quick_hash) {
        return Ok(None);
    }
    Ok(hash_zip_verified(file, &before, None, true)?.map(
        |(content_hash, page_count, page_signature)| ArchiveFingerprints {
            quick_hash,
            content_hash,
            page_count,
            page_signature,
        },
    ))
}

pub fn fingerprint_folder(
    dir: impl AsRef<Path>,
    expected_quick_hash: Option<&str>,
) -> Result<Option<ArchiveFingerprints>> {
    let dir = dir.as_ref();
    let before = identity(dir)?;
    let quick_hash = folder_quick_hash(dir)?;
    if expected_quick_hash.is_some_and(|e| e != quick_hash) {
        return Ok(None);
    }
    let (content_hash, mut pages) = folder::hash_folder_full(dir, true)?;
    if identity(dir)? != before {
        return Ok(None);
    }
    let (page_count, page_signature) = (pages.len(), page_set_signature(&mut pages));
    Ok(Some(ArchiveFingerprints {
        quick_hash,
        content_hash,
        page_count,
        page_signature,
    }))
}

/// 按自然页序流式计算归档每一页原始解压字节的 SHA-256（含 CRC32 与大小校验）。
pub fn ordered_page_sha256(path: impl AsRef<Path>) -> Result<Vec<(String, [u8; 32])>> {
    let path = path.as_ref();
    if path.is_dir() {
        return Ok(folder::hash_folder_ordered(path, true)?.1);
    }
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut z = zip::ZipArchive::new(BufReader::new(&mut file))?;
    let mut pages = Vec::new();
    for i in 0..z.len() {
        let Some(raw) = z.name_for_index(i) else {
            continue;
        };
        let raw = raw?;
        if raw.ends_with('/') || raw.ends_with('\\') || !is_image(&raw) {
            continue;
        }
        let name = raw.into_owned();
        let e = z.by_index_raw(i)?;
        if !e.is_dir() {
            pages.push((validate_zip_entry(&e, name, size)?, e.crc32()));
        }
    }
    drop(z);
    pages.sort_by(|(a, _), (b, _)| crate::page_order(&a.entry_name, &b.entry_name));
    let mut buf = vec![0_u8; QUICK_SAMPLE_LEN];
    let mut out = Vec::with_capacity(pages.len());
    for (p, crc) in pages {
        file.seek(SeekFrom::Start(p.data_offset))?;
        let digest = hash_page(file.by_ref().take(p.compressed_size), &p, crc, &mut buf)?;
        out.push((p.entry_name, digest));
    }
    Ok(out)
}

/// 流式计算单页原始解压字节的 SHA-256（ZIP 路径同步核对中央目录定位与 CRC32）。
pub fn page_sha256(path: impl AsRef<Path>, page: &Page) -> Result<[u8; 32]> {
    page_sha256_with_sink(path, page, &mut |_| {})
}

/// 流式计算单页原始解压字节的 SHA-256，并在同一遍流式校验中把每个原始字节块传给 `sink`
/// （例如同步计算 SHA-1），不整页载入内存且保留 ZIP CRC32 与大小校验。
pub fn page_sha256_with_sink(
    path: impl AsRef<Path>,
    page: &Page,
    sink: &mut impl FnMut(&[u8]),
) -> Result<[u8; 32]> {
    let path = path.as_ref();
    if path.is_dir() {
        return folder::hash_folder_page_with_sink(path, page, sink);
    }
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut z = zip::ZipArchive::new(BufReader::new(&mut file))?;
    let mut matched = None;
    for i in 0..z.len() {
        let Some(raw) = z.name_for_index(i) else {
            continue;
        };
        let raw = raw?;
        if raw != page.entry_name {
            continue;
        }
        let name = raw.into_owned();
        let e = z.by_index_raw(i)?;
        if e.is_dir() {
            continue;
        }
        let verified = validate_zip_entry(&e, name, size)?;
        if verified.data_offset == page.data_offset
            && verified.compressed_size == page.compressed_size
            && verified.size == page.size
            && verified.method == page.method
        {
            matched = Some((verified, e.crc32()));
            break;
        }
    }
    drop(z);
    let Some((verified, crc)) = matched else {
        return Err(corrupt(&page.entry_name, "页面条目与扫描清单不符"));
    };
    file.seek(SeekFrom::Start(verified.data_offset))?;
    let mut buf = vec![0_u8; QUICK_SAMPLE_LEN];
    hash_page_sink(
        file.by_ref().take(verified.compressed_size),
        &verified,
        crc,
        &mut buf,
        Some(sink),
    )
}

pub fn sha256_hex(digest: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
