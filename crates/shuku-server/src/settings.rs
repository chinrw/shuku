//! 控制台设置，按功能分组存进 SQLite `setting` 表；支持 `--settings` 启动文件覆盖。

use crate::{App, Error, Result, lock};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_SCAN_INTERVAL_HOURS: u32 = 24 * 30;
pub(crate) const DEFAULT_UPSCALE_CACHE_MAX_MB: u64 = 2048;
pub(crate) const MAX_UPSCALE_CACHE_MAX_MB: u64 = 1_048_576;
const BUSY_RECHECK: Duration = Duration::from_secs(60);
const MAX_LIST_ITEMS: usize = 100;
const MAX_ITEM_LEN: usize = 255;
const MAX_NAME_CHARS: usize = 100;

pub(crate) trait Group: Clone + Default + PartialEq + Serialize + DeserializeOwned {
    const KEY: &'static str;
    type Patch: DeserializeOwned;

    fn apply(&self, patch: Self::Patch) -> Result<Self>;
    fn normalize(self) -> Self {
        self
    }
    fn load(stored: shuku_store::Result<Option<Self>>) -> Self {
        match stored {
            Ok(stored) => stored.unwrap_or_default().normalize(),
            Err(error) => {
                tracing::warn!(key = Self::KEY, %error, "设置无法解析，使用默认值");
                Self::default()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ScanSettings {
    pub(crate) watch: bool,
    pub(crate) scan_hidden: bool,
    pub(crate) scan_interval_hours: u32,
    pub(crate) extra_skip: Vec<String>,
    pub(crate) series_from_top_dir: bool,
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            watch: true,
            scan_hidden: false,
            scan_interval_hours: 0,
            extra_skip: Vec::new(),
            series_from_top_dir: false,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScanPatch {
    watch: Option<bool>,
    scan_hidden: Option<bool>,
    scan_interval_hours: Option<u32>,
    extra_skip: Option<Vec<String>>,
    series_from_top_dir: Option<bool>,
}

impl Group for ScanSettings {
    const KEY: &'static str = "scan";
    type Patch = ScanPatch;

    fn apply(&self, patch: ScanPatch) -> Result<Self> {
        let mut u = self.clone();
        if let Some(hours) = patch.scan_interval_hours {
            if hours > MAX_SCAN_INTERVAL_HOURS {
                return Err(Error::bad_request(format!(
                    "scan_interval_hours 必须在 0 到 {MAX_SCAN_INTERVAL_HOURS} 之间"
                )));
            }
            u.scan_interval_hours = hours;
        }
        if let Some(v) = patch.scan_hidden {
            u.scan_hidden = v;
        }
        if let Some(v) = patch.watch {
            u.watch = v;
        }
        if let Some(v) = patch.series_from_top_dir {
            u.series_from_top_dir = v;
        }
        if let Some(patterns) = patch.extra_skip {
            u.extra_skip = clean_list("extra_skip", patterns, false, |p| !p.contains(['/', '\\']))?;
        }
        Ok(u)
    }

    fn normalize(mut self) -> Self {
        self.scan_interval_hours = self.scan_interval_hours.min(MAX_SCAN_INTERVAL_HOURS);
        self
    }
}

impl ScanSettings {
    pub(crate) fn skips(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.extra_skip
            .iter()
            .any(|p| wildcard_match(&p.to_lowercase(), &name))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ServerSettings {
    pub(crate) name: String,
    pub(crate) detect_webtoons: bool,
    pub(crate) allowed_hosts: Vec<String>,
    pub(crate) upscale_cache_max_mb: u64,
    pub(crate) upscale_mode: crate::upscale::UpscaleMode,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            detect_webtoons: true,
            allowed_hosts: Vec::new(),
            upscale_cache_max_mb: DEFAULT_UPSCALE_CACHE_MAX_MB,
            upscale_mode: crate::upscale::UpscaleMode::Gpu,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerPatch {
    name: Option<String>,
    detect_webtoons: Option<bool>,
    allowed_hosts: Option<Vec<String>>,
    upscale_cache_max_mb: Option<u64>,
    pub(crate) upscale_mode: Option<crate::upscale::UpscaleMode>,
}

impl ServerPatch {
    pub(crate) fn with_upscale_mode(mode: crate::upscale::UpscaleMode) -> Self {
        Self {
            upscale_mode: Some(mode),
            ..Self::default()
        }
    }
}

impl Group for ServerSettings {
    const KEY: &'static str = "server";
    type Patch = ServerPatch;

    fn apply(&self, patch: ServerPatch) -> Result<Self> {
        let mut u = self.clone();
        if let Some(name) = patch.name {
            let name = name.trim();
            if name.chars().count() > MAX_NAME_CHARS || name.contains(char::is_control) {
                return Err(Error::bad_request(format!(
                    "书库名最多 {MAX_NAME_CHARS} 个字，不能有换行"
                )));
            }
            u.name = name.to_owned();
        }
        if let Some(v) = patch.detect_webtoons {
            u.detect_webtoons = v;
        }
        if let Some(hosts) = patch.allowed_hosts {
            u.allowed_hosts = clean_list("allowed_hosts", hosts, true, |h| {
                !h.chars().any(|c| {
                    c.is_control() || c.is_whitespace() || matches!(c, '/' | ':' | '*' | '[' | ']')
                })
            })?;
        }
        if let Some(max_mb) = patch.upscale_cache_max_mb {
            if max_mb > MAX_UPSCALE_CACHE_MAX_MB {
                return Err(Error::bad_request(format!(
                    "upscale_cache_max_mb 必须在 0 到 {MAX_UPSCALE_CACHE_MAX_MB} 之间"
                )));
            }
            u.upscale_cache_max_mb = max_mb;
        }
        if let Some(mode) = patch.upscale_mode {
            u.upscale_mode = mode;
        }
        Ok(u)
    }

    fn normalize(mut self) -> Self {
        self.upscale_cache_max_mb = self.upscale_cache_max_mb.min(MAX_UPSCALE_CACHE_MAX_MB);
        self
    }
}

fn clean_list(
    field: &str,
    items: Vec<String>,
    ignore_case: bool,
    valid: impl Fn(&str) -> bool,
) -> Result<Vec<String>> {
    let mut cleaned: Vec<String> = Vec::new();
    for item in items {
        let item = item.trim();
        let dup = if ignore_case {
            cleaned.iter().any(|s| {
                s.trim_end_matches('.')
                    .eq_ignore_ascii_case(item.trim_end_matches('.'))
            })
        } else {
            cleaned.iter().any(|s| s == item)
        };
        if item.is_empty() || dup {
            continue;
        }
        if item.len() > MAX_ITEM_LEN || !valid(item) {
            return Err(Error::bad_request(format!("{field} 里的“{item}”无效")));
        }
        cleaned.push(item.to_owned());
    }
    if cleaned.len() > MAX_LIST_ITEMS {
        return Err(Error::bad_request(format!(
            "{field} 最多 {MAX_LIST_ITEMS} 项"
        )));
    }
    Ok(cleaned)
}

fn wildcard_match(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<char>, Vec<char>) =
        (pattern.chars().collect(), name.chars().collect());
    let (mut p, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && pattern[p] == name[n] {
            p += 1;
            n += 1;
        } else if let Some((sp, sn)) = star {
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, n));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&ch| ch == '*')
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct SettingsFile {
    scan: Option<ScanPatch>,
    server: Option<ServerPatch>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Settings {
    pub(crate) scan: ScanSettings,
    pub(crate) server: ServerSettings,
}

impl Settings {
    pub(crate) fn load(reader: &shuku_store::Reader) -> Self {
        Self {
            scan: ScanSettings::load(reader.setting(ScanSettings::KEY)),
            server: ServerSettings::load(reader.setting(ServerSettings::KEY)),
        }
    }
}

pub(crate) fn next_scan_delay(
    interval_hours: u32,
    last: SystemTime,
    now: SystemTime,
) -> Option<Duration> {
    (interval_hours != 0).then(|| {
        let interval = Duration::from_secs(u64::from(interval_hours) * 3600);
        interval.saturating_sub(now.duration_since(last).unwrap_or_default())
    })
}

impl App {
    pub(crate) fn settings(&self) -> arc_swap::Guard<Arc<Settings>> {
        self.0.settings.load()
    }

    pub(crate) fn update_settings<G: Group>(
        &self,
        patch: G::Patch,
        select: impl Fn(&mut Settings) -> &mut G,
    ) -> Result<G> {
        let _write_guard = lock(&self.0.settings_write);
        let mut next = (**self.0.settings.load()).clone();
        let updated = select(&mut next).apply(patch)?;
        if updated == *select(&mut next) {
            return Ok(updated);
        }
        self.write(|w| Ok(w.set_setting(G::KEY, &updated)?))?;
        tracing::info!(
            key = G::KEY,
            value = %serde_json::to_string(&updated).unwrap_or_default(),
            "设置已更新"
        );
        *select(&mut next) = updated.clone();
        self.0.settings.store(Arc::new(next));
        drop(_write_guard);
        self.0.settings_changed.notify_one();
        Ok(updated)
    }

    pub fn apply_settings_file(&self, path: &Path) -> Result<()> {
        let text = std::fs::read_to_string(path)?;
        let file: SettingsFile = serde_json::from_str(&text)
            .map_err(|e| Error::Config(format!("设置文件 {} 无效：{e}", path.display())))?;
        if let Some(patch) = &file.server
            && let (Some(mode), Some(upscaler)) = (patch.upscale_mode, &self.0.upscaler)
        {
            upscaler.validate_mode_choice(mode)?;
        }
        if let Some(patch) = file.scan {
            self.update_settings(patch, |all| &mut all.scan)?;
        }
        if let Some(patch) = file.server {
            self.update_settings(patch, |all| &mut all.server)?;
        }
        Ok(())
    }

    pub fn spawn_scheduler(&self) {
        let (app, changed) = (Arc::downgrade(&self.0), self.0.settings_changed.clone());
        tokio::spawn(async move {
            loop {
                let notified = changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let Some(inner) = app.upgrade() else { return };
                if inner.stopping.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let Some(delay) = App(inner).scheduled_scan_delay() else {
                    notified.await;
                    continue;
                };
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    () = notified => continue,
                }
                let Some(inner) = app.upgrade() else { return };
                if inner.stopping.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                let app = App(inner);
                if app.scheduled_scan_delay() == Some(Duration::ZERO) && app.start_background_scan()
                {
                    tracing::info!("开始定时扫描");
                }
            }
        });
    }

    fn scheduled_scan_delay(&self) -> Option<Duration> {
        let hours = self.settings().scan.scan_interval_hours;
        let (running, finished_at) = self.tasks(|t| t.scan.timing());
        if hours != 0 && running {
            return Some(BUSY_RECHECK);
        }
        let last = finished_at.map_or(self.0.started_at, |ms| {
            UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or_default())
        });
        next_scan_delay(hours, last, SystemTime::now())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_UPSCALE_CACHE_MAX_MB, Group, MAX_SCAN_INTERVAL_HOURS, MAX_UPSCALE_CACHE_MAX_MB,
        ScanPatch, ScanSettings, ServerSettings, next_scan_delay, wildcard_match,
    };
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn scheduled_scans_wait_for_the_rest_of_the_interval() {
        let (last, hour) = (
            UNIX_EPOCH + Duration::from_secs(1_000_000),
            Duration::from_secs(3600),
        );
        assert_eq!(next_scan_delay(0, last, last + hour), None);
        assert_eq!(next_scan_delay(6, last, last + hour), Some(hour * 5));
        assert_eq!(
            next_scan_delay(6, last, last + hour * 7),
            Some(Duration::ZERO)
        );
        assert_eq!(next_scan_delay(1, last, last - hour), Some(hour));
    }

    #[test]
    fn stored_values_fill_in_defaults_and_are_clamped() {
        let s = ScanSettings::load(Ok(Some(
            serde_json::from_str(r#"{"scan_interval_hours": 100000}"#).unwrap(),
        )));
        assert!(!s.scan_hidden && s.scan_interval_hours == MAX_SCAN_INTERVAL_HOURS);
        assert_eq!(ScanSettings::load(Ok(None)), ScanSettings::default());
        assert!(ServerSettings::load(Ok(None)).detect_webtoons);
        assert_eq!(
            ServerSettings::load(Ok(None)).upscale_cache_max_mb,
            DEFAULT_UPSCALE_CACHE_MAX_MB
        );
        let parsed_srv: ServerSettings =
            serde_json::from_str(r#"{"allowed_hosts": ["a.b"]}"#).unwrap();
        assert!(parsed_srv.detect_webtoons);
        assert_eq!(
            parsed_srv.upscale_cache_max_mb,
            DEFAULT_UPSCALE_CACHE_MAX_MB
        );
        let clamped_srv = ServerSettings::load(Ok(Some(
            serde_json::from_str(r#"{"upscale_cache_max_mb": 99999999}"#).unwrap(),
        )));
        assert_eq!(clamped_srv.upscale_cache_max_mb, MAX_UPSCALE_CACHE_MAX_MB);
    }

    #[test]
    fn patches_change_only_the_given_fields_and_are_validated() {
        let s = ScanSettings {
            watch: true,
            scan_hidden: true,
            scan_interval_hours: 12,
            extra_skip: Vec::new(),
            series_from_top_dir: false,
        };
        let u = s
            .apply(serde_json::from_str(r#"{"scan_interval_hours": 24}"#).unwrap())
            .unwrap();
        assert!(u.scan_hidden && u.watch && u.scan_interval_hours == 24);
        assert!(
            !s.apply(serde_json::from_str(r#"{"watch": false}"#).unwrap())
                .unwrap()
                .watch
        );
        assert!(
            s.apply(serde_json::from_str(r#"{"series_from_top_dir": true}"#).unwrap())
                .unwrap()
                .series_from_top_dir
        );
        assert!(
            serde_json::from_str::<ScanSettings>(r#"{"scan_hidden": true}"#)
                .unwrap()
                .watch
        );
        assert!(
            s.apply(serde_json::from_str(r#"{"scan_interval_hours": 721}"#).unwrap())
                .is_err()
        );
        assert!(serde_json::from_str::<ScanPatch>(r#"{"content_dir": "/"}"#).is_err());
        assert_eq!(
            s.apply(
                serde_json::from_str(r#"{"extra_skip": [" @eaDir ", "", "*.part", "@eaDir"]}"#)
                    .unwrap()
            )
            .unwrap()
            .extra_skip,
            ["@eaDir", "*.part"]
        );
        assert!(
            s.apply(serde_json::from_str(r#"{"extra_skip": ["a/b"]}"#).unwrap())
                .is_err()
        );
        let srv = ServerSettings::default();
        assert_eq!(
            srv.apply(
                serde_json::from_str(
                    r#"{"allowed_hosts": ["nas.example.ts.net", "NAS.example.ts.net."]}"#
                )
                .unwrap()
            )
            .unwrap()
            .allowed_hosts,
            ["nas.example.ts.net"]
        );
        for bad in [
            r#"{"allowed_hosts": ["evil.example:3002"]}"#,
            r#"{"allowed_hosts": ["[a].b"]}"#,
            r#"{"upscale_cache_max_mb": 1048577}"#,
        ] {
            assert!(srv.apply(serde_json::from_str(bad).unwrap()).is_err());
        }
        assert_eq!(
            srv.apply(serde_json::from_str(r#"{"upscale_cache_max_mb": 0}"#).unwrap())
                .unwrap()
                .upscale_cache_max_mb,
            0
        );
        assert_eq!(
            srv.apply(serde_json::from_str(r#"{"upscale_cache_max_mb": 1048576}"#).unwrap())
                .unwrap()
                .upscale_cache_max_mb,
            MAX_UPSCALE_CACHE_MAX_MB
        );
    }

    #[test]
    fn extra_skip_patterns_match_whole_names_with_stars() {
        let s = ScanSettings {
            extra_skip: vec!["@eaDir".into(), "*.PART".into(), "tmp*cache".into()],
            ..Default::default()
        };
        for name in ["@eadir", "book.part", "TMP-x-cache", "tmpcache"] {
            assert!(s.skips(name), "{name}");
        }
        for name in ["@eaDir2", "book.part.zip", "tmp-cache-old"] {
            assert!(!s.skips(name), "{name}");
        }
        assert!(
            wildcard_match("*", "")
                && wildcard_match("a*b*c", "aXbYc")
                && !wildcard_match("a*b", "ab c")
        );
    }

    #[tokio::test]
    async fn apply_settings_file_validates_upscale_mode_and_cli_can_override() {
        let root = tempfile::tempdir().unwrap();
        let content_dir = root.path().join("content");
        let data_dir = root.path().join("data");
        std::fs::create_dir(&content_dir).unwrap();
        let fake_gpu = root.path().join("fake-gpu");
        let fake_cpu = root.path().join("fake-cpu");
        std::fs::write(&fake_gpu, "#!/bin/sh\n").unwrap();
        std::fs::write(&fake_cpu, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&fake_gpu, &fake_cpu] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        // GPU-only server must reject `upscale_mode: "hybrid"` in `--settings` without applying scan patch.
        let gpu_only_app = crate::App::open(crate::Config {
            content_dir: content_dir.clone(),
            data_dir: data_dir.clone(),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: Some(crate::UpscaleConfig::new(&fake_gpu)),
        })
        .await
        .unwrap();
        let bad_file = root.path().join("bad-settings.json");
        std::fs::write(
            &bad_file,
            r#"{"scan":{"scan_hidden":true},"server":{"upscale_mode":"hybrid"}}"#,
        )
        .unwrap();
        assert!(gpu_only_app.apply_settings_file(&bad_file).is_err());
        assert!(!gpu_only_app.settings().scan.scan_hidden);
        assert_eq!(
            gpu_only_app.settings().server.upscale_mode,
            crate::UpscaleMode::Gpu
        );
        gpu_only_app.shutdown().await;

        // Hybrid server accepts `cpu` from `--settings`, and explicit CLI `set_upscale_mode` overrides it.
        let mut hybrid_cfg = crate::UpscaleConfig::new(&fake_gpu);
        hybrid_cfg.cpu_bin = Some(fake_cpu);
        let hybrid_app = crate::App::open(crate::Config {
            content_dir,
            data_dir: root.path().join("data-hybrid"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: Some(hybrid_cfg),
        })
        .await
        .unwrap();
        let good_file = root.path().join("good-settings.json");
        std::fs::write(&good_file, r#"{"server":{"upscale_mode":"cpu"}}"#).unwrap();
        hybrid_app.apply_settings_file(&good_file).unwrap();
        assert_eq!(
            hybrid_app.settings().server.upscale_mode,
            crate::UpscaleMode::Cpu
        );
        hybrid_app
            .set_upscale_mode(crate::UpscaleMode::Hybrid)
            .unwrap();
        assert_eq!(
            hybrid_app.settings().server.upscale_mode,
            crate::UpscaleMode::Hybrid
        );
        hybrid_app.shutdown().await;
    }
}
