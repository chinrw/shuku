//! ZIP 页面清单、定位读取与内容指纹。

mod fingerprint;
mod folder;
mod header;
mod jpeg;

pub use fingerprint::{
    ArchiveFingerprints, content_hash, content_hash_file, fingerprint_folder, fingerprint_zip_file,
    ordered_page_sha256, page_set_signature, page_sha256, page_sha256_with_sink, quick_hash,
    quick_hash_file, sha256_hex, verified_page_set, verified_page_set_serial,
};
pub use folder::{
    FolderInspection, FolderProbes, Identity, folder_content_hash, folder_quick_hash, identity,
    inspect_folder, list_folder_pages_with_broken, unix_seconds,
};

use std::{
    cmp::Ordering,
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

pub(crate) const HEADER_BUF_LEN: usize = 4096;
pub const MAX_PAGE_SIZE: u64 = 256 * 1024 * 1024;
const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "gif", "webp", "avif", "jxl", "bmp",
];

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("不支持的格式：仅支持 ZIP")]
    UnsupportedFormat,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error("不支持的压缩方式：{0}")]
    UnsupportedCompression(zip::CompressionMethod),
    #[error("损坏的 ZIP 条目 {entry_name}：{reason}")]
    CorruptEntry {
        entry_name: String,
        reason: &'static str,
    },
}

impl Error {
    pub fn is_format_error(&self) -> bool {
        use zip::result::ZipError::{InvalidArchive, UnsupportedArchive};
        matches!(
            self,
            Self::UnsupportedFormat
                | Self::UnsupportedCompression(_)
                | Self::CorruptEntry { .. }
                | Self::Zip(InvalidArchive(_) | UnsupportedArchive(_))
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionMethod {
    Stored,
    Deflate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub entry_name: String,
    pub data_offset: u64,
    pub compressed_size: u64,
    pub size: u64,
    pub method: CompressionMethod,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenPage {
    pub entry_name: String,
    pub reason: String,
}

#[derive(Debug)]
pub struct ZipInspection {
    pub pages: Vec<Page>,
    pub broken: Vec<BrokenPage>,
    pub named_entry: Option<Result<Option<Vec<u8>>>>,
}

pub(crate) fn corrupt(name: impl Into<String>, reason: &'static str) -> Error {
    Error::CorruptEntry {
        entry_name: name.into(),
        reason,
    }
}

pub(crate) struct TrackIo<R> {
    r: R,
    io_err: bool,
}

impl<R> TrackIo<R> {
    pub(crate) fn new(r: R) -> Self {
        Self { r, io_err: false }
    }

    pub(crate) fn io_err(&self) -> bool {
        self.io_err
    }
}

impl<R: Read> Read for TrackIo<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.r.read(buf) {
            Err(e) if e.kind() != io::ErrorKind::Interrupted => {
                self.io_err = true;
                Err(e)
            }
            res => res,
        }
    }
}

pub(crate) fn is_zip_magic(bytes: &[u8]) -> bool {
    matches!(bytes, b"PK\x03\x04" | b"PK\x05\x06")
}

pub(crate) fn read_up_to(r: &mut impl Read, mut buf: &mut [u8]) -> io::Result<usize> {
    let cap = buf.len();
    while !buf.is_empty() {
        match r.read(buf) {
            Ok(0) => break,
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(cap - buf.len())
}

/// 保证 `width > 0 && height > 0`（INV-A4）。
pub(crate) fn valid_size(
    res: imagesize::ImageResult<imagesize::ImageSize>,
) -> std::result::Result<(u32, u32), String> {
    let s = res.map_err(|e| e.to_string())?;
    match (u32::try_from(s.width), u32::try_from(s.height)) {
        (Ok(w), Ok(h)) if w > 0 && h > 0 => Ok((w, h)),
        _ => Err("图片尺寸无效".into()),
    }
}

const MAX_PNG_CHUNKS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnimProbe {
    Animated,
    Static,
    NeedMoreHeader,
    NeedMorePng(u64),
}

/// Detect whether raw image bytes represent an animated image (GIF8, APNG with `acTL` before
/// `IDAT`, or animated WebP with `VP8X` animation flag `0x02`).
pub fn is_animated(bytes: &[u8]) -> bool {
    matches!(probe_animated_prefix(bytes, true), AnimProbe::Animated)
}

pub(crate) fn probe_animated_prefix(bytes: &[u8], full: bool) -> AnimProbe {
    if bytes.starts_with(b"GIF8") {
        return AnimProbe::Animated;
    }
    if !full && bytes.len() < 4 && b"GIF8".starts_with(bytes) {
        return AnimProbe::NeedMoreHeader;
    }
    if bytes.len() > 20 && &bytes[..4] == b"RIFF" && &bytes[8..16] == b"WEBPVP8X" {
        return if bytes[20] & 0x02 != 0 {
            AnimProbe::Animated
        } else {
            AnimProbe::Static
        };
    }
    if !full && bytes.len() <= 20 && (bytes.starts_with(b"RIFF") || b"RIFF".starts_with(bytes)) {
        return AnimProbe::NeedMoreHeader;
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut pos: usize = 8;
        loop {
            let Some(hdr) = bytes.get(pos..pos + 8) else {
                return if full {
                    AnimProbe::Static
                } else {
                    AnimProbe::NeedMorePng(pos as u64)
                };
            };
            let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
            match &hdr[4..8] {
                b"acTL" => return AnimProbe::Animated,
                b"IDAT" | b"IEND" => return AnimProbe::Static,
                _ => {}
            }
            let Some(next) = (pos as u64)
                .checked_add(8)
                .and_then(|p| p.checked_add(len))
                .and_then(|p| p.checked_add(4))
            else {
                return AnimProbe::Static;
            };
            if next > bytes.len() as u64 {
                return if full {
                    AnimProbe::Static
                } else {
                    AnimProbe::NeedMorePng(next)
                };
            }
            pos = next as usize;
        }
    }
    if !full && bytes.len() < 8 && b"\x89PNG\r\n\x1a\n".starts_with(bytes) {
        return AnimProbe::NeedMoreHeader;
    }
    AnimProbe::Static
}

/// Scan PNG chunks strictly forward from `base + start_offset` within `[base, base + size)`.
pub(crate) fn probe_png_chunks<R: Read + Seek>(
    r: &mut R,
    base: u64,
    size: u64,
    start_offset: u64,
) -> io::Result<bool> {
    if start_offset < 8 || start_offset >= size {
        return Ok(false);
    }
    let end = base.saturating_add(size);
    let mut pos = base.saturating_add(start_offset);
    r.seek(SeekFrom::Start(pos))?;
    let mut hdr = [0u8; 8];
    for _ in 0..MAX_PNG_CHUNKS {
        if end.saturating_sub(pos) < 8 {
            return Ok(false);
        }
        if read_up_to(r, &mut hdr)? < 8 {
            return Ok(false);
        }
        let len = u64::from(u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]));
        match &hdr[4..8] {
            b"acTL" => return Ok(true),
            b"IDAT" | b"IEND" => return Ok(false),
            _ => {}
        }
        let Some(next) = pos
            .checked_add(8)
            .and_then(|p| p.checked_add(len))
            .and_then(|p| p.checked_add(4))
        else {
            return Ok(false);
        };
        if next > end {
            return Ok(false);
        }
        pos = next;
        r.seek(SeekFrom::Start(pos))?;
    }
    Ok(false)
}

pub(crate) fn probe_head(head: &[u8], full: bool) -> std::result::Result<(u32, u32), String> {
    valid_size(imagesize::blob_size(head))
        .or_else(|e| full.then(|| jpeg::size(head)).flatten().ok_or(e))
}

pub(crate) fn probe_seekable<R: Read + Seek>(
    r: R,
) -> Result<std::result::Result<(u32, u32), String>> {
    let mut r = header::FullBufReader::new(r);
    match valid_size(imagesize::reader_size(&mut r)) {
        Ok(d) => Ok(Ok(d)),
        Err(e) => {
            r.rewind()?;
            Ok(jpeg::size(r).ok_or(e))
        }
    }
}

pub(crate) fn validate_zip_entry<R: Read>(
    e: &zip::read::ZipFile<'_, R>,
    entry_name: String,
    file_size: u64,
) -> Result<Page> {
    if e.encrypted() {
        return Err(zip::result::ZipError::UnsupportedArchive("不支持加密的 ZIP 条目").into());
    }
    let method = match e.compression() {
        zip::CompressionMethod::Stored => CompressionMethod::Stored,
        zip::CompressionMethod::Deflated => CompressionMethod::Deflate,
        other => return Err(Error::UnsupportedCompression(other)),
    };
    let data_offset = e
        .data_start()
        .ok_or_else(|| io::Error::other("缺少数据偏移"))?;
    let (compressed_size, size) = (e.compressed_size(), e.size());
    let bad_stored = method == CompressionMethod::Stored && compressed_size != size;
    if data_offset > file_size
        || compressed_size > file_size - data_offset
        || bad_stored
        || size > MAX_PAGE_SIZE
    {
        return Err(corrupt(entry_name, "条目大小或区间无效"));
    }
    Ok(Page {
        entry_name,
        data_offset,
        compressed_size,
        size,
        method,
        width: 0,
        height: 0,
        animated: false,
    })
}

pub fn list_pages(path: impl AsRef<Path>) -> Result<Vec<Page>> {
    Ok(list_pages_with_broken(path)?.0)
}

pub fn list_pages_with_broken(path: impl AsRef<Path>) -> Result<(Vec<Page>, Vec<BrokenPage>)> {
    let i = inspect_zip_file(&mut File::open(path)?, None)?;
    Ok((i.pages, i.broken))
}

fn pick_named(best: &mut Option<(usize, usize)>, name: &str, wanted: &str, i: usize) {
    if name.ends_with('/') || name.ends_with('\\') {
        return;
    }
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let eq = if wanted.is_ascii() && base.is_ascii() {
        base.eq_ignore_ascii_case(wanted)
    } else {
        base.to_lowercase() == wanted
    };
    if eq {
        let cand = (name.chars().count(), i);
        if best.is_none_or(|b| cand < b) {
            *best = Some(cand);
        }
    }
}

fn read_named_by_index<R: Read + Seek>(
    a: &mut zip::ZipArchive<R>,
    i: usize,
    lim: u64,
) -> Result<Vec<u8>> {
    let e = a.by_index(i)?;
    let name = e.name()?.into_owned();
    let mut bytes = Vec::with_capacity(e.size().min(lim) as usize);
    if e.size() > lim || e.take(lim.saturating_add(1)).read_to_end(&mut bytes)? as u64 > lim {
        return Err(corrupt(name, "条目超过大小上限"));
    }
    Ok(bytes)
}

/// 一次解析 ZIP 中央目录、探测所有页面尺寸，并可选读取具名条目（如 `ComicInfo.xml`）。
pub fn inspect_zip_file(
    file: &mut File,
    named_entry: Option<(&str, u64)>,
) -> Result<ZipInspection> {
    file.rewind()?;
    let mut head = [0_u8; HEADER_BUF_LEN];
    let n = read_up_to(file, &mut head[..4])?;
    if !is_zip_magic(&head[..n]) {
        return Err(Error::UnsupportedFormat);
    }
    file.rewind()?;
    let file_size = file.metadata()?.len();
    let mut a = zip::ZipArchive::new(BufReader::new(file))?;
    let wanted = named_entry.map(|(n, _)| n.to_lowercase());
    let (mut best, mut pages, mut broken) = (None, Vec::new(), Vec::new());
    for i in 0..a.len() {
        let Some(raw) = a.name_for_index(i) else {
            continue;
        };
        let raw = raw?;
        if let Some(w) = wanted.as_deref() {
            pick_named(&mut best, &raw, w, i);
        }
        if raw.ends_with('/') || raw.ends_with('\\') || !is_image(&raw) {
            continue;
        }
        let name = raw.into_owned();
        let mut entry = a.by_index_raw(i)?;
        if entry.is_dir() {
            continue;
        }
        let mut page = validate_zip_entry(&entry, name, file_size)?;
        let (dims, animated) = if page.method == CompressionMethod::Stored {
            let cap = HEADER_BUF_LEN.min(page.size as usize);
            let n = read_up_to(&mut entry, &mut head[..cap])?;
            drop(entry);
            let full = n as u64 == page.size;
            let dims = match probe_head(&head[..n], full) {
                Err(_) if !full => probe_seekable(a.by_index_seek(i)?)?,
                res => res,
            };
            let animated = if dims.is_ok() {
                match probe_animated_prefix(&head[..n], full) {
                    AnimProbe::Animated => true,
                    AnimProbe::Static | AnimProbe::NeedMoreHeader => false,
                    AnimProbe::NeedMorePng(off) => {
                        let mut r = header::FullBufReader::new(a.by_index_seek(i)?);
                        probe_png_chunks(&mut r, 0, page.size, off)?
                    }
                }
            } else {
                false
            };
            (dims, animated)
        } else {
            match header::probe_deflate(entry, page.size)? {
                header::DeflateProbe::Done(res, animated) => (res, animated),
                header::DeflateProbe::NeedJpegRescan(e) => (
                    header::probe_deflate_jpeg(a.by_index_raw(i)?, page.size).ok_or(e),
                    false,
                ),
            }
        };
        match dims {
            Ok((w, h)) => {
                page.width = w;
                page.height = h;
                page.animated = animated;
            }
            Err(reason) => broken.push(BrokenPage {
                entry_name: page.entry_name.clone(),
                reason,
            }),
        }
        pages.push(page);
    }
    let named_entry = named_entry.map(|(_, lim)| {
        best.map_or(Ok(None), |(_, i)| {
            read_named_by_index(&mut a, i, lim).map(Some)
        })
    });
    pages.sort_by(|a, b| page_order(&a.entry_name, &b.entry_name));
    Ok(ZipInspection {
        pages,
        broken,
        named_entry,
    })
}

pub fn probe_page_animated(path: impl AsRef<Path>, page: &Page) -> Result<bool> {
    let p = path.as_ref();
    if p.is_dir() {
        folder::probe_folder_page_animated(p, page)
    } else {
        probe_zip_page_animated(&mut File::open(p)?, page)
    }
}

/// Probe only the page header (plus forward PNG chunk skips if needed) to determine whether a
/// ZIP entry is animated without reading the full image into memory.
pub fn probe_zip_page_animated(file: &mut File, page: &Page) -> Result<bool> {
    if page.size > MAX_PAGE_SIZE
        || (page.method == CompressionMethod::Stored && page.compressed_size != page.size)
    {
        return Err(corrupt(&page.entry_name, "图片大小超过上限或与清单不符"));
    }
    file.seek(SeekFrom::Start(page.data_offset))?;
    match page.method {
        CompressionMethod::Stored => {
            let mut head = [0_u8; HEADER_BUF_LEN];
            let cap = HEADER_BUF_LEN.min(page.size as usize);
            let n = read_up_to(&mut file.take(page.compressed_size), &mut head[..cap])?;
            if n < cap {
                return Err(corrupt(&page.entry_name, "实际解压大小与中央目录不符"));
            }
            let full = n as u64 == page.size;
            match probe_animated_prefix(&head[..n], full) {
                AnimProbe::Animated => Ok(true),
                AnimProbe::Static | AnimProbe::NeedMoreHeader => Ok(false),
                AnimProbe::NeedMorePng(off) => {
                    Ok(probe_png_chunks(file, page.data_offset, page.size, off)?)
                }
            }
        }
        CompressionMethod::Deflate => header::probe_deflate_stream_animated(
            file.take(page.compressed_size),
            page.size,
            &page.entry_name,
        ),
    }
}

pub fn read_page(path: impl AsRef<Path>, page: &Page) -> Result<Vec<u8>> {
    let p = path.as_ref();
    if p.is_dir() {
        folder::read_folder_page(p, page)
    } else {
        read_zip_page(&mut File::open(p)?, page)
    }
}

pub fn read_zip_page(file: &mut File, page: &Page) -> Result<Vec<u8>> {
    if page.size > MAX_PAGE_SIZE
        || (page.method == CompressionMethod::Stored && page.compressed_size != page.size)
    {
        return Err(corrupt(&page.entry_name, "图片大小超过上限或与清单不符"));
    }
    file.seek(SeekFrom::Start(page.data_offset))?;
    read_zip_page_from(file.take(page.compressed_size), page)
}

fn read_zip_page_from(mut r: impl Read, page: &Page) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(page.size.min(4 * 1024 * 1024) as usize);
    match page.method {
        CompressionMethod::Stored => {
            r.read_to_end(&mut bytes)?;
        }
        CompressionMethod::Deflate => {
            let mut d = flate2::read::DeflateDecoder::new(TrackIo::new(r));
            match d
                .by_ref()
                .take(page.size.saturating_add(1))
                .read_to_end(&mut bytes)
            {
                Ok(_) => {}
                Err(_) if !d.get_ref().io_err() => {
                    return Err(corrupt(&page.entry_name, "压缩数据流损坏"));
                }
                Err(e) => return Err(Error::Io(e)),
            }
        }
    }
    if bytes.len() as u64 != page.size {
        return Err(corrupt(&page.entry_name, "实际解压大小与中央目录不符"));
    }
    Ok(bytes)
}

pub fn read_named_entry(
    path: impl AsRef<Path>,
    file_name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>> {
    let mut file = File::open(path)?;
    let mut head = [0_u8; 4];
    let n = read_up_to(&mut file, &mut head)?;
    if !is_zip_magic(&head[..n]) {
        return Err(Error::UnsupportedFormat);
    }
    file.rewind()?;
    let mut a = zip::ZipArchive::new(BufReader::new(file))?;
    let (w, mut best) = (file_name.to_lowercase(), None);
    for i in 0..a.len() {
        let Some(raw) = a.name_for_index(i) else {
            continue;
        };
        let raw = raw?;
        pick_named(&mut best, &raw, &w, i);
    }
    best.map_or(Ok(None), |(_, i)| {
        read_named_by_index(&mut a, i, limit).map(Some)
    })
}

/// Read-only inspection of all ZIP members matching a filename (detecting duplicates and size cap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedEntriesInspection {
    pub members: Vec<String>,
    pub declared_size: Option<u64>,
    pub oversized: bool,
    pub bytes: Option<Vec<u8>>,
}

pub fn inspect_named_entries(
    path: impl AsRef<Path>,
    file_name: &str,
    limit: u64,
) -> Result<NamedEntriesInspection> {
    let mut file = File::open(path)?;
    let mut head = [0_u8; 4];
    let n = read_up_to(&mut file, &mut head)?;
    if !is_zip_magic(&head[..n]) {
        return Err(Error::UnsupportedFormat);
    }
    file.rewind()?;
    let mut a = zip::ZipArchive::new(BufReader::new(file))?;
    let wanted = file_name.to_lowercase();
    let mut matched = Vec::new();
    for i in 0..a.len() {
        let Some(raw) = a.name_for_index(i) else {
            continue;
        };
        let raw = raw?;
        if raw.ends_with('/') || raw.ends_with('\\') {
            continue;
        }
        let base = raw.rsplit(['/', '\\']).next().unwrap_or(&raw);
        let eq = if wanted.is_ascii() && base.is_ascii() {
            base.eq_ignore_ascii_case(&wanted)
        } else {
            base.to_lowercase() == wanted
        };
        if eq {
            matched.push((raw.into_owned(), i));
        }
    }
    matched.sort_by(|a, b| a.0.cmp(&b.0));
    let members: Vec<String> = matched.iter().map(|(n, _)| n.clone()).collect();
    if matched.len() != 1 {
        return Ok(NamedEntriesInspection {
            members,
            declared_size: None,
            oversized: false,
            bytes: None,
        });
    }
    let idx = matched[0].1;
    let declared_size = {
        let e = a.by_index_raw(idx)?;
        if e.encrypted() {
            return Err(zip::result::ZipError::UnsupportedArchive("不支持加密的 ZIP 条目").into());
        }
        e.size()
    };
    if declared_size > limit {
        return Ok(NamedEntriesInspection {
            members,
            declared_size: Some(declared_size),
            oversized: true,
            bytes: None,
        });
    }
    let e = a.by_index(idx)?;
    let mut bytes = Vec::with_capacity(declared_size.min(limit) as usize);
    let read = e.take(limit.saturating_add(1)).read_to_end(&mut bytes)? as u64;
    if read > limit {
        return Ok(NamedEntriesInspection {
            members,
            declared_size: Some(read),
            oversized: true,
            bytes: None,
        });
    }
    Ok(NamedEntriesInspection {
        members,
        declared_size: Some(read),
        oversized: false,
        bytes: Some(bytes),
    })
}

pub fn is_image(name: &str) -> bool {
    let junk = name
        .split(['/', '\\'])
        .any(|p| p.eq_ignore_ascii_case("__macosx") || p.starts_with("._"));
    !junk
        && name
            .rsplit_once('.')
            .is_some_and(|(_, e)| IMAGE_EXTS.iter().any(|c| e.eq_ignore_ascii_case(c)))
}

pub(crate) fn page_order(a: &str, b: &str) -> Ordering {
    let ord = if a.is_ascii() && b.is_ascii() {
        natural_cmp(a.as_bytes(), b.as_bytes(), true)
    } else {
        let (al, bl) = (a.to_lowercase(), b.to_lowercase());
        natural_cmp(al.as_bytes(), bl.as_bytes(), false)
    };
    ord.then_with(|| a.cmp(b))
}

pub fn has_zip_magic(path: impl AsRef<Path>) -> Result<bool> {
    let mut magic = [0_u8; 4];
    let n = read_up_to(&mut File::open(path)?, &mut magic)?;
    Ok(is_zip_magic(&magic[..n]))
}

fn natural_cmp(mut a: &[u8], mut b: &[u8], fold: bool) -> Ordering {
    while !a.is_empty() && !b.is_empty() {
        if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
            let ae = a.iter().take_while(|c| c.is_ascii_digit()).count();
            let be = b.iter().take_while(|c| c.is_ascii_digit()).count();
            let an = &a[a[..ae].iter().position(|&c| c != b'0').unwrap_or(ae)..ae];
            let bn = &b[b[..be].iter().position(|&c| c != b'0').unwrap_or(be)..be];
            let ord = an.len().cmp(&bn.len()).then_with(|| an.cmp(bn));
            if ord != Ordering::Equal {
                return ord;
            }
            (a, b) = (&a[ae..], &b[be..]);
        } else {
            let (ca, cb) = if fold {
                (a[0].to_ascii_lowercase(), b[0].to_ascii_lowercase())
            } else {
                (a[0], b[0])
            };
            if ca != cb {
                return ca.cmp(&cb);
            }
            (a, b) = (&a[1..], &b[1..]);
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prop_page_order_strict_total_order_and_ascii_unicode_equivalence() {
        let tok: Vec<_> =
            "0 01 1 2 10 a A b B _ . 99999999999999999999 100000000000000000000 第 话 Α α Σ ς İ"
                .split(' ')
                .collect();
        let mut s = 0x1234_5678_9abc_def0_u64;
        let mut next = || {
            s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (s ^ (s >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z ^ (z >> 31)
        };
        let names: Vec<String> = (0..48)
            .map(|i| {
                let lim = [tok.len(), 13][usize::from(i < 24)];
                (0..(1 + next() % 4))
                    .map(|_| tok[(next() as usize) % lim])
                    .collect()
            })
            .collect();
        for a in &names {
            assert_eq!(page_order(a, a), Ordering::Equal);
            for b in &names {
                let (ab, al, bl) = (page_order(a, b), a.to_lowercase(), b.to_lowercase());
                let lo = natural_cmp(al.as_bytes(), bl.as_bytes(), false).then_with(|| a.cmp(b));
                assert_eq!(
                    (ab, ab == Ordering::Equal, ab),
                    (page_order(b, a).reverse(), a == b, lo)
                );
                for c in &names {
                    assert!(
                        ab != Ordering::Less
                            || page_order(b, c) != Ordering::Less
                            || page_order(a, c) == Ordering::Less
                    );
                }
            }
        }
    }

    #[test]
    fn hash_stream_rejects_concurrent_truncation_and_growth() {
        let (data, mut buf) = (vec![0x42_u8; 80_000], vec![0_u8; 64 * 1024]);
        for sz in [80_001, 79_999] {
            let mut h = blake3::Hasher::new();
            let r = fingerprint::hash_stream(
                data.as_slice(),
                "1.bmp",
                sz,
                &mut buf,
                Some(&mut h),
                None,
                None,
            );
            assert!(matches!(r, Err(Error::CorruptEntry { .. })));
        }
    }

    #[test]
    fn hash_page_distinguishes_deflate_corruption_from_underlying_io_errors() {
        struct FailRead(io::ErrorKind);
        impl Read for FailRead {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(self.0, "disk error"))
            }
        }
        struct EintrThenCorrupt(bool);
        impl Read for EintrThenCorrupt {
            fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                if !self.0 {
                    self.0 = true;
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                dst[0] = 7;
                Ok(1)
            }
        }
        let pg = Page {
            entry_name: "1.bmp".into(),
            data_offset: 0,
            compressed_size: 16,
            size: 64,
            method: CompressionMethod::Deflate,
            width: 0,
            height: 0,
            animated: false,
        };
        let mut buf = vec![0_u8; 4096];
        for kind in [
            io::ErrorKind::Other,
            io::ErrorKind::InvalidData,
            io::ErrorKind::UnexpectedEof,
        ] {
            let r = fingerprint::hash_page(FailRead(kind), &pg, 0, &mut buf);
            assert!(matches!(r, Err(Error::Io(ref e)) if e.kind() == kind));
        }
        let r = fingerprint::hash_page(EintrThenCorrupt(false), &pg, 0, &mut buf);
        assert!(matches!(r, Err(Error::CorruptEntry { .. })));
        assert!(r.unwrap_err().is_format_error());

        // `read_zip_page_from` must apply the exact same distinction between real I/O errors
        // and corrupt Deflate streams.
        for kind in [
            io::ErrorKind::Other,
            io::ErrorKind::InvalidData,
            io::ErrorKind::UnexpectedEof,
        ] {
            let r = read_zip_page_from(FailRead(kind), &pg);
            assert!(matches!(r, Err(Error::Io(ref e)) if e.kind() == kind));
        }
        let r = read_zip_page_from(EintrThenCorrupt(false), &pg);
        assert!(matches!(r, Err(Error::CorruptEntry { .. })));
        assert!(r.unwrap_err().is_format_error());
    }

    #[test]
    fn probe_png_chunks_propagates_io_errors() {
        struct FailAfterHeader {
            buf: Vec<u8>,
            pos: usize,
        }
        impl Read for FailAfterHeader {
            fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.buf.len() {
                    return Err(io::Error::other("simulated disk failure"));
                }
                let n = dst.len().min(self.buf.len() - self.pos);
                dst[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        impl Seek for FailAfterHeader {
            fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
                let next = match from {
                    SeekFrom::Start(p) => p as usize,
                    _ => return Err(io::Error::from(io::ErrorKind::Unsupported)),
                };
                self.pos = next;
                Ok(next as u64)
            }
        }

        // Valid PNG signature + IHDR + tEXt header claiming 5000 bytes, followed by disk I/O error.
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&[0, 0, 0, 16, 0, 0, 0, 16, 8, 2, 0, 0, 0]);
        png.extend_from_slice(&[0; 4]);
        png.extend_from_slice(&5000u32.to_be_bytes());
        png.extend_from_slice(b"tEXt");
        let declared_size = 6000u64;
        let mut reader = FailAfterHeader { buf: png, pos: 0 };
        let err = probe_png_chunks(&mut reader, 0, declared_size, 8).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);

        // Deflate probe also propagates genuine underlying I/O errors instead of returning Ok(false).
        struct FailDeflate {
            comp: Vec<u8>,
            pos: usize,
        }
        impl Read for FailDeflate {
            fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.comp.len() {
                    return Err(io::Error::other("simulated deflate disk failure"));
                }
                let n = dst.len().min(self.comp.len() - self.pos);
                dst[..n].copy_from_slice(&self.comp[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }
        // Build a deflated PNG whose IHDR fits in the first 4 KiB, followed by a 6 KiB tEXt chunk,
        // then truncate the compressed stream and inject an I/O error on subsequent reads.
        let mut raw_png = b"\x89PNG\r\n\x1a\n".to_vec();
        raw_png.extend_from_slice(&13u32.to_be_bytes());
        raw_png.extend_from_slice(b"IHDR");
        raw_png.extend_from_slice(&[0, 0, 0, 16, 0, 0, 0, 16, 8, 2, 0, 0, 0]);
        raw_png.extend_from_slice(&[0; 4]);
        raw_png.extend_from_slice(&6000u32.to_be_bytes());
        raw_png.extend_from_slice(b"tEXt");
        for i in 0..6000usize {
            raw_png.push((i.wrapping_mul(31) ^ (i >> 3)) as u8);
        }
        raw_png.extend_from_slice(&[0; 4]);
        raw_png.extend_from_slice(&0u32.to_be_bytes());
        raw_png.extend_from_slice(b"IEND");
        raw_png.extend_from_slice(&[0; 4]);
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        io::Write::write_all(&mut enc, &raw_png).unwrap();
        let full_comp = enc.finish().unwrap();
        // Keep only the first half of the compressed bytes so IHDR decodes, then `probe_png_chunks`
        // triggers a read into the failing tail.
        let cut = full_comp.len() / 2;
        let res = header::probe_deflate(
            FailDeflate {
                comp: full_comp[..cut].to_vec(),
                pos: 0,
            },
            raw_png.len() as u64,
        );
        assert!(matches!(res, Err(Error::Io(_))), "{res:?}");

        // Disk I/O error during `imagesize::reader_size` itself also propagates as `Error::Io`.
        let head_err = header::probe_deflate(
            FailDeflate {
                comp: Vec::new(),
                pos: 0,
            },
            raw_png.len() as u64,
        );
        assert!(matches!(head_err, Err(Error::Io(_))), "{head_err:?}");
    }
}
