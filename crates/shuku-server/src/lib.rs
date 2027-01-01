//! Shuku 的扫描和 HTTP 服务。

mod admin;
mod api;
mod auth;
mod batch;
mod categories;
mod comic18;
mod copies;
mod db;
mod decode;
mod download;
mod edit;
mod editions;
mod files;
mod hash;
mod hosts;
mod images;
mod info;
mod logs;
mod lookup;
mod metadata;
mod near_versions;
mod pico_updates;
mod preflight;
mod saved_tags;
mod scan;
mod series;
mod settings;
mod snapshot;
mod sources;
mod upscale;
mod version_preview;
mod watch;
mod webtoon;

use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use serde::de::DeserializeOwned;
use shuku_index::Index;
use shuku_store::{CompressionMethod, Page, PooledReader, Writer};
use std::{
    net::SocketAddr,
    path::{Path as FsPath, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;

pub use auth::TokenStore;
pub use hash::HashReport;
pub use logs::{LogLayer, log_layer};
#[doc(hidden)]
pub use metadata::TranslationFetcher;
pub use scan::ScanReport;
pub use upscale::{
    DEFAULT_CPU_THREADS as DEFAULT_UPSCALE_CPU_THREADS,
    DEFAULT_CPU_TILE as DEFAULT_UPSCALE_CPU_TILE, DEFAULT_GPU as DEFAULT_UPSCALE_GPU,
    DEFAULT_MAX_EDGE as DEFAULT_UPSCALE_MAX_EDGE, DEFAULT_MODEL as DEFAULT_UPSCALE_MODEL,
    DEFAULT_TILE as DEFAULT_UPSCALE_TILE, DEFAULT_TIMEOUT as DEFAULT_UPSCALE_TIMEOUT,
    UpscaleConfig, UpscaleMode, validate_cpu_threads as validate_upscale_cpu_threads,
    validate_max_edge as validate_upscale_max_edge, validate_model as validate_upscale_model,
    validate_tile as validate_upscale_tile,
};
pub use watch::{ContentWatcher, MAX_DELAY as WATCH_MAX_DELAY, QUIET as WATCH_QUIET};

#[derive(Debug, Clone)]
pub struct Config {
    pub content_dir: PathBuf,
    pub data_dir: PathBuf,
    pub web_dir: PathBuf,
    pub listen: SocketAddr,
    pub upscale: Option<UpscaleConfig>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Avif(#[from] avif_decode::Error),
    #[error(transparent)]
    Image(#[from] image::ImageError),
    #[error(transparent)]
    Resize(#[from] fast_image_resize::ResizeError),
    #[error("{message}")]
    Http {
        status: axum::http::StatusCode,
        message: String,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] shuku_store::Error),
    #[error(transparent)]
    Archive(#[from] shuku_archive::Error),
    #[error(transparent)]
    Index(#[from] shuku_index::BuildError),
    #[error(transparent)]
    Metadata(#[from] shuku_metadata::Error),
    #[error(transparent)]
    Walk(#[from] walkdir::Error),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
    #[error("数据库锁已损坏")]
    Lock,
    #[error("写入失败：{0}")]
    Write(String),
    #[error("配置错误：{0}")]
    Config(String),
    #[error("文件不可用：{0}")]
    File(String),
}

impl Error {
    fn bad_request(message: impl ToString) -> Self {
        Self::Http {
            status: axum::http::StatusCode::BAD_REQUEST,
            message: message.to_string(),
        }
    }

    fn not_found() -> Self {
        Self::Http {
            status: axum::http::StatusCode::NOT_FOUND,
            message: "资源不存在".into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn now_ms() -> i64 {
    unix_ms(SystemTime::now())
}

pub(crate) fn unix_ms(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// 取进程内状态锁，忽略中毒状态（锁内仅内存状态，恢复后照常可用）。
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 存储页记录与归档页结构的统一转换，避免多处重复映射。
pub(crate) fn to_archive_page(page: &Page) -> shuku_archive::Page {
    shuku_archive::Page {
        entry_name: page.entry_name.clone(),
        data_offset: page.data_offset,
        compressed_size: page.compressed_size,
        size: page.size,
        method: match page.method {
            CompressionMethod::Stored => shuku_archive::CompressionMethod::Stored,
            CompressionMethod::Deflate => shuku_archive::CompressionMethod::Deflate,
        },
        width: page.width,
        height: page.height,
        animated: page.animated,
    }
}

pub(crate) fn from_archive_page(page: shuku_archive::Page) -> Page {
    Page {
        entry_name: page.entry_name,
        data_offset: page.data_offset,
        compressed_size: page.compressed_size,
        size: page.size,
        method: match page.method {
            shuku_archive::CompressionMethod::Stored => CompressionMethod::Stored,
            shuku_archive::CompressionMethod::Deflate => CompressionMethod::Deflate,
        },
        width: page.width,
        height: page.height,
        animated: page.animated,
    }
}

/// 统一把 Axum 提取失败转成 JSON 格式的 400 错误。
pub(crate) struct ValidJson<T>(pub(crate) T);
pub(crate) struct ValidQuery<T>(pub(crate) T);
pub(crate) struct ValidPath<T>(pub(crate) T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ValidJson<T> {
    type Rejection = Error;
    async fn from_request(req: Request, state: &S) -> Result<Self> {
        axum::Json::<T>::from_request(req, state)
            .await
            .map(|axum::Json(v)| Self(v))
            .map_err(Error::bad_request)
    }
}

macro_rules! valid_parts {
    ($wrapper:ident, $inner:ident) => {
        impl<S: Send + Sync, T: DeserializeOwned + Send> FromRequestParts<S> for $wrapper<T> {
            type Rejection = Error;
            async fn from_request_parts(
                parts: &mut axum::http::request::Parts,
                state: &S,
            ) -> Result<Self> {
                $inner::<T>::from_request_parts(parts, state)
                    .await
                    .map(|$inner(v)| Self(v))
                    .map_err(Error::bad_request)
            }
        }
    };
}

valid_parts!(ValidQuery, Query);
valid_parts!(ValidPath, Path);

struct Inner {
    config: Config,
    database: Arc<db::Database>,
    writes: SyncSender<db::Request>,
    writer_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    snapshots: Arc<snapshot::Snapshots>,
    listing_changed: AtomicBool,
    scan_lock: Mutex<()>,
    hash_lock: Mutex<()>,
    tasks: Mutex<admin::Tasks>,
    started_at: SystemTime,
    cache_usage: Mutex<admin::CacheUsageCache>,
    stats_cache: Mutex<Option<admin::StatsCache>>,
    image_cache: images::ImageCache,
    upscaler: Option<upscale::Upscaler>,
    upscale_evicting: Mutex<(bool, bool)>,
    settings: arc_swap::ArcSwap<settings::Settings>,
    settings_write: Mutex<()>,
    settings_changed: Arc<Notify>,
    #[cfg(test)]
    scan_batch_hook: Mutex<Option<Box<dyn FnMut() + Send>>>,
    metadata: metadata::MetadataState,
    auth: auth::AuthState,
    watcher: Mutex<Option<watch::ContentWatcher>>,
    stopping: AtomicBool,
}

#[derive(Clone)]
pub struct App(Arc<Inner>);

impl App {
    pub async fn open(mut config: Config) -> Result<Self> {
        let app = tokio::task::spawn_blocking(move || {
            config.content_dir = config.content_dir.canonicalize()?;
            if !config.content_dir.is_dir() {
                return Err(Error::Config("内容路径必须是目录".into()));
            }
            config.data_dir = destination(&std::path::absolute(&config.data_dir)?)?;
            if config.data_dir.starts_with(&config.content_dir)
                || config.content_dir.starts_with(&config.data_dir)
            {
                return Err(Error::Config(
                    "内容目录和数据目录必须分开，不能互相包含".into(),
                ));
            }
            std::fs::create_dir_all(&config.data_dir)?;
            let upscaler = config
                .upscale
                .clone()
                .map(|cfg| upscale::Upscaler::new(&config.data_dir, cfg))
                .transpose()?;
            let database = Arc::new(db::Database::open(&config.data_dir.join("shuku.sqlite"))?);
            let db_stamp = database.stamp()?;
            let reader = database.reader()?;
            let snapshot = snapshot::Snapshot::load(&reader, db_stamp)?;
            let settings = settings::Settings::load(&reader);
            let metadata = metadata::MetadataState::load(&reader)?;
            let auth = auth::AuthState::load(reader.setting(auth::KEY));
            drop(reader);
            let snapshots = Arc::new(snapshot::Snapshots::new(snapshot));
            let (writes, writer_thread) = db::spawn_writer(database.clone(), snapshots.clone())?;
            Ok(Self(Arc::new(Inner {
                config,
                database,
                writes,
                writer_thread: Mutex::new(Some(writer_thread)),
                snapshots,
                listing_changed: AtomicBool::new(false),
                scan_lock: Mutex::new(()),
                hash_lock: Mutex::new(()),
                tasks: Mutex::new(admin::Tasks::default()),
                started_at: SystemTime::now(),
                cache_usage: Mutex::new(admin::CacheUsageCache::default()),
                stats_cache: Mutex::new(None),
                image_cache: images::ImageCache::default(),
                upscaler,
                upscale_evicting: Mutex::new((false, false)),
                settings: arc_swap::ArcSwap::from_pointee(settings),
                settings_write: Mutex::new(()),
                settings_changed: Arc::new(Notify::new()),
                #[cfg(test)]
                scan_batch_hook: Mutex::new(None),
                metadata,
                auth,
                watcher: Mutex::new(None),
                stopping: AtomicBool::new(false),
            })))
        })
        .await??;
        app.spawn_progress_refresher();
        Ok(app)
    }

    pub fn stop(&self) {
        self.0.stopping.store(true, Ordering::Relaxed);
        self.0.snapshots.stop();
        *lock(&self.0.watcher) = None;
        self.0.settings_changed.notify_waiters();
        self.stop_metadata();
        self.wake_translation_updater();
    }

    /// Stop background loops, flush all buffered write-queue batches, join `shuku-writer`,
    /// and run the final WAL checkpoint. Safe to call after HTTP draining finishes.
    pub async fn shutdown(&self) {
        self.stop();
        let Some(handle) = lock(&self.0.writer_thread).take() else {
            return;
        };
        let writes = self.0.writes.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = writes.send(db::Request::FlushAndStop);
            if let Err(panic) = handle.join() {
                tracing::error!(?panic, "写队列线程异常退出");
            }
        })
        .await;
    }

    pub fn claim_scan(&self) -> bool {
        self.tasks(|t| t.scan.claim())
    }

    pub fn index(&self) -> Arc<Index> {
        self.snapshot().index.clone()
    }

    pub(crate) fn upscale_info(&self) -> upscale::UpscaleInfo {
        let requested = self.settings().server.upscale_mode;
        match &self.0.upscaler {
            Some(u) => u.info(requested),
            None => upscale::UpscaleInfo {
                enabled: false,
                scale: upscale::SCALE,
                max_edge: upscale::DEFAULT_MAX_EDGE,
                mode: upscale::UpscaleMode::Gpu,
                concurrency: 0,
                gpu_available: false,
                cpu_available: false,
            },
        }
    }

    pub(crate) fn upscale_admin_status(&self) -> upscale::UpscaleAdminStatus {
        let requested = self.settings().server.upscale_mode;
        match &self.0.upscaler {
            Some(u) => u.admin_status(requested),
            None => upscale::UpscaleAdminStatus {
                enabled: false,
                mode: upscale::UpscaleMode::Gpu,
                configured_mode: requested,
                concurrency: 0,
                gpu_available: false,
                cpu_available: false,
                cpu_threads: upscale::DEFAULT_CPU_THREADS,
                model: upscale::DEFAULT_MODEL.to_owned(),
                max_edge: upscale::DEFAULT_MAX_EDGE,
            },
        }
    }

    pub fn set_upscale_mode(&self, mode: UpscaleMode) -> Result<()> {
        if let Some(u) = &self.0.upscaler {
            u.validate_mode_choice(mode)?;
        }
        self.update_settings(settings::ServerPatch::with_upscale_mode(mode), |all| {
            &mut all.server
        })?;
        Ok(())
    }

    fn reader(&self) -> Result<PooledReader<'_>> {
        self.0.database.reader()
    }

    pub(crate) fn db_version(&self) -> Result<i64> {
        self.0.database.monotonic_version()
    }

    fn write<T>(&self, work: impl FnOnce(&mut Writer<'_>) -> Result<T>) -> Result<T> {
        self.0.database.write(work)
    }

    fn enqueue(&self, request: db::Request) -> Result<()> {
        self.0.writes.send(request).map_err(|_| db::queue_stopped())
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let app = self.clone();
        tokio::task::spawn_blocking(move || work(app)).await?
    }
}

pub(crate) fn destination(path: &FsPath) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .ok_or_else(|| Error::Config("数据目录缺少父路径".into()))?;
            let name = path
                .file_name()
                .ok_or_else(|| Error::Config("数据目录路径无效".into()))?;
            Ok(destination(parent)?.join(name))
        }
        Err(error) => Err(error.into()),
    }
}
