use crate::{App, Error, Result, from_archive_page};
use rayon::prelude::*;
use shuku_store::{ArchiveMetadata, Page, ScanEntry};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::File,
    path::Path,
    sync::atomic::Ordering,
};

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ScanReport {
    pub added: usize,
    pub updated: usize,
    pub moved: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub failed: usize,
    #[serde(skip)]
    pub(crate) archive_format_failures: usize,
}

struct Prepared {
    path: String,
    folder: bool,
    file_size: u64,
    mtime: i64,
    newest: i64,
    quick_hash: String,
    content_hash: Option<String>,
    copy_stamp: Option<i64>,
    pages: Vec<Page>,
    comicinfo: Option<shuku_metadata::Metadata>,
}

impl App {
    pub async fn scan(&self) -> Result<ScanReport> {
        self.blocking(|app| app.scan_blocking(false)).await
    }

    pub async fn scan_claimed(&self) -> Result<ScanReport> {
        self.blocking(|app| app.scan_blocking(true)).await
    }

    fn scan_blocking(&self, claimed: bool) -> Result<ScanReport> {
        if !claimed {
            self.tasks(|t| {
                t.scan.pending += 1;
                t.scan.run.running = true;
            });
        }
        let _interrupted = crate::admin::FailOnUnwind::scan(self);
        let Ok(_scan) = self.0.scan_lock.lock() else {
            self.tasks(|t| t.scan.fail(&Error::Lock));
            return Err(Error::Lock);
        };
        self.tasks(|t| t.scan.start());
        let result = self.scan_locked();
        self.tasks(|t| t.scan.finish(&result));
        result
    }

    pub(crate) fn scan_file_failed(&self, path: &Path, error: &Error, report: &mut ScanReport) {
        tracing::warn!(path = %path.display(), %error, "扫描文件失败");
        self.tasks(|t| {
            t.scan
                .issues
                .failed
                .push(issue(&self.0.config.content_dir, path, error))
        });
        report.failed += 1;
        if matches!(error, Error::Archive(e) if e.is_format_error()) {
            report.archive_format_failures += 1;
        }
    }

    fn scan_locked(&self) -> Result<ScanReport> {
        let content = &self.0.config.content_dir;
        if self.reader()?.has_archives()? {
            self.content_mounted()?;
        }
        let plugins = self.scan_plugins()?;
        let (mut files, mut folders, mut unreadable, mut unreadable_folders) = (
            Vec::new(),
            std::collections::BTreeSet::new(),
            Vec::new(),
            HashSet::new(),
        );
        let mut report = ScanReport::default();
        let settings = self.settings().scan.clone();
        let walk = walkdir::WalkDir::new(content)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !skipped_entry(&settings, e));
        let probes = &self.0.image_cache.folders;
        for entry in walk {
            match entry {
                Ok(entry) if entry.file_type().is_file() => match classify(&entry, probes) {
                    Ok(Kind::Archive) => files.push(entry.into_path()),
                    Ok(Kind::Image) if entry.depth() > 1 => {
                        if let Some(parent) = entry.path().parent() {
                            folders.insert(parent.to_path_buf());
                        }
                    }
                    Ok(Kind::Image | Kind::Other) => report.skipped += 1,
                    Err(error) => {
                        tracing::warn!(path = %entry.path().display(), %error, "无法读取内容目录中的文件");
                        self.tasks(|t| {
                            t.scan
                                .issues
                                .unreadable
                                .push(issue(content, entry.path(), &error))
                        });
                        unreadable_folders.insert(entry.path().to_path_buf());
                        if let Some(parent) = entry.path().parent()
                            && parent != content
                        {
                            unreadable_folders.insert(parent.to_path_buf());
                        }
                        report.failed += 1;
                    }
                },
                Ok(_) => {}
                Err(error) => match error.path() {
                    Some(path) if error.depth() > 0 => {
                        tracing::warn!(%error, "无法读取内容目录中的条目");
                        self.tasks(|t| t.scan.issues.unreadable.push(issue(content, path, &error)));
                        unreadable.push(path.to_path_buf());
                        // 子项读取失败（如不可搜索目录/DT_UNKNOWN）时同样保护其父散图书目录不被误标 missing。
                        if let Some(parent) = path.parent()
                            && parent != content
                        {
                            unreadable_folders.insert(parent.to_path_buf());
                        }
                        report.failed += 1;
                    }
                    _ => return Err(error.into()),
                },
            }
        }
        let (unknown_copies, mut any_change) =
            self.reconcile_copies(&mut files, &folders, &mut report)?;
        let entries = self.reader()?.scan_entries()?;
        let mut missing: HashMap<String, VecDeque<&ScanEntry>> = HashMap::new();
        {
            let reader = self.reader()?;
            for entry in &entries {
                let path = content.join(&entry.path);
                if unknown_copies.contains(&entry.id)
                    || unreadable.iter().any(|dir| path.starts_with(dir))
                    || unreadable_folders.contains(&path)
                    || record_excluded(&settings, &entry.path, || {
                        if let Ok(meta) = path.symlink_metadata() {
                            Ok(meta.is_file())
                        } else if entry.copy_stamp.is_some() {
                            Ok(true)
                        } else {
                            Ok(reader
                                .pages(entry.id)?
                                .first()
                                .is_none_or(|p| p.data_offset > 0))
                        }
                    })?
                {
                    continue;
                }
                match std::fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_file() || (meta.is_dir() && folders.contains(&path)) => {}
                    Ok(_) => missing
                        .entry(entry.quick_hash.clone())
                        .or_default()
                        .push_back(entry),
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        ) =>
                    {
                        missing
                            .entry(entry.quick_hash.clone())
                            .or_default()
                            .push_back(entry)
                    }
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "无法确认已入库的文件是否存在");
                        self.tasks(|t| t.scan.issues.failed.push(issue(content, &path, &error)));
                        report.failed += 1;
                    }
                }
            }
        }
        let existing: HashMap<_, _> = entries.iter().map(|e| (e.path.as_str(), e)).collect();
        let walked: HashMap<String, bool> = files
            .iter()
            .map(|p| (relative(content, p), false))
            .chain(folders.iter().map(|p| (relative(content, p), true)))
            .collect();
        let mut series_moves = crate::series::SeriesMove::track(
            missing
                .values()
                .flatten()
                .filter_map(|e| Some((e.series_id?, e.id))),
            &entries,
            &walked,
            settings.series_from_top_dir,
        );
        let mut deferred_series = HashSet::new();
        files.extend(folders);
        files.sort();
        self.tasks(|t| t.scan.total = files.len());
        for batch in files.chunks(64) {
            let prepared: Vec<_> = batch
                .par_iter()
                .map(|path| {
                    let rel = path
                        .strip_prefix(content)
                        .map_err(|e| Error::File(e.to_string()))?
                        .to_str()
                        .ok_or_else(|| {
                            Error::File(format!("路径不是 UTF-8：{}", path.display()))
                        })?;
                    prepare(path, rel, existing.get(rel).copied(), &plugins, &missing)
                })
                .collect();
            let mut saves = Vec::new();
            for (path, item) in batch.iter().zip(prepared) {
                match item {
                    Ok(Some(p)) => saves.push(p),
                    Ok(None) => report.unchanged += 1,
                    Err(e) => self.scan_file_failed(path, &e, &mut report),
                }
            }
            if saves.is_empty() {
                self.tasks(|t| t.scan.progress(batch.len(), &report));
                continue;
            }
            any_change = true;
            let queued = self.write(|writer| {
                let mut queued = false;
                let replace_title = plugins.replace_title(writer)?;
                for prepared in saves {
                    let prior = existing.get(prepared.path.as_str()).copied();
                    let existing_id = prior.map(|e| e.id);
                    let moved = existing_id
                        .is_none()
                        .then(|| {
                            missing.get_mut(&prepared.quick_hash).and_then(|c| {
                                let pos = c
                                    .iter()
                                    .position(|e| {
                                        e.content_hash.is_some()
                                            && e.content_hash == prepared.content_hash
                                    })
                                    .or_else(|| c.iter().position(|e| e.content_hash.is_none()))?;
                                c.remove(pos)
                            })
                        })
                        .flatten();
                    let previous = prior.or(moved);
                    let id = previous.map(|e| e.id);
                    let returned_unchanged = prior.is_some_and(|e| {
                        e.missing
                            && e.file_size == prepared.file_size
                            && e.mtime == prepared.mtime
                            && e.quick_hash == prepared.quick_hash
                            && e.content_hash == prepared.content_hash
                    });
                    let mut metadata = match id {
                        Some(id) => {
                            writer
                                .archive(id)?
                                .ok_or(shuku_store::Error::ArchiveNotFound(id))?
                                .metadata
                        }
                        None => new_metadata(&prepared)?,
                    };
                    let title = file_title(&prepared)?;
                    let detected =
                        crate::series::detect(&prepared.path, &title, settings.series_from_top_dir);
                    if let (Some(vol), Some(entry)) = (&detected, moved)
                        && let Some(m) = entry.series_id.and_then(|s| series_moves.get_mut(&s))
                        && m.locate(entry.id, vol.key.clone())
                    {
                        writer.move_series(entry.id, &vol.key)?;
                    }
                    let detected = match detected {
                        Some(vol)
                            if !deferred_series.contains(&vol.key) && !vol.joinable(writer)? =>
                        {
                            None
                        }
                        d => d,
                    };
                    let existing_path_series = match &detected {
                        Some(vol) if id.is_none() => writer.series_key_exists(&vol.key)?,
                        _ => false,
                    };
                    let follows_path = existing_path_series
                        || detected
                            .as_ref()
                            .is_some_and(|v| deferred_series.contains(&v.key));
                    let comicinfo = prepared
                        .comicinfo
                        .as_ref()
                        .and_then(|m| m.volume.clone())
                        .filter(|_| id.is_none() && !follows_path)
                        .map(crate::series::from_comicinfo);
                    if id.is_none()
                        && comicinfo.is_none()
                        && let Some(t) = detected.as_ref().and_then(|v| v.title.clone())
                    {
                        metadata.title = t;
                    }
                    metadata.path = prepared.path;
                    metadata.file_size = prepared.file_size;
                    metadata.mtime = prepared.mtime;
                    metadata.quick_hash = prepared.quick_hash;
                    metadata.content_hash = prepared.content_hash;
                    let path = metadata.path.clone();
                    let saved = writer.save_archive(id, &metadata, &prepared.pages)?;
                    if previous.is_some_and(|e| e.missing) {
                        writer.set_missing(saved, false)?;
                    }
                    if prepared.copy_stamp.is_some()
                        || prior.is_some_and(|e| e.copy_stamp.is_some())
                    {
                        writer.set_copy_stamp(saved, prepared.copy_stamp)?;
                    }
                    // 只有真正新入库的书（`id.is_none()`）才认领 `lrr_pending`，移动旧书不能覆盖已有元数据。
                    let from_lrr = id.is_none() && writer.apply_lrr_pending(saved, &path)?;
                    let fresh = id.is_none() && !from_lrr;
                    if id.is_none()
                        && let Some(vol) = if fresh {
                            comicinfo.or(detected)
                        } else {
                            detected
                        }
                    {
                        if !series_moves.is_empty()
                            && !existing_path_series
                            && !vol.key.starts_with('/')
                        {
                            deferred_series.insert(vol.key);
                        } else {
                            writer.set_series(saved, &vol.key, &vol.series, vol.volume)?;
                        }
                    }
                    if fresh && !prepared.folder {
                        writer.allow_auto_copy(saved)?;
                    }
                    if fresh {
                        if let Some(edit) =
                            plugins.edit_for_new(&path, &title, prepared.comicinfo, replace_title)
                        {
                            edit.apply_with_source_evidence(
                                writer,
                                saved,
                                shuku_store::SourceEvidenceKind::MetadataFetch,
                                "provider:local",
                            )?;
                        }
                        for provider in plugins.queued_providers() {
                            writer.queue_metadata(saved, provider)?;
                            queued = true;
                        }
                    }
                    if moved.is_some() {
                        report.moved += 1;
                    } else if returned_unchanged {
                        report.unchanged += 1;
                    } else if existing_id.is_some() {
                        report.updated += 1;
                    } else {
                        report.added += 1;
                    }
                }
                Ok(queued)
            })?;
            self.listing_changed();
            if queued {
                self.metadata_queued();
            }
            self.tasks(|t| t.scan.progress(batch.len(), &report));
            #[cfg(test)]
            if let Some(hook) = self
                .0
                .scan_batch_hook
                .lock()
                .map_err(|_| Error::Lock)?
                .as_mut()
            {
                hook();
            }
        }
        let assigned = self.assign_series(&walked, settings.series_from_top_dir)?;
        if assigned > 0 {
            any_change = true;
            tracing::info!(assigned, "已入库的书按路径认出了卷");
        }
        let gone: Vec<_> = missing
            .into_values()
            .flatten()
            .filter(|e| !e.missing)
            .collect();
        if !gone.is_empty() {
            any_change = true;
            self.content_mounted()?;
            self.write(|w| {
                for entry in gone {
                    w.set_missing(entry.id, true)?;
                }
                Ok(())
            })?;
        }
        if any_change
            || self.0.listing_changed.load(Ordering::Acquire)
            || self.snapshot().db_stamp() != self.0.database.stamp()?
        {
            self.refresh_blocking()?;
        }
        tracing::info!(?report, "扫描完成");
        Ok(report)
    }
}

fn excluded(s: &crate::settings::ScanSettings, name: &std::ffi::OsStr) -> bool {
    (name.as_encoded_bytes().starts_with(b".") && !s.scan_hidden)
        || name.to_str().is_some_and(|n| s.skips(n))
}

fn record_excluded(
    s: &crate::settings::ScanSettings,
    relative: &str,
    is_zip_file: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    let parts: Vec<_> = Path::new(relative).components().collect();
    let Some((last, parents)) = parts.split_last() else {
        return Ok(false);
    };
    if parents.iter().any(|c| excluded(s, c.as_os_str())) {
        return Ok(true);
    }
    let name = last.as_os_str();
    if name.to_str().is_some_and(shuku_archive::is_image) && is_zip_file()? {
        Ok(name.as_encoded_bytes().starts_with(b".") && !s.scan_hidden)
    } else {
        Ok(excluded(s, name))
    }
}

fn skipped_entry(s: &crate::settings::ScanSettings, entry: &walkdir::DirEntry) -> bool {
    let is_img = entry.file_type().is_file()
        && entry
            .file_name()
            .to_str()
            .is_some_and(shuku_archive::is_image);
    if is_img {
        entry.file_name().as_encoded_bytes().starts_with(b".") && !s.scan_hidden
    } else {
        excluded(s, entry.file_name())
    }
}

enum Kind {
    Archive,
    Image,
    Other,
}

fn classify(
    entry: &walkdir::DirEntry,
    probes: &shuku_archive::FolderProbes,
) -> shuku_archive::Result<Kind> {
    let Some(name) = entry.file_name().to_str() else {
        return Ok(Kind::Other);
    };
    if name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("cbz"))
    {
        return Ok(Kind::Archive);
    }
    if !shuku_archive::is_image(name) {
        return Ok(Kind::Other);
    }
    match probes.scan_zip_magic(entry.path()) {
        Ok(true) => Ok(Kind::Archive),
        Ok(false) => Ok(if name.starts_with('.') {
            Kind::Other
        } else {
            Kind::Image
        }),
        Err(shuku_archive::Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(Kind::Other)
        }
        Err(e) => Err(e),
    }
}

fn relative(content: &Path, path: &Path) -> String {
    path.strip_prefix(content)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn issue(content: &Path, path: &Path, error: &dyn std::fmt::Display) -> crate::admin::FileIssue {
    crate::admin::FileIssue {
        path: relative(content, path),
        error: error.to_string(),
    }
}

fn file_title(prepared: &Prepared) -> Result<String> {
    let path = Path::new(&prepared.path);
    let title = if prepared.folder {
        path.file_name()
    } else {
        path.file_stem()
    };
    Ok(title
        .ok_or_else(|| Error::File(prepared.path.clone()))?
        .to_string_lossy()
        .into_owned())
}

fn new_metadata(prepared: &Prepared) -> Result<ArchiveMetadata> {
    Ok(ArchiveMetadata {
        path: prepared.path.clone(),
        title: file_title(prepared)?,
        summary: String::new(),
        file_size: prepared.file_size,
        mtime: prepared.mtime,
        quick_hash: prepared.quick_hash.clone(),
        content_hash: None,
        date_added: prepared
            .newest
            .min(shuku_archive::unix_seconds(std::time::SystemTime::now())),
        source_url: None,
        is_new: true,
        lrr_id: None,
    })
}

fn prepare(
    path: &Path,
    relative: &str,
    existing: Option<&ScanEntry>,
    plugins: &crate::metadata::ScanPlugins,
    missing: &HashMap<String, VecDeque<&ScanEntry>>,
) -> Result<Option<Prepared>> {
    let meta = path.symlink_metadata()?;
    let folder = meta.is_dir();
    let changed_err = || Error::File(format!("扫描期间文件发生变化：{}", path.display()));
    let (file_size, mtime, newest, quick_hash, content_hash, copy_stamp, pages, broken, comicinfo) =
        if !folder {
            let (size, newest_t, stamp) = (
                meta.len(),
                meta.modified()?,
                crate::copies::file_stamp(&meta)?,
            );
            let modified = shuku_archive::unix_seconds(newest_t);
            if let Some(e) = existing
                && !e.missing
                && !e.rescan_required
                && e.file_size == size
                && e.mtime == modified
                && (e.copy_stamp.is_none() || Some(stamp) == e.copy_stamp)
            {
                return Ok(None);
            }
            let mut file = File::open(path)?;
            let copy_stamp = crate::copies::file_stamp(&file.metadata()?)?;
            let verify = |f: &File| -> Result<()> {
                let (now, on_disk) = (f.metadata()?, path.symlink_metadata()?);
                if now.len() != size
                    || shuku_archive::unix_seconds(now.modified()?) != modified
                    || crate::copies::file_stamp(&now)? != copy_stamp
                    || copy_stamp != stamp
                    || crate::copies::file_stamp(&on_disk)? != stamp
                {
                    return Err(changed_err());
                }
                Ok(())
            };
            verify(&file)?;
            let quick_hash = shuku_archive::quick_hash_file(&mut file)?;
            let named = (existing.is_none() && plugins.wants_comicinfo()).then_some((
                shuku_metadata::comicinfo::FILE_NAME,
                crate::metadata::COMICINFO_LIMIT,
            ));
            let res = shuku_archive::inspect_zip_file(&mut file, named);
            if res.as_ref().is_err_and(|e| e.is_format_error()) {
                verify(&file)?;
            }
            let insp = res?;
            let ch = verify_unchanged_content_hash(existing, missing, &quick_hash, || {
                Ok(shuku_archive::content_hash_file(&mut file)?)
            })?;
            verify(&file)?;
            let ci = insp
                .named_entry
                .and_then(|raw| plugins.parse_comicinfo(path, raw));
            (
                size,
                modified,
                shuku_archive::unix_seconds(newest_t),
                quick_hash,
                ch,
                Some(copy_stamp),
                insp.pages,
                insp.broken,
                ci,
            )
        } else {
            let before = shuku_archive::identity(path)?;
            if let Some(e) = existing
                && !e.missing
                && !e.rescan_required
                && e.file_size == before.size
                && e.mtime == before.modified
            {
                return Ok(None);
            }
            let verify = || {
                if shuku_archive::identity(path)? != before {
                    Err(changed_err())
                } else {
                    Ok(())
                }
            };
            let res = shuku_archive::inspect_folder(path);
            if res.as_ref().is_err_and(|e| e.is_format_error()) {
                verify()?;
            }
            let insp = res?;
            let ch = verify_unchanged_content_hash(existing, missing, &insp.quick_hash, || {
                Ok(shuku_archive::folder_content_hash(path)?)
            })?;
            let ci = existing
                .is_none()
                .then(|| plugins.comicinfo(path))
                .flatten();
            verify()?;
            (
                before.size,
                before.modified,
                shuku_archive::unix_seconds(before.newest),
                insp.quick_hash,
                ch,
                None,
                insp.pages,
                insp.broken,
                ci,
            )
        };
    for page in broken {
        tracing::warn!(path = %path.display(), entry = page.entry_name, reason = page.reason, "页面读不出尺寸，按坏页入库");
    }
    Ok(Some(Prepared {
        path: relative.into(),
        folder,
        file_size,
        mtime,
        newest,
        quick_hash,
        content_hash,
        copy_stamp,
        pages: pages.into_iter().map(from_archive_page).collect(),
        comicinfo,
    }))
}

fn verify_unchanged_content_hash(
    existing: Option<&ScanEntry>,
    missing: &HashMap<String, VecDeque<&ScanEntry>>,
    quick_hash: &str,
    compute: impl FnOnce() -> Result<String>,
) -> Result<Option<String>> {
    let needed = match existing {
        Some(e) => e.content_hash.is_some() && e.quick_hash == quick_hash,
        None => missing
            .get(quick_hash)
            .is_some_and(|q| q.iter().any(|e| e.content_hash.is_some())),
    };
    if !needed {
        return Ok(None);
    }
    let hash = compute()?;
    match existing {
        // An in-place archive whose bytes actually changed (despite an equal quick_hash)
        // clears content_hash so background hashing recomputes content_hash + page_fingerprint.
        Some(e) if !e.missing && e.content_hash.as_deref() != Some(hash.as_str()) => Ok(None),
        _ => Ok(Some(hash)),
    }
}

#[cfg(test)]
mod tests {
    use crate::{App, Config};
    use shuku_index::Query;
    use std::{
        io::{Cursor, Write},
        sync::mpsc,
        time::{Duration, Instant},
    };

    fn write_archive(path: &std::path::Path) {
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 6))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.start_file("1.png", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(png.get_ref()).unwrap();
        zip.finish().unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn search_shows_committed_batches_while_the_scan_is_still_running() {
        let root = tempfile::tempdir().unwrap();
        let config = Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        std::fs::create_dir(&config.content_dir).unwrap();
        for n in 0..65 {
            write_archive(&config.content_dir.join(format!("{n:03}.cbz")));
        }
        let app = App::open(config).await.unwrap();
        let (reached, first_batch) = mpsc::channel();
        let (release, resume) = mpsc::channel::<()>();
        let mut batches = 0;
        *app.0.scan_batch_hook.lock().unwrap() = Some(Box::new(move || {
            batches += 1;
            if batches == 1 {
                reached.send(()).unwrap();
                resume.recv().unwrap();
            }
        }));
        let scanning = tokio::spawn({
            let app = app.clone();
            async move { app.scan().await }
        });
        tokio::task::spawn_blocking(move || first_batch.recv_timeout(Duration::from_secs(10)))
            .await
            .unwrap()
            .expect("扫描没有提交第一批");
        let started = Instant::now();
        while app.index().search(&Query::default()).unwrap().total != 64 {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "扫描中途没有刷新"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!scanning.is_finished());
        release.send(()).unwrap();
        assert_eq!(scanning.await.unwrap().unwrap().added, 65);
        assert_eq!(app.index().search(&Query::default()).unwrap().total, 65);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unsearchable_folder_book_is_not_marked_missing_on_walkdir_child_error() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: `libc::geteuid` has no preconditions and always succeeds.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let config = Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        let book_dir = config.content_dir.join("folder_book");
        std::fs::create_dir_all(book_dir.join("sub")).unwrap();
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 6))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(book_dir.join("1.png"), png.get_ref()).unwrap();

        let app = App::open(config).await.unwrap();
        assert_eq!(app.scan().await.unwrap().added, 1);
        let id = app
            .reader()
            .unwrap()
            .find_by_path("folder_book")
            .unwrap()
            .unwrap();

        // 设为仅可读不可搜索（0o400）：WalkDir 能 readdir 但读子项元数据/类型报 EACCES。
        std::fs::set_permissions(&book_dir, std::fs::Permissions::from_mode(0o400)).unwrap();
        let report = app.scan().await.unwrap();
        std::fs::set_permissions(&book_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(report.failed > 0, "应记录子项不可读失败");
        assert_eq!(
            app.reader().unwrap().stats().unwrap().missing,
            0,
            "不可读散图书目录不得被标记为失踪"
        );
        assert!(!app.reader().unwrap().archive(id).unwrap().unwrap().missing);
    }

    #[tokio::test]
    async fn scan_task_pending_keeps_running_true_across_queued_scans() {
        let root = tempfile::tempdir().unwrap();
        let config = Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        std::fs::create_dir(&config.content_dir).unwrap();
        let app = App::open(config).await.unwrap();

        // Hold scan_lock on a helper thread while queuing two scans (one claimed, one unclaimed).
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let locker_app = app.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_app.0.scan_lock.lock().unwrap();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();

        assert!(app.claim_scan());
        assert!(
            !app.claim_scan(),
            "second claim must fail while pending > 0"
        );
        assert!(app.tasks(|t| t.scan.run.running && t.scan.pending == 1));

        let a1 = app.clone();
        let t1 = tokio::spawn(async move { a1.scan_claimed().await });
        let a2 = app.clone();
        let t2 = tokio::spawn(async move { a2.scan().await });

        let start = Instant::now();
        while app.tasks(|t| t.scan.pending) < 2 {
            assert!(start.elapsed() < Duration::from_secs(5));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(app.tasks(|t| t.scan.run.running && t.scan.pending == 2));

        // Simulate finishing one scan while another is still pending: running must remain true!
        app.tasks(|t| {
            t.scan.pending = 2;
            t.scan.finish(&Ok(super::ScanReport::default()));
            assert!(t.scan.run.running);
            assert_eq!(t.scan.pending, 1);
            assert!(t.scan.inventory().1.is_some());
            // Restore pending = 2 before releasing the two real tasks.
            t.scan.pending = 2;
        });

        release_tx.send(()).unwrap();
        locker.join().unwrap();
        t1.await.unwrap().unwrap();
        t2.await.unwrap().unwrap();
        assert!(app.tasks(|t| !t.scan.run.running && t.scan.pending == 0));
        assert!(app.tasks(|t| t.scan.inventory().1.is_none()));
        app.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dangling_and_live_symlinks_are_marked_missing_and_deletable() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let config = Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        std::fs::create_dir(&config.content_dir).unwrap();
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 6))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let make_cbz = |path: &std::path::Path| {
            let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
            z.start_file("1.png", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut z, png.get_ref()).unwrap();
            z.finish().unwrap();
        };
        let p_dangle = config.content_dir.join("dangle.cbz");
        let p_live = config.content_dir.join("live.cbz");
        let target_outside = root.path().join("outside.cbz");
        make_cbz(&p_dangle);
        make_cbz(&p_live);
        make_cbz(&target_outside);

        let app = App::open(config).await.unwrap();
        assert_eq!(app.scan().await.unwrap().added, 2);
        let id_dangle = app
            .reader()
            .unwrap()
            .find_by_path("dangle.cbz")
            .unwrap()
            .unwrap();
        let id_live = app
            .reader()
            .unwrap()
            .find_by_path("live.cbz")
            .unwrap()
            .unwrap();

        // Replace indexed archives with a dangling symlink and a live symlink.
        std::fs::remove_file(&p_dangle).unwrap();
        symlink(root.path().join("nonexistent.cbz"), &p_dangle).unwrap();
        std::fs::remove_file(&p_live).unwrap();
        symlink(&target_outside, &p_live).unwrap();

        app.scan().await.unwrap();
        assert!(
            app.reader()
                .unwrap()
                .archive(id_dangle)
                .unwrap()
                .unwrap()
                .missing
        );
        assert!(
            app.reader()
                .unwrap()
                .archive(id_live)
                .unwrap()
                .unwrap()
                .missing
        );

        // INV-V5: both missing symlink records must be cleanly deletable via delete_missing (not 409).
        let outcomes = app.delete_missing(&[id_dangle, id_live]).unwrap();
        assert_eq!(
            outcomes,
            vec![
                crate::edit::Deletion::Deleted,
                crate::edit::Deletion::Deleted
            ]
        );
        assert!(app.reader().unwrap().archive(id_dangle).unwrap().is_none());
        assert!(app.reader().unwrap().archive(id_live).unwrap().is_none());
        app.shutdown().await;
    }
}
