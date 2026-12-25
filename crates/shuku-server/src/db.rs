//! 唯一的写连接、只读连接池，以及把进度上报和指纹补算合并提交的写队列。

use crate::{
    Error, Result,
    snapshot::{ProgressUpdates, Snapshots},
};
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
use tokio::sync::oneshot;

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

    /// Pool-independent monotonic version stamp across internal and external SQLite commits.
    pub(crate) fn monotonic_version(&self) -> Result<i64> {
        let s = self.stamp()?;
        let combined = s.write_gen.saturating_add(s.data_version.max(0) as u64);
        Ok(combined.min(i64::MAX as u64) as i64)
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

    fn checkpoint_final(&self) -> Result<()> {
        let store = self.store.lock().map_err(|_| Error::Lock)?;
        let mut wal = self.wal.lock().map_err(|_| Error::Lock)?;
        if !wal.dirty {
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
    MarkPageAnimated(MarkPageAnimatedRequest),
    FlushAndStop,
}

pub(crate) struct MarkPageAnimatedRequest {
    pub(crate) archive_id: i64,
    pub(crate) page_index: usize,
    pub(crate) expected_quick_hash: String,
    pub(crate) expected_image_revision: i64,
    pub(crate) expected_content_hash: Option<String>,
}

pub(crate) struct ProgressRequest {
    pub(crate) id: i64,
    pub(crate) page: u32,
    pub(crate) client_time: i64,
    pub(crate) last_page_time: Option<i64>,
    pub(crate) reply: oneshot::Sender<Result<ProgressReply>>,
}

pub(crate) struct ProgressReply {
    id: i64,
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
    snapshots: Arc<Snapshots>,
) -> Result<(SyncSender<Request>, std::thread::JoinHandle<()>)> {
    let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
    let handle = std::thread::Builder::new()
        .name("shuku-writer".into())
        .spawn(move || run_writer(&database, &receiver, &snapshots))?;
    Ok((sender, handle))
}

pub(crate) fn queue_stopped() -> Error {
    Error::Write("写队列已停止".into())
}

fn run_writer(database: &Database, receiver: &Receiver<Request>, snapshots: &Snapshots) {
    let mut pending = Vec::new();
    let mut last_commit: Option<Instant> = None;
    loop {
        let due = last_commit.map_or(Duration::ZERO, |last| {
            COMMIT_INTERVAL.saturating_sub(last.elapsed())
        });
        let wait = if pending.is_empty() { IDLE_POLL } else { due };
        let mut stopping = false;
        match receiver.recv_timeout(wait) {
            Ok(Request::FlushAndStop) => stopping = true,
            Ok(request) => pending.push(request),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => stopping = true,
        }
        // 有界攒批：防止 `pending` 在两次提交之间被无界掏空通道撑爆，满批立即提交。
        while pending.len() < QUEUE_CAPACITY {
            match receiver.try_recv() {
                Ok(Request::FlushAndStop) => stopping = true,
                Ok(request) => pending.push(request),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    stopping = true;
                    break;
                }
            }
        }
        if stopping {
            loop {
                if !pending.is_empty() {
                    commit(database, std::mem::take(&mut pending), snapshots);
                }
                while pending.len() < QUEUE_CAPACITY {
                    match receiver.try_recv() {
                        Ok(Request::FlushAndStop) => {}
                        Ok(request) => pending.push(request),
                        Err(_) => break,
                    }
                }
                if pending.is_empty() {
                    break;
                }
            }
            if let Err(error) = database.checkpoint_final() {
                tracing::error!(%error, "退出前 checkpoint 失败");
            }
            return;
        }
        if !pending.is_empty()
            && (pending.len() >= QUEUE_CAPACITY
                || last_commit.is_none_or(|last| last.elapsed() >= COMMIT_INTERVAL))
        {
            commit(database, std::mem::take(&mut pending), snapshots);
            last_commit = Some(Instant::now());
        }
        if let Err(error) = database.checkpoint_if_due() {
            tracing::error!(%error, "checkpoint 失败");
        }
    }
}

fn commit(database: &Database, requests: Vec<Request>, snapshots: &Snapshots) {
    if requests.is_empty() {
        return;
    }
    let (mut progress, mut hashes, mut animated_marks) = (Vec::new(), Vec::new(), Vec::new());
    for request in requests {
        match request {
            Request::Progress(r) => progress.push(r),
            Request::ContentHash(r) => hashes.push(r),
            Request::MarkPageAnimated(r) => animated_marks.push(r),
            Request::FlushAndStop => {}
        }
    }
    let commit = |writer: &mut Writer<'_>, updates: &mut ProgressUpdates| -> Result<_> {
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
        for r in &animated_marks {
            if let Err(error) = writer.savepoint(|w| {
                w.mark_page_animated(
                    r.archive_id,
                    r.page_index,
                    &r.expected_quick_hash,
                    r.expected_image_revision,
                    r.expected_content_hash.as_deref(),
                )
            })? {
                tracing::warn!(
                    archive_id = r.archive_id,
                    page_index = r.page_index,
                    %error,
                    "回写动图页面位图失败"
                );
            }
        }
        for reply in p.iter().flatten().filter(|r| r.accepted) {
            if let Some(progress) = &reply.progress {
                updates.rows.insert(reply.id, progress.clone());
            }
        }
        Ok((p, h))
    };
    let outcomes = if progress.is_empty() {
        database.write(|w| commit(w, &mut ProgressUpdates::default()))
    } else {
        snapshots.write_progress(database, commit)
    };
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
    for (req, out) in progress.into_iter().zip(p_out) {
        let _ = req.reply.send(out);
    }
    for (req, out) in hashes.into_iter().zip(h_out) {
        let _ = req.reply.send(out);
    }
}

fn write_progress(writer: &mut Writer<'_>, request: &ProgressRequest) -> Result<ProgressReply> {
    let id = writer.progress_archive_id(request.id)?;
    if request.page >= writer.page_count(id)? {
        return Err(Error::bad_request("page 超出归档页数"));
    }
    let reached_end = if let Some(time) = request.last_page_time {
        if time > request.client_time {
            return Err(Error::bad_request("到达末页的时刻不能晚于此次翻页"));
        }
        writer
            .progress(id)?
            .is_none_or(|prev| prev.client_time < time)
    } else {
        false
    };
    let accepted = writer.write_progress(id, request.page, request.client_time)?;
    if accepted && reached_end {
        writer.set_finished(id, true)?;
    }
    let progress = writer.progress(id)?;
    Ok(ProgressReply {
        id,
        accepted,
        progress,
    })
}

#[cfg(test)]
mod tests {
    use super::Database;

    #[tokio::test]
    async fn one_commit_publishes_only_the_final_accepted_position_per_book() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shuku.sqlite");
        let db = Database::open(&path).unwrap();
        shuku_store::open_connection(&path).unwrap().execute_batch(
            "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
             VALUES(1,'book.cbz','book','',1,1,'q',4,1,1);"
        ).unwrap();
        let first =
            crate::snapshot::Snapshot::load(&db.reader().unwrap(), db.stamp().unwrap()).unwrap();
        let since = first.reading_revision;
        let snapshots = super::Snapshots::new(first.clone());
        let reports = [(3, 100), (0, 200), (7, 300), (1, 150)].map(|(page, client_time)| {
            let (reply, _rx) = tokio::sync::oneshot::channel();
            super::Request::Progress(super::ProgressRequest {
                id: 1,
                page,
                client_time,
                last_page_time: None,
                reply,
            })
        });
        super::commit(&db, reports.into(), &snapshots);
        let next = snapshots.wait_for_change(since).await.unwrap();
        assert_eq!(next.reading_revision, since + 1);
        assert!(first.item(1).unwrap().progress.is_none());
        assert_eq!(first.progress_sets().new_count, 1);
        assert_eq!(next.progress_sets().new_count, 0);
        let p = next.item(1).unwrap().progress.unwrap();
        assert_eq!((p.page, p.client_time, p.finished), (0, 200, true));
        assert_eq!(next.recently_read(100, false, false).len(), 1);
        assert!(std::sync::Arc::ptr_eq(&first.index, &next.index));
    }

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

    #[tokio::test]
    async fn shutdown_flushes_pending_writes_and_checkpoints_wal() {
        let root = tempfile::tempdir().unwrap();
        let content_dir = root.path().join("content");
        let data_dir = root.path().join("data");
        std::fs::create_dir(&content_dir).unwrap();
        let config = crate::Config {
            content_dir,
            data_dir: data_dir.clone(),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        let app = crate::App::open(config).await.unwrap();
        let db_path = data_dir.join("shuku.sqlite");
        shuku_store::open_connection(&db_path)
            .unwrap()
            .execute_batch(
                "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
                 VALUES(1,'book.cbz','book','',1,1,'q',4,1,1);",
            )
            .unwrap();
        app.refresh().await.unwrap();

        // First progress write triggers immediate commit (last_commit = Some(now)).
        let (tx1, rx1) = tokio::sync::oneshot::channel();
        app.enqueue(super::Request::Progress(super::ProgressRequest {
            id: 1,
            page: 1,
            client_time: 100,
            last_page_time: None,
            reply: tx1,
        }))
        .unwrap();
        assert!(rx1.await.unwrap().unwrap().accepted);

        // Second progress write lands inside the 1s COMMIT_INTERVAL batch window.
        // Calling shutdown() must flush it immediately and checkpoint WAL even while an App clone lives.
        let extra_clone = app.clone();
        let (tx2, rx2) = tokio::sync::oneshot::channel();
        app.enqueue(super::Request::Progress(super::ProgressRequest {
            id: 1,
            page: 3,
            client_time: 200,
            last_page_time: Some(200),
            reply: tx2,
        }))
        .unwrap();

        app.shutdown().await;
        // Shutdown must be idempotent.
        app.shutdown().await;

        let reply2 = rx2.await.unwrap().unwrap();
        assert!(reply2.accepted);
        assert_eq!(reply2.progress.as_ref().map(|p| p.page), Some(3));
        assert!(!app.0.database.wal.lock().unwrap().dirty);

        // Reopen a fresh connection and verify the buffered write persisted cleanly on disk.
        let reader = shuku_store::Reader::open(&db_path).unwrap();
        let progress = reader.archive(1).unwrap().unwrap().progress.unwrap();
        assert_eq!(
            (progress.page, progress.client_time, progress.finished),
            (3, 200, true)
        );
        drop(extra_clone);
    }

    #[tokio::test]
    async fn write_queue_saturation_flushes_at_capacity_without_dropping_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sat.sqlite");
        let db = std::sync::Arc::new(Database::open(&path).unwrap());
        shuku_store::open_connection(&path)
            .unwrap()
            .execute_batch(
                "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
                 VALUES(1,'book.cbz','book','',1,1,'q',2000,1,1);",
            )
            .unwrap();
        let first =
            crate::snapshot::Snapshot::load(&db.reader().unwrap(), db.stamp().unwrap()).unwrap();
        let snapshots = std::sync::Arc::new(super::Snapshots::new(first));
        let (tx, handle) = super::spawn_writer(db.clone(), snapshots.clone()).unwrap();

        // Trigger initial immediate commit so subsequent sends enter the 1s COMMIT_INTERVAL window.
        let (r0, rx0) = tokio::sync::oneshot::channel();
        tx.send(super::Request::Progress(super::ProgressRequest {
            id: 1,
            page: 0,
            client_time: 1,
            last_page_time: None,
            reply: r0,
        }))
        .unwrap();
        assert!(rx0.await.unwrap().unwrap().accepted);

        // Push QUEUE_CAPACITY + 64 requests (> sync_channel capacity 1024) from a dedicated thread
        // to exercise INV-V2 bounded backpressure and full-batch immediate flush.
        let total = super::QUEUE_CAPACITY + 64;
        let tx_bg = tx.clone();
        let receivers = tokio::task::spawn_blocking(move || {
            let mut rxs = Vec::with_capacity(total);
            for i in 1..=total {
                let (reply, rx) = tokio::sync::oneshot::channel();
                tx_bg
                    .send(super::Request::Progress(super::ProgressRequest {
                        id: 1,
                        page: i as u32,
                        client_time: (i + 1) as i64,
                        last_page_time: None,
                        reply,
                    }))
                    .unwrap();
                rxs.push(rx);
            }
            rxs
        })
        .await
        .unwrap();

        // Flush tail cleanly and verify every single request received an Ok reply.
        tx.send(super::Request::FlushAndStop).unwrap();
        tokio::task::spawn_blocking(move || handle.join().unwrap())
            .await
            .unwrap();
        for rx in receivers {
            assert!(rx.await.unwrap().unwrap().accepted);
        }
        let persisted = db
            .reader()
            .unwrap()
            .archive(1)
            .unwrap()
            .unwrap()
            .progress
            .unwrap();
        assert_eq!(persisted.page, total as u32);
        assert_eq!(persisted.client_time, (total + 1) as i64);
    }
}
