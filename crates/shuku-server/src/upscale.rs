//! On-demand local 2x manga page upscaling via an external Vulkan upscaler (e.g. `realesrgan-ncnn-vulkan`).
//!
//! Empirical guardrails for low-CU integrated GPUs (2-CU RDNA 2 / RADV):
//! - Strictly serialize GPU subprocesses (`Semaphore(1)`), because concurrent workers degrade
//!   throughput and >= 4 workers trigger `amdgpu` compute timeouts (`vkQueueSubmit failed -4`).
//! - Cap tile size at `512` (retry once with `256` on timeout or Vulkan submit/context-lost errors).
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
use serde::Serialize;
use std::{
    collections::HashMap,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, atomic::Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::{Semaphore, watch},
};

pub const SCALE: u32 = 2;
pub const DEFAULT_GPU: u32 = 0;
pub const DEFAULT_TILE: u32 = 512;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpscaleConfig {
    pub bin: PathBuf,
    pub gpu: u32,
    pub tile: u32,
    pub max_edge: u32,
    pub model: String,
    pub models_dir: Option<PathBuf>,
    pub timeout: Duration,
}

impl UpscaleConfig {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            gpu: DEFAULT_GPU,
            tile: DEFAULT_TILE,
            max_edge: DEFAULT_MAX_EDGE,
            model: DEFAULT_MODEL.to_owned(),
            models_dir: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn validate(&self) -> Result<()> {
        validate_tile(self.tile).map_err(Error::Config)?;
        validate_max_edge(self.max_edge).map_err(Error::Config)?;
        validate_model(&self.model).map_err(Error::Config)?;
        if self.timeout.is_zero() {
            return Err(Error::Config("超分超时时间必须大于 0".into()));
        }
        let meta = fs::metadata(&self.bin)
            .map_err(|e| Error::Config(format!("超分程序 {} 不可用：{e}", self.bin.display())))?;
        if !meta.is_file() {
            return Err(Error::Config(format!(
                "超分程序 {} 不是可执行文件",
                self.bin.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(Error::Config(format!(
                    "超分程序 {} 缺少执行权限",
                    self.bin.display()
                )));
            }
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

pub fn validate_tile(tile: u32) -> std::result::Result<u32, String> {
    if (MIN_TILE..=MAX_TILE).contains(&tile) {
        Ok(tile)
    } else {
        Err(format!(
            "--upscale-tile 必须在 {MIN_TILE} 到 {MAX_TILE} 之间"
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

pub(crate) struct Upscaler {
    config: UpscaleConfig,
    cache_dir: PathBuf,
    tmp_dir: PathBuf,
    gpu_gate: Arc<Semaphore>,
    flights: Mutex<HashMap<String, watch::Receiver<Option<FlightOutcome>>>>,
}

struct LeaderGuard<'a> {
    upscaler: &'a Upscaler,
    key: String,
    tx: watch::Sender<Option<FlightOutcome>>,
    finished: bool,
}

impl LeaderGuard<'_> {
    fn finish(mut self, outcome: FlightOutcome) {
        self.finished = true;
        lock(&self.upscaler.flights).remove(&self.key);
        let _ = self.tx.send(Some(outcome));
    }
}

impl Drop for LeaderGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            lock(&self.upscaler.flights).remove(&self.key);
            let _ = self.tx.send(Some(FlightOutcome::Cancelled));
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

impl Upscaler {
    pub(crate) fn new(data_dir: &Path, mut config: UpscaleConfig) -> Result<Self> {
        config.validate()?;
        config.bin = std::path::absolute(&config.bin)?;
        if let Some(dir) = config.models_dir.take() {
            config.models_dir = Some(std::path::absolute(&dir)?);
        }
        let cache_dir = data_dir.join("cache/upscale");
        let tmp_dir = cache_dir.join(".tmp");
        fs::create_dir_all(&tmp_dir)?;
        cleanup_stale_tmp(&tmp_dir);
        // Ensure Mesa shader cache dir exists before any RADV child process runs under ProtectSystem=strict.
        fs::create_dir_all(data_dir.join("cache/mesa"))?;
        Ok(Self {
            config,
            cache_dir,
            tmp_dir,
            gpu_gate: Arc::new(Semaphore::new(1)),
            flights: Mutex::new(HashMap::new()),
        })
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

    fn enter_flight(
        &self,
        key: &str,
    ) -> std::result::Result<LeaderGuard<'_>, watch::Receiver<Option<FlightOutcome>>> {
        let mut flights = lock(&self.flights);
        if let Some(existing) = flights.get(key) {
            return Err(existing.clone());
        }
        let (tx, rx) = watch::channel(None);
        flights.insert(key.to_owned(), rx);
        Ok(LeaderGuard {
            upscaler: self,
            key: key.to_owned(),
            tx,
            finished: false,
        })
    }

    /// Return the 2x upscaled JPEG bytes for `base_key`, running the external GPU upscaler at most
    /// once per key (singleflight) and strictly one GPU job at a time (`Semaphore(1)`).
    pub(crate) async fn get_or_upscale<F>(
        &self,
        app: &App,
        base_key: &str,
        read_original: F,
    ) -> Result<UpscaleOutcome>
    where
        F: FnOnce() -> Result<Vec<u8>> + Send + 'static,
    {
        let cache_path = self.cache_path(base_key);
        let mut read_slot = Some(read_original);
        loop {
            if let Some(bytes) = read_cached_async(cache_path.clone()).await? {
                return Ok(UpscaleOutcome::Upscaled(Arc::new(bytes)));
            }
            let guard = match self.enter_flight(base_key) {
                Ok(guard) => guard,
                Err(mut rx) => {
                    let outcome = rx
                        .wait_for(|v| v.is_some())
                        .await
                        .ok()
                        .and_then(|v| v.clone())
                        .unwrap_or(FlightOutcome::Cancelled);
                    match outcome {
                        FlightOutcome::Ready(bytes) => return Ok(UpscaleOutcome::Upscaled(bytes)),
                        FlightOutcome::Skipped => return Ok(UpscaleOutcome::Skipped(None)),
                        FlightOutcome::Fallback => return Ok(UpscaleOutcome::Fallback(None)),
                        FlightOutcome::Cancelled => continue,
                    }
                }
            };
            // Double-check disk cache once we own the singleflight slot.
            if let Some(bytes) = read_cached_async(cache_path.clone()).await? {
                let shared = Arc::new(bytes);
                guard.finish(FlightOutcome::Ready(shared.clone()));
                return Ok(UpscaleOutcome::Upscaled(shared));
            }
            let reader = read_slot
                .take()
                .ok_or_else(|| Error::File("无法重复读取超分原图".into()))?;
            let original = tokio::task::spawn_blocking(reader).await??;

            if crate::images::animated(&original) {
                guard.finish(FlightOutcome::Skipped);
                return Ok(UpscaleOutcome::Skipped(Some(original)));
            }

            // Acquire strict single-concurrency GPU permit before decoding or touching temp files.
            let _permit = self
                .gpu_gate
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| Error::File("超分队列已关闭".into()))?;

            // Prepare temp dir + decoded input PNG (RAII TempDir cleans up on drop/cancel/panic).
            let tmp_root = self.tmp_dir.clone();
            let max_edge = self.config.max_edge;
            let original_for_prep = original.clone();
            let prepared = tokio::task::spawn_blocking(move || {
                prepare_input(&tmp_root, &original_for_prep, max_edge)
            })
            .await?;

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
                    guard.finish(FlightOutcome::Skipped);
                    return Ok(UpscaleOutcome::Skipped(Some(original)));
                }
                PrepareResult::Fallback(reason) => {
                    tracing::warn!(key = base_key, %reason, "超分输入准备失败，回退原图");
                    guard.finish(FlightOutcome::Fallback);
                    return Ok(UpscaleOutcome::Fallback(Some(original)));
                }
            };

            let out_path = job_dir.path().join("out.png");
            let attempt = run_and_verify_attempt(
                &self.config,
                job_dir.path(),
                &in_path,
                &out_path,
                self.config.tile,
                in_w,
                in_h,
                input_constant,
                input_all_black,
                input_grayscale,
                icc_profile.as_deref(),
            )
            .await;

            let jpeg_result = match attempt {
                Ok(bytes) => Ok(bytes),
                Err(AttemptError::Retryable(reason)) if self.config.tile > RETRY_TILE => {
                    tracing::warn!(
                        key = base_key,
                        tile = self.config.tile,
                        retry_tile = RETRY_TILE,
                        %reason,
                        "超分首次尝试触发可重试故障，改用小分块重试"
                    );
                    let _ = fs::remove_file(&out_path);
                    run_and_verify_attempt(
                        &self.config,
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
            };

            // TempDir drops right after this scope (before waking waiters), ensuring cleanup.
            drop(job_dir);
            drop(_permit);

            match jpeg_result {
                Ok(bytes) => {
                    let cache_dir = self.cache_dir.clone();
                    let persist_path = cache_path.clone();
                    let to_write = bytes.clone();
                    let persisted = tokio::task::spawn_blocking(move || {
                        persist_atomic(&cache_dir, &persist_path, &to_write)
                    })
                    .await?;
                    if let Err(error) = persisted {
                        tracing::warn!(key = base_key, %error, "写入超分缓存失败，本次仍返回超分结果");
                    } else {
                        *lock(&app.0.cache_usage) = None;
                        schedule_upscale_eviction(app);
                    }
                    let shared = Arc::new(bytes);
                    guard.finish(FlightOutcome::Ready(shared.clone()));
                    return Ok(UpscaleOutcome::Upscaled(shared));
                }
                Err(err) => {
                    tracing::warn!(key = base_key, error = %err.message(), "超分失败，回退原图");
                    guard.finish(FlightOutcome::Fallback);
                    return Ok(UpscaleOutcome::Fallback(Some(original)));
                }
            }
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
    reason = "single internal helper keeping attempt validation self-contained"
)]
async fn run_and_verify_attempt(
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
    let mut cmd = Command::new(&config.bin);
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
    if is_upscayl_bin(&config.bin) {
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

    let mut child = cmd
        .spawn()
        .map_err(|e| AttemptError::Fatal(format!("启动超分程序失败：{e}")))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let timed = tokio::time::timeout(config.timeout, async {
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
                config.timeout.as_millis()
            )));
        }
    };

    let status = wait_res.map_err(|e| AttemptError::Fatal(format!("等待超分进程失败：{e}")))?;
    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
    let stdout_text = String::from_utf8_lossy(&stdout_bytes);

    if has_vulkan_error(&stderr_text) || has_vulkan_error(&stdout_text) {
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
    let max_mb = app.settings().server.upscale_cache_max_mb;
    if max_mb == 0 {
        return;
    }
    if app
        .0
        .upscale_evicting
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let max_bytes = max_mb.saturating_mul(1024 * 1024);
    let app = app.clone();
    tokio::spawn(async move {
        struct ResetGuard(App);
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                self.0.0.upscale_evicting.store(false, Ordering::Release);
            }
        }
        let _guard = ResetGuard(app.clone());
        let cache_dir = app.0.config.data_dir.join("cache/upscale");
        let res =
            tokio::task::spawn_blocking(move || evict_upscale_cache(&cache_dir, max_bytes)).await;
        match res {
            Ok(Ok((files, bytes))) if files > 0 => {
                *lock(&app.0.cache_usage) = None;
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
    });
}

async fn read_cached_async(path: PathBuf) -> Result<Option<Vec<u8>>> {
    tokio::task::spawn_blocking(move || match fs::read(&path) {
        Ok(bytes) => {
            touch_lru_if_stale(&path);
            Ok(Some(bytes))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    })
    .await?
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
}
