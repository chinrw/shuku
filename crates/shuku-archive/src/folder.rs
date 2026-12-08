//! 散放在文件夹里的图片当成一本书：文件夹直接包含的图片按自然序就是页面。

use std::{
    fs::{self, File},
    io::{BufReader, Read, Seek},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use sha2::{Digest, Sha256};

use crate::{
    BrokenPage, CompressionMethod, HEADER_BUF_LEN, MAX_PAGE_SIZE, Page, Result, corrupt,
    fingerprint::{QUICK_SAMPLE_LEN, hash_stream, quick_hash_from_head},
    is_image, is_zip_magic, probe_head, probe_seekable, read_up_to,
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

fn candidate_entries(dir: &Path) -> Result<Vec<(String, fs::DirEntry)>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        if let Ok(n) = e.file_name().into_string()
            && !n.starts_with('.')
            && is_image(&n)
            && e.file_type()?.is_file()
        {
            out.push((n, e));
        }
    }
    out.sort_by(|a, b| crate::page_order(&a.0, &b.0));
    Ok(out)
}

fn open_image(path: &Path) -> Result<File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NOFOLLOW);
    let file = opts.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(corrupt(path.display().to_string(), "不是普通文件"));
    }
    Ok(file)
}

fn open_non_zip(path: &Path, buf: &mut [u8], cap: usize) -> Result<Option<(File, u64, usize)>> {
    let mut file = open_image(path)?;
    let size = file.metadata()?.len();
    let want = size.min(cap as u64) as usize;
    let n = read_up_to(&mut file, &mut buf[..want])?;
    if n >= 4 && is_zip_magic(&buf[..4]) {
        return Ok(None);
    }
    if n != want {
        return Err(corrupt(path.display().to_string(), "图片大小与清单不符"));
    }
    Ok(Some((file, size, n)))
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
    let path = path.as_ref();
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
    let (mut child, mut magic) = (path.to_path_buf(), [0_u8; 4]);
    h.update(&unix_nanos(own).to_le_bytes());
    for (name, entry) in candidate_entries(path)? {
        let meta = entry.metadata()?;
        if meta.len() >= 4 {
            child.push(&name);
            let keep = open_non_zip(&child, &mut magic, 4)?.is_some();
            child.pop();
            if !keep {
                continue;
            }
        }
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
    for (name, _) in candidate_entries(dir)? {
        child.push(&name);
        let opened = open_non_zip(&child, &mut buf, cap)?;
        child.pop();
        let Some((mut file, size, n)) = opened else {
            continue;
        };
        if need_pages && size > MAX_PAGE_SIZE {
            return Err(corrupt(name, "图片超过单页大小上限"));
        }
        let full = n as u64 == size;
        let fast = need_pages.then(|| probe_head(&buf[..n], full));
        if need_quick {
            feed_name(&mut quick, &name);
            quick.update(quick_hash_from_head(&mut file, size, &mut buf)?.as_bytes());
        }
        if let Some(fast) = fast {
            let dims = match fast {
                Err(_) if !full => {
                    file.rewind()?;
                    probe_seekable(BufReader::with_capacity(HEADER_BUF_LEN, &mut file))?
                }
                res => res,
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
    let mut content = blake3::Hasher::new();
    content.update(b"shuku-folder-v1");
    let (mut digests, mut child, mut buf) =
        (Vec::new(), dir.to_path_buf(), vec![0_u8; QUICK_SAMPLE_LEN]);
    for (name, _) in candidate_entries(dir)? {
        child.push(&name);
        let opened = open_non_zip(&child, &mut buf, 4)?;
        child.pop();
        let Some((file, size, n)) = opened else {
            continue;
        };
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
            digests.push(s.finalize().into());
        }
    }
    Ok((content.finalize().to_hex().to_string(), digests))
}

pub(crate) fn read_folder_page(dir: &Path, page: &Page) -> Result<Vec<u8>> {
    let name = &page.entry_name;
    let mut c = Path::new(name).components();
    let ok = matches!((c.next(), c.next()), (Some(std::path::Component::Normal(p)), None) if p == name.as_str());
    if !ok || page.size > MAX_PAGE_SIZE {
        return Err(corrupt(name, "文件夹页面无效或超过上限"));
    }
    let file = open_image(&dir.join(name))?;
    if file.metadata()?.len() != page.size {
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
