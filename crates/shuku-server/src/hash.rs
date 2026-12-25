use crate::{App, Result, db};
use shuku_store::ScanEntry;
use std::{
    fs::File,
    io::ErrorKind,
    path::Path,
    sync::{atomic::Ordering, mpsc},
};

/// 每次从数据库取这么多本，取的时候不持有锁太久，也不把 30 万条一次读进内存。
const BATCH: usize = 256;

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct HashReport {
    pub hashed: usize,
    /// 文件不在了，或者自扫描以来变过，留给下次扫描后再算。
    pub skipped: usize,
    pub failed: usize,
}

struct ComputedHash {
    content_hash: String,
    page_fingerprint: Option<(usize, [u8; 32], Option<i64>)>,
}

impl App {
    /// 给还没有完整指纹的归档单遍补算整文件 BLAKE3 与页面指纹；结果经写队列合并提交。
    /// 调用 [`App::stop`] 后在当前文件算完时返回，下次从未算过的归档继续。
    pub async fn hash_contents(&self) -> Result<HashReport> {
        self.blocking(|app| app.hash_contents_blocking(false)).await
    }

    pub(crate) async fn hash_contents_claimed(&self) -> Result<HashReport> {
        self.blocking(|app| app.hash_contents_blocking(true)).await
    }

    fn hash_contents_blocking(&self, claimed: bool) -> Result<HashReport> {
        if !claimed {
            self.tasks(|t| {
                t.hash.pending += 1;
                t.hash.run.running = true;
            });
        }
        let _interrupted = crate::admin::FailOnUnwind::hash(self);
        let Ok(_hash) = self.0.hash_lock.lock() else {
            self.tasks(|t| t.hash.fail(&crate::Error::Lock));
            return Err(crate::Error::Lock);
        };
        self.tasks(|t| {
            t.hash.run.start();
            t.hash.total = 0;
        });
        let result = self
            .reader()
            .and_then(|r| Ok(r.unhashed_count()?))
            .and_then(|pending| {
                self.tasks(|t| t.hash.total = pending);
                self.hash_contents_running()
            });
        self.tasks(|t| t.hash.finish(&result));
        result
    }

    fn hash_contents_running(&self) -> Result<HashReport> {
        let mut report = HashReport::default();
        let (reply, replies) = mpsc::channel();
        let mut queued = 0;
        let mut after = 0;
        while !self.0.stopping.load(Ordering::Relaxed) {
            let batch = self.reader()?.missing_content_hashes(after, BATCH)?;
            let Some(last) = batch.last() else { break };
            after = last.id;
            for entry in batch {
                if self.0.stopping.load(Ordering::Relaxed) {
                    break;
                }
                let path = self.0.config.content_dir.join(&entry.path);
                match hash_unchanged(&path, &entry) {
                    Ok(Some(computed)) => {
                        self.enqueue(db::Request::ContentHash(db::HashRequest {
                            entry,
                            hash: computed.content_hash,
                            page_fingerprint: computed.page_fingerprint,
                            reply: reply.clone(),
                        }))?;
                        queued += 1;
                    }
                    Ok(None) => report.skipped += 1,
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "计算完整指纹失败");
                        report.failed += 1;
                    }
                }
            }
            for written in replies.try_iter() {
                count(&mut report, written?);
                queued -= 1;
            }
            self.tasks(|t| t.hash.run.report = report.clone());
        }
        drop(reply);
        for written in replies {
            count(&mut report, written?);
            queued -= 1;
        }
        if queued > 0 {
            return Err(db::queue_stopped());
        }
        if self.0.stopping.load(Ordering::Relaxed) {
            return Ok(report);
        }
        self.group_hashed_copies()?;
        self.backfill_page_fingerprints()?;
        tracing::info!(?report, "完整指纹计算结束");
        Ok(report)
    }
}

/// 写入时文件身份已经和算指纹时不同，说明期间扫描换了文件，算作跳过。
fn count(report: &mut HashReport, written: bool) {
    if written {
        report.hashed += 1;
    } else {
        report.skipped += 1;
    }
}

/// 在同一打开的句柄上核对元数据，单遍并行算出整文件 BLAKE3 与页面指纹。
fn hash_unchanged(path: &Path, entry: &ScanEntry) -> Result<Option<ComputedHash>> {
    if path.is_dir() {
        return hash_folder_unchanged(path, entry);
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let before = file.metadata()?;
    let stamp = crate::copies::file_stamp(&before)?;
    if before.len() != entry.file_size
        || shuku_archive::unix_seconds(before.modified()?) != entry.mtime
        || entry.copy_stamp.is_some_and(|known| known != stamp)
    {
        return Ok(None);
    }
    let computed = match shuku_archive::fingerprint_zip_file(&mut file, Some(&entry.quick_hash)) {
        Ok(Some(fp)) => ComputedHash {
            content_hash: fp.content_hash,
            page_fingerprint: Some((fp.page_count, fp.page_signature, Some(stamp))),
        },
        Ok(None) => return Ok(None),
        // ZIP 条目损坏时退回纯整文件指纹，让副本去重仍可工作。
        Err(error) if error.is_format_error() => {
            if shuku_archive::quick_hash_file(&mut file)? != entry.quick_hash {
                return Ok(None);
            }
            ComputedHash {
                content_hash: shuku_archive::content_hash_file(&mut file)?,
                page_fingerprint: None,
            }
        }
        Err(error) => return Err(error.into()),
    };
    let after = file.metadata()?;
    if after.len() != before.len()
        || after.modified()? != before.modified()?
        || crate::copies::file_stamp(&after)? != stamp
    {
        return Ok(None);
    }
    Ok(Some(computed))
}

fn hash_folder_unchanged(path: &Path, entry: &ScanEntry) -> Result<Option<ComputedHash>> {
    let identity = |path: &Path| -> Result<Option<(u64, i64)>> {
        match shuku_archive::identity(path) {
            Ok(identity) => Ok(Some((identity.size, identity.modified))),
            Err(shuku_archive::Error::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    };
    let before = identity(path)?;
    if before != Some((entry.file_size, entry.mtime)) {
        return Ok(None);
    }
    let Some(fp) = shuku_archive::fingerprint_folder(path, Some(&entry.quick_hash))? else {
        return Ok(None);
    };
    if identity(path)? != before {
        return Ok(None);
    }
    Ok(Some(ComputedHash {
        content_hash: fp.content_hash,
        page_fingerprint: Some((fp.page_count, fp.page_signature, None)),
    }))
}
