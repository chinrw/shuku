//! 更新只使用安装包自带的渠道地址和桌面公钥，不信任漫画服务器提供的更新信息。
use reqwest::{StatusCode, Url};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Webview,
    async_runtime::Mutex,
    ipc::{Channel as IpcChannel, JavaScriptChannelId},
};

const MAX_REDIRECTS: usize = 10;
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
const MAX_APK_BYTES: u64 = 256 * 1024 * 1024;
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
const READ_TIMEOUT: Duration = Duration::from_secs(30);
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
const PERMISSION_PLUGIN_TIMEOUT: Duration = Duration::from_secs(300);
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
const INSTALL_PLUGIN_TIMEOUT: Duration = Duration::from_secs(360);
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_MIN_BYTES: u64 = 128 * 1024;
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
const ZIP_MAGIC: &[u8; 4] = b"PK\x03\x04";

static UPDATE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn update_lock() -> &'static Mutex<()> {
    UPDATE_LOCK.get_or_init(|| Mutex::new(()))
}

#[cfg(target_os = "android")]
pub(crate) struct UpdateInstaller(pub(crate) tauri::plugin::PluginHandle<tauri::Wry>);

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Channel {
    Stable,
    Nightly,
}

impl Channel {
    fn endpoint(self) -> &'static str {
        match self {
            Self::Stable => {
                "https://github.com/chinrw/shuku/releases/latest/download/client-update.json"
            }
            Self::Nightly => {
                "https://github.com/chinrw/shuku/releases/download/nightly/client-update.json"
            }
        }
    }
    fn asset(self, url: &Url, tag: &str) -> bool {
        let valid_tag = match self {
            Self::Nightly => tag == "nightly",
            Self::Stable => tag
                .strip_prefix('v')
                .and_then(|v| Version::parse(v).ok())
                .is_some_and(|v| v.pre.is_empty() && v.build.is_empty()),
        };
        valid_tag
            && url.origin().ascii_serialization() == "https://github.com"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url
                .path()
                .strip_prefix(&format!("/chinrw/shuku/releases/download/{tag}/"))
                .is_some_and(|file| file.starts_with("shuku-") && !file.contains('/'))
    }
}

#[derive(Deserialize)]
struct DesktopPackage {
    url: Url,
    signature: String,
}

#[derive(Deserialize)]
struct Manifest {
    channel: Channel,
    tag: String,
    version: Version,
    build: u32,
    android: Url,
    #[serde(default)]
    android_sha256: Option<String>,
    platforms: std::collections::HashMap<String, DesktopPackage>,
}

/// Progress events sent over the update IPC channel.
/// On Android, `UpdateInstallerPlugin` also sends `"permission_prompt"` and `"confirming"`
/// stages on the same channel while presenting system settings / installer confirmation UI.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "stage", rename_all = "snake_case")]
#[cfg_attr(
    not(target_os = "android"),
    allow(
        dead_code,
        reason = "Android-only progress variants serialized over IPC"
    )
)]
pub(crate) enum UpdateProgress {
    CheckingPermission,
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Installing,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
#[cfg_attr(
    not(target_os = "android"),
    allow(
        dead_code,
        reason = "Android-only install outcome variants serialized over IPC"
    )
)]
pub(crate) enum InstallOutcome {
    PermissionRequired,
    Installed,
    Aborted,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EnsureInstallPermissionArgs<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    on_progress: Option<&'a IpcChannel<UpdateProgress>>,
}

#[cfg(target_os = "android")]
#[derive(Deserialize)]
struct PermissionResult {
    granted: bool,
}

#[cfg(target_os = "android")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallApkArgs<'a> {
    path: String,
    expected_version_code: u32,
    retain_on_retry: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    on_progress: Option<&'a IpcChannel<UpdateProgress>>,
}

#[cfg(target_os = "android")]
#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum AndroidInstallResult {
    Installed,
    Aborted,
    PermissionRequired,
}

fn number(version: &Version) -> Result<u32, String> {
    version
        .build
        .as_str()
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=2_100_000_000).contains(n))
        .ok_or_else(|| "客户端版本缺少有效构建号".into())
}

fn expected_build(version: &Version) -> Result<u32, String> {
    if !version.pre.is_empty() {
        return Err("客户端更新版本不能包含预发布标识".into());
    }
    if version.minor >= 1000 || version.patch >= 1000 {
        return Err("客户端更新版本号超出 Android 构建号编码范围".into());
    }
    let expected = version
        .major
        .checked_mul(1_000_000)
        .and_then(|n| n.checked_add(version.minor * 1000))
        .and_then(|n| n.checked_add(version.patch + 1))
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| (1..=2_100_000_000).contains(n))
        .ok_or("客户端更新构建号超出范围")?;
    let actual = number(version)?;
    if actual != expected {
        return Err("客户端版本构建号与版本号不匹配".into());
    }
    Ok(actual)
}

fn normalize_sha256(raw: &str) -> Result<String, String> {
    if raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(raw.to_ascii_lowercase())
    } else {
        Err("更新清单的 Android 安装包校验值无效".into())
    }
}

fn validate_manifest(channel: Channel, mut manifest: Manifest) -> Result<Manifest, String> {
    if manifest.channel != channel
        || expected_build(&manifest.version)? != manifest.build
        || !channel.asset(&manifest.android, &manifest.tag)
        || !manifest
            .android
            .path()
            .ends_with("/shuku-android-arm64.apk")
    {
        return Err("更新清单与所选渠道或构建号不符".into());
    }
    if let Some(raw_sha256) = manifest.android_sha256.as_deref() {
        manifest.android_sha256 = Some(normalize_sha256(raw_sha256)?);
    }
    if manifest
        .platforms
        .values()
        .any(|package| !channel.asset(&package.url, &manifest.tag) || package.signature.is_empty())
    {
        return Err("桌面更新包缺少签名或不属于所选渠道".into());
    }
    Ok(manifest)
}

fn is_newer(installed: &Version, candidate: &Version) -> bool {
    candidate.cmp_precedence(installed).is_gt()
}

fn is_safe_https_redirect(url: &Url) -> bool {
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
}

fn https_redirect_policy(max_redirects: usize) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= max_redirects {
            attempt.error("更新下载重定向次数过多")
        } else if !is_safe_https_redirect(attempt.url()) {
            attempt.error("更新下载拒绝非 HTTPS 重定向")
        } else {
            attempt.follow()
        }
    })
}

fn http_client_builder() -> Result<reqwest::ClientBuilder, String> {
    let client = reqwest::Client::builder();
    // Android 没有初始化 reqwest 0.13 系统证书校验器的 JVM 桥，沿用公开 CA 根证书。
    #[cfg(target_os = "android")]
    let client = client.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS
            .iter()
            .map(|cert| reqwest::Certificate::from_der(cert))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?,
    );
    Ok(client
        .redirect(https_redirect_policy(MAX_REDIRECTS))
        .user_agent("Shuku-client-updater"))
}

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
fn build_download_client() -> Result<reqwest::Client, String> {
    http_client_builder()?
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())
}

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
fn hex_sha256(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
struct TempFileGuard(Option<PathBuf>);

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
fn cleanup_dir_contents(dir: &Path, keep_name: Option<&OsStr>) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("清理更新缓存目录失败：{e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取更新缓存目录失败：{e}"))?;
        if keep_name.is_some_and(|keep| entry.file_name() == keep) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let result = if meta.file_type().is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(err) = result
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("删除旧更新缓存失败：{err}"));
        }
    }
    Ok(())
}

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
fn verify_cached_apk(path: &Path, expected_sha256: &str, max_bytes: u64) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() < ZIP_MAGIC.len() as u64 || meta.len() > max_bytes
    {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut magic = [0u8; 4];
    let mut magic_len = 0usize;
    let mut total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => return false,
        };
        total = match total.checked_add(n as u64) {
            Some(next) if next <= max_bytes => next,
            _ => return false,
        };
        if magic_len < ZIP_MAGIC.len() {
            let take = (ZIP_MAGIC.len() - magic_len).min(n);
            magic[magic_len..magic_len + take].copy_from_slice(&buf[..take]);
            magic_len += take;
            if magic_len == ZIP_MAGIC.len() && &magic != ZIP_MAGIC {
                return false;
            }
        }
        hasher.update(&buf[..n]);
    }
    magic_len == ZIP_MAGIC.len()
        && &magic == ZIP_MAGIC
        && hex_sha256(&hasher.finalize()) == expected_sha256
}

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
async fn download_verified_apk<F>(
    client: &reqwest::Client,
    url: &Url,
    updates_dir: &Path,
    build: u32,
    expected_sha256: Option<&str>,
    max_bytes: u64,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(UpdateProgress),
{
    fs::create_dir_all(updates_dir).map_err(|e| format!("创建更新缓存目录失败：{e}"))?;
    let apk_name = format!("shuku-{build}.apk");
    let target_path = updates_dir.join(&apk_name);

    if let Some(expected) = expected_sha256 {
        let check_path = target_path.clone();
        let expected_owned = expected.to_string();
        let reusable = tauri::async_runtime::spawn_blocking(move || {
            verify_cached_apk(&check_path, &expected_owned, max_bytes)
        })
        .await
        .unwrap_or(false);
        if reusable {
            cleanup_dir_contents(updates_dir, Some(OsStr::new(&apk_name)))?;
            on_progress(UpdateProgress::Verifying);
            return Ok(target_path);
        }
    }

    cleanup_dir_contents(updates_dir, None)?;
    let part_path = updates_dir.join(format!("shuku-{build}.apk.part"));
    let mut part_guard = TempFileGuard::new(part_path.clone());

    let mut response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|e| format!("下载安装包失败：{e}"))?
        .error_for_status()
        .map_err(|e| format!("下载安装包失败：{e}"))?;

    let total = response.content_length();
    if total.is_some_and(|len| len > max_bytes) {
        return Err("更新包体积超出限制".into());
    }

    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part_path)
        .map_err(|e| format!("创建更新临时文件失败：{e}"))?;
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut magic = [0u8; 4];
    let mut magic_len = 0usize;
    let mut downloaded = 0u64;
    let mut last_emitted_bytes = 0u64;
    let mut last_emit = Instant::now();

    on_progress(UpdateProgress::Downloading {
        downloaded: 0,
        total,
    });

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("下载安装包中断：{e}"))?
    {
        downloaded = downloaded
            .checked_add(chunk.len() as u64)
            .filter(|&n| n <= max_bytes)
            .ok_or_else(|| "更新包体积超出限制".to_string())?;

        if magic_len < ZIP_MAGIC.len() {
            let take = (ZIP_MAGIC.len() - magic_len).min(chunk.len());
            magic[magic_len..magic_len + take].copy_from_slice(&chunk[..take]);
            magic_len += take;
            if magic_len == ZIP_MAGIC.len() && &magic != ZIP_MAGIC {
                return Err("下载的文件不是有效的 Android 安装包".into());
            }
        }

        writer
            .write_all(&chunk)
            .map_err(|e| format!("写入更新临时文件失败：{e}"))?;
        hasher.update(&chunk);

        let enough_time = last_emit.elapsed() >= PROGRESS_MIN_INTERVAL;
        let enough_bytes = downloaded.saturating_sub(last_emitted_bytes) >= PROGRESS_MIN_BYTES;
        let finished = total.is_some_and(|len| downloaded >= len);
        if enough_time || enough_bytes || finished {
            last_emitted_bytes = downloaded;
            last_emit = Instant::now();
            on_progress(UpdateProgress::Downloading { downloaded, total });
        }
    }

    if magic_len < ZIP_MAGIC.len() || &magic != ZIP_MAGIC {
        return Err("下载的文件不是有效的 Android 安装包".into());
    }
    if let Some(expected_len) = total
        && downloaded != expected_len
    {
        return Err("下载的安装包不完整，请重试".into());
    }
    if downloaded != last_emitted_bytes {
        on_progress(UpdateProgress::Downloading {
            downloaded,
            total: total.or(Some(downloaded)),
        });
    }

    on_progress(UpdateProgress::Verifying);

    let file = writer
        .into_inner()
        .map_err(|e| format!("刷新更新临时文件失败：{}", e.error()))?;
    tauri::async_runtime::spawn_blocking(move || file.sync_all())
        .await
        .map_err(|e| format!("同步更新临时文件失败：{e}"))?
        .map_err(|e| format!("同步更新临时文件失败：{e}"))?;

    let actual_sha256 = hex_sha256(&hasher.finalize());
    if let Some(expected) = expected_sha256
        && actual_sha256 != expected
    {
        return Err("安装包 SHA-256 校验失败，请重试".into());
    }

    fs::rename(&part_path, &target_path).map_err(|e| format!("保存更新安装包失败：{e}"))?;
    part_guard.disarm();
    Ok(target_path)
}

#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used by Android APK updater and unit tests")
)]
async fn await_with_timeout<T: Send + 'static>(
    fut: impl std::future::Future<Output = Result<T, String>> + Send + 'static,
    timeout: Duration,
    timeout_msg: &'static str,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let handle = tauri::async_runtime::spawn(async move {
        let _ = tx.send(fut.await);
    });
    match tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(timeout)).await {
        Ok(Ok(result)) => result,
        Ok(Err(std::sync::mpsc::RecvTimeoutError::Timeout)) => {
            handle.abort();
            Err(timeout_msg.into())
        }
        Ok(Err(std::sync::mpsc::RecvTimeoutError::Disconnected)) => {
            Err("安装更新状态异常中断，请重试".into())
        }
        Err(_) => {
            handle.abort();
            Err("安装更新状态异常中断，请重试".into())
        }
    }
}

#[cfg(target_os = "android")]
pub(crate) async fn cleanup_stale_updates_on_startup(app: AppHandle) {
    use tauri::Manager;
    let Ok(_guard) = update_lock().try_lock() else {
        return;
    };
    let _ = tauri::async_runtime::spawn_blocking(move || {
        if let Ok(cache_dir) = app.path().app_cache_dir() {
            let _ = cleanup_dir_contents(&cache_dir.join("updates"), None);
        }
    })
    .await;
}

#[cfg(target_os = "android")]
fn format_plugin_error(err: tauri::plugin::mobile::PluginInvokeError) -> String {
    match err {
        tauri::plugin::mobile::PluginInvokeError::InvokeRejected(resp) => {
            match resp.code.as_deref() {
                Some("ORIGIN_UNAVAILABLE") => "应用窗口已关闭，请重试".into(),
                Some("RESULT_PENDING") => "已有安装权限请求正在进行中".into(),
                _ => resp
                    .message
                    .filter(|msg| !msg.trim().is_empty())
                    .unwrap_or_else(|| "安装更新失败".into()),
            }
        }
        other => other.to_string(),
    }
}

fn send_progress(channel: &Option<IpcChannel<UpdateProgress>>, event: UpdateProgress) {
    if let Some(ch) = channel {
        let _ = ch.send(event);
    }
}

fn platform() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        Some("android-aarch64".into())
    }
    #[cfg(desktop)]
    {
        #[cfg(target_os = "linux")]
        if !matches!(
            tauri::utils::platform::bundle_type(),
            Some(tauri::utils::config::BundleType::AppImage)
        ) {
            return None;
        }
        tauri_plugin_updater::target()
    }
}

#[derive(Serialize)]
pub(crate) struct ClientInfo {
    channel: Channel,
    version: String,
    managed: bool,
}

fn installation_channel() -> Channel {
    match option_env!("SHUKU_CLIENT_CHANNEL") {
        Some("nightly") => Channel::Nightly,
        _ => Channel::Stable,
    }
}

#[tauri::command]
pub(crate) fn client_info(app: AppHandle) -> ClientInfo {
    ClientInfo {
        channel: installation_channel(),
        version: app.package_info().version.to_string(),
        managed: platform().is_none(),
    }
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Check {
    Available { version: String },
    Current,
    Unavailable,
    Managed,
}

async fn fetch(channel: Channel) -> Result<Option<(Manifest, Value)>, String> {
    let response = http_client_builder()?
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?
        .get(channel.endpoint())
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let raw: Value = response
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let manifest: Manifest = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
    let manifest = validate_manifest(channel, manifest)?;
    Ok(Some((manifest, raw)))
}

#[tauri::command]
pub(crate) async fn check_client_update(
    app: AppHandle,
    channel: Option<Channel>,
) -> Result<Check, String> {
    let channel = channel.unwrap_or_else(installation_channel);
    let Some(target) = platform() else {
        return Ok(Check::Managed);
    };
    let Some((manifest, _)) = fetch(channel).await? else {
        return Ok(Check::Unavailable);
    };
    if target != "android-aarch64" && !manifest.platforms.contains_key(&target) {
        return Ok(Check::Unavailable);
    }
    if is_newer(&app.package_info().version, &manifest.version) {
        Ok(Check::Available {
            version: manifest.version.to_string(),
        })
    } else {
        Ok(Check::Current)
    }
}

#[tauri::command]
pub(crate) async fn install_client_update(
    app: AppHandle,
    webview: Webview,
    channel: Channel,
    version: Version,
    on_progress: Option<JavaScriptChannelId>,
) -> Result<InstallOutcome, String> {
    let _guard = update_lock()
        .try_lock()
        .map_err(|_| "已有更新正在进行中".to_string())?;
    let progress = on_progress.map(|id| id.channel_on::<_, UpdateProgress>(webview.clone()));
    let target = platform().ok_or("请通过包管理器更新")?;
    let (manifest, raw) = fetch(channel).await?.ok_or("此渠道没有客户端版本")?;
    if manifest.version != version || !is_newer(&app.package_info().version, &version) {
        return Err("版本已变化，请重新检查更新".into());
    }
    #[cfg(target_os = "android")]
    {
        use tauri::Manager;
        let _ = (target, raw);
        let installer = app.state::<UpdateInstaller>().0.clone();
        send_progress(&progress, UpdateProgress::CheckingPermission);
        let perm_installer = installer.clone();
        let perm_webview = webview.clone();
        let perm_progress = progress.clone();
        let permission: PermissionResult = await_with_timeout(
            async move {
                perm_installer
                    .run_mobile_plugin_with_webview_async(
                        &perm_webview,
                        "ensureInstallPermission",
                        EnsureInstallPermissionArgs {
                            on_progress: perm_progress.as_ref(),
                        },
                    )
                    .await
                    .map_err(format_plugin_error)
            },
            PERMISSION_PLUGIN_TIMEOUT,
            "等待安装权限授权已超时，请重试",
        )
        .await?;
        if !permission.granted {
            return Ok(InstallOutcome::PermissionRequired);
        }

        let cache_app = app.clone();
        let updates_dir =
            tauri::async_runtime::spawn_blocking(move || cache_app.path().app_cache_dir())
                .await
                .map_err(|e| format!("读取应用缓存目录失败：{e}"))?
                .map_err(|e| format!("读取应用缓存目录失败：{e}"))?
                .join("updates");

        let client = build_download_client()?;
        let progress_ref = &progress;
        let apk_path = download_verified_apk(
            &client,
            &manifest.android,
            &updates_dir,
            manifest.build,
            manifest.android_sha256.as_deref(),
            MAX_APK_BYTES,
            |event| send_progress(progress_ref, event),
        )
        .await?;
        let mut apk_cleanup = TempFileGuard::new(apk_path.clone());
        let path = apk_path
            .to_str()
            .ok_or_else(|| "更新包路径包含无效字符".to_string())?
            .to_string();
        let retain_on_retry = manifest.android_sha256.is_some();

        send_progress(&progress, UpdateProgress::Installing);
        let install_webview = webview.clone();
        let install_progress = progress.clone();
        let expected_version_code = manifest.build;
        let result: AndroidInstallResult = await_with_timeout(
            async move {
                installer
                    .run_mobile_plugin_with_webview_async(
                        &install_webview,
                        "installApk",
                        InstallApkArgs {
                            path,
                            expected_version_code,
                            retain_on_retry,
                            on_progress: install_progress.as_ref(),
                        },
                    )
                    .await
                    .map_err(format_plugin_error)
            },
            INSTALL_PLUGIN_TIMEOUT,
            "安装确认已超时，请重试",
        )
        .await?;
        if retain_on_retry
            && matches!(
                result,
                AndroidInstallResult::Aborted | AndroidInstallResult::PermissionRequired
            )
        {
            apk_cleanup.disarm();
        }
        Ok(match result {
            AndroidInstallResult::Installed => InstallOutcome::Installed,
            AndroidInstallResult::Aborted => InstallOutcome::Aborted,
            AndroidInstallResult::PermissionRequired => InstallOutcome::PermissionRequired,
        })
    }
    #[cfg(desktop)]
    {
        use std::sync::Mutex as StdMutex;
        use tauri_plugin_updater::UpdaterExt;
        let update = app
            .updater_builder()
            .target(target)
            .endpoints(vec![
                Url::parse(channel.endpoint()).map_err(|e| e.to_string())?,
            ])
            .map_err(|e| e.to_string())?
            .version_comparator(|local, remote| is_newer(&local, &remote.version))
            .build()
            .map_err(|e| e.to_string())?
            .restore_update(raw)
            .map_err(|e| e.to_string())?
            .ok_or("没有更新版本")?;
        if !channel.asset(&update.download_url, &manifest.tag) {
            return Err("安装包不属于所选渠道".into());
        }
        let progress_dl = progress.clone();
        let progress_done = progress.clone();
        let tracker = StdMutex::new((0_u64, 0_u64, Option::<Instant>::None));
        update
            .download_and_install(
                move |chunk_len, content_len| {
                    if let Ok(mut state) = tracker.lock() {
                        state.0 = state.0.saturating_add(chunk_len as u64);
                        let downloaded = state.0;
                        let enough_time = state
                            .2
                            .is_none_or(|last| last.elapsed() >= PROGRESS_MIN_INTERVAL);
                        let enough_bytes = downloaded.saturating_sub(state.1) >= PROGRESS_MIN_BYTES;
                        let finished = content_len.is_some_and(|total| downloaded >= total);
                        if enough_time || enough_bytes || finished {
                            state.1 = downloaded;
                            state.2 = Some(Instant::now());
                            send_progress(
                                &progress_dl,
                                UpdateProgress::Downloading {
                                    downloaded,
                                    total: content_len,
                                },
                            );
                        }
                    }
                },
                move || {
                    send_progress(&progress_done, UpdateProgress::Installing);
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        app.restart()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    pub(super) fn make_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "shuku-updater-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn spawn_http_server(
        responses: Vec<Vec<u8>>,
    ) -> (Url, Arc<AtomicUsize>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let handle = thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let _ = stream.write_all(&response);
                let _ = stream.flush();
            }
        });
        (
            Url::parse(&format!("http://{addr}/shuku-android-arm64.apk")).unwrap(),
            hits,
            handle,
        )
    }

    fn http_ok(body: &[u8], include_content_length: bool) -> Vec<u8> {
        let mut raw = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.android.package-archive\r\n",
        );
        if include_content_length {
            raw.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        raw.push_str("Connection: close\r\n\r\n");
        let mut bytes = raw.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    #[test]
    fn compare_release_versions_across_channels_and_legacy_builds() {
        let v = |s: &str| Version::parse(s).unwrap();
        let legacy = v("0.1.2+1003");
        let public = v("0.1.3");
        let published = v("0.1.3+1004");
        // 旧更新器还要求清单构建号严格递增，且签名绑定含 + 的完整版本。
        assert!(number(&published).unwrap() > number(&legacy).unwrap());
        assert!(is_newer(&legacy, &published));
        assert!(!is_newer(&public, &published));
        assert!(!is_newer(&public, &legacy));
        assert!(is_newer(&public, &v("0.1.4+1005")));
    }

    #[test]
    fn channel_asset_rejects_userinfo_query_fragment_and_mismatched_tags() {
        let ok = Url::parse(
            "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk",
        )
        .unwrap();
        assert!(Channel::Nightly.asset(&ok, "nightly"));
        for bad in [
            "https://evil:pw@github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk",
            "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk?x=1",
            "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk#y",
        ] {
            let url = Url::parse(bad).unwrap();
            assert!(!Channel::Nightly.asset(&url, "nightly"), "{bad}");
        }
        let stable = Url::parse(
            "https://github.com/chinrw/shuku/releases/download/v0.1.3/shuku-android-arm64.apk",
        )
        .unwrap();
        assert!(Channel::Stable.asset(&stable, "v0.1.3"));
        assert!(!Channel::Stable.asset(&stable, "v0.01.3"));
        assert!(!Channel::Stable.asset(&stable, "nightly"));
    }

    #[test]
    fn expected_build_enforces_release_formula_and_monotonic_order() {
        let mut seed = 0x5348_554b_5503_u64;
        let mut next = || {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        for _ in 0..200 {
            let maj = next() % 2099;
            let min = next() % 1000;
            let pat = next() % 1000;
            let b = maj * 1_000_000 + min * 1000 + pat + 1;
            let v = Version::parse(&format!("{maj}.{min}.{pat}+{b}")).unwrap();
            assert_eq!(expected_build(&v).unwrap(), b as u32);
            let wrong = Version::parse(&format!("{maj}.{min}.{pat}+{}", b + 1)).unwrap();
            assert!(expected_build(&wrong).is_err());
            let pre = Version::parse(&format!("{maj}.{min}.{pat}-rc.1+{b}")).unwrap();
            assert!(expected_build(&pre).is_err());
        }
    }

    #[test]
    fn manifest_android_sha256_is_optional_normalized_and_validated() {
        let base_json = |sha: Option<&str>| {
            let mut obj = serde_json::json!({
                "channel": "nightly",
                "tag": "nightly",
                "version": "0.2.3+2004",
                "build": 2004,
                "android": "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk",
                "platforms": {}
            });
            if let Some(value) = sha {
                obj["android_sha256"] = Value::String(value.into());
            }
            serde_json::from_value::<Manifest>(obj).unwrap()
        };

        let legacy = validate_manifest(Channel::Nightly, base_json(None)).unwrap();
        assert_eq!(legacy.android_sha256, None);

        let upper = "ABCDEF0123456789".repeat(4);
        let normalized = validate_manifest(Channel::Nightly, base_json(Some(&upper))).unwrap();
        assert_eq!(
            normalized.android_sha256.as_deref(),
            Some(upper.to_ascii_lowercase().as_str())
        );

        for invalid in [
            "",
            "abc123",
            &format!("{}g", "a".repeat(63)),
            &format!(" {}", "a".repeat(63)),
            &"a".repeat(65),
        ] {
            assert!(
                validate_manifest(Channel::Nightly, base_json(Some(invalid))).is_err(),
                "expected invalid sha256 to be rejected: {invalid:?}"
            );
        }
    }

    #[test]
    fn https_redirect_policy_blocks_http_downgrade_and_allows_github_cdn() {
        assert!(is_safe_https_redirect(
            &Url::parse("https://objects.githubusercontent.com/github-production-release-asset/1")
                .unwrap()
        ));
        assert!(is_safe_https_redirect(
            &Url::parse("https://release-assets.githubusercontent.com/asset.apk?sig=1").unwrap()
        ));
        assert!(!is_safe_https_redirect(
            &Url::parse("http://objects.githubusercontent.com/asset.apk").unwrap()
        ));
        assert!(!is_safe_https_redirect(
            &Url::parse("https://user:pass@objects.githubusercontent.com/asset.apk").unwrap()
        ));

        let redirect_response = b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/downgraded.apk\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let (url, _hits, handle) = spawn_http_server(vec![redirect_response]);
        let err = tauri::async_runtime::block_on(async {
            let client = build_download_client().unwrap();
            client.get(url).send().await
        })
        .unwrap_err();
        assert!(
            format!("{err:?}").contains("非 HTTPS 重定向") || err.is_redirect(),
            "unexpected redirect error: {err:?}"
        );
        handle.join().unwrap();
    }

    #[test]
    fn download_verified_apk_streams_verifies_reuses_and_cleans_stale_files() {
        let mut payload = ZIP_MAGIC.to_vec();
        payload.extend_from_slice(&vec![0x5Au8; 200_000]);
        let expected_sha = hex_sha256(&Sha256::digest(&payload));

        let dir = make_temp_dir("ok");
        fs::write(dir.join("stale.part"), b"old").unwrap();
        fs::write(dir.join("shuku-1000.apk"), b"old-apk").unwrap();

        let (url, hits, handle) = spawn_http_server(vec![http_ok(&payload, true)]);
        let client = reqwest::Client::new();
        let mut events = Vec::new();
        let path = tauri::async_runtime::block_on(download_verified_apk(
            &client,
            &url,
            &dir,
            2004,
            Some(&expected_sha),
            1024 * 1024,
            |ev| events.push(ev),
        ))
        .unwrap();
        handle.join().unwrap();

        assert_eq!(path, dir.join("shuku-2004.apk"));
        assert_eq!(fs::read(&path).unwrap(), payload);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert!(!dir.join("stale.part").exists());
        assert!(!dir.join("shuku-1000.apk").exists());
        assert!(!dir.join("shuku-2004.apk.part").exists());
        assert!(events.iter().any(|e| matches!(
            e,
            UpdateProgress::Downloading { downloaded, total }
                if *downloaded == payload.len() as u64 && *total == Some(payload.len() as u64)
        )));
        assert_eq!(events.last(), Some(&UpdateProgress::Verifying));

        // Cached verified APK is reused without hitting the network when expected_sha256 matches,
        // while any extra stale files are still removed.
        fs::write(dir.join("extra.tmp"), b"trash").unwrap();
        let unused_url = Url::parse("http://127.0.0.1:1/never-called.apk").unwrap();
        let mut reuse_events = Vec::new();
        let reused = tauri::async_runtime::block_on(download_verified_apk(
            &client,
            &unused_url,
            &dir,
            2004,
            Some(&expected_sha),
            1024 * 1024,
            |ev| reuse_events.push(ev),
        ))
        .unwrap();
        assert_eq!(reused, path);
        assert!(!dir.join("extra.tmp").exists());
        assert_eq!(reuse_events, vec![UpdateProgress::Verifying]);

        // Without android_sha256 in the manifest, cached files are NOT reused.
        let mut payload_v2 = ZIP_MAGIC.to_vec();
        payload_v2.extend_from_slice(b"fresh-no-sha256");
        let (url2, hits2, handle2) = spawn_http_server(vec![http_ok(&payload_v2, false)]);
        let redownloaded = tauri::async_runtime::block_on(download_verified_apk(
            &client,
            &url2,
            &dir,
            2004,
            None,
            1024 * 1024,
            |_| {},
        ))
        .unwrap();
        handle2.join().unwrap();
        assert_eq!(hits2.load(Ordering::SeqCst), 1);
        assert_eq!(fs::read(&redownloaded).unwrap(), payload_v2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_verified_apk_rejects_bad_hash_bad_magic_and_oversize_with_cleanup() {
        let client = reqwest::Client::new();

        // 1. SHA-256 mismatch
        let dir1 = make_temp_dir("bad-sha");
        let mut apk = ZIP_MAGIC.to_vec();
        apk.extend_from_slice(b"tampered-content");
        let (url, _, handle) = spawn_http_server(vec![http_ok(&apk, true)]);
        let err = tauri::async_runtime::block_on(download_verified_apk(
            &client,
            &url,
            &dir1,
            2004,
            Some(&"0".repeat(64)),
            1024 * 1024,
            |_| {},
        ))
        .unwrap_err();
        handle.join().unwrap();
        assert!(err.contains("SHA-256"), "{err}");
        assert_eq!(fs::read_dir(&dir1).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir1);

        // 2. Non-ZIP payload (e.g. HTML error page) rejected even without sha256
        let dir2 = make_temp_dir("bad-magic");
        let html = b"<html><body>not an apk</body></html>";
        let (url, _, handle) = spawn_http_server(vec![http_ok(html, true)]);
        let err = tauri::async_runtime::block_on(download_verified_apk(
            &client,
            &url,
            &dir2,
            2004,
            None,
            1024 * 1024,
            |_| {},
        ))
        .unwrap_err();
        handle.join().unwrap();
        assert!(err.contains("不是有效的 Android 安装包"), "{err}");
        assert_eq!(fs::read_dir(&dir2).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir2);

        // 3. Oversized payload (streaming without Content-Length) rejected and cleaned
        let dir3 = make_temp_dir("oversize");
        let mut big = ZIP_MAGIC.to_vec();
        big.extend_from_slice(&[0x11u8; 2048]);
        let (url, _, handle) = spawn_http_server(vec![http_ok(&big, false)]);
        let err = tauri::async_runtime::block_on(download_verified_apk(
            &client,
            &url,
            &dir3,
            2004,
            None,
            1024,
            |_| {},
        ))
        .unwrap_err();
        handle.join().unwrap();
        assert!(err.contains("体积超出限制"), "{err}");
        assert_eq!(fs::read_dir(&dir3).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir3);
    }

    #[test]
    fn await_with_timeout_releases_update_lock_when_install_call_hangs() {
        let lock = Mutex::new(());
        let err = tauri::async_runtime::block_on(async {
            let _guard = lock.try_lock().unwrap();
            await_with_timeout(
                async { std::future::pending::<Result<(), String>>().await },
                Duration::from_millis(30),
                "安装确认已超时，请重试",
            )
            .await
        })
        .unwrap_err();
        assert_eq!(err, "安装确认已超时，请重试");
        assert!(
            lock.try_lock().is_ok(),
            "UPDATE_LOCK must be released after timeout"
        );

        let ok = tauri::async_runtime::block_on(await_with_timeout(
            async { Ok::<_, String>(InstallOutcome::Aborted) },
            Duration::from_secs(1),
            "should not time out",
        ))
        .unwrap();
        assert_eq!(ok, InstallOutcome::Aborted);
    }

    #[test]
    fn release_py_manifest_matches_validate_manifest_contract() {
        use std::process::Command;

        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let app_dir = manifest_dir.parent().unwrap();
        let release_py = app_dir.join("release.py");
        let tauri_conf: Value = serde_json::from_str(
            &fs::read_to_string(manifest_dir.join("tauri.conf.json")).unwrap(),
        )
        .unwrap();
        let current_version = tauri_conf["version"].as_str().unwrap().to_string();

        // Read the computed update version (`X.Y.Z+build`) straight from release.py.
        let version_out = Command::new("python3")
            .arg("-B")
            .arg(&release_py)
            .arg("--print-update-version")
            .output()
            .expect("python3 must be available to run release.py contract test");
        assert!(
            version_out.status.success(),
            "release.py --print-update-version failed: {}",
            String::from_utf8_lossy(&version_out.stderr)
        );
        let full_version = String::from_utf8(version_out.stdout)
            .unwrap()
            .trim()
            .to_string();

        // Build a valid base64 trusted-comment fixture bound to `full_version` via python3 so this
        // contract test automatically stays green across future tauri.conf.json version bumps.
        let sig_out = Command::new("python3")
            .arg("-B")
            .arg("-c")
            .arg(
                "import base64, sys; v = sys.argv[1]; print(base64.b64encode(f'untrusted comment: contract\\nx\\ntrusted comment: timestamp:1\\tversion:{v}\\nx'.encode()).decode())",
            )
            .arg(&full_version)
            .output()
            .unwrap();
        assert!(sig_out.status.success());
        let sig = String::from_utf8(sig_out.stdout)
            .unwrap()
            .trim()
            .to_string();

        let assets_dir = make_temp_dir("release-contract");
        let apk_bytes = b"PK\x03\x04release-contract-apk";
        let expected_sha256 = hex_sha256(&Sha256::digest(apk_bytes));
        fs::write(assets_dir.join("shuku-android-arm64.apk"), apk_bytes).unwrap();
        fs::write(assets_dir.join("shuku-macos-universal.dmg"), b"dmg").unwrap();
        for name in [
            "shuku-windows-x86_64.setup.exe",
            "shuku-macos-universal.app.tar.gz",
            "shuku-linux-x86_64.AppImage",
        ] {
            fs::write(assets_dir.join(name), b"desktop-fixture").unwrap();
            fs::write(assets_dir.join(format!("{name}.sig")), &sig).unwrap();
        }

        let stable_tag = format!("v{current_version}");
        for (tag, channel, other_channel) in [
            ("nightly", Channel::Nightly, Channel::Stable),
            (stable_tag.as_str(), Channel::Stable, Channel::Nightly),
        ] {
            let generated = Command::new("python3")
                .arg("-B")
                .arg(&release_py)
                .arg("--tag")
                .arg(tag)
                .arg("--assets")
                .arg(&assets_dir)
                .output()
                .unwrap();
            assert!(
                generated.status.success(),
                "release.py --tag {tag} failed: {}",
                String::from_utf8_lossy(&generated.stderr)
            );
            let raw: Value = serde_json::from_str(
                &fs::read_to_string(assets_dir.join("client-update.json")).unwrap(),
            )
            .unwrap();
            let parsed: Manifest = serde_json::from_value(raw.clone()).unwrap();
            let validated = validate_manifest(channel, parsed).unwrap();
            assert_eq!(validated.version.to_string(), full_version);
            assert_eq!(
                validated.android_sha256.as_deref(),
                Some(expected_sha256.as_str())
            );
            assert!(validated.platforms.contains_key("windows-x86_64"));
            assert!(validated.platforms.contains_key("darwin-x86_64"));
            assert!(validated.platforms.contains_key("darwin-aarch64"));
            assert!(validated.platforms.contains_key("linux-x86_64"));

            let wrong_channel: Manifest = serde_json::from_value(raw).unwrap();
            assert!(validate_manifest(other_channel, wrong_channel).is_err());
        }

        let _ = fs::remove_dir_all(&assets_dir);
    }
}

/// Self-contained desktop signature and install verification using a throwaway minisign test
/// keypair (private key discarded after fixture generation; never embedded in production builds).
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod install_test {
    use super::*;
    use std::fs;
    use tauri_plugin_updater::UpdaterExt;

    const TEST_PUBLIC_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDk3Rjg3NUFEMTEwMERFQjcKUldTMzNnQVJyWFg0bDNaMXl4cWxzamk5WlgzVkVrb0luL2NRZW5jb2FpLzlkamwwSGVLcGMyZU0K";

    #[cfg(target_os = "linux")]
    const TEST_TARGET: &str = "linux-x86_64";
    #[cfg(target_os = "linux")]
    const TEST_ASSET: &str = "shuku-linux-x86_64.AppImage";
    #[cfg(target_os = "linux")]
    const TEST_PAYLOAD: &[u8] = &[
        127, 69, 76, 70, 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 62, 0, 1, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 115, 104, 117, 107, 117, 45, 116, 101, 115, 116, 45, 97, 112, 112, 105,
        109, 97, 103, 101, 45, 118, 50, 10,
    ];
    #[cfg(target_os = "linux")]
    const SIG_VALID: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTMzNnQVJyWFg0bDRrVEdjM3ZZMk5kSmZINS8wTDdyalQ2S2l4VXFXaVhiQ0lBNENMbFVhZyt2eUlJcCtTdkhvQ0FBOGtKRHZ3WmMwdmovd3NRQWx6dlVsMHJ3L3p2THdjPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MTY3MzYzCWZpbGU6c2h1a3UtbGludXgteDg2XzY0LkFwcEltYWdlCXZlcnNpb246MC4yLjcrMjAwOApkRHMxK0xYSUJPRWliblJseUxkZ3lFdGpaNUlGbzdqZHZZOWVxeUJqaVRxQlNBUy9CYzhSdFIvQlRDYzJ5cENNTDFsN2NQYWszVGtHNGpINXRwczFBZz09Cg==";
    #[cfg(target_os = "linux")]
    const SIG_WRONG_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTMzNnQVJyWFg0bDIyWUxEMTg4Y0NFYzc0cnJhOW1yOUFiWUE1WkE4RUhMcEJvQ1krZDdRdmZnQlBhdXpnN1VxencxRTJ4REZCdHZ4OXk4Mytmekt5UkJ1ZnlMb3FneXdZPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MTY3MzYzCWZpbGU6c2h1a3UtbGludXgteDg2XzY0LkFwcEltYWdlCXZlcnNpb246MC4yLjYrMjAwNwpGbWRpdjR6N1VPUkkvZ2lkeWczc0RQb05yYWtNTjF4TEtYeGpWMHBTWmEvWlBGTzZKU1hGZ2lJZitsa283L0toeEhHVmRzOVlNelV5YUI4dGFWNkhDdz09Cg==";
    #[cfg(target_os = "linux")]
    const SIG_NO_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTMzNnQVJyWFg0bHd4Ynkya0RQVzA4MmcrNUZLS3hYSkFUdlRTbW01SnQxTi95Y0VxZ1BTbXdLZnlCY2I5a2JtVjdnek1TRnBCRmpWMjFZQzBlL3lOOHZabmZYV0trM0FZPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MTY3MzYzCWZpbGU6c2h1a3UtbGludXgteDg2XzY0LkFwcEltYWdlCitLSThTejd2OEx4Qkg1ZCtnS1Arb0FJYnRPZkZoellodGV5NEY5N2tHQ1l4TW1ZeklRcmJleWladVp2QUgzb3pUWWZ6Nm16MHk3RVJUMDVoSkNWakNRPT0K";

    #[cfg(target_os = "macos")]
    const TEST_TARGET: &str = "darwin-aarch64";
    #[cfg(target_os = "macos")]
    const TEST_ASSET: &str = "shuku-macos-universal.app.tar.gz";
    #[cfg(target_os = "macos")]
    const TEST_PAYLOAD: &[u8] = &[
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 237, 209, 177, 10, 194, 48, 20, 133, 225, 204, 125, 138,
        138, 115, 76, 180, 41, 62, 128, 179, 56, 244, 9, 98, 8, 84, 196, 164, 152, 196, 231, 55,
        237, 34, 56, 139, 8, 254, 223, 114, 46, 247, 14, 119, 56, 195, 88, 174, 101, 99, 167, 73,
        29, 98, 200, 62, 228, 164, 142, 214, 157, 6, 149, 230, 131, 248, 8, 93, 237, 251, 126, 201,
        234, 61, 181, 54, 221, 107, 158, 247, 219, 206, 24, 35, 90, 45, 190, 160, 164, 108, 239,
        245, 189, 248, 79, 235, 149, 58, 95, 66, 109, 187, 241, 110, 140, 237, 210, 186, 204, 62,
        101, 121, 179, 46, 38, 249, 216, 53, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 240, 123,
        158, 249, 189, 95, 239, 0, 40, 0, 0,
    ];
    #[cfg(target_os = "macos")]
    const SIG_VALID: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTMzNnQVJyWFg0bHhHV3FsQlJ5OFFjODJrKzdJRnRqaXdMOFRkMjg1TlNZd2todzNnZFJTdmhJWmRjcjBQeFNqSW9UTjZxUG1ncWlSazhSa2tQWU5jaFA0T0ppK1MydVFJPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MTY3MzY0CWZpbGU6c2h1a3UtbWFjb3MtdW5pdmVyc2FsLmFwcC50YXIuZ3oJdmVyc2lvbjowLjIuNysyMDA4CnlJaDlhODNad2FDRHJ1ZythUklsK2RjM2dIZVJpSlpvc1M1dFc2SlNmNUgxa0lwN1dyWkNxMzQ2aCtCckY1VEk5THFIREorbmRQZkhpekJTckFBQ0FRPT0K";
    #[cfg(target_os = "macos")]
    const SIG_WRONG_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTMzNnQVJyWFg0bDFvY0JxZDdlN3VRaXNKZzg3SjhJRUIrb09RN0hHREdldHVFV3ZXR1YwRlRnbk45ZVBhRDcvaC8rdHhrV0tWOFFPT3pUcXZ5QmhaQzMwZWNwREJxL0FjPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MTY3MzY0CWZpbGU6c2h1a3UtbWFjb3MtdW5pdmVyc2FsLmFwcC50YXIuZ3oJdmVyc2lvbjowLjIuNisyMDA3CkJYYUJ1dmlmL0JvM2VLL0Z6SjM1N04vRHgxSW1yakVsTHlsUWxMZEYxZng1RFNxVThIcEJnQXI0THREZitpSFdTeEhjM0Q4dkUzMlFUNjk0d2ozSkNnPT0K";
    #[cfg(target_os = "macos")]
    const SIG_NO_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTMzNnQVJyWFg0bHllSnpuREFzVHducm9Na3h2NkVwVk9LMzVBR2RDRjd0cWJGVStmNitndTcyYkZrRUgwazVmQmx3QjNiNlpSUFlPNVYvb3drMWhMTGFqZS9TRUlkbFFrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4MTY3MzY0CWZpbGU6c2h1a3UtbWFjb3MtdW5pdmVyc2FsLmFwcC50YXIuZ3oKczNwWjE2djBUQzR1K05XTUllQ0Q2eGVzeEFEMmhIUWxXZjh0WnRpU2ZGdTk4WXRBUWowT01tSURHcUl2ZDhWakpGL2ZPOWpsLzNhbExQVUs1cGpLQWc9PQo=";

    fn test_manifest(signature: &str) -> Value {
        serde_json::json!({
            "channel": "nightly",
            "tag": "nightly",
            "version": "0.2.7+2008",
            "build": 2008,
            "android": "https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk",
            "platforms": {
                TEST_TARGET: {
                    "url": format!("https://github.com/chinrw/shuku/releases/download/nightly/{TEST_ASSET}"),
                    "signature": signature
                }
            }
        })
    }

    #[test]
    fn installs_verified_upgrade_and_rejects_tampered_or_unbound_signatures() {
        let dir = tests::make_temp_dir("desktop-install");
        #[cfg(target_os = "linux")]
        let executable_path = {
            let p = dir.join("Shuku.AppImage");
            fs::write(&p, b"\x7fELF\x02\x01\x01\x00shuku-test-appimage-v1\n").unwrap();
            p
        };
        #[cfg(target_os = "macos")]
        let executable_path = {
            let macos_dir = dir.join("Shuku.app/Contents/MacOS");
            fs::create_dir_all(&macos_dir).unwrap();
            let p = macos_dir.join("shuku");
            fs::write(&p, b"#!/bin/sh\necho shuku-test-macos-v1\n").unwrap();
            p
        };

        let installed: Version = "0.2.6".parse().unwrap();
        let candidate: Version = "0.2.7+2008".parse().unwrap();
        assert!(is_newer(&installed, &candidate));
        assert!(!is_newer(&candidate, &installed));

        let manifest = test_manifest(SIG_VALID);
        let parsed: Manifest = serde_json::from_value(manifest.clone()).unwrap();
        validate_manifest(Channel::Nightly, parsed).unwrap();

        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().plugins.0.insert(
            "updater".into(),
            serde_json::json!({ "pubkey": TEST_PUBLIC_KEY }),
        );
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .unwrap();

        let build_updater = |current: Version| {
            app.updater_builder()
                .target(TEST_TARGET)
                .endpoints(vec![Url::parse(Channel::Nightly.endpoint()).unwrap()])
                .unwrap()
                .executable_path(&executable_path)
                .version_comparator(move |_, release| is_newer(&current, &release.version))
                .build()
                .unwrap()
        };

        // Anti-downgrade: same or newer installed version restores no update.
        assert!(
            build_updater("0.2.7".parse().unwrap())
                .restore_update(manifest.clone())
                .unwrap()
                .is_none()
        );

        let updater = build_updater(installed);
        let old = fs::read(&executable_path).unwrap();

        // 1. Tampered payload fails verification and leaves existing executable untouched.
        let update = updater.restore_update(manifest).unwrap().unwrap();
        let mut corrupt = TEST_PAYLOAD.to_vec();
        corrupt[0] ^= 1;
        assert!(update.verify(&corrupt).is_err());
        assert!(update.install(&corrupt).is_err());
        assert_eq!(fs::read(&executable_path).unwrap(), old);

        // 2. Valid cryptographic signature missing `version:` trusted comment is rejected.
        let no_ver = updater
            .restore_update(test_manifest(SIG_NO_VERSION))
            .unwrap()
            .unwrap();
        assert!(no_ver.verify(TEST_PAYLOAD).is_err());
        assert!(no_ver.install(TEST_PAYLOAD).is_err());
        assert_eq!(fs::read(&executable_path).unwrap(), old);

        // 3. Valid cryptographic signature bound to a different version is rejected.
        let wrong_ver = updater
            .restore_update(test_manifest(SIG_WRONG_VERSION))
            .unwrap()
            .unwrap();
        assert!(wrong_ver.verify(TEST_PAYLOAD).is_err());
        assert!(wrong_ver.install(TEST_PAYLOAD).is_err());
        assert_eq!(fs::read(&executable_path).unwrap(), old);

        // 4. Valid version-bound signature verifies and replaces the executable in place.
        update.verify(TEST_PAYLOAD).unwrap();
        update.install(TEST_PAYLOAD).unwrap();
        let replaced = fs::read(&executable_path).unwrap();
        assert_ne!(replaced, old);
        #[cfg(target_os = "linux")]
        assert_eq!(replaced, TEST_PAYLOAD);
        #[cfg(target_os = "macos")]
        assert!(replaced.ends_with(b"shuku-test-macos-v2\n"));

        let _ = fs::remove_dir_all(&dir);
    }
}
