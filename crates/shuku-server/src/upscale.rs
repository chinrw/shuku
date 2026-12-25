//! On-demand local 2x manga page upscaling via external GPU (`realesrgan-ncnn-vulkan` /
//! `upscayl-bin`) and/or native NCNN CPU (`shuku-upscale-cpu`) workers.
//!
//! Empirical guardrails for low-CU integrated GPUs (2-CU RDNA 2 / RADV) and hybrid pools:
//! - Strictly serialize GPU subprocesses (`gpu_gate: Semaphore(1)`) and CPU subprocesses
//!   (`cpu_gate: Semaphore(1)`). In `hybrid` mode both run in parallel as a shared page pool.
//! - Once a worker permit is acquired, inference runs in a detached task so turning pages does
//!   not `SIGKILL` an in-progress upscale; requests still waiting in queue remain cancellable.
//! - Cap tile size at `512` (GPU retries once with `256` on timeout or Vulkan submit/context-lost).
//! - Reject runs whose stderr reports `vkQueueSubmit failed` or `context is lost` even on exit `0`,
//!   and reject silent all-black / constant-color frames before committing to the derived cache.

use crate::{App, Error, Result, lock};
use image::{
    DynamicImage, ImageEncoder, RgbImage,
    codecs::{
        jpeg::JpegEncoder,
        png::{CompressionType, FilterType, PngEncoder},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::Stdio,
    str::FromStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::{OwnedSemaphorePermit, Semaphore, watch},
};

pub const SCALE: u32 = 2;
pub const DEFAULT_GPU: u32 = 0;
pub const DEFAULT_TILE: u32 = 512;
pub const DEFAULT_CPU_TILE: u32 = 96;
pub const DEFAULT_CPU_THREADS: u32 = 4;
pub const MIN_CPU_THREADS: u32 = 1;
pub const MAX_CPU_THREADS: u32 = 64;
pub const MIN_TILE: u32 = 64;
pub const MAX_TILE: u32 = 512;
pub const RETRY_TILE: u32 = 256;
pub const DEFAULT_MAX_EDGE: u32 = 1600;
pub const MIN_MAX_EDGE: u32 = 256;
pub const MAX_MAX_EDGE: u32 = 8192;
pub const DEFAULT_MODEL: &str = "realesr-animevideov3";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(45);

const MAX_MODEL_LEN: usize = 128;
const MAX_CAPTURE_BYTES: usize = 64 * 1024;
const DIMENSION_TOLERANCE: u32 = 2;
const LRU_TOUCH_INTERVAL: Duration = Duration::from_secs(60);
/// High-quality JPEG encoding for derived 2x pages (`image-webp` in `image` 0.25 is lossless-only).
pub(crate) const UPSCALE_JPEG_QUALITY: u8 = 92;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpscaleMode {
    #[default]
    Gpu,
    Cpu,
    Hybrid,
}

impl UpscaleMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
            Self::Hybrid => "hybrid",
        }
    }
}

impl FromStr for UpscaleMode {
    type Err = String;

    fn from_str(raw: &str) -> std::result::Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "gpu" => Ok(Self::Gpu),
            "cpu" => Ok(Self::Cpu),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(format!(
                "超分模式无效（{other}），只能是 gpu、cpu 或 hybrid"
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpscaleConfig {
    pub bin: Option<PathBuf>,
    pub cpu_bin: Option<PathBuf>,
    pub gpu: u32,
    pub tile: u32,
    pub cpu_tile: u32,
    pub cpu_threads: u32,
    pub max_edge: u32,
    pub model: String,
    pub models_dir: Option<PathBuf>,
    pub timeout: Duration,
}

impl UpscaleConfig {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: Some(bin.into()),
            cpu_bin: None,
            gpu: DEFAULT_GPU,
            tile: DEFAULT_TILE,
            cpu_tile: DEFAULT_CPU_TILE,
            cpu_threads: DEFAULT_CPU_THREADS,
            max_edge: DEFAULT_MAX_EDGE,
            model: DEFAULT_MODEL.to_owned(),
            models_dir: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn new_cpu(cpu_bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: None,
            cpu_bin: Some(cpu_bin.into()),
            gpu: DEFAULT_GPU,
            tile: DEFAULT_TILE,
            cpu_tile: DEFAULT_CPU_TILE,
            cpu_threads: DEFAULT_CPU_THREADS,
            max_edge: DEFAULT_MAX_EDGE,
            model: DEFAULT_MODEL.to_owned(),
            models_dir: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn new_hybrid(bin: impl Into<PathBuf>, cpu_bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: Some(bin.into()),
            cpu_bin: Some(cpu_bin.into()),
            gpu: DEFAULT_GPU,
            tile: DEFAULT_TILE,
            cpu_tile: DEFAULT_CPU_TILE,
            cpu_threads: DEFAULT_CPU_THREADS,
            max_edge: DEFAULT_MAX_EDGE,
            model: DEFAULT_MODEL.to_owned(),
            models_dir: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    fn cpu_models_dir(&self) -> Option<PathBuf> {
        self.models_dir.clone().or_else(|| {
            self.bin
                .iter()
                .chain(&self.cpu_bin)
                .find_map(|bin| discover_sibling_models_dir(bin))
        })
    }

    pub fn validate(&self) -> Result<()> {
        if self.bin.is_none() && self.cpu_bin.is_none() {
            return Err(Error::Config(
                "至少需要配置 --upscale-bin 或 --upscale-cpu-bin".into(),
            ));
        }
        validate_tile(self.tile).map_err(Error::Config)?;
        validate_tile(self.cpu_tile).map_err(Error::Config)?;
        validate_cpu_threads(self.cpu_threads).map_err(Error::Config)?;
        validate_max_edge(self.max_edge).map_err(Error::Config)?;
        validate_model(&self.model).map_err(Error::Config)?;
        if self.timeout.is_zero() {
            return Err(Error::Config("超分超时时间必须大于 0".into()));
        }
        if let Some(bin) = &self.bin {
            validate_executable(bin, "GPU 超分程序")?;
        }
        if let Some(cpu_bin) = &self.cpu_bin {
            validate_executable(cpu_bin, "CPU 超分程序")?;
        }
        if let Some(dir) = &self.models_dir {
            let dir_meta = fs::metadata(dir).map_err(|e| {
                Error::Config(format!("超分模型目录 {} 不可用：{e}", dir.display()))
            })?;
            if !dir_meta.is_dir() {
                return Err(Error::Config(format!(
                    "超分模型目录 {} 不是目录",
                    dir.display()
                )));
            }
        }
        Ok(())
    }
}

fn validate_executable(path: &Path, label: &str) -> Result<()> {
    let meta = fs::metadata(path)
        .map_err(|e| Error::Config(format!("{label} {} 不可用：{e}", path.display())))?;
    if !meta.is_file() {
        return Err(Error::Config(format!(
            "{label} {} 不是可执行文件",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(Error::Config(format!(
                "{label} {} 缺少执行权限",
                path.display()
            )));
        }
    }
    Ok(())
}

pub fn validate_tile(tile: u32) -> std::result::Result<u32, String> {
    if (MIN_TILE..=MAX_TILE).contains(&tile) {
        Ok(tile)
    } else {
        Err(format!(
            "--upscale-tile 必须在 {MIN_TILE} 到 {MAX_TILE} 之间"
        ))
    }
}

pub fn validate_cpu_threads(threads: u32) -> std::result::Result<u32, String> {
    if (MIN_CPU_THREADS..=MAX_CPU_THREADS).contains(&threads) {
        Ok(threads)
    } else {
        Err(format!(
            "--upscale-cpu-threads 必须在 {MIN_CPU_THREADS} 到 {MAX_CPU_THREADS} 之间"
        ))
    }
}

pub fn validate_max_edge(max_edge: u32) -> std::result::Result<u32, String> {
    if (MIN_MAX_EDGE..=MAX_MAX_EDGE).contains(&max_edge) {
        Ok(max_edge)
    } else {
        Err(format!(
            "--upscale-max-edge 必须在 {MIN_MAX_EDGE} 到 {MAX_MAX_EDGE} 之间"
        ))
    }
}

pub fn validate_model(model: &str) -> std::result::Result<String, String> {
    if model.is_empty()
        || model.len() > MAX_MODEL_LEN
        || model.starts_with('-')
        || model == "."
        || model == ".."
        || model.contains("..")
        || !model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(
            "--upscale-model 只能包含字母、数字、'-'、'_'、'.'，且不能以 '-' 开头或包含 '..'"
                .into(),
        );
    }
    Ok(model.to_owned())
}

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct UpscaleInfo {
    pub(crate) enabled: bool,
    pub(crate) scale: u32,
    pub(crate) max_edge: u32,
    pub(crate) mode: UpscaleMode,
    pub(crate) concurrency: u32,
    pub(crate) gpu_available: bool,
    pub(crate) cpu_available: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct UpscaleAdminStatus {
    pub(crate) enabled: bool,
    pub(crate) mode: UpscaleMode,
    pub(crate) configured_mode: UpscaleMode,
    pub(crate) concurrency: u32,
    pub(crate) gpu_available: bool,
    pub(crate) cpu_available: bool,
    pub(crate) cpu_threads: u32,
    pub(crate) model: String,
    pub(crate) max_edge: u32,
}

#[derive(Clone)]
enum FlightOutcome {
    Ready(Arc<Vec<u8>>),
    Skipped,
    Fallback,
    Cancelled,
}

pub(crate) enum UpscaleOutcome {
    Upscaled(Arc<Vec<u8>>),
    Skipped(Option<Vec<u8>>),
    Fallback(Option<Vec<u8>>),
}

type FlightRx = watch::Receiver<Option<FlightOutcome>>;
type FlightMap = Arc<Mutex<HashMap<String, FlightRx>>>;

enum FlightRole {
    Leader(LeaderGuard, FlightRx),
    Follower(FlightRx),
}

pub(crate) struct Upscaler {
    config: Arc<UpscaleConfig>,
    cache_dir: PathBuf,
    tmp_dir: PathBuf,
    gpu_gate: Arc<Semaphore>,
    cpu_gate: Arc<Semaphore>,
    gpu_ema_ms: Arc<AtomicU64>,
    cpu_ema_ms: Arc<AtomicU64>,
    flights: FlightMap,
}

struct LeaderGuard {
    flights: FlightMap,
    key: String,
    tx: watch::Sender<Option<FlightOutcome>>,
    finished: bool,
}

impl LeaderGuard {
    fn finish(mut self, outcome: FlightOutcome) {
        self.finished = true;
        lock(&self.flights).remove(&self.key);
        let _ = self.tx.send(Some(outcome));
    }
}

impl Drop for LeaderGuard {
    fn drop(&mut self) {
        if !self.finished {
            lock(&self.flights).remove(&self.key);
            let _ = self.tx.send(Some(FlightOutcome::Cancelled));
        }
    }
}

enum WorkerSlot {
    Gpu(
        #[allow(dead_code, reason = "permit held for RAII GPU concurrency bounding")]
        OwnedSemaphorePermit,
    ),
    Cpu(
        #[allow(dead_code, reason = "permit held for RAII CPU concurrency bounding")]
        OwnedSemaphorePermit,
    ),
}

impl WorkerSlot {
    const fn backend_name(&self) -> &'static str {
        match self {
            Self::Gpu(_) => "gpu",
            Self::Cpu(_) => "cpu",
        }
    }
}

enum AttemptError {
    Retryable(String),
    Fatal(String),
}

impl AttemptError {
    fn message(&self) -> &str {
        match self {
            Self::Retryable(m) | Self::Fatal(m) => m,
        }
    }
}

fn discover_sibling_models_dir(bin: &Path) -> Option<PathBuf> {
    let resolved = fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf());
    let dir = resolved.parent()?;
    [dir.join("models"), dir.parent()?.join("share/models")]
        .into_iter()
        .find(|path| path.is_dir())
}

impl Upscaler {
    pub(crate) fn new(data_dir: &Path, mut config: UpscaleConfig) -> Result<Self> {
        config.validate()?;
        if let Some(bin) = config.bin.take() {
            config.bin = Some(std::path::absolute(&bin)?);
        }
        if let Some(cpu_bin) = config.cpu_bin.take() {
            config.cpu_bin = Some(std::path::absolute(&cpu_bin)?);
        }
        if let Some(dir) = config.models_dir.take() {
            config.models_dir = Some(std::path::absolute(&dir)?);
        }
        if config.cpu_bin.is_some() && config.cpu_models_dir().is_none() {
            tracing::warn!(
                "未找到 CPU 超分模型目录；使用 shuku-upscale-cpu 时请指定 --upscale-models-dir"
            );
        }
        let cache_dir = data_dir.join("cache/upscale");
        let tmp_dir = cache_dir.join(".tmp");
        fs::create_dir_all(&tmp_dir)?;
        cleanup_stale_tmp(&tmp_dir);
        // Ensure Mesa shader cache dir exists before any RADV child process runs under ProtectSystem=strict.
        fs::create_dir_all(data_dir.join("cache/mesa"))?;
        Ok(Self {
            config: Arc::new(config),
            cache_dir,
            tmp_dir,
            gpu_gate: Arc::new(Semaphore::new(1)),
            cpu_gate: Arc::new(Semaphore::new(1)),
            gpu_ema_ms: Arc::new(AtomicU64::new(0)),
            cpu_ema_ms: Arc::new(AtomicU64::new(0)),
            flights: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub(crate) fn has_gpu(&self) -> bool {
        self.config.bin.is_some()
    }

    pub(crate) fn has_cpu(&self) -> bool {
        self.config.cpu_bin.is_some()
    }

    pub(crate) fn effective_mode(&self, requested: UpscaleMode) -> UpscaleMode {
        match (self.has_gpu(), self.has_cpu(), requested) {
            (true, true, m) => m,
            (true, false, _) => UpscaleMode::Gpu,
            (false, true, _) => UpscaleMode::Cpu,
            (false, false, m) => m,
        }
    }

    pub(crate) fn concurrency(&self, requested: UpscaleMode) -> u32 {
        match self.effective_mode(requested) {
            UpscaleMode::Hybrid => 2,
            UpscaleMode::Gpu | UpscaleMode::Cpu => 1,
        }
    }

    pub(crate) fn validate_mode_choice(&self, requested: UpscaleMode) -> Result<()> {
        match requested {
            UpscaleMode::Gpu if !self.has_gpu() => Err(Error::bad_request(
                "未配置 GPU 超分程序，无法切换到仅 GPU 模式",
            )),
            UpscaleMode::Cpu if !self.has_cpu() => Err(Error::bad_request(
                "未配置 CPU 超分程序，无法切换到仅 CPU 模式",
            )),
            UpscaleMode::Hybrid if !(self.has_gpu() && self.has_cpu()) => Err(Error::bad_request(
                "需要同时配置 GPU 与 CPU 超分程序，才能切换到混合模式",
            )),
            _ => Ok(()),
        }
    }

    pub(crate) fn info(&self, requested: UpscaleMode) -> UpscaleInfo {
        UpscaleInfo {
            enabled: true,
            scale: SCALE,
            max_edge: self.config.max_edge,
            mode: self.effective_mode(requested),
            concurrency: self.concurrency(requested),
            gpu_available: self.has_gpu(),
            cpu_available: self.has_cpu(),
        }
    }

    pub(crate) fn admin_status(&self, requested: UpscaleMode) -> UpscaleAdminStatus {
        UpscaleAdminStatus {
            enabled: true,
            mode: self.effective_mode(requested),
            configured_mode: requested,
            concurrency: self.concurrency(requested),
            gpu_available: self.has_gpu(),
            cpu_available: self.has_cpu(),
            cpu_threads: self.config.cpu_threads,
            model: self.config.model.clone(),
            max_edge: self.config.max_edge,
        }
    }

    pub(crate) fn max_edge(&self) -> u32 {
        self.config.max_edge
    }

    pub(crate) fn base_key(&self, id: i64, version: &str, page_index: usize) -> String {
        format!(
            "{id}-{version}-{page_index}-x{SCALE}-{}-c1",
            self.config.model
        )
    }

    pub(crate) fn cache_path(&self, key: &str) -> PathBuf {
        self.cache_dir.join(format!("{key}.jpg"))
    }

    fn enter_flight(&self, key: &str) -> FlightRole {
        let mut flights = lock(&self.flights);
        if let Some(existing) = flights.get(key) {
            return FlightRole::Follower(existing.clone());
        }
        let (tx, rx) = watch::channel(None);
        flights.insert(key.to_owned(), rx.clone());
        FlightRole::Leader(
            LeaderGuard {
                flights: self.flights.clone(),
                key: key.to_owned(),
                tx,
                finished: false,
            },
            rx,
        )
    }

    async fn acquire_worker_slot(&self, mode: UpscaleMode) -> Result<WorkerSlot> {
        match mode {
            UpscaleMode::Gpu => self
                .gpu_gate
                .clone()
                .acquire_owned()
                .await
                .map(WorkerSlot::Gpu)
                .map_err(|_| Error::File("GPU 超分队列已关闭".into())),
            UpscaleMode::Cpu => self
                .cpu_gate
                .clone()
                .acquire_owned()
                .await
                .map(WorkerSlot::Cpu)
                .map_err(|_| Error::File("CPU 超分队列已关闭".into())),
            UpscaleMode::Hybrid => {
                let gpu_ms = self.gpu_ema_ms.load(Ordering::Relaxed);
                let cpu_ms = self.cpu_ema_ms.load(Ordering::Relaxed);
                let prefer_cpu = gpu_ms > 0 && cpu_ms > 0 && cpu_ms < gpu_ms;
                if prefer_cpu {
                    if let Ok(permit) = self.cpu_gate.clone().try_acquire_owned() {
                        return Ok(WorkerSlot::Cpu(permit));
                    }
                    if let Ok(permit) = self.gpu_gate.clone().try_acquire_owned() {
                        return Ok(WorkerSlot::Gpu(permit));
                    }
                } else {
                    if let Ok(permit) = self.gpu_gate.clone().try_acquire_owned() {
                        return Ok(WorkerSlot::Gpu(permit));
                    }
                    if let Ok(permit) = self.cpu_gate.clone().try_acquire_owned() {
                        return Ok(WorkerSlot::Cpu(permit));
                    }
                }
                let gpu_gate = self.gpu_gate.clone();
                let cpu_gate = self.cpu_gate.clone();
                tokio::select! {
                    biased;
                    gpu = gpu_gate.acquire_owned() => gpu
                        .map(WorkerSlot::Gpu)
                        .map_err(|_| Error::File("GPU 超分队列已关闭".into())),
                    cpu = cpu_gate.acquire_owned() => cpu
                        .map(WorkerSlot::Cpu)
                        .map_err(|_| Error::File("CPU 超分队列已关闭".into())),
                }
            }
        }
    }

    /// Return the 2x upscaled JPEG bytes for `base_key`, deduplicating concurrent requests via
    /// singleflight and dispatching to the configured GPU / CPU / hybrid worker pool.
    ///
    /// Cancellation contract:
    /// - Waiting in the worker queue is cancellable if the HTTP client disconnects (preventing
    ///   stale prefetch buildup when flipping quickly).
    /// - Once a GPU or CPU permit is acquired, inference runs in a detached task to completion
    ///   and commits to disk cache so page turns never kill and waste an in-progress upscale.
    pub(crate) async fn get_or_upscale<P, F>(
        &self,
        app: &App,
        base_key: &str,
        heal_target: crate::images::AnimatedHealTarget,
        probe_animated: P,
        read_original: F,
    ) -> Result<UpscaleOutcome>
    where
        P: FnOnce() -> Result<bool> + Send + 'static,
        F: FnOnce() -> Result<Vec<u8>> + Send + 'static,
    {
        let cache_path = self.cache_path(base_key);
        let mut probe_slot = Some(probe_animated);
        let mut read_slot = Some(read_original);
        loop {
            if let Some(bytes) = read_cached_async(app, cache_path.clone()).await? {
                return Ok(UpscaleOutcome::Upscaled(Arc::new(bytes)));
            }
            let (guard, mut rx) = match self.enter_flight(base_key) {
                FlightRole::Leader(guard, rx) => (guard, rx),
                FlightRole::Follower(mut rx) => match wait_flight(&mut rx).await {
                    Some(outcome) => return Ok(outcome),
                    None => continue,
                },
            };
            // Double-check disk cache once we own the singleflight slot.
            if let Some(bytes) = read_cached_async(app, cache_path.clone()).await? {
                let shared = Arc::new(bytes);
                guard.finish(FlightOutcome::Ready(shared.clone()));
                return Ok(UpscaleOutcome::Upscaled(shared));
            }
            // Probe whether an un-rescanned source page is animated BEFORE acquiring any
            // GPU/CPU worker permit so animated pages never queue behind busy static jobs.
            if let Some(probe) = probe_slot.take() {
                match app.blocking(move |_| probe()).await {
                    Ok(true) => {
                        app.enqueue_mark_page_animated(&heal_target);
                        guard.finish(FlightOutcome::Skipped);
                        return Ok(UpscaleOutcome::Skipped(None));
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(
                            key = base_key,
                            %error,
                            "探测超分原图动画标记失败，回退原图"
                        );
                        guard.finish(FlightOutcome::Fallback);
                        return Ok(UpscaleOutcome::Fallback(None));
                    }
                }
            }
            // Wait for an available GPU/CPU worker permit; cancellable while queued.
            let mode = self.effective_mode(app.settings().server.upscale_mode);
            let slot = self.acquire_worker_slot(mode).await?;

            // Re-check disk cache after waiting for a worker permit.
            if let Some(bytes) = read_cached_async(app, cache_path.clone()).await? {
                drop(slot);
                let shared = Arc::new(bytes);
                guard.finish(FlightOutcome::Ready(shared.clone()));
                return Ok(UpscaleOutcome::Upscaled(shared));
            }

            let reader = read_slot
                .take()
                .ok_or_else(|| Error::File("无法重复读取超分原图".into()))?;
            let config = self.config.clone();
            let cache_dir = self.cache_dir.clone();
            let tmp_dir = self.tmp_dir.clone();
            let persist_path = cache_path.clone();
            let key_owned = base_key.to_owned();
            let app_owned = app.clone();
            let heal_owned = heal_target.clone();
            let ema_ms = match &slot {
                WorkerSlot::Gpu(_) => self.gpu_ema_ms.clone(),
                WorkerSlot::Cpu(_) => self.cpu_ema_ms.clone(),
            };

            // Detach execution once the worker permit is held so client disconnect never kills
            // an in-progress GPU/CPU job or discards its cache write.
            tokio::spawn(async move {
                run_detached_job(
                    app_owned,
                    config,
                    cache_dir,
                    tmp_dir,
                    persist_path,
                    key_owned,
                    heal_owned,
                    slot,
                    ema_ms,
                    guard,
                    reader,
                )
                .await;
            });

            match wait_flight(&mut rx).await {
                Some(outcome) => return Ok(outcome),
                None => continue,
            }
        }
    }
}

async fn wait_flight(rx: &mut watch::Receiver<Option<FlightOutcome>>) -> Option<UpscaleOutcome> {
    let outcome = rx
        .wait_for(|v| v.is_some())
        .await
        .ok()
        .and_then(|v| v.clone())
        .unwrap_or(FlightOutcome::Cancelled);
    match outcome {
        FlightOutcome::Ready(bytes) => Some(UpscaleOutcome::Upscaled(bytes)),
        FlightOutcome::Skipped => Some(UpscaleOutcome::Skipped(None)),
        FlightOutcome::Fallback => Some(UpscaleOutcome::Fallback(None)),
        FlightOutcome::Cancelled => None,
    }
}

fn record_ema_ms(slot: &AtomicU64, elapsed_ms: u64) {
    let sample = elapsed_ms.max(1);
    let old = slot.load(Ordering::Relaxed);
    let next = if old == 0 {
        sample
    } else {
        old.saturating_mul(3).saturating_add(sample) / 4
    };
    slot.store(next, Ordering::Relaxed);
}

#[allow(
    clippy::too_many_arguments,
    reason = "detached task bundles owned execution state for singleflight completion"
)]
async fn run_detached_job<F>(
    app: App,
    config: Arc<UpscaleConfig>,
    cache_dir: PathBuf,
    tmp_dir: PathBuf,
    cache_path: PathBuf,
    base_key: String,
    heal_target: crate::images::AnimatedHealTarget,
    slot: WorkerSlot,
    ema_ms: Arc<AtomicU64>,
    guard: LeaderGuard,
    read_original: F,
) where
    F: FnOnce() -> Result<Vec<u8>> + Send + 'static,
{
    let backend = slot.backend_name();
    let started = Instant::now();
    let original = match app.blocking(move |_| read_original()).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(key = base_key, backend, %error, "读取超分原图失败，回退原图");
            drop(slot);
            guard.finish(FlightOutcome::Fallback);
            return;
        }
    };

    if crate::images::animated(&original) {
        app.enqueue_mark_page_animated(&heal_target);
        drop(slot);
        guard.finish(FlightOutcome::Skipped);
        return;
    }

    let max_edge = config.max_edge;
    let prepared = match app
        .blocking(move |_| Ok(prepare_input(&tmp_dir, &original, max_edge)))
        .await
    {
        Ok(p) => p,
        Err(error) => {
            tracing::warn!(key = base_key, backend, %error, "准备超分输入任务中断，回退原图");
            drop(slot);
            guard.finish(FlightOutcome::Fallback);
            return;
        }
    };

    let PreparedInput {
        job_dir,
        in_path,
        width: in_w,
        height: in_h,
        constant: input_constant,
        all_black: input_all_black,
        grayscale: input_grayscale,
        icc_profile,
    } = match prepared {
        PrepareResult::Ready(p) => p,
        PrepareResult::Skipped => {
            drop(slot);
            guard.finish(FlightOutcome::Skipped);
            return;
        }
        PrepareResult::Fallback(reason) => {
            tracing::warn!(key = base_key, backend, %reason, "超分输入准备失败，回退原图");
            drop(slot);
            guard.finish(FlightOutcome::Fallback);
            return;
        }
    };

    let out_path = job_dir.path().join("out.png");
    let jpeg_result = match &slot {
        WorkerSlot::Gpu(_) => {
            let attempt = run_gpu_attempt(
                &config,
                job_dir.path(),
                &in_path,
                &out_path,
                config.tile,
                in_w,
                in_h,
                input_constant,
                input_all_black,
                input_grayscale,
                icc_profile.as_deref(),
            )
            .await;
            match attempt {
                Ok(bytes) => Ok(bytes),
                Err(AttemptError::Retryable(reason)) if config.tile > RETRY_TILE => {
                    tracing::warn!(
                        key = base_key,
                        backend,
                        tile = config.tile,
                        retry_tile = RETRY_TILE,
                        %reason,
                        "GPU 超分首次尝试触发可重试故障，改用小分块重试"
                    );
                    let _ = fs::remove_file(&out_path);
                    run_gpu_attempt(
                        &config,
                        job_dir.path(),
                        &in_path,
                        &out_path,
                        RETRY_TILE,
                        in_w,
                        in_h,
                        input_constant,
                        input_all_black,
                        input_grayscale,
                        icc_profile.as_deref(),
                    )
                    .await
                }
                Err(err) => Err(err),
            }
        }
        WorkerSlot::Cpu(_) => {
            run_cpu_attempt(
                &config,
                job_dir.path(),
                &in_path,
                &out_path,
                in_w,
                in_h,
                input_constant,
                input_all_black,
                input_grayscale,
                icc_profile.as_deref(),
            )
            .await
        }
    };

    // TempDir and worker permit drop right after inference (before waking waiters).
    drop(job_dir);
    drop(slot);

    match jpeg_result {
        Ok(bytes) => {
            record_ema_ms(&ema_ms, started.elapsed().as_millis() as u64);
            let persist_path = cache_path.clone();
            let to_write = bytes.clone();
            let persisted = app
                .blocking(move |_| persist_atomic(&cache_dir, &persist_path, &to_write))
                .await;
            match persisted {
                Ok(()) => {
                    app.invalidate_cache_usage();
                    schedule_upscale_eviction(&app);
                }
                Err(error) => {
                    tracing::warn!(key = base_key, backend, %error, "写入超分缓存失败，本次仍返回超分结果");
                }
            }
            guard.finish(FlightOutcome::Ready(Arc::new(bytes)));
        }
        Err(err) => {
            tracing::warn!(key = base_key, backend, error = %err.message(), "超分失败，回退原图");
            guard.finish(FlightOutcome::Fallback);
        }
    }
}

struct PreparedInput {
    job_dir: tempfile::TempDir,
    in_path: PathBuf,
    width: u32,
    height: u32,
    constant: bool,
    all_black: bool,
    grayscale: bool,
    icc_profile: Option<Vec<u8>>,
}

enum PrepareResult {
    Ready(PreparedInput),
    Skipped,
    Fallback(String),
}

fn prepare_input(tmp_root: &Path, original: &[u8], max_edge: u32) -> PrepareResult {
    let decoded = match crate::decode::decode_with_icc(original, crate::images::MAX_PIXELS) {
        Ok(img) => img,
        Err(Error::Http {
            status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            ..
        }) => return PrepareResult::Skipped,
        Err(e) => return PrepareResult::Fallback(format!("解码原图失败：{e}")),
    };
    let grayscale = is_grayscale_image(&decoded.image);
    let icc_profile = if grayscale { None } else { decoded.icc_profile };
    let rgb = decoded.image.into_rgb8();
    let (width, height) = (rgb.width(), rgb.height());
    if width == 0
        || height == 0
        || width.max(height) > max_edge
        || u64::from(width)
            .saturating_mul(u64::from(height))
            .saturating_mul(u64::from(SCALE) * u64::from(SCALE))
            > crate::images::MAX_PIXELS
    {
        return PrepareResult::Skipped;
    }
    let constant = is_constant_rgb(&rgb);
    let all_black = is_all_black_rgb(&rgb);

    if let Err(e) = fs::create_dir_all(tmp_root) {
        return PrepareResult::Fallback(format!("创建超分临时目录失败：{e}"));
    }
    let job_dir = match tempfile::Builder::new().prefix("job-").tempdir_in(tmp_root) {
        Ok(dir) => dir,
        Err(e) => return PrepareResult::Fallback(format!("创建超分任务临时目录失败：{e}")),
    };
    let in_path = job_dir.path().join("in.png");
    let file = match fs::File::create(&in_path) {
        Ok(f) => f,
        Err(e) => return PrepareResult::Fallback(format!("创建超分输入文件失败：{e}")),
    };
    let mut writer = BufWriter::new(file);
    if let Err(e) =
        PngEncoder::new_with_quality(&mut writer, CompressionType::Fast, FilterType::NoFilter)
            .write_image(rgb.as_raw(), width, height, image::ExtendedColorType::Rgb8)
    {
        return PrepareResult::Fallback(format!("写入超分输入 PNG 失败：{e}"));
    }
    if let Err(e) = writer.flush() {
        return PrepareResult::Fallback(format!("刷新超分输入 PNG 失败：{e}"));
    }
    PrepareResult::Ready(PreparedInput {
        job_dir,
        in_path,
        width,
        height,
        constant,
        all_black,
        grayscale,
        icc_profile,
    })
}

fn is_upscayl_bin(bin: &Path) -> bool {
    bin.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("upscayl"))
}

fn resolve_models_arg(
    models_dir: &Path,
    job_dir: &Path,
) -> std::result::Result<PathBuf, AttemptError> {
    if models_dir.to_string_lossy().contains("models") {
        return Ok(models_dir.to_path_buf());
    }
    // Both `realesrgan-ncnn-vulkan` and `upscayl-bin` require `"models"` in the `-m` path string.
    let link = job_dir.join("models");
    if link.symlink_metadata().is_err() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(models_dir, &link)
            .map_err(|e| AttemptError::Fatal(format!("创建模型目录符号链接失败：{e}")))?;
        #[cfg(not(unix))]
        return Ok(models_dir.to_path_buf());
    }
    Ok(link)
}

#[allow(
    clippy::too_many_arguments,
    reason = "single internal helper keeping GPU attempt validation self-contained"
)]
async fn run_gpu_attempt(
    config: &UpscaleConfig,
    job_dir: &Path,
    in_path: &Path,
    out_path: &Path,
    tile: u32,
    in_w: u32,
    in_h: u32,
    input_constant: bool,
    input_all_black: bool,
    input_grayscale: bool,
    icc_profile: Option<&[u8]>,
) -> std::result::Result<Vec<u8>, AttemptError> {
    let bin = config
        .bin
        .as_ref()
        .ok_or_else(|| AttemptError::Fatal("GPU 超分程序未配置".into()))?;
    let mut cmd = Command::new(bin);
    cmd.arg("-i")
        .arg(in_path)
        .arg("-o")
        .arg(out_path)
        .arg("-n")
        .arg(&config.model);
    if let Some(dir) = &config.models_dir {
        let models_arg = resolve_models_arg(dir, job_dir)?;
        cmd.arg("-m").arg(models_arg);
    }
    if is_upscayl_bin(bin) {
        cmd.arg("-z").arg(SCALE.to_string());
    }
    cmd.arg("-s")
        .arg(SCALE.to_string())
        .arg("-t")
        .arg(tile.to_string())
        .arg("-j")
        .arg("1:1:2")
        .arg("-g")
        .arg(config.gpu.to_string())
        .arg("-f")
        .arg("png")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    execute_and_verify(
        cmd,
        config.timeout,
        out_path,
        in_w,
        in_h,
        input_constant,
        input_all_black,
        input_grayscale,
        icc_profile,
        true,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "single internal helper keeping CPU attempt validation self-contained"
)]
async fn run_cpu_attempt(
    config: &UpscaleConfig,
    job_dir: &Path,
    in_path: &Path,
    out_path: &Path,
    in_w: u32,
    in_h: u32,
    input_constant: bool,
    input_all_black: bool,
    input_grayscale: bool,
    icc_profile: Option<&[u8]>,
) -> std::result::Result<Vec<u8>, AttemptError> {
    let cpu_bin = config
        .cpu_bin
        .as_ref()
        .ok_or_else(|| AttemptError::Fatal("CPU 超分程序未配置".into()))?;
    let mut cmd = Command::new(cpu_bin);
    cmd.arg("-i")
        .arg(in_path)
        .arg("-o")
        .arg(out_path)
        .arg("-n")
        .arg(&config.model);
    if let Some(dir) = config.cpu_models_dir() {
        let models_arg = resolve_models_arg(&dir, job_dir)?;
        cmd.arg("-m").arg(models_arg);
    }
    cmd.arg("-s")
        .arg(SCALE.to_string())
        .arg("-t")
        .arg(config.cpu_tile.to_string())
        .arg("-j")
        .arg(config.cpu_threads.to_string())
        .arg("-f")
        .arg("png")
        // Short spin (~few µs) prevents libgomp's default 300k spin-wait convoy under preemption
        // while avoiding PASSIVE/0's 100k+ futex wakeups on L3-sized tiles.
        .env("GOMP_SPINCOUNT", "5000")
        .env_remove("OMP_WAIT_POLICY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    execute_and_verify(
        cmd,
        config.timeout,
        out_path,
        in_w,
        in_h,
        input_constant,
        input_all_black,
        input_grayscale,
        icc_profile,
        false,
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "shared subprocess execution and output verification helper"
)]
async fn execute_and_verify(
    mut cmd: Command,
    timeout: Duration,
    out_path: &Path,
    in_w: u32,
    in_h: u32,
    input_constant: bool,
    input_all_black: bool,
    input_grayscale: bool,
    icc_profile: Option<&[u8]>,
    check_vulkan_errors: bool,
) -> std::result::Result<Vec<u8>, AttemptError> {
    let mut child = cmd
        .spawn()
        .map_err(|e| AttemptError::Fatal(format!("启动超分程序失败：{e}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let timed = tokio::time::timeout(timeout, async {
        tokio::join!(
            child.wait(),
            read_capped(stdout, MAX_CAPTURE_BYTES),
            read_capped(stderr, MAX_CAPTURE_BYTES),
        )
    })
    .await;

    let (wait_res, stdout_bytes, stderr_bytes) = match timed {
        Ok(res) => res,
        Err(_) => {
            // Kill and reap before returning so a `-t 256` retry never overlaps on the GPU.
            let _ = child.kill().await;
            return Err(AttemptError::Retryable(format!(
                "超分进程超时（超过 {}ms）",
                timeout.as_millis()
            )));
        }
    };

    let status = wait_res.map_err(|e| AttemptError::Fatal(format!("等待超分进程失败：{e}")))?;
    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
    let stdout_text = String::from_utf8_lossy(&stdout_bytes);

    if check_vulkan_errors && (has_vulkan_error(&stderr_text) || has_vulkan_error(&stdout_text)) {
        return Err(AttemptError::Retryable(format!(
            "检测到 Vulkan 提交/上下文丢失错误：{}",
            log_snippet(&stderr_text, &stdout_text)
        )));
    }
    if !status.success() {
        return Err(AttemptError::Fatal(format!(
            "超分进程异常退出（{:?}）：{}",
            status.code(),
            log_snippet(&stderr_text, &stdout_text)
        )));
    }

    let out_path = out_path.to_path_buf();
    let icc = icc_profile.map(ToOwned::to_owned);
    tokio::task::spawn_blocking(move || {
        verify_and_encode_output(
            &out_path,
            in_w,
            in_h,
            input_constant,
            input_all_black,
            input_grayscale,
            icc,
        )
    })
    .await
    .map_err(|e| AttemptError::Fatal(format!("校验超分输出任务失败：{e}")))?
}

fn verify_and_encode_output(
    out_path: &Path,
    in_w: u32,
    in_h: u32,
    input_constant: bool,
    input_all_black: bool,
    input_grayscale: bool,
    icc_profile: Option<Vec<u8>>,
) -> std::result::Result<Vec<u8>, AttemptError> {
    let png_bytes =
        fs::read(out_path).map_err(|e| AttemptError::Fatal(format!("读取超分输出失败：{e}")))?;
    let out_rgb = crate::decode::decode(&png_bytes, crate::images::MAX_PIXELS)
        .map_err(|e| AttemptError::Fatal(format!("解码超分输出失败：{e}")))?
        .into_rgb8();
    let (out_w, out_h) = (out_rgb.width(), out_rgb.height());
    let expected_w = in_w.saturating_mul(SCALE);
    let expected_h = in_h.saturating_mul(SCALE);
    if out_w.abs_diff(expected_w) > DIMENSION_TOLERANCE
        || out_h.abs_diff(expected_h) > DIMENSION_TOLERANCE
    {
        return Err(AttemptError::Fatal(format!(
            "超分输出尺寸异常：得到 {out_w}x{out_h}，期望约 {expected_w}x{expected_h}"
        )));
    }
    let output_constant = is_constant_rgb(&out_rgb);
    let output_all_black = is_all_black_rgb(&out_rgb);
    if (!input_constant && output_constant) || (!input_all_black && output_all_black) {
        return Err(AttemptError::Fatal(
            "检测到静默纯色/全黑异常输出，已拒绝写入缓存".into(),
        ));
    }
    let mut jpeg = Vec::new();
    if input_grayscale {
        let luma = DynamicImage::ImageRgb8(out_rgb).into_luma8();
        JpegEncoder::new_with_quality(&mut jpeg, UPSCALE_JPEG_QUALITY)
            .encode(luma.as_raw(), out_w, out_h, image::ExtendedColorType::L8)
            .map_err(|e| AttemptError::Fatal(format!("编码灰度超分 JPEG 失败：{e}")))?;
    } else {
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, UPSCALE_JPEG_QUALITY);
        if let Some(icc) = icc_profile
            && let Err(error) = encoder.set_icc_profile(icc)
        {
            tracing::debug!(%error, "超分 JPEG 忽略不支持的 ICC 色彩配置");
        }
        encoder
            .encode(
                out_rgb.as_raw(),
                out_w,
                out_h,
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|e| AttemptError::Fatal(format!("编码超分 JPEG 失败：{e}")))?;
    }
    Ok(jpeg)
}

async fn read_capped<R: AsyncRead + Unpin>(mut reader: Option<R>, limit: usize) -> Vec<u8> {
    let Some(mut r) = reader.take() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remain = limit.saturating_sub(out.len());
                if remain > 0 {
                    out.extend_from_slice(&buf[..n.min(remain)]);
                }
            }
        }
    }
    out
}

pub(crate) fn has_vulkan_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("vkqueuesubmit failed") || lower.contains("context is lost")
}

fn log_snippet(stderr: &str, stdout: &str) -> String {
    let src = if !stderr.trim().is_empty() {
        stderr.trim()
    } else {
        stdout.trim()
    };
    let mut single_line: String = src
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(240)
        .collect();
    if src.chars().count() > 240 {
        single_line.push('…');
    }
    single_line
}

pub(crate) fn is_constant_rgb(img: &RgbImage) -> bool {
    let mut pixels = img.pixels();
    let Some(first) = pixels.next() else {
        return true;
    };
    pixels.all(|p| p == first)
}

pub(crate) fn is_all_black_rgb(img: &RgbImage) -> bool {
    img.as_raw().iter().all(|&b| b == 0)
}

pub(crate) fn is_grayscale_image(img: &DynamicImage) -> bool {
    match img {
        DynamicImage::ImageLuma8(_)
        | DynamicImage::ImageLuma16(_)
        | DynamicImage::ImageLumaA8(_)
        | DynamicImage::ImageLumaA16(_) => true,
        DynamicImage::ImageRgb8(rgb) => is_grayscale_pixels(rgb.pixels().map(|p| p.0)),
        DynamicImage::ImageRgba8(rgba) => {
            is_grayscale_pixels(rgba.pixels().map(|p| [p.0[0], p.0[1], p.0[2]]))
        }
        other => {
            let rgb = other.to_rgb8();
            is_grayscale_pixels(rgb.pixels().map(|p| p.0))
        }
    }
}

fn is_grayscale_pixels(pixels: impl Iterator<Item = [u8; 3]>) -> bool {
    let mut total: u64 = 0;
    let mut near_gray: u64 = 0;
    let mut strong_color: u64 = 0;
    for [r, g, b] in pixels {
        total += 1;
        let chroma = r.abs_diff(g).max(g.abs_diff(b)).max(r.abs_diff(b));
        if chroma <= 4 {
            near_gray += 1;
        } else if chroma > 24 {
            strong_color += 1;
        }
    }
    total > 0
        && u128::from(near_gray) * 1000 >= u128::from(total) * 995
        && u128::from(strong_color) * 10_000 < u128::from(total) * 5
}

pub(crate) fn touch_lru_if_stale(path: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    let Ok(modified) = meta.modified() else {
        return;
    };
    let now = SystemTime::now();
    let stale = now
        .duration_since(modified)
        .is_ok_and(|age| age > LRU_TOUCH_INTERVAL);
    if stale && let Ok(file) = fs::File::options().write(true).open(path) {
        let _ = file.set_modified(now);
    }
}

pub(crate) fn evict_upscale_cache(cache_dir: &Path, max_bytes: u64) -> Result<(u64, u64)> {
    if max_bytes == 0 {
        return Ok((0, 0));
    }
    let entries = match fs::read_dir(cache_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e.into()),
    };
    let mut files: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
    let mut total: u64 = 0;
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "jpg") {
            continue;
        }
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {
                let len = meta.len();
                let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                total = total.saturating_add(len);
                files.push((mtime, path, len));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    if total <= max_bytes {
        return Ok((0, 0));
    }
    let target = (u128::from(max_bytes) * 9 / 10) as u64;
    files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut removed_files = 0;
    let mut removed_bytes = 0;
    for (_, path, size) in files {
        if total <= target {
            break;
        }
        match fs::remove_file(&path) {
            Ok(()) => {
                total = total.saturating_sub(size);
                removed_files += 1;
                removed_bytes += size;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                total = total.saturating_sub(size);
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok((removed_files, removed_bytes))
}

pub(crate) fn schedule_upscale_eviction(app: &App) {
    if app.settings().server.upscale_cache_max_mb == 0 {
        return;
    }
    {
        let mut state = lock(&app.0.upscale_evicting);
        state.1 = true;
        if state.0 {
            return;
        }
        state.0 = true;
    }
    let app = app.clone();
    tokio::spawn(async move {
        struct ResetOnPanic(App);
        impl Drop for ResetOnPanic {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    let mut state = lock(&self.0.0.upscale_evicting);
                    state.0 = false;
                    state.1 = false;
                }
            }
        }
        let _guard = ResetOnPanic(app.clone());
        loop {
            {
                let mut state = lock(&app.0.upscale_evicting);
                if !state.1 {
                    state.0 = false;
                    return;
                }
                state.1 = false;
            }
            let max_mb = app.settings().server.upscale_cache_max_mb;
            if max_mb == 0 {
                continue;
            }
            let max_bytes = max_mb.saturating_mul(1024 * 1024);
            let cache_dir = app.0.config.data_dir.join("cache/upscale");
            let res =
                tokio::task::spawn_blocking(move || evict_upscale_cache(&cache_dir, max_bytes))
                    .await;
            match res {
                Ok(Ok((files, bytes))) if files > 0 => {
                    app.invalidate_cache_usage();
                    tracing::info!(
                        removed_files = files,
                        removed_bytes = bytes,
                        max_mb,
                        "超分缓存超出上限，已按 LRU 清理"
                    );
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => tracing::warn!(%error, "超分缓存 LRU 清理失败"),
                Err(error) => tracing::warn!(%error, "超分缓存 LRU 清理任务中断"),
            }
        }
    });
}

async fn read_cached_async(app: &App, path: PathBuf) -> Result<Option<Vec<u8>>> {
    app.blocking(move |_| match fs::read(&path) {
        Ok(bytes) => {
            touch_lru_if_stale(&path);
            Ok(Some(bytes))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    })
    .await
}

pub(crate) fn persist_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

fn cleanup_stale_tmp(tmp_dir: &Path) {
    let Ok(entries) = fs::read_dir(tmp_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let res = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(error) = res {
            tracing::warn!(path = %path.display(), %error, "清理遗留超分临时文件失败");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_MAX_EDGE, MAX_TILE, MIN_MAX_EDGE, MIN_TILE, evict_upscale_cache, has_vulkan_error,
        is_all_black_rgb, is_constant_rgb, is_grayscale_image, is_upscayl_bin, resolve_models_arg,
        touch_lru_if_stale, validate_max_edge, validate_model, validate_tile,
    };
    use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};
    use std::{
        fs,
        path::Path,
        time::{Duration, SystemTime},
    };

    #[test]
    fn validates_cli_bounds_and_model_name() {
        assert!(validate_tile(MIN_TILE).is_ok());
        assert!(validate_tile(MAX_TILE).is_ok());
        assert!(validate_tile(63).is_err());
        assert!(validate_tile(513).is_err());
        assert!(validate_tile(1024).is_err());

        assert!(validate_max_edge(MIN_MAX_EDGE).is_ok());
        assert!(validate_max_edge(MAX_MAX_EDGE).is_ok());
        assert!(validate_max_edge(255).is_err());
        assert!(validate_max_edge(8193).is_err());

        for ok in ["realesr-animevideov3", "model_v2.1", "A0"] {
            assert!(validate_model(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-flag",
            ".",
            "..",
            "a..b",
            "../evil",
            "a/b",
            "a b",
            "a;rm",
            &"a".repeat(129),
        ] {
            assert!(validate_model(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn detects_vulkan_errors_and_constant_frames() {
        assert!(has_vulkan_error("vkQueueSubmit failed -4"));
        assert!(has_vulkan_error(
            "radv/amdgpu: The CS has been cancelled because the context is lost."
        ));
        assert!(has_vulkan_error("VKQUEUESUBMIT FAILED"));
        assert!(!has_vulkan_error("0.00% 100.00%"));

        let black = RgbImage::from_pixel(4, 4, Rgb([0, 0, 0]));
        assert!(is_constant_rgb(&black));
        assert!(is_all_black_rgb(&black));

        let solid = RgbImage::from_pixel(4, 4, Rgb([200, 100, 50]));
        assert!(is_constant_rgb(&solid));
        assert!(!is_all_black_rgb(&solid));

        let mut varied = solid.clone();
        varied.put_pixel(1, 2, Rgb([201, 100, 50]));
        assert!(!is_constant_rgb(&varied));
        assert!(!is_all_black_rgb(&varied));
    }

    #[test]
    fn detects_grayscale_images_while_preserving_small_color_accents() {
        let luma = DynamicImage::ImageLuma8(GrayImage::from_pixel(16, 16, Luma([120])));
        assert!(is_grayscale_image(&luma));

        // Near-gray RGB scan with subtle chroma <= 4
        let near_gray = RgbImage::from_fn(100, 100, |x, y| {
            let base = ((x + y) % 240) as u8;
            Rgb([base, base.saturating_add(2), base.saturating_add(4)])
        });
        assert!(is_grayscale_image(&DynamicImage::ImageRgb8(
            near_gray.clone()
        )));

        // Adding a tiny 4x4 (0.16% >= 0.05%) bright red stamp flips detection to color
        let mut stamped = near_gray;
        for y in 0..4 {
            for x in 0..4 {
                stamped.put_pixel(x, y, Rgb([240, 20, 20]));
            }
        }
        assert!(!is_grayscale_image(&DynamicImage::ImageRgb8(stamped)));

        // Full color image is not grayscale
        let color = RgbImage::from_pixel(20, 20, Rgb([200, 140, 90]));
        assert!(!is_grayscale_image(&DynamicImage::ImageRgb8(color)));
    }

    #[test]
    fn detects_upscayl_bin_and_resolves_models_symlink() {
        assert!(is_upscayl_bin(Path::new("/nix/store/abc/bin/upscayl-bin")));
        assert!(is_upscayl_bin(Path::new("upscayl-ncnn")));
        assert!(!is_upscayl_bin(Path::new(
            "/nix/store/abc/bin/realesrgan-ncnn-vulkan"
        )));

        let root = tempfile::tempdir().unwrap();
        let with_models = root.path().join("my-models");
        let without_models = root.path().join("custom-weights");
        let job_dir = root.path().join("job-1");
        fs::create_dir_all(&with_models).unwrap();
        fs::create_dir_all(&without_models).unwrap();
        fs::create_dir_all(&job_dir).unwrap();

        assert_eq!(
            resolve_models_arg(&with_models, &job_dir).ok(),
            Some(with_models.clone())
        );
        let linked = resolve_models_arg(&without_models, &job_dir).ok().unwrap();
        assert_eq!(linked, job_dir.join("models"));
        assert!(linked.to_string_lossy().contains("models"));
        assert_eq!(fs::read_link(&linked).unwrap(), without_models);
        // Calling a second time (retry inside the same job dir) succeeds idempotently
        assert_eq!(
            resolve_models_arg(&without_models, &job_dir).ok(),
            Some(linked)
        );
    }

    #[test]
    fn evicts_oldest_cache_files_to_90_percent_and_preserves_touched_and_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let tmp_dir = dir.path().join(".tmp");
        fs::create_dir_all(&tmp_dir).unwrap();
        fs::write(tmp_dir.join("in.png"), vec![1u8; 500]).unwrap();
        fs::write(dir.path().join(".tmpStaging"), vec![2u8; 500]).unwrap();

        let now = SystemTime::now();
        let write_aged = |name: &str, bytes: usize, age_secs: u64| {
            let p = dir.path().join(name);
            fs::write(&p, vec![7u8; bytes]).unwrap();
            let f = fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(now - Duration::from_secs(age_secs)).unwrap();
            p
        };

        let p_touched = write_aged("a.jpg", 400, 600);
        let p_oldest = write_aged("b.jpg", 400, 300);
        let p_newest = write_aged("c.jpg", 400, 10);

        // 0 disables eviction
        assert_eq!(evict_upscale_cache(dir.path(), 0).unwrap(), (0, 0));

        // Touch p_touched (> 60s stale) so its mtime refreshes to now; p_newest (< 60s) unchanged
        let newest_mtime = fs::metadata(&p_newest).unwrap().modified().unwrap();
        touch_lru_if_stale(&p_touched);
        touch_lru_if_stale(&p_newest);
        assert_eq!(
            fs::metadata(&p_newest).unwrap().modified().unwrap(),
            newest_mtime
        );
        assert!(
            fs::metadata(&p_touched).unwrap().modified().unwrap()
                > fs::metadata(&p_oldest).unwrap().modified().unwrap()
        );

        // Total is 1200 > max 1000; target is 900 -> removing only p_oldest (400) brings total to 800 <= 900
        let (removed_files, removed_bytes) = evict_upscale_cache(dir.path(), 1000).unwrap();
        assert_eq!((removed_files, removed_bytes), (1, 400));
        assert!(!p_oldest.exists());
        assert!(p_touched.exists());
        assert!(p_newest.exists());
        assert!(tmp_dir.join("in.png").is_file());
        assert!(dir.path().join(".tmpStaging").is_file());
    }

    #[tokio::test]
    async fn schedule_upscale_eviction_reruns_when_cap_lowered_mid_eviction() {
        let root = tempfile::tempdir().unwrap();
        let content_dir = root.path().join("content");
        let data_dir = root.path().join("data");
        fs::create_dir(&content_dir).unwrap();
        let app = crate::App::open(crate::Config {
            content_dir,
            data_dir: data_dir.clone(),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        })
        .await
        .unwrap();

        let cache_dir = data_dir.join("cache/upscale");
        fs::create_dir_all(&cache_dir).unwrap();
        let now = SystemTime::now();
        for (name, age) in [("old.jpg", 300u64), ("new.jpg", 10u64)] {
            let p = cache_dir.join(name);
            fs::write(&p, vec![3u8; 700 * 1024]).unwrap();
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(now - Duration::from_secs(age))
                .unwrap();
        }

        // Hold `(running = true, again = false)` to simulate an active eviction pass.
        {
            let mut st = crate::lock(&app.0.upscale_evicting);
            *st = (true, false);
        }
        // Lower cap to 1 MiB (total on disk is ~1.4 MiB) and schedule eviction while already running.
        app.update_settings(
            serde_json::from_str(r#"{"upscale_cache_max_mb": 1}"#).unwrap(),
            |all| &mut all.server,
        )
        .unwrap();
        super::schedule_upscale_eviction(&app);
        // Contended call must record `again = true` rather than dropping the request.
        assert_eq!(*crate::lock(&app.0.upscale_evicting), (true, true));

        // Reset running flag and run a fresh scheduled pass to verify eviction honors the new 1 MiB cap.
        *crate::lock(&app.0.upscale_evicting) = (false, false);
        super::schedule_upscale_eviction(&app);
        let started = std::time::Instant::now();
        while cache_dir.join("old.jpg").exists() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "eviction did not remove old.jpg under 1 MiB cap"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(cache_dir.join("new.jpg").exists());
        app.shutdown().await;
    }
}
