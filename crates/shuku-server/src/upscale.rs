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
    ImageEncoder, RgbImage,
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
    sync::{Arc, Mutex},
    time::Duration,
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
/// High-quality JPEG encoding for derived 2x pages (`image-webp` in `image` 0.25 is lossless-only).
pub(crate) const UPSCALE_JPEG_QUALITY: u8 = 92;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpscaleConfig {
    pub bin: PathBuf,
    pub gpu: u32,
    pub tile: u32,
    pub max_edge: u32,
    pub model: String,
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
        format!("{id}-{version}-{page_index}-x{SCALE}-{}", self.config.model)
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
                &in_path,
                &out_path,
                self.config.tile,
                in_w,
                in_h,
                input_constant,
                input_all_black,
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
                        &in_path,
                        &out_path,
                        RETRY_TILE,
                        in_w,
                        in_h,
                        input_constant,
                        input_all_black,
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
}

enum PrepareResult {
    Ready(PreparedInput),
    Skipped,
    Fallback(String),
}

fn prepare_input(tmp_root: &Path, original: &[u8], max_edge: u32) -> PrepareResult {
    let rgb = match crate::decode::decode(original, crate::images::MAX_PIXELS) {
        Ok(img) => img.into_rgb8(),
        Err(Error::Http {
            status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            ..
        }) => return PrepareResult::Skipped,
        Err(e) => return PrepareResult::Fallback(format!("解码原图失败：{e}")),
    };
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
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "single internal helper keeping attempt validation self-contained"
)]
async fn run_and_verify_attempt(
    config: &UpscaleConfig,
    in_path: &Path,
    out_path: &Path,
    tile: u32,
    in_w: u32,
    in_h: u32,
    input_constant: bool,
    input_all_black: bool,
) -> std::result::Result<Vec<u8>, AttemptError> {
    let mut cmd = Command::new(&config.bin);
    cmd.arg("-i")
        .arg(in_path)
        .arg("-o")
        .arg(out_path)
        .arg("-n")
        .arg(&config.model)
        .arg("-s")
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
    tokio::task::spawn_blocking(move || {
        verify_and_encode_output(&out_path, in_w, in_h, input_constant, input_all_black)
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
    JpegEncoder::new_with_quality(&mut jpeg, UPSCALE_JPEG_QUALITY)
        .encode(
            out_rgb.as_raw(),
            out_w,
            out_h,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| AttemptError::Fatal(format!("编码超分 JPEG 失败：{e}")))?;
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

async fn read_cached_async(path: PathBuf) -> Result<Option<Vec<u8>>> {
    tokio::task::spawn_blocking(move || match fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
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
        MAX_MAX_EDGE, MAX_TILE, MIN_MAX_EDGE, MIN_TILE, has_vulkan_error, is_all_black_rgb,
        is_constant_rgb, validate_max_edge, validate_model, validate_tile,
    };
    use image::{Rgb, RgbImage};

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
}
