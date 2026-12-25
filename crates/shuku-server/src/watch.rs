//! 监视内容目录：变化去抖后触发整体扫描与异步指纹补算。

use crate::{App, Inner, Result, lock};
use notify::{
    EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{AccessKind, AccessMode, ModifyKind, RenameMode},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;

pub const QUIET: Duration = Duration::from_secs(10);
pub const MAX_DELAY: Duration = Duration::from_secs(120);

struct Changes {
    signal: Notify,
    #[cfg(test)]
    waiting_for_scan: Notify,
    count: AtomicU64,
    last_ms: AtomicU64,
    epoch: Instant,
    stopped: AtomicBool,
    new_dirs: Mutex<Vec<PathBuf>>,
    rewatch: AtomicBool,
}

impl Changes {
    fn record(&self) {
        self.last_ms
            .store(self.epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Release);
        self.signal.notify_one();
    }
    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    fn since_last(&self) -> Duration {
        self.epoch
            .elapsed()
            .saturating_sub(Duration::from_millis(self.last_ms.load(Ordering::Relaxed)))
    }
}

pub struct ContentWatcher {
    changes: Arc<Changes>,
    scan_hidden: bool,
}

impl Drop for ContentWatcher {
    fn drop(&mut self) {
        self.changes.stopped.store(true, Ordering::Release);
        self.changes.signal.notify_one();
    }
}

impl App {
    pub fn sync_watcher(&self) {
        let mut watcher = lock(&self.0.watcher);
        let scan = self.settings().scan.clone();
        match (scan.watch, watcher.as_ref().map(|w| w.scan_hidden)) {
            (true, None) => {
                *watcher = self
                    .watch_content(QUIET, MAX_DELAY)
                    .inspect_err(|e| tracing::warn!(error = %e, "不监视内容目录"))
                    .ok();
            }
            (true, Some(hidden)) if hidden != scan.scan_hidden => {
                *watcher = None;
                *watcher = self
                    .watch_content(QUIET, MAX_DELAY)
                    .inspect_err(|e| tracing::warn!(error = %e, "重建内容目录监视失败"))
                    .ok();
            }
            (false, Some(_)) => {
                *watcher = None;
                tracing::info!("停止监视内容目录");
            }
            _ => {}
        }
    }

    pub fn watch_content(&self, quiet: Duration, max_delay: Duration) -> Result<ContentWatcher> {
        let changes = Arc::new(Changes {
            signal: Notify::new(),
            #[cfg(test)]
            waiting_for_scan: Notify::new(),
            count: AtomicU64::new(0),
            last_ms: AtomicU64::new(0),
            epoch: Instant::now(),
            stopped: AtomicBool::new(false),
            new_dirs: Mutex::new(Vec::new()),
            rewatch: AtomicBool::new(false),
        });
        let content = self.0.config.content_dir.clone();
        let (recorder, app) = (changes.clone(), Arc::downgrade(&self.0));
        let mut watcher = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| match event {
                Ok(event) => {
                    let Some(inner) = app.upgrade() else { return };
                    let scan_hidden = App(inner).settings().scan.scan_hidden;
                    if event.need_rescan() {
                        recorder.rewatch.store(true, Ordering::Release);
                    }
                    if adds_directory(&event) {
                        let dirs = event
                            .paths
                            .iter()
                            .filter(|p| {
                                (scan_hidden || !is_hidden(p, &content))
                                    && std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
                            })
                            .cloned();
                        lock(&recorder.new_dirs).extend(dirs);
                    }
                    if event.need_rescan() || is_change(&event, &content, scan_hidden) {
                        recorder.record();
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "监视内容目录出错");
                    recorder.rewatch.store(true, Ordering::Release);
                    recorder.record();
                }
            },
            notify::Config::default(),
        )
        .map_err(watch_error)?;
        let content = &self.0.config.content_dir;
        watcher
            .watch(content, RecursiveMode::NonRecursive)
            .map_err(watch_error)?;
        let scan_hidden = self.settings().scan.scan_hidden;
        watch_tree(&mut watcher, content, content, scan_hidden);
        tokio::spawn(Self::watch_loop(
            Arc::downgrade(&self.0),
            Arc::new(Mutex::new(watcher)),
            changes.clone(),
            scan_hidden,
            quiet,
            max_delay,
        ));
        tracing::info!(content = %content.display(), "开始监视内容目录");
        Ok(ContentWatcher {
            changes,
            scan_hidden,
        })
    }

    async fn watch_loop(
        app: Weak<Inner>,
        watcher: Arc<Mutex<RecommendedWatcher>>,
        changes: Arc<Changes>,
        mut watched_hidden: bool,
        quiet: Duration,
        max_delay: Duration,
    ) {
        let hashing = Arc::new(HashQueue::default());
        let mut handled = 0;
        loop {
            changes.signal.notified().await;
            if changes.is_stopped() {
                return;
            }
            if changes.count.load(Ordering::Acquire) == handled {
                continue;
            }
            let first = Instant::now();
            loop {
                let wait = quiet
                    .saturating_sub(changes.since_last())
                    .min(max_delay.saturating_sub(first.elapsed()));
                if wait.is_zero() || changes.is_stopped() {
                    break;
                }
                tokio::time::sleep(wait).await;
            }
            let Some(inner) = app.upgrade() else { return };
            let this = App(inner);
            if !this.wait_for_scan_claim(&changes, quiet).await {
                return;
            }
            // 先划定本轮事件边界再取新目录。等待扫描期间入队的目录也要注册，
            // 之后到达的事件则由下一轮处理。
            handled = changes.count.load(Ordering::Acquire);
            let scan_hidden = this.settings().scan.scan_hidden;
            if scan_hidden != watched_hidden {
                changes.rewatch.store(true, Ordering::Release);
                watched_hidden = scan_hidden;
            }
            this.add_watches(&watcher, &changes, scan_hidden).await;
            tracing::info!("内容目录有变化，开始扫描");
            if let Err(error) = this.scan_claimed().await {
                tracing::error!(%error, "扫描失败");
                continue;
            }
            hashing.request(&this);
        }
    }

    async fn add_watches(
        &self,
        watcher: &Arc<Mutex<RecommendedWatcher>>,
        changes: &Changes,
        scan_hidden: bool,
    ) {
        let content = self.0.config.content_dir.clone();
        let roots = if changes.rewatch.swap(false, Ordering::AcqRel) {
            vec![content.clone()]
        } else {
            std::mem::take(&mut *lock(&changes.new_dirs))
        };
        if roots.is_empty() {
            return;
        }
        let watcher = watcher.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || {
            let mut w = lock(&watcher);
            for root in roots {
                watch_tree(&mut w, &root, &content, scan_hidden);
            }
        })
        .await
        {
            tracing::error!(%error, "给新目录加监视失败");
        }
    }

    async fn wait_for_scan_claim(&self, changes: &Changes, retry: Duration) -> bool {
        loop {
            if changes.is_stopped() || self.0.stopping.load(Ordering::Relaxed) {
                return false;
            }
            if self.claim_scan() {
                return true;
            }
            #[cfg(test)]
            changes.waiting_for_scan.notify_one();
            tokio::time::sleep(retry).await;
        }
    }
}

/// 扫描后的指纹补算队列；状态统一受单把互斥锁保护，杜绝双标志重排丢唤醒。
#[derive(Default)]
struct HashQueue {
    state: Mutex<(bool, bool)>,
}

impl HashQueue {
    fn request(self: &Arc<Self>, app: &App) {
        {
            let mut s = lock(&self.state);
            s.1 = true;
            if s.0 {
                return;
            }
            s.0 = true;
        }
        let (queue, app) = (self.clone(), app.clone());
        tokio::spawn(async move {
            loop {
                {
                    let mut s = lock(&queue.state);
                    if !s.1 {
                        s.0 = false;
                        return;
                    }
                    s.1 = false;
                }
                if let Err(error) = app.hash_contents().await {
                    tracing::error!(%error, "计算完整指纹失败");
                }
            }
        });
    }
}

fn watch_tree(watcher: &mut RecommendedWatcher, root: &Path, content: &Path, scan_hidden: bool) {
    let walk = walkdir::WalkDir::new(root)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|e| scan_hidden || !is_hidden(e.path(), content));
    for entry in walk {
        match entry {
            Ok(e) if e.file_type().is_dir() => {
                if let Err(error) = watcher.watch(e.path(), RecursiveMode::NonRecursive) {
                    tracing::warn!(path = %e.path().display(), %error, "无法监视目录");
                }
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "无法列出内容目录里的子目录，不监视它"),
        }
    }
}

fn adds_directory(event: &notify::Event) -> bool {
    matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Modify(ModifyKind::Name(
                RenameMode::To | RenameMode::Both | RenameMode::Any
            ))
    )
}

fn watch_error(error: notify::Error) -> crate::Error {
    crate::Error::Config(format!("无法监视内容目录：{error}"))
}

fn is_change(event: &notify::Event, content: &Path, scan_hidden: bool) -> bool {
    let relevant = match event.kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        EventKind::Access(_) => false,
        EventKind::Create(_)
        | EventKind::Modify(_)
        | EventKind::Remove(_)
        | EventKind::Any
        | EventKind::Other => true,
    };
    relevant
        && (scan_hidden
            || event.paths.is_empty()
            || event.paths.iter().any(|p| !is_hidden(p, content)))
}

fn is_hidden(path: &Path, content: &Path) -> bool {
    path.strip_prefix(content).is_ok_and(|rel| {
        rel.components()
            .any(|p| p.as_os_str().to_string_lossy().starts_with('.'))
    })
}

#[cfg(test)]
mod tests {
    use crate::{App, Config};
    use std::time::Duration;
    use tower::ServiceExt;

    async fn temp_app() -> (tempfile::TempDir, App) {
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
        (root, app)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn directories_added_while_waiting_for_a_scan_are_watched() {
        let (_root, app) = temp_app().await;
        assert!(app.tasks(|t| t.scan.claim()));
        let quiet = Duration::from_millis(10);
        let watcher = app.watch_content(quiet, Duration::from_secs(1)).unwrap();
        let dir = app.0.config.content_dir.join("new");
        watcher.changes.record();
        tokio::time::timeout(Duration::from_secs(5), async {
            watcher.changes.waiting_for_scan.notified().await;
            std::fs::create_dir(&dir).unwrap();
            while watcher.changes.count.load(super::Ordering::Acquire) < 2 {
                tokio::time::sleep(quiet).await;
            }
            app.tasks(|t| t.scan.finish(&Ok(Default::default())));
            while !app.tasks(|t| t.scan.run.started_at.is_some() && !t.scan.run.running) {
                tokio::time::sleep(quiet).await;
            }
            // 只在新目录里加书，不靠上级目录的其它事件补扫。
            let mut empty_zip = [0; 22];
            empty_zip[..4].copy_from_slice(b"PK\x05\x06");
            std::fs::write(dir.join("book.cbz"), empty_zip).unwrap();
            while !app.reader().unwrap().has_archives().unwrap() {
                tokio::time::sleep(quiet).await;
            }
        })
        .await
        .expect("等待扫描期间创建的目录没有持续受到监视");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_the_watcher_while_it_waits_for_a_scan_starts_none() {
        let (_root, app) = temp_app().await;
        assert!(app.tasks(|t| t.scan.claim()));
        let quiet = Duration::from_millis(50);
        let watcher = app.watch_content(quiet, Duration::from_secs(1)).unwrap();
        std::fs::write(app.0.config.content_dir.join("a.cbz"), b"x").unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            watcher.changes.waiting_for_scan.notified(),
        )
        .await
        .expect("监视器没有尝试开始扫描");
        drop(watcher);
        app.tasks(|t| t.scan.finish(&Ok(Default::default())));
        tokio::time::sleep(quiet * 6).await;
        let resp = app
            .router()
            .oneshot(
                axum::http::Request::get("/api/admin/status")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()["scan"]["started_at"],
            serde_json::Value::Null
        );
        assert!(app.tasks(|t| t.scan.claim()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_scan_setting_turns_watching_on_and_off() {
        let (_root, app) = temp_app().await;
        let watching = |app: &App| app.0.watcher.lock().unwrap().is_some();
        assert!(!watching(&app));
        app.sync_watcher();
        assert!(watching(&app));
        app.update_settings(serde_json::from_str(r#"{"watch": false}"#).unwrap(), |a| {
            &mut a.scan
        })
        .unwrap();
        app.sync_watcher();
        assert!(!watching(&app));
        app.update_settings(serde_json::from_str(r#"{"watch": true}"#).unwrap(), |a| {
            &mut a.scan
        })
        .unwrap();
        app.sync_watcher();
        assert!(watching(&app));
        let content = app.0.config.content_dir.clone();
        let weak = std::sync::Arc::downgrade(&app.0);
        drop(app);
        std::fs::write(content.join("a.cbz"), b"x").unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(weak.upgrade().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn hash_queue_mid_run_request_triggers_followup_pass_without_lost_wakeup() {
        let (_root, app) = temp_app().await;
        // Seed one archive so hashing actually does work.
        let mut empty_zip = [0u8; 22];
        empty_zip[..4].copy_from_slice(b"PK\x05\x06");
        std::fs::write(app.0.config.content_dir.join("first.cbz"), empty_zip).unwrap();
        app.scan().await.unwrap();

        let queue = std::sync::Arc::new(super::HashQueue::default());
        // Hold hash_lock on a helper thread so pass #1 is actively running (`state == (true, false)`).
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let locker_app = app.clone();
        let locker = std::thread::spawn(move || {
            let _guard = locker_app.0.hash_lock.lock().unwrap();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();

        queue.request(&app);
        let start = std::time::Instant::now();
        while *crate::lock(&queue.state) != (true, false) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "pass #1 never transitioned to (running=true, again=false)"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // INV-V3: second request arriving mid-run must set `again = true` and schedule a follow-up pass.
        queue.request(&app);
        assert_eq!(*crate::lock(&queue.state), (true, true));

        // Add a second archive before releasing pass #1 so pass #2 has fresh unhashed work.
        std::fs::write(app.0.config.content_dir.join("second.cbz"), empty_zip).unwrap();
        app.scan().await.unwrap();
        release_tx.send(()).unwrap();
        locker.join().unwrap();

        let wait_start = std::time::Instant::now();
        while *crate::lock(&queue.state) != (false, false) {
            assert!(
                wait_start.elapsed() < Duration::from_secs(5),
                "HashQueue never returned to idle"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(app.reader().unwrap().unhashed_count().unwrap(), 0);
        app.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn live_scan_hidden_toggle_rebuilds_watcher_and_watches_hidden_dirs() {
        let (_root, app) = temp_app().await;
        let hidden_dir = app.0.config.content_dir.join(".secret");
        std::fs::create_dir(&hidden_dir).unwrap();

        app.sync_watcher();
        let before_ptr = {
            let w = app.0.watcher.lock().unwrap();
            let cw = w.as_ref().expect("watcher should be running");
            assert!(!cw.scan_hidden);
            std::sync::Arc::as_ptr(&cw.changes)
        };

        // Flip scan_hidden=true while watch=true -> sync_watcher must rebuild ContentWatcher (INV-V14).
        app.update_settings(
            serde_json::from_str(r#"{"scan_hidden": true}"#).unwrap(),
            |a| &mut a.scan,
        )
        .unwrap();
        app.sync_watcher();
        let after_ptr = {
            let w = app.0.watcher.lock().unwrap();
            let cw = w.as_ref().expect("rebuilt watcher should be running");
            assert!(cw.scan_hidden);
            std::sync::Arc::as_ptr(&cw.changes)
        };
        assert_ne!(
            before_ptr, after_ptr,
            "sync_watcher must replace ContentWatcher when scan_hidden flips"
        );

        // Verify a short-quiet watcher built with scan_hidden=true catches writes inside `.secret/`.
        let quiet = Duration::from_millis(20);
        let _short_watcher = app.watch_content(quiet, Duration::from_secs(1)).unwrap();
        let mut empty_zip = [0u8; 22];
        empty_zip[..4].copy_from_slice(b"PK\x05\x06");
        std::fs::write(hidden_dir.join("inside.cbz"), empty_zip).unwrap();

        let start = std::time::Instant::now();
        while app
            .reader()
            .unwrap()
            .find_by_path(".secret/inside.cbz")
            .unwrap()
            .is_none()
        {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "rebuilt watcher with scan_hidden=true did not index .secret/inside.cbz"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Flipping scan_hidden back to false rebuilds the watcher again with scan_hidden=false.
        app.update_settings(
            serde_json::from_str(r#"{"scan_hidden": false}"#).unwrap(),
            |a| &mut a.scan,
        )
        .unwrap();
        app.sync_watcher();
        assert!(!app.0.watcher.lock().unwrap().as_ref().unwrap().scan_hidden);
        app.shutdown().await;
    }
}
