//! 一个书库条目可以从几份逐字节相同的 ZIP 读取。目录书不参与文件副本合并。

use crate::{App, Error, Result, ValidJson, edit::conflict, files};
use axum::{Json, extract::State};
use serde::Deserialize;
use shuku_store::Archive;
use std::{
    collections::HashSet,
    io::{Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// 已通过副本与文件类型校验的打开句柄，供下载接口在同一 FD 上取元数据并流式读取。
pub(crate) struct OpenedDownload {
    pub(crate) name: String,
    pub(crate) file: std::fs::File,
    pub(crate) metadata: std::fs::Metadata,
}

impl App {
    /// 打开并校验可用于下载的单一文件句柄，消除校验与二次按路径打开之间的 TOCTOU。
    pub(crate) fn open_download_file(&self, book: &Archive) -> Result<OpenedDownload> {
        if book.copies.is_empty() {
            let path = self.0.config.content_dir.join(&book.metadata.path);
            let mut file = match open_no_follow(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(Error::not_found());
                }
                Err(error) if error.kind() == std::io::ErrorKind::IsADirectory => {
                    return Err(dir_download_error());
                }
                Err(error) if is_symlink_open_error(&error) => {
                    return Err(conflict("归档文件已变化或无法确认，请重新扫描"));
                }
                Err(error) => return Err(error.into()),
            };
            let metadata = file.metadata()?;
            if metadata.is_dir() {
                return Err(dir_download_error());
            }
            if !metadata.is_file() || metadata.len() != book.metadata.file_size {
                return Err(conflict("归档文件已变化或无法确认，请重新扫描"));
            }
            let cur_stamp = file_stamp(&metadata)?;
            let mtime_ok = shuku_archive::unix_seconds(metadata.modified()?) == book.metadata.mtime;
            let fast_ok = match book.copy_stamp {
                Some(stamp) => cur_stamp == stamp && mtime_ok,
                None => {
                    if mtime_ok
                        && shuku_archive::quick_hash_file(&mut file)? == book.metadata.quick_hash
                        && file
                            .metadata()
                            .ok()
                            .and_then(|m| file_stamp(&m).ok())
                            .is_some_and(|s| s == cur_stamp)
                    {
                        file.seek(SeekFrom::Start(0))?;
                        true
                    } else {
                        false
                    }
                }
            };
            if fast_ok {
                return Ok(OpenedDownload {
                    name: book.metadata.path.clone(),
                    file,
                    metadata,
                });
            }
            if let Some(hash) = &book.metadata.content_hash
                && let Ok(actual) = shuku_archive::content_hash_file(&mut file)
                && actual == *hash
                && file
                    .metadata()
                    .ok()
                    .and_then(|m| file_stamp(&m).ok())
                    .is_some_and(|cur| cur == cur_stamp)
            {
                file.seek(SeekFrom::Start(0))?;
                return Ok(OpenedDownload {
                    name: book.metadata.path.clone(),
                    file,
                    metadata,
                });
            }
            return Err(conflict("归档文件已变化或无法确认，请重新扫描"));
        }
        let mut changed = false;
        let mut recheck = Vec::new();
        for (name, _, stamp) in book.file_paths() {
            let path = self.0.config.content_dir.join(name);
            match open_no_follow(&path) {
                Ok(file) => {
                    let meta = file.metadata()?;
                    let cur_stamp = if meta.is_file() {
                        Some(file_stamp(&meta)?)
                    } else {
                        None
                    };
                    if meta.is_file()
                        && meta.len() == book.metadata.file_size
                        && cur_stamp.is_some()
                        && cur_stamp == stamp
                    {
                        return Ok(OpenedDownload {
                            name: name.to_owned(),
                            file,
                            metadata: meta,
                        });
                    }
                    changed = true;
                    if let Some(cur_stamp) = cur_stamp
                        && meta.len() == book.metadata.file_size
                    {
                        recheck.push((name, file, meta, cur_stamp));
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {}
                Err(e) => {
                    tracing::debug!(error = %e, path = %path.display(), "不能读取副本");
                    changed = true;
                }
            }
        }
        if let Some(hash) = &book.metadata.content_hash {
            for (name, mut file, meta, stamp) in recheck {
                if let Ok(actual) = shuku_archive::content_hash_file(&mut file)
                    && actual == *hash
                    && file
                        .metadata()
                        .ok()
                        .and_then(|m| file_stamp(&m).ok())
                        .is_some_and(|cur| cur == stamp)
                {
                    file.seek(SeekFrom::Start(0))?;
                    return Ok(OpenedDownload {
                        name: name.to_owned(),
                        file,
                        metadata: meta,
                    });
                }
            }
        }
        if changed {
            return Err(conflict("副本文件已变化或无法确认，请重新扫描"));
        }
        Err(Error::not_found())
    }
    pub(crate) fn source_file<'a>(&self, book: &'a Archive) -> Result<(&'a str, i64)> {
        let primary = (book.metadata.path.as_str(), book.metadata.mtime);
        if book.copies.is_empty() {
            return Ok(primary);
        }
        let (mut changed, mut recheck) = (false, Vec::new());
        for (name, mtime, stamp) in book.file_paths() {
            let path = self.0.config.content_dir.join(name);
            match path.symlink_metadata() {
                Ok(m)
                    if m.is_file()
                        && m.len() == book.metadata.file_size
                        && Some(file_stamp(&m)?) == stamp =>
                {
                    return Ok((name, mtime));
                }
                Ok(m) => {
                    changed = true;
                    if m.is_file() && m.len() == book.metadata.file_size {
                        recheck.push(name);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {}
                Err(e) => {
                    tracing::debug!(error = %e, path = %path.display(), "不能读取副本");
                    changed = true;
                }
            }
        }
        if let Some(hash) = &book.metadata.content_hash {
            for name in recheck {
                if let Ok(Some((mtime, _))) =
                    matching_file(&self.0.config.content_dir.join(name), book, None, hash)
                {
                    return Ok((name, mtime));
                }
            }
        }
        if changed {
            return Err(conflict("副本文件已变化或无法确认，请重新扫描"));
        }
        Ok(primary)
    }

    /// unlink 会改变同一 inode 上所有硬链接的 ctime。只在写事务外复核一次完整指纹，
    /// 无法确认的路径保留旧标识，交给后续扫描处理。
    #[cfg(unix)]
    pub(crate) fn surviving_links<'a>(
        &self,
        book: &'a Archive,
        removed: &std::fs::Metadata,
    ) -> Vec<(&'a str, Option<i64>, i64)> {
        use std::os::unix::fs::MetadataExt;
        let mut links = Vec::new();
        let Some(hash) = book.metadata.content_hash.as_deref() else {
            return links;
        };
        if removed.nlink() <= 1 {
            return links;
        }
        let mut verified = None;
        for (name, mtime, old) in book.file_paths() {
            let path = self.0.config.content_dir.join(name);
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if (meta.dev(), meta.ino()) != (removed.dev(), removed.ino()) {
                continue;
            }
            if let Ok(Some((current, stamp))) = matching_file(&path, book, verified, hash)
                && current == mtime
            {
                verified = Some(stamp);
                if old != verified {
                    links.push((name, old, stamp));
                }
            }
        }
        links
    }

    pub(crate) fn reconcile_copies(
        &self,
        files: &mut Vec<PathBuf>,
        folders: &std::collections::BTreeSet<PathBuf>,
        report: &mut crate::ScanReport,
    ) -> Result<(HashSet<i64>, bool)> {
        let reader = self.reader()?;
        let books = reader.books_with_copies()?;
        let (mut unknown, mut changed) = (HashSet::new(), false);
        if books.is_empty() {
            return Ok((unknown, false));
        }
        let walked: HashSet<_> = files.iter().map(PathBuf::as_path).collect();
        let mut skip = HashSet::new();
        let root = &self.0.config.content_dir;
        for id in books {
            let book = reader.archive(id)?.ok_or_else(Error::not_found)?;
            let hash = book
                .metadata
                .content_hash
                .as_deref()
                .ok_or_else(|| Error::File("副本记录缺少完整指纹".into()))?;
            let (mut retained, mut detached, mut updated) = (Vec::new(), Vec::new(), Vec::new());
            for (name, mtime, stamp) in &book.copies {
                let path = root.join(name);
                if !walked.contains(path.as_path()) {
                    if folders.contains(&path) {
                        detached.push(name.as_str());
                    } else if !matches!(files::try_exists(&path), Ok(false)) {
                        unknown.insert(id);
                    }
                    continue;
                }
                match matching_file(&path, &book, *stamp, hash) {
                    Ok(Some((cur, cur_stamp))) => {
                        if cur != *mtime || *stamp != Some(cur_stamp) {
                            updated.push((name.as_str(), cur, Some(cur_stamp)));
                        }
                        retained.push((name.as_str(), cur, Some(cur_stamp)));
                        skip.insert(path);
                    }
                    Ok(None) => detached.push(name.as_str()),
                    Err(e) => {
                        self.scan_file_failed(&path, &e, report);
                        unknown.insert(id);
                        skip.insert(path);
                    }
                }
            }
            let primary = root.join(&book.metadata.path);
            let (mut promote, mut primary_time, mut keep_old) = (None, None, false);
            let replacement = || {
                retained.first().copied().or_else(|| {
                    book.copies
                        .iter()
                        .find(|(n, ..)| !detached.contains(&n.as_str()))
                        .map(|(n, t, s)| (n.as_str(), *t, *s))
                })
            };
            if walked.contains(primary.as_path()) {
                match matching_file(&primary, &book, book.copy_stamp, hash) {
                    Ok(Some((t, s))) if t != book.metadata.mtime || Some(s) != book.copy_stamp => {
                        primary_time = Some((t, s));
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => promote = replacement(),
                    Err(e) => {
                        self.scan_file_failed(&primary, &e, report);
                        unknown.insert(id);
                        skip.insert(primary.clone());
                    }
                }
            } else if folders.contains(&primary) {
                promote = replacement();
            } else if matches!(files::try_exists(&primary), Ok(false)) {
                promote = retained.first().copied();
                keep_old = true;
            }
            if !updated.is_empty()
                || !detached.is_empty()
                || promote.is_some()
                || primary_time.is_some()
            {
                changed = true;
                self.write(|w| {
                    for name in detached {
                        w.remove_copy(id, name)?;
                    }
                    for (name, t, stamp) in updated {
                        w.record_copy(id, name, t, stamp)?;
                    }
                    if let Some((t, stamp)) = primary_time {
                        w.set_primary_file(id, &book.metadata.path, t, Some(stamp))?;
                    }
                    if let Some((name, t, stamp)) = promote {
                        w.set_primary_file(id, name, t, stamp)?;
                        if book.missing && retained.is_empty() {
                            w.set_missing(id, true)?;
                        }
                        skip.remove(&root.join(name));
                        if keep_old {
                            w.record_copy(
                                id,
                                &book.metadata.path,
                                book.metadata.mtime,
                                book.copy_stamp,
                            )?;
                        }
                    }
                    Ok(())
                })?;
            }
        }
        files.retain(|p| !skip.contains(p));
        Ok((unknown, changed))
    }

    pub(crate) fn group_hashed_copies(&self) -> Result<()> {
        let _scan = self.0.scan_lock.lock().map_err(|_| Error::Lock)?;
        let pairs = self.reader()?.automatic_copy_pairs()?;
        let mut changed = false;
        for (keep, other) in pairs {
            if self.0.stopping.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            match self.merge_verified_copies(keep, &[other], None) {
                Ok(()) => changed = true,
                Err(Error::Http { status, .. }) if status == axum::http::StatusCode::CONFLICT => {}
                Err(error) => {
                    if changed {
                        self.listing_changed();
                    }
                    return Err(error);
                }
            }
        }
        if changed {
            self.refresh_blocking()?;
        }
        Ok(())
    }

    fn merge_verified_copies(
        &self,
        keep: i64,
        others: &[i64],
        expected: Option<&str>,
    ) -> Result<()> {
        let reader = self.reader()?;
        let target = reader.archive(keep)?.ok_or_else(Error::not_found)?;
        let hash = target
            .metadata
            .content_hash
            .as_deref()
            .ok_or_else(|| conflict("尚未计算完整指纹"))?;
        if expected.is_some_and(|e| e != hash) {
            return Err(conflict("文件指纹已经变化，请刷新预览"));
        }
        if others.is_empty() || others.contains(&keep) {
            return Err(Error::bad_request("请选择不同的归档"));
        }
        let mut available = None;
        let mut verify = |book: &Archive| -> Result<Option<i64>> {
            if book.metadata.content_hash.as_deref() != Some(hash)
                || book.metadata.quick_hash != target.metadata.quick_hash
            {
                return Err(conflict("完整指纹不一致，不能合并"));
            }
            let is_folder = match reader.pages(book.id)?.first() {
                Some(p) => p.data_offset == 0,
                None => {
                    book.copy_stamp.is_none()
                        && self.0.config.content_dir.join(&book.metadata.path).is_dir()
                }
            };
            if is_folder {
                return Err(conflict("目录书不按文件副本合并"));
            }
            let mut primary_stamp = None;
            for (name, mtime, known_stamp) in book.file_paths() {
                let path = self.0.config.content_dir.join(name);
                if !files::try_exists(&path)? {
                    continue;
                }
                let Some((verified_time, stamp)) = matching_file(&path, book, known_stamp, hash)?
                else {
                    return Err(conflict("文件内容已变化，请重新扫描"));
                };
                if verified_time != mtime {
                    return Err(conflict("文件修改时间已变化，请重新扫描"));
                }
                available.get_or_insert_with(|| (name.to_owned(), mtime, stamp));
                if name == book.metadata.path {
                    primary_stamp = Some(stamp);
                }
            }
            Ok(primary_stamp)
        };
        let target_stamp = verify(&target)?;
        let mut checked = Vec::new();
        for &id in others {
            let book = reader.archive(id)?.ok_or_else(Error::not_found)?;
            checked.push((id, verify(&book)?));
        }
        if available.is_none() {
            self.content_mounted()?;
        }
        self.write(|w| {
            for (other, stamp) in checked {
                if !w.merge_copy(keep, other, hash, target_stamp, stamp, expected.is_none())? {
                    return Err(conflict("归档已变化，请刷新后再合并"));
                }
            }
            w.set_missing(keep, available.is_none())?;
            if let Some((name, t, stamp)) = available
                && name != target.metadata.path
            {
                w.set_primary_file(keep, &name, t, Some(stamp))?;
                w.record_copy(
                    keep,
                    &target.metadata.path,
                    target.metadata.mtime,
                    target_stamp,
                )?;
            }
            Ok(())
        })
    }
}

#[cfg(unix)]
pub(crate) fn file_stamp(metadata: &std::fs::Metadata) -> Result<i64> {
    use std::os::unix::fs::MetadataExt;
    Ok(metadata
        .ctime()
        .wrapping_mul(1_000_000_000)
        .wrapping_add(metadata.ctime_nsec()))
}

#[cfg(not(unix))]
pub(crate) fn file_stamp(metadata: &std::fs::Metadata) -> Result<i64> {
    let modified = metadata.modified()?;
    let nanos = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i64,
        Err(e) => -(e.duration().as_nanos() as i64),
    };
    Ok(nanos)
}

fn dir_download_error() -> Error {
    Error::Http {
        status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        message: "这本书是散放图片的文件夹，没有原文件可以下载".into(),
    }
}

fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

fn is_symlink_open_error(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        let _ = error;
        false
    }
}

fn matching_file(
    path: &Path,
    book: &Archive,
    previous: Option<i64>,
    hash: &str,
) -> Result<Option<(i64, i64)>> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() != book.metadata.file_size {
        return Ok(None);
    }
    let stamp = file_stamp(&meta)?;
    if previous != Some(stamp) {
        if shuku_archive::content_hash(path)? != hash {
            return Ok(None);
        }
        if file_stamp(&path.symlink_metadata()?)? != stamp {
            return Err(Error::File("核对副本期间文件发生变化".into()));
        }
    }
    Ok(Some((shuku_archive::unix_seconds(meta.modified()?), stamp)))
}

#[derive(Deserialize)]
pub(crate) struct MergeRequest {
    keep: i64,
    others: Vec<i64>,
    hash: String,
}

pub(crate) async fn merge(
    State(app): State<App>,
    ValidJson(req): ValidJson<MergeRequest>,
) -> Result<Json<serde_json::Value>> {
    app.blocking(move |app| {
        let _scan = app.0.scan_lock.lock().map_err(|_| Error::Lock)?;
        app.merge_verified_copies(req.keep, &req.others, Some(&req.hash))?;
        app.refresh_blocking()?;
        Ok(Json(serde_json::json!({"id": req.keep})))
    })
    .await
}

pub(crate) async fn redirect_old_link(
    State(app): State<App>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response> {
    use axum::{
        http::{Method, StatusCode},
        response::{IntoResponse, Redirect},
    };
    if !matches!(*request.method(), Method::GET | Method::HEAD)
        || !request.uri().path().starts_with("/api/archives/")
    {
        return Ok(next.run(request).await);
    }
    let uri = request.uri().clone();
    let response = next.run(request).await;
    if response.status() != StatusCode::NOT_FOUND {
        return Ok(response);
    }
    let rest = &uri.path()["/api/archives/".len()..];
    let (old, suffix) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let Ok(id) = old.parse::<i64>() else {
        return Ok(response);
    };
    let (id, query) = if suffix == "/thumbnail" || suffix.starts_with("/pages/") {
        let Some((id, hash, old, current)) = app
            .blocking(move |app| Ok(app.reader()?.redirected_image(id)?))
            .await?
        else {
            return Ok(response);
        };
        let mut params: Vec<(String, String)> =
            serde_urlencoded::from_str(uri.query().unwrap_or_default())
                .map_err(Error::bad_request)?;
        let Some((_, v)) = params.iter_mut().find(|(k, _)| k == "v") else {
            return Ok(response);
        };
        if *v != crate::images::version(&hash, old) {
            return Ok(response);
        }
        *v = crate::images::version(&hash, current).into_owned();
        let query = serde_urlencoded::to_string(params).map_err(Error::bad_request)?;
        (id, format!("?{query}"))
    } else {
        let Some(id) = app
            .blocking(move |app| Ok(app.reader()?.redirected_archive(id)?))
            .await?
        else {
            return Ok(response);
        };
        (id, uri.query().map(|q| format!("?{q}")).unwrap_or_default())
    };
    Ok(Redirect::temporary(&format!("/api/archives/{id}{suffix}{query}")).into_response())
}
