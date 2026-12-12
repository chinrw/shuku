//! 唯一的写连接、只读连接池，以及把进度上报和指纹补算合并提交的写队列。

use crate::{Error, Result};
use shuku_store::{PooledReader, Progress, Reader, ReaderPool, ScanEntry, Store, Writer};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, oneshot};

const COMMIT_INTERVAL: Duration = Duration::from_secs(1);
const QUEUE_CAPACITY: usize = 1024;
const CHECKPOINT_IDLE: Duration = Duration::from_secs(2);
const CHECKPOINT_MAX_DELAY: Duration = Duration::from_secs(30);
const IDLE_POLL: Duration = Duration::from_secs(1);

/// 数据库版本戳：结合进程内写代数与固定只读连接的 `PRAGMA data_version`。
/// 严禁对主库或 `-shm` 裸 `File::open/close`（Unix 关闭同 inode 任一 fd 会释放本进程 POSIX 文件锁）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct DbStamp {
    write_gen: u64,
    data_version: i64,
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// 仅调用 `stat(2)` 读取字节大小，绝不打开文件描述符。
fn file_len(path: &Path) -> Result<u64> {
    match std::fs::metadata(path) {
        Ok(m) => Ok(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e.into()),
    }
}

pub(crate) struct Database {
    path: PathBuf,
    store: Mutex<Store>,
    /// 长期持有的只读观测连接，仅用于查询 `PRAGMA data_version` 感知其他连接提交。
    observer: Mutex<Reader>,
    readers: ReaderPool,
    wal: Mutex<Wal>,
    write_gen: AtomicU64,
}

struct Wal {
    dirty: bool,
    last_write: Instant,
    last_checkpoint: Instant,
}

impl Database {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let store = Store::open(path)?;
        store.disable_auto_checkpoint()?;
        let observer = Reader::open(path)?;
        let now = Instant::now();
        Ok(Self {
            path: path.to_path_buf(),
            store: Mutex::new(store),
            observer: Mutex::new(observer),
            readers: ReaderPool::new(path),
            wal: Mutex::new(Wal {
                dirty: false,
                last_write: now,
                last_checkpoint: now,
            }),
            write_gen: AtomicU64::new(0),
        })
    }

    pub(crate) fn stamp(&self) -> Result<DbStamp> {
        let write_gen = self.write_gen.load(Ordering::Acquire);
        let data_version = self
            .observer
            .lock()
            .map_err(|_| Error::Lock)?
            .data_version()?;
        Ok(DbStamp {
            write_gen,
            data_version,
        })
    }

    pub(crate) fn storage_bytes(&self) -> Result<(u64, u64)> {
        Ok((
            file_len(&self.path)?,
            file_len(&sidecar(&self.path, "-wal"))?,
        ))
    }

    pub(crate) fn reader(&self) -> Result<PooledReader<'_>> {
        Ok(self.readers.get()?)
    }

    pub(crate) fn write<T>(&self, work: impl FnOnce(&mut Writer<'_>) -> Result<T>) -> Result<T> {
        let mut store = self.store.lock().map_err(|_| Error::Lock)?;
        let before = store.total_changes();
        let value = store.write(work)?;
        // 事务内可能只做了查询（例如番外尚无正篇），无需使快照失效或推迟 checkpoint。
        if store.total_changes() == before {
            return Ok(value);
        }
        self.write_gen.fetch_add(1, Ordering::Release);
        let mut wal = self.wal.lock().map_err(|_| Error::Lock)?;
        wal.dirty = true;
        wal.last_write = Instant::now();
        Ok(value)
    }

    fn checkpoint_if_due(&self) -> Result<()> {
        if !self.wal.lock().map_err(|_| Error::Lock)?.is_due() {
            return Ok(());
        }
        let store = self.store.lock().map_err(|_| Error::Lock)?;
        let mut wal = self.wal.lock().map_err(|_| Error::Lock)?;
        if !wal.is_due() {
            return Ok(());
        }
        wal.dirty = !store.checkpoint()?;
        wal.last_checkpoint = Instant::now();
        Ok(())
    }
}

impl Wal {
    fn is_due(&self) -> bool {
        self.dirty
            && (self.last_write.elapsed() >= CHECKPOINT_IDLE
                || self.last_checkpoint.elapsed() >= CHECKPOINT_MAX_DELAY)
    }
}

pub(crate) enum Request {
    Progress(ProgressRequest),
    ContentHash(HashRequest),
}

pub(crate) struct ProgressRequest {
    pub(crate) id: i64,
    pub(crate) page: u32,
    pub(crate) client_time: i64,
    pub(crate) last_page_time: Option<i64>,
    pub(crate) reply: oneshot::Sender<Result<ProgressReply>>,
}

pub(crate) struct ProgressReply {
    pub(crate) accepted: bool,
    pub(crate) progress: Option<Progress>,
}

pub(crate) struct HashRequest {
    pub(crate) entry: ScanEntry,
    pub(crate) hash: String,
    pub(crate) page_fingerprint: Option<(usize, [u8; 32], Option<i64>)>,
    pub(crate) reply: mpsc::Sender<Result<bool>>,
}

pub(crate) fn spawn_writer(
    database: Arc<Database>,
    changed: Arc<Notify>,
) -> Result<SyncSender<Request>> {
    let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
    std::thread::Builder::new()
        .name("shuku-writer".into())
        .spawn(move || run_writer(&database, &receiver, &changed))?;
    Ok(sender)
}

pub(crate) fn queue_stopped() -> Error {
    Error::Write("写队列已停止".into())
}

fn run_writer(database: &Database, receiver: &Receiver<Request>, changed: &Notify) {
    let mut pending = Vec::new();
    let mut last_commit: Option<Instant> = None;
    loop {
        let due = last_commit.map_or(Duration::ZERO, |last| {
            COMMIT_INTERVAL.saturating_sub(last.elapsed())
        });
        let wait = if pending.is_empty() { IDLE_POLL } else { due };
        match receiver.recv_timeout(wait) {
            Ok(request) => pending.push(request),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                commit(database, std::mem::take(&mut pending), changed);
                return;
            }
        }
        // 有界攒批：防止 `pending` 在两次提交之间被无界掏空通道撑爆，满批立即提交。
        while pending.len() < QUEUE_CAPACITY {
            match receiver.try_recv() {
                Ok(request) => pending.push(request),
                Err(_) => break,
            }
        }
        if !pending.is_empty()
            && (pending.len() >= QUEUE_CAPACITY
                || last_commit.is_none_or(|last| last.elapsed() >= COMMIT_INTERVAL))
        {
            commit(database, std::mem::take(&mut pending), changed);
            last_commit = Some(Instant::now());
        }
        if let Err(error) = database.checkpoint_if_due() {
            tracing::error!(%error, "checkpoint 失败");
        }
    }
}

fn commit(database: &Database, requests: Vec<Request>, changed: &Notify) {
    if requests.is_empty() {
        return;
    }
    let (mut progress, mut hashes) = (Vec::new(), Vec::new());
    for request in requests {
        match request {
            Request::Progress(r) => progress.push(r),
            Request::ContentHash(r) => hashes.push(r),
        }
    }
    let outcomes = database.write(|writer| {
        let p = progress
            .iter()
            .map(|r| writer.savepoint(|w| write_progress(w, r)))
            .collect::<shuku_store::Result<Vec<_>>>()?;
        let h = hashes
            .iter()
            .map(|r| {
                writer.savepoint(|w| {
                    let written = w.set_content_hash(&r.entry, &r.hash)?;
                    if written
                        && let Some((count, sig, stamp)) = r.page_fingerprint
                        && let Some(book) = w.archive(r.entry.id)?
                        && count == book.page_count as usize
                    {
                        w.record_page_fingerprint(&book, &sig, stamp)?;
                    }
                    Ok(written)
                })
            })
            .collect::<shuku_store::Result<Vec<_>>>()?;
        Ok((p, h))
    });
    let (p_out, h_out) = match outcomes {
        Ok(outcomes) => outcomes,
        Err(error) => {
            tracing::error!(%error, "写队列提交失败");
            let msg = error.to_string();
            (
                (0..progress.len())
                    .map(|_| Err(Error::Write(msg.clone())))
                    .collect(),
                (0..hashes.len())
                    .map(|_| Err(Error::Write(msg.clone())))
                    .collect(),
            )
        }
    };
    if p_out.iter().any(|o| o.as_ref().is_ok_and(|r| r.accepted)) {
        changed.notify_one();
    }
    for (req, out) in progress.into_iter().zip(p_out) {
        let _ = req.reply.send(out);
    }
    for (req, out) in hashes.into_iter().zip(h_out) {
        let _ = req.reply.send(out);
    }
}

fn write_progress(writer: &mut Writer<'_>, request: &ProgressRequest) -> Result<ProgressReply> {
    let id = writer.progress_archive_id(request.id)?;
    let archive = writer.archive(id)?.ok_or_else(Error::not_found)?;
    if request.page >= archive.page_count {
        return Err(Error::bad_request("page 超出归档页数"));
    }
    if request
        .last_page_time
        .is_some_and(|time| time > request.client_time)
    {
        return Err(Error::bad_request("到达末页的时刻不能晚于此次翻页"));
    }
    let accepted = writer.write_progress(id, request.page, request.client_time)?;
    if accepted
        && request.last_page_time.is_some_and(|time| {
            archive
                .progress
                .as_ref()
                .is_none_or(|prev| prev.client_time < time)
        })
    {
        writer.set_finished(id, true)?;
    }
    let progress = writer.archive(id)?.ok_or_else(Error::not_found)?.progress;
    Ok(ProgressReply { accepted, progress })
}

#[cfg(test)]
mod tests {
    use super::Database;

    #[test]
    fn db_stamp_tracks_internal_and_external_commits_via_data_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shuku.sqlite");
        let db = Database::open(&path).unwrap();
        let s1 = db.stamp().unwrap();
        assert_eq!(s1, db.stamp().unwrap());

        db.write(|w| Ok(w.archive(1)?)).unwrap();
        assert_eq!(s1, db.stamp().unwrap());
        assert!(!db.wal.lock().unwrap().dirty);

        db.write(|w| Ok(w.set_setting("k", &"v1")?)).unwrap();
        let s2 = db.stamp().unwrap();
        assert_ne!(s1, s2);
        assert_eq!(s2, db.stamp().unwrap());

        let mut ext = shuku_store::Store::open(&path).unwrap();
        ext.write(|w| w.set_setting("k", &"v2")).unwrap();
        let s3 = db.stamp().unwrap();
        assert_ne!(s2, s3);
        assert_eq!(s3, db.stamp().unwrap());

        ext.write(|w| w.set_setting("k", &"v3")).unwrap();
        let s4 = db.stamp().unwrap();
        assert_ne!(s3, s4);
    }

    #[test]
    fn db_stamp_and_storage_bytes_preserve_cross_connection_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock.sqlite");
        let db = Database::open(&path).unwrap();
        let contender = shuku_store::open_connection(&path).unwrap();
        contender.busy_timeout(std::time::Duration::ZERO).unwrap();

        // 1) 在主库 write() 持有 BEGIN IMMEDIATE 写事务期间观测 DbStamp 与 storage_bytes()，
        // 独立连接尝试 BEGIN IMMEDIATE 必须仍报 DatabaseBusy，证明写锁未被释放。
        db.write(|w| {
            w.set_setting("k", &"inside")?;
            let _ = db.stamp()?;
            let _ = db.storage_bytes()?;
            let err = contender
                .execute_batch("BEGIN IMMEDIATE")
                .map_err(shuku_store::Error::from)
                .unwrap_err();
            assert!(err.is_busy(), "预期 SQLITE_BUSY，实际收到：{err}");
            Ok(())
        })
        .unwrap();

        // 2) 在外部独立连接持有 BEGIN IMMEDIATE 期间同样验证 DbStamp / storage_bytes 不破坏写锁。
        let holder = shuku_store::open_connection(&path).unwrap();
        let before = db.stamp().unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        holder
            .execute(
                "INSERT INTO setting (key, value) VALUES ('k', '\"ext\"')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [],
            )
            .unwrap();
        let _ = db.stamp().unwrap();
        let _ = db.storage_bytes().unwrap();
        let err = contender
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(shuku_store::Error::from)
            .unwrap_err();
        assert!(
            err.is_busy(),
            "外部事务期间预期 SQLITE_BUSY，实际收到：{err}"
        );
        holder.execute_batch("COMMIT").unwrap();
        assert_ne!(db.stamp().unwrap(), before);
    }
}
