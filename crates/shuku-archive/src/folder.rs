//! 散放在文件夹里的图片当成一本书：文件夹直接包含的图片按自然序就是页面。

use std::{
    fs::{self, File},
    io::{Read, Seek},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use sha2::{Digest, Sha256};

use crate::{
    AnimProbe, BrokenPage, CompressionMethod, HEADER_BUF_LEN, MAX_PAGE_SIZE, Page, Result, corrupt,
    fingerprint::{QUICK_SAMPLE_LEN, hash_stream, quick_hash_from_head},
    is_image, is_zip_magic, probe_animated_prefix, probe_head, probe_png_chunks, probe_seekable,
    read_up_to,
};

#[derive(Debug)]
pub struct FolderInspection {
    pub quick_hash: String,
    pub pages: Vec<Page>,
    pub broken: Vec<BrokenPage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub size: u64,
    pub modified: i64,
    pub newest: SystemTime,
}

fn candidate_names(dir: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        if let Ok(n) = e.file_name().into_string()
            && !n.starts_with('.')
            && is_image(&n)
            && e.file_type()?.is_file()
        {
            out.push(n);
        }
    }
    out.sort_by(|a, b| crate::page_order(a, b));
    Ok(out)
}

fn entry_label(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("<page>")
        .to_owned()
}

fn open_image(path: &Path) -> Result<(File, fs::Metadata)> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NOFOLLOW);
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(corrupt(entry_label(path), "不是普通文件"));
    }
    Ok((file, meta))
}

fn open_non_zip(path: &Path, buf: &mut [u8]) -> Result<Option<(File, fs::Metadata, usize)>> {
    let (mut file, meta) = open_image(path)?;
    let Some(n) = read_non_zip_head(path, &mut file, &meta, buf)? else {
        return Ok(None);
    };
    Ok(Some((file, meta, n)))
}

fn read_non_zip_head(
    path: &Path,
    file: &mut File,
    meta: &fs::Metadata,
    buf: &mut [u8],
) -> Result<Option<usize>> {
    let want = meta.len().min(buf.len() as u64) as usize;
    let n = read_up_to(file, &mut buf[..want])?;
    if n >= 4 && is_zip_magic(&buf[..4]) {
        return Ok(None);
    }
    if n != want {
        return Err(corrupt(entry_label(path), "图片大小与清单不符"));
    }
    Ok(Some(n))
}

#[cfg(unix)]
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct FileStamp {
    dev: u64,
    ino: u64,
    ctime: (i64, i64),
    mtime: (i64, i64),
    size: u64,
}

/// 只复用图片扩展名下的 ZIP 魔数判断，不缓存目录摘要或文件句柄。
/// 不支持 Unix 文件标识的平台仍逐次读头。
pub struct FolderProbes {
    #[cfg(unix)]
    entries: std::sync::Mutex<hashlink::LruCache<FileStamp, bool>>,
    #[cfg(test)]
    reads: std::sync::atomic::AtomicUsize,
}

impl Default for FolderProbes {
    fn default() -> Self {
        Self {
            #[cfg(unix)]
            entries: std::sync::Mutex::new(hashlink::LruCache::new(65536)),
            #[cfg(test)]
            reads: Default::default(),
        }
    }
}

impl FolderProbes {
    fn probe(&self, path: &Path, reuse: bool) -> Result<Option<fs::Metadata>> {
        let (mut file, meta) = open_image(path)?;
        #[cfg(unix)]
        let key = {
            use std::os::unix::fs::MetadataExt;
            FileStamp {
                dev: meta.dev(),
                ino: meta.ino(),
                ctime: (meta.ctime(), meta.ctime_nsec()),
                mtime: (meta.mtime(), meta.mtime_nsec()),
                size: meta.len(),
            }
        };
        #[cfg(unix)]
        let entries = || {
            self.entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        #[cfg(unix)]
        if reuse && let Some(&is_page) = entries().get(&key) {
            return Ok(is_page.then_some(meta));
        }
        #[cfg(not(unix))]
        let _ = reuse;
        // 锁外读盘：冷文件的四字节读取可能触发整个文件系统记录的回源。
        #[cfg(test)]
        self.reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let is_page = read_non_zip_head(path, &mut file, &meta, &mut [0; 4])?.is_some();
        #[cfg(unix)]
        entries().insert(key, is_page);
        Ok(is_page.then_some(meta))
    }

    /// 扫描时始终重新读头，同时为翻页验源预热。
    pub fn scan_zip_magic(&self, path: &Path) -> Result<bool> {
        Ok(self.probe(path, false)?.is_none())
    }

    /// 每次仍按现有目录成员和各页元数据核算原有摘要。
    pub fn identity(&self, path: &Path) -> Result<Identity> {
        identity_with(path, |p| self.probe(p, true))
    }
}

fn unix_nanos(t: SystemTime) -> i128 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(e) => i128::try_from(e.as_nanos()).unwrap_or(i128::MAX),
        Err(b) => i128::try_from(b.duration().as_nanos()).map_or(i128::MIN, |n| -n),
    }
}

/// 把 [`SystemTime`] 向下取整为 Unix 秒，支持 1970 年前时间戳且单调不减。
pub fn unix_seconds(time: SystemTime) -> i64 {
    let s = unix_nanos(time).div_euclid(1_000_000_000);
    s.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn feed_name(h: &mut blake3::Hasher, name: &str) {
    h.update(&(name.len() as u64).to_le_bytes());
    h.update(name.as_bytes());
}

pub fn identity(path: impl AsRef<Path>) -> Result<Identity> {
    identity_with(path.as_ref(), |p| {
        Ok(open_non_zip(p, &mut [0; 4])?.map(|(_, meta, _)| meta))
    })
}

fn identity_with(
    path: &Path,
    mut probe: impl FnMut(&Path) -> Result<Option<fs::Metadata>>,
) -> Result<Identity> {
    let meta = fs::metadata(path)?;
    let own = meta.modified()?;
    if !meta.is_dir() {
        return Ok(Identity {
            size: meta.len(),
            modified: unix_seconds(own),
            newest: own,
        });
    }
    let (mut size, mut newest, mut h) = (0, own, blake3::Hasher::new());
    let mut child = path.to_path_buf();
    h.update(&unix_nanos(own).to_le_bytes());
    for name in candidate_names(path)? {
        child.push(&name);
        let opened = probe(&child)?;
        child.pop();
        let Some(meta) = opened else {
            continue;
        };
        let m = meta.modified()?;
        size += meta.len();
        newest = newest.max(m);
        feed_name(&mut h, &name);
        h.update(&meta.len().to_le_bytes());
        h.update(&unix_nanos(m).to_le_bytes());
    }
    let modified = i64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().unwrap());
    Ok(Identity {
        size,
        modified,
        newest,
    })
}

fn scan_folder(dir: &Path, need_pages: bool, need_quick: bool) -> Result<FolderInspection> {
    let mut quick = blake3::Hasher::new();
    quick.update(b"shuku-folder-v2");
    let (mut pages, mut broken) = (Vec::new(), Vec::new());
    let cap = [HEADER_BUF_LEN, QUICK_SAMPLE_LEN][usize::from(need_quick)];
    let (mut child, mut buf) = (dir.to_path_buf(), vec![0_u8; cap]);
    for name in candidate_names(dir)? {
        child.push(&name);
        let opened = open_non_zip(&child, &mut buf)?;
        child.pop();
        let Some((mut file, meta, n)) = opened else {
            continue;
        };
        let size = meta.len();
        if need_pages && size > MAX_PAGE_SIZE {
            return Err(corrupt(name, "图片超过单页大小上限"));
        }
        let full = n as u64 == size;
        let fast = need_pages.then(|| probe_head(&buf[..n], full));
        let fast_anim = need_pages.then(|| probe_animated_prefix(&buf[..n], full));
        if need_quick {
            feed_name(&mut quick, &name);
            quick.update(quick_hash_from_head(&mut file, size, &mut buf)?.as_bytes());
        }
        if let Some(fast) = fast {
            let dims = match fast {
                Err(_) if !full => {
                    file.rewind()?;
                    probe_seekable(&mut file)?
                }
                res => res,
            };
            let animated = if dims.is_ok() {
                match fast_anim.unwrap_or(AnimProbe::Static) {
                    AnimProbe::Animated => true,
                    AnimProbe::Static | AnimProbe::NeedMoreHeader => false,
                    AnimProbe::NeedMorePng(off) => {
                        probe_png_chunks(&mut file, 0, size, off).unwrap_or(false)
                    }
                }
            } else {
                false
            };
            let (width, height) = dims.unwrap_or_else(|reason| {
                broken.push(BrokenPage {
                    entry_name: name.clone(),
                    reason,
                });
                (0, 0)
            });
            pages.push(Page {
                entry_name: name,
                data_offset: 0,
                compressed_size: size,
                size,
                method: CompressionMethod::Stored,
                width,
                height,
                animated,
            });
        }
    }
    let quick_hash = if need_quick {
        quick.finalize().to_hex().to_string()
    } else {
        String::new()
    };
    Ok(FolderInspection {
        quick_hash,
        pages,
        broken,
    })
}

pub fn list_folder_pages_with_broken(
    dir: impl AsRef<Path>,
) -> Result<(Vec<Page>, Vec<BrokenPage>)> {
    let i = scan_folder(dir.as_ref(), true, false)?;
    Ok((i.pages, i.broken))
}

pub fn inspect_folder(dir: impl AsRef<Path>) -> Result<FolderInspection> {
    scan_folder(dir.as_ref(), true, true)
}

pub fn folder_quick_hash(dir: impl AsRef<Path>) -> Result<String> {
    Ok(scan_folder(dir.as_ref(), false, true)?.quick_hash)
}

pub fn folder_content_hash(dir: impl AsRef<Path>) -> Result<String> {
    Ok(hash_folder_full(dir.as_ref(), false)?.0)
}

/// 单遍流式计算文件夹完整指纹与可选每页 SHA-256（复用 64 KiB 缓冲，O(1) 内存）。
pub(super) fn hash_folder_full(dir: &Path, need_pages: bool) -> Result<(String, Vec<[u8; 32]>)> {
    let (content, named) = hash_folder_ordered(dir, need_pages)?;
    Ok((content, named.into_iter().map(|(_, d)| d).collect()))
}

pub(super) type OrderedFolderHashes = (String, Vec<(String, [u8; 32])>);

/// 按自然页序计算文件夹内各页的 `(entry_name, sha256)` 与整体内容哈希。
pub(super) fn hash_folder_ordered(dir: &Path, need_pages: bool) -> Result<OrderedFolderHashes> {
    let mut content = blake3::Hasher::new();
    content.update(b"shuku-folder-v1");
    let (mut digests, mut child, mut buf) =
        (Vec::new(), dir.to_path_buf(), vec![0_u8; QUICK_SAMPLE_LEN]);
    for name in candidate_names(dir)? {
        child.push(&name);
        let opened = open_non_zip(&child, &mut buf[..4])?;
        child.pop();
        let Some((file, meta, n)) = opened else {
            continue;
        };
        let size = meta.len();
        if need_pages && size > MAX_PAGE_SIZE {
            return Err(corrupt(name, "图片超过单页大小上限"));
        }
        feed_name(&mut content, &name);
        content.update(&size.to_le_bytes());
        content.update(&buf[..n]);
        let mut sha = need_pages.then(Sha256::new);
        if let Some(s) = &mut sha {
            s.update(&buf[..n]);
        }
        hash_stream(
            file,
            &name,
            size - n as u64,
            &mut buf,
            Some(&mut content),
            sha.as_mut(),
            None,
        )?;
        if let Some(s) = sha {
            digests.push((name, s.finalize().into()));
        }
    }
    Ok((content.finalize().to_hex().to_string(), digests))
}

/// 流式计算文件夹单页的原始字节 SHA-256（不整页载入内存，拒绝符号链接与路径穿越）。
pub(super) fn hash_folder_page_with_sink(
    dir: &Path,
    page: &Page,
    sink: &mut dyn FnMut(&[u8]),
) -> Result<[u8; 32]> {
    let name = &page.entry_name;
    let mut c = Path::new(name).components();
    let ok = matches!((c.next(), c.next()), (Some(std::path::Component::Normal(p)), None) if p == name.as_str());
    if !ok || page.size > MAX_PAGE_SIZE {
        return Err(corrupt(name, "文件夹页面无效或超过上限"));
    }
    let (file, meta) = open_image(&dir.join(name))?;
    if meta.len() != page.size {
        return Err(corrupt(name, "图片大小与清单不符"));
    }
    let mut buf = vec![0_u8; QUICK_SAMPLE_LEN];
    let mut sha = Sha256::new();
    crate::fingerprint::hash_stream_sink(
        file,
        name,
        page.size,
        &mut buf,
        None,
        Some(&mut sha),
        None,
        Some(sink),
    )?;
    Ok(sha.finalize().into())
}

pub(crate) fn probe_folder_page_animated(dir: &Path, page: &Page) -> Result<bool> {
    let name = &page.entry_name;
    let mut c = Path::new(name).components();
    let ok = matches!((c.next(), c.next()), (Some(std::path::Component::Normal(p)), None) if p == name.as_str());
    if !ok || page.size > MAX_PAGE_SIZE {
        return Err(corrupt(name, "文件夹页面无效或超过上限"));
    }
    let (mut file, meta) = open_image(&dir.join(name))?;
    if meta.len() != page.size {
        return Err(corrupt(name, "图片大小与清单不符"));
    }
    let mut head = [0_u8; HEADER_BUF_LEN];
    let cap = HEADER_BUF_LEN.min(page.size as usize);
    let n = read_up_to(&mut file, &mut head[..cap])?;
    if n < cap {
        return Err(corrupt(name, "图片大小与清单不符"));
    }
    let full = n as u64 == page.size;
    match probe_animated_prefix(&head[..n], full) {
        AnimProbe::Animated => Ok(true),
        AnimProbe::Static | AnimProbe::NeedMoreHeader => Ok(false),
        AnimProbe::NeedMorePng(off) => Ok(probe_png_chunks(&mut file, 0, page.size, off)?),
    }
}

pub(crate) fn read_folder_page(dir: &Path, page: &Page) -> Result<Vec<u8>> {
    let name = &page.entry_name;
    let mut c = Path::new(name).components();
    let ok = matches!((c.next(), c.next()), (Some(std::path::Component::Normal(p)), None) if p == name.as_str());
    if !ok || page.size > MAX_PAGE_SIZE {
        return Err(corrupt(name, "文件夹页面无效或超过上限"));
    }
    let (file, meta) = open_image(&dir.join(name))?;
    if meta.len() != page.size {
        return Err(corrupt(name, "图片大小与清单不符"));
    }
    let mut bytes = Vec::with_capacity(page.size.min(4 * 1024 * 1024) as usize);
    if file
        .take(page.size.saturating_add(1))
        .read_to_end(&mut bytes)? as u64
        != page.size
    {
        return Err(corrupt(name, "图片大小与清单不符"));
    }
    Ok(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn repeated_verification_reads_only_new_or_changed_headers() {
        let dir = tempfile::tempdir().unwrap();
        let book = dir.path();
        let probes = FolderProbes::default();
        for i in 0..191 {
            let page = book.join(format!("{i}.png"));
            fs::write(&page, b"page").unwrap();
            assert!(!probes.scan_zip_magic(&page).unwrap());
        }
        let disguised = book.join("cover.jpg");
        fs::write(&disguised, b"PK\x03\x04").unwrap();
        assert!(probes.scan_zip_magic(&disguised).unwrap());
        let before = identity(book).unwrap();
        for _ in 0..3 {
            assert_eq!(probes.identity(book).unwrap(), before);
        }
        assert_eq!(probes.reads.load(Ordering::Relaxed), 192);

        // 大小和 mtime 都没变，但换了 inode，不能沿用旧魔数。
        let replacement = book.join("tmp");
        fs::write(&replacement, b"page").unwrap();
        File::open(&replacement)
            .unwrap()
            .set_modified(disguised.metadata().unwrap().modified().unwrap())
            .unwrap();
        fs::rename(replacement, disguised).unwrap();
        let after = probes.identity(book).unwrap();
        assert_eq!(after.size, before.size + 4);
        assert_eq!(after, identity(book).unwrap());
        assert_eq!(probes.reads.load(Ordering::Relaxed), 193);
    }
}
