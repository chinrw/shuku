//! 在线查找：E-Hentai（可选译成中文）、Bangumi 和 AniList。每个来源各自限速。
//!
//! E-Hentai/ExHentai 采用**逐 HTTP 请求**共享限速器（单本多步搜索、跨本队列与手动查找共用）
//! 叠加退避与持久化的滑动时间窗口配额，防止短时间连续请求导致 IP 封禁。

use super::{EH_MAX_QUOTA_MAX_BOOKS, EH_MAX_QUOTA_WINDOW_MINUTES, EhRateLimit, Provider, proposal};
use crate::{App, Error, Result, lock, now_ms, to_archive_page};
use axum::http::StatusCode;
use shuku_metadata::{
    Metadata, anilist, bangumi,
    ehentai::{self, UpstreamSignal},
    series::series_query,
    translate::{FetchOutcome, Translations},
};
use std::{
    collections::HashMap,
    future::Future,
    io::{Read, Write},
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Notify, time::Instant};

const TRANSLATION_FILE: &str = "db.text.json";
const TRANSLATION_LIMIT: u64 = 64 * 1024 * 1024;
const TRANSLATION_FETCH_STATE_KEY: &str = "translation_fetch_state";
const TRANSLATION_FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const TRANSLATION_AUTO_UPDATE_INTERVAL: Duration = Duration::from_secs(24 * 3600);
const TRANSLATION_AUTO_UPDATE_RETRY: Duration = Duration::from_secs(3600);
const TRANSLATION_MIN_SLEEP: Duration = Duration::from_secs(60);

/// Custom remote translation fetcher hook (used by integration tests to mock HTTP responses
/// while keeping production URL validation and atomic persistence paths active).
pub type TranslationFetcher = Arc<
    dyn Fn(
            String,
            Option<String>,
            Option<String>,
        ) -> Pin<Box<dyn Future<Output = shuku_metadata::Result<FetchOutcome>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct PersistedTranslationFetchState {
    url: String,
    etag: Option<String>,
    last_modified: Option<String>,
    size_bytes: Option<u64>,
    mtime_ms: Option<i64>,
}

#[derive(Debug, Default, Clone)]
struct TranslationUpdateState {
    persisted: PersistedTranslationFetchState,
    last_checked_at: Option<i64>,
    last_update_error: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct TranslationUpdateReport {
    pub(super) updated: bool,
    pub(super) entries: usize,
    pub(super) size_bytes: u64,
    pub(super) updated_at: Option<i64>,
    pub(super) source_url: String,
}
const QUOTA_HISTORY_KEY: &str = "ehentai_quota_history";
const MAX_QUOTA_HISTORY_MS: i64 = (EH_MAX_QUOTA_WINDOW_MINUTES as i64) * 60_000;
const MAX_QUOTA_HISTORY_LEN: usize = EH_MAX_QUOTA_MAX_BOOKS as usize;
/// Consecutive throttled E-Hentai responses that trigger automatic queue pause.
pub(super) const EH_PAUSE_AFTER_THROTTLES: u32 = 3;
const EH_BACKOFF: [Duration; 3] = [
    Duration::from_secs(120),
    Duration::from_secs(300),
    Duration::from_secs(600),
];
const EH_BAN_BACKOFF: Duration = Duration::from_secs(600);
const EH_MAX_NORMAL_JITTER: Duration = Duration::from_secs(3);
const EH_MAX_BACKOFF_JITTER: Duration = Duration::from_secs(10);

static JITTER_SEQ: AtomicU64 = AtomicU64::new(1);

fn bounded_jitter(max: Duration) -> Duration {
    let max_ms = max.as_millis() as u64;
    if max_ms == 0 {
        return Duration::ZERO;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64);
    let seq = JITTER_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut z = nanos.wrapping_add(seq.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    Duration::from_millis(z % (max_ms + 1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestOutcome {
    Normal,
    Throttled,
    Banned,
    Error,
    Cancelled,
}

#[derive(Default)]
struct EhPaceState {
    next_at: Option<Instant>,
    next_wall_ms: Option<i64>,
    throttle_streak: u32,
}

/// Process-wide per-HTTP-request rate limiter for E-Hentai/ExHentai.
///
/// Serializes every outgoing E-Hentai HTTP request (including multi-step cover/title/gdata calls
/// within a single book, background queue jobs, and manual lookups) and enforces both normal
/// per-request spacing and escalating throttle backoff via an RAII drop guard.
pub(super) struct EhRequestPacer {
    in_flight: tokio::sync::Mutex<()>,
    state: Mutex<EhPaceState>,
    pub(super) notify: Notify,
    jitter: bool,
    backoff: [Duration; 3],
    ban_backoff: Duration,
}

impl EhRequestPacer {
    fn new(jitter: bool, backoff: [Duration; 3], ban_backoff: Duration) -> Self {
        Self {
            in_flight: tokio::sync::Mutex::new(()),
            state: Mutex::new(EhPaceState::default()),
            notify: Notify::new(),
            jitter,
            backoff,
            ban_backoff,
        }
    }

    fn production() -> Self {
        Self::new(true, EH_BACKOFF, EH_BAN_BACKOFF)
    }

    fn next_at(&self) -> Option<Instant> {
        lock(&self.state).next_at
    }

    pub(super) fn cooldown_until_ms(&self) -> Option<i64> {
        let state = lock(&self.state);
        match (state.next_at, state.next_wall_ms) {
            (Some(at), Some(wall_ms)) if at > Instant::now() => Some(wall_ms),
            _ => None,
        }
    }

    pub(super) fn throttle_streak(&self) -> u32 {
        lock(&self.state).throttle_streak
    }

    pub(super) fn clear_throttle_streak(&self) {
        lock(&self.state).throttle_streak = 0;
    }

    pub(super) fn on_resume(&self, base: Duration) {
        let mut state = lock(&self.state);
        state.throttle_streak = 0;
        let cap = Instant::now() + base;
        if state.next_at.is_some_and(|at| at > cap) {
            state.next_at = Some(cap);
            state.next_wall_ms = Some(now_ms().saturating_add(base.as_millis() as i64));
        }
        drop(state);
        self.notify.notify_waiters();
    }

    pub(super) fn on_interval_updated(&self, base: Duration) {
        let mut state = lock(&self.state);
        if state.throttle_streak == 0 {
            let cap = Instant::now() + base;
            if state.next_at.is_some_and(|at| at > cap) {
                state.next_at = Some(cap);
                state.next_wall_ms = Some(now_ms().saturating_add(base.as_millis() as i64));
            }
        }
        drop(state);
        self.notify.notify_waiters();
    }

    fn delay_for(&self, base: Duration, outcome: RequestOutcome, streak: u32) -> Duration {
        let (delay, max_jitter) = match outcome {
            RequestOutcome::Normal | RequestOutcome::Error | RequestOutcome::Cancelled => {
                (base, (base / 4).min(EH_MAX_NORMAL_JITTER))
            }
            RequestOutcome::Throttled => {
                let idx = (streak.saturating_sub(1) as usize).min(self.backoff.len() - 1);
                let backoff = self.backoff[idx].max(base);
                (backoff, (backoff / 10).min(EH_MAX_BACKOFF_JITTER))
            }
            RequestOutcome::Banned => {
                let backoff = self.ban_backoff.max(base);
                (backoff, (backoff / 10).min(EH_MAX_BACKOFF_JITTER))
            }
        };
        if self.jitter {
            delay + bounded_jitter(max_jitter)
        } else {
            delay
        }
    }

    fn start_request(&self, base: Duration) -> EhRequestGuard<'_> {
        EhRequestGuard {
            pacer: self,
            base,
            outcome: RequestOutcome::Cancelled,
        }
    }

    #[cfg(test)]
    pub(super) fn record_throttle_for_test(&self) {
        let mut guard = self.start_request(Duration::from_secs(1));
        guard.finish(false, &Err(shuku_metadata::Error::Throttled));
    }
}

/// RAII per-request cooldown guard: even if an E-Hentai HTTP request is cancelled mid-flight,
/// dropping this guard writes the next allowed request timestamp before releasing `in_flight`.
struct EhRequestGuard<'a> {
    pacer: &'a EhRequestPacer,
    base: Duration,
    outcome: RequestOutcome,
}

impl EhRequestGuard<'_> {
    fn finish(
        &mut self,
        is_api_post: bool,
        res: &shuku_metadata::Result<String>,
    ) -> RequestOutcome {
        self.outcome = match res {
            Ok(body) => match ehentai::inspect_response(is_api_post, body) {
                UpstreamSignal::Ok => RequestOutcome::Normal,
                UpstreamSignal::Throttled => RequestOutcome::Throttled,
                UpstreamSignal::Banned => RequestOutcome::Banned,
            },
            Err(shuku_metadata::Error::Throttled) => RequestOutcome::Throttled,
            Err(shuku_metadata::Error::Banned) => RequestOutcome::Banned,
            Err(_) => RequestOutcome::Error,
        };
        self.outcome
    }
}

impl Drop for EhRequestGuard<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.pacer.state);
        match self.outcome {
            RequestOutcome::Throttled => {
                state.throttle_streak = state.throttle_streak.saturating_add(1);
            }
            RequestOutcome::Banned => {
                state.throttle_streak = state.throttle_streak.max(EH_PAUSE_AFTER_THROTTLES);
            }
            RequestOutcome::Normal | RequestOutcome::Error | RequestOutcome::Cancelled => {}
        }
        let delay = self
            .pacer
            .delay_for(self.base, self.outcome, state.throttle_streak);
        state.next_at = Some(Instant::now() + delay);
        state.next_wall_ms = Some(now_ms().saturating_add(delay.as_millis() as i64));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(super) struct QuotaStatus {
    pub(super) used: u32,
    pub(super) limit: u32,
    pub(super) window_minutes: u64,
    pub(super) reset_at: Option<i64>,
}

/// Rolling-window book quota tracker for E-Hentai, backed by SQLite `setting` for persistence
/// across restarts.
pub(super) struct EhQuota {
    history: Mutex<Vec<i64>>,
}

impl EhQuota {
    fn new(mut history: Vec<i64>, now: i64) -> Self {
        history.sort_unstable();
        prune_history(&mut history, now);
        Self {
            history: Mutex::new(history),
        }
    }

    fn load(reader: &shuku_store::Reader) -> Self {
        let loaded = match reader.setting::<Vec<i64>>(QUOTA_HISTORY_KEY) {
            Ok(Some(list)) => list,
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::warn!(%error, "读取 E-Hentai 配额历史失败，按空记录重新开始");
                Vec::new()
            }
        };
        Self::new(loaded, now_ms())
    }

    pub(super) fn status_at(&self, now: i64, window_minutes: u64, limit: u32) -> QuotaStatus {
        let history = lock(&self.history);
        status_from_slice(&history, now, window_minutes, limit)
    }

    pub(super) fn try_acquire_at(
        &self,
        now: i64,
        window_minutes: u64,
        limit: u32,
    ) -> std::result::Result<Vec<i64>, QuotaStatus> {
        let mut history = lock(&self.history);
        prune_history(&mut history, now);
        let status = status_from_slice(&history, now, window_minutes, limit);
        if status.reset_at.is_some() {
            return Err(status);
        }
        let pos = history.partition_point(|&ts| ts <= now);
        history.insert(pos, now);
        if history.len() > MAX_QUOTA_HISTORY_LEN {
            let excess = history.len() - MAX_QUOTA_HISTORY_LEN;
            history.drain(..excess);
        }
        Ok(history.clone())
    }
}

fn prune_history(history: &mut Vec<i64>, now: i64) {
    let cutoff = now.saturating_sub(MAX_QUOTA_HISTORY_MS);
    let drop_before = history.partition_point(|&ts| ts <= cutoff);
    if drop_before > 0 {
        history.drain(..drop_before);
    }
    if history.len() > MAX_QUOTA_HISTORY_LEN {
        let excess = history.len() - MAX_QUOTA_HISTORY_LEN;
        history.drain(..excess);
    }
}

fn status_from_slice(history: &[i64], now: i64, window_minutes: u64, limit: u32) -> QuotaStatus {
    let window_ms = (window_minutes.max(1) as i64).saturating_mul(60_000);
    let cutoff = now.saturating_sub(window_ms);
    let start = history.partition_point(|&ts| ts <= cutoff);
    let active = &history[start..];
    let used = u32::try_from(active.len()).unwrap_or(u32::MAX);
    let reset_at = if limit > 0 && used >= limit {
        let idx = (used - limit) as usize;
        active
            .get(idx)
            .map(|&ts| ts.saturating_add(window_ms).max(now.saturating_add(1)))
    } else {
        None
    };
    QuotaStatus {
        used,
        limit,
        window_minutes,
        reset_at,
    }
}

pub(super) fn quota_exceeded_error(status: &QuotaStatus, now: i64) -> Error {
    let wait_ms = status
        .reset_at
        .map_or(0, |at| at.saturating_sub(now).max(1_000));
    let wait_text = format_wait(wait_ms);
    Error::Http {
        status: StatusCode::TOO_MANY_REQUESTS,
        message: format!(
            "E-Hentai 已达到时间窗口配额上限（最近 {} 分钟内已查 {}/{} 本），约 {}后可继续；可加入后台队列自动等待，或在控制台设置中调整配额",
            status.window_minutes, status.used, status.limit, wait_text
        ),
    }
}

fn format_wait(wait_ms: i64) -> String {
    let secs = (wait_ms.max(0) as u64).div_ceil(1_000);
    if secs < 60 {
        format!("{secs} 秒")
    } else {
        let mins = secs.div_ceil(60);
        if mins < 60 {
            format!("{mins} 分钟")
        } else {
            let hours = mins / 60;
            let rem = mins % 60;
            if rem == 0 {
                format!("{hours} 小时")
            } else {
                format!("{hours} 小时 {rem} 分钟")
            }
        }
    }
}

#[derive(Debug, Clone)]
enum EhAbort {
    QuotaExceeded(QuotaStatus),
    Stopping,
}

enum EhRuntime {
    App(App),
    #[cfg(test)]
    Test {
        rate_limit: Arc<Mutex<EhRateLimit>>,
        stopping: Arc<AtomicBool>,
    },
}

impl EhRuntime {
    fn rate_limit(&self) -> EhRateLimit {
        match self {
            Self::App(app) => app.metadata_settings().ehentai.rate_limit.clone(),
            #[cfg(test)]
            Self::Test { rate_limit, .. } => lock(rate_limit).clone(),
        }
    }

    fn is_stopping(&self) -> bool {
        match self {
            Self::App(app) => app.0.stopping.load(Ordering::Relaxed),
            #[cfg(test)]
            Self::Test { stopping, .. } => stopping.load(Ordering::Relaxed),
        }
    }

    async fn persist_quota(&self, snapshot: Vec<i64>) {
        match self {
            Self::App(app) => {
                if let Err(error) = app
                    .blocking(move |app| {
                        app.write(|w| Ok(w.set_setting(QUOTA_HISTORY_KEY, &snapshot)?))
                    })
                    .await
                {
                    tracing::warn!(%error, "持久化 E-Hentai 配额历史失败");
                }
            }
            #[cfg(test)]
            Self::Test { .. } => {}
        }
    }
}

struct EhPacedHttp<H> {
    inner: H,
    pacer: Arc<EhRequestPacer>,
    quota: Arc<EhQuota>,
    runtime: EhRuntime,
    book_slot_acquired: AtomicBool,
    saw_throttle: AtomicBool,
    aborted: Mutex<Option<EhAbort>>,
}

impl<H> EhPacedHttp<H> {
    fn new(inner: H, app: App) -> Self {
        let pacer = app.network().eh_pacer.clone();
        let quota = app.network().eh_quota.clone();
        Self {
            inner,
            pacer,
            quota,
            runtime: EhRuntime::App(app),
            book_slot_acquired: AtomicBool::new(false),
            saw_throttle: AtomicBool::new(false),
            aborted: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn for_test(
        inner: H,
        pacer: Arc<EhRequestPacer>,
        quota: Arc<EhQuota>,
        rate_limit: Arc<Mutex<EhRateLimit>>,
        stopping: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            pacer,
            quota,
            runtime: EhRuntime::Test {
                rate_limit,
                stopping,
            },
            book_slot_acquired: AtomicBool::new(false),
            saw_throttle: AtomicBool::new(false),
            aborted: Mutex::new(None),
        }
    }

    fn take_abort(&self) -> Option<EhAbort> {
        lock(&self.aborted).take()
    }

    fn saw_throttle(&self) -> bool {
        self.saw_throttle.load(Ordering::Acquire)
    }

    async fn send_one<F>(&self, is_api_post: bool, send: F) -> shuku_metadata::Result<String>
    where
        F: Future<Output = shuku_metadata::Result<String>>,
    {
        let _serial = self.pacer.in_flight.lock().await;
        loop {
            let notified = self.pacer.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.runtime.is_stopping() {
                *lock(&self.aborted) = Some(EhAbort::Stopping);
                return Err(shuku_metadata::Error::Api("服务正在停止".into()));
            }
            let Some(at) = self.pacer.next_at().filter(|&at| at > Instant::now()) else {
                break;
            };
            tokio::select! {
                _ = tokio::time::sleep_until(at) => {}
                _ = notified => {}
            }
        }
        if self.runtime.is_stopping() {
            *lock(&self.aborted) = Some(EhAbort::Stopping);
            return Err(shuku_metadata::Error::Api("服务正在停止".into()));
        }
        let rl = self.runtime.rate_limit();
        if !self.book_slot_acquired.load(Ordering::Acquire) {
            match self
                .quota
                .try_acquire_at(now_ms(), rl.quota_window_minutes, rl.quota_max_books)
            {
                Ok(snapshot) => {
                    self.book_slot_acquired.store(true, Ordering::Release);
                    self.runtime.persist_quota(snapshot).await;
                }
                Err(status) => {
                    *lock(&self.aborted) = Some(EhAbort::QuotaExceeded(status));
                    return Err(shuku_metadata::Error::Throttled);
                }
            }
        }
        let base = Duration::from_secs(rl.request_interval_secs);
        let mut guard = self.pacer.start_request(base);
        let res = send.await;
        let outcome = guard.finish(is_api_post, &res);
        if matches!(outcome, RequestOutcome::Throttled | RequestOutcome::Banned) {
            self.saw_throttle.store(true, Ordering::Release);
        }
        drop(guard);
        res
    }
}

impl<H: shuku_metadata::http::Http + Sync> shuku_metadata::http::Http for EhPacedHttp<H> {
    async fn get(&self, url: &str) -> shuku_metadata::Result<String> {
        self.send_one(false, self.inner.get(url)).await
    }

    async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> shuku_metadata::Result<String> {
        self.send_one(true, self.inner.post_json(url, body)).await
    }
}

fn cooldown(provider: Provider, throttled: bool) -> Duration {
    Duration::from_secs(match (provider, throttled) {
        (Provider::Bangumi, false) => 1,
        (Provider::Bangumi, true) => 30,
        (Provider::Anilist, false) => 2,
        (Provider::Anilist, true) => 60,
        _ => 0,
    })
}

/// 限速守卫（Bangumi / AniList）：即使请求 Future 在联网中途被取消，析构时仍写入冷却时间。
struct CooldownGuard<'a> {
    next: tokio::sync::MutexGuard<'a, Option<Instant>>,
    provider: Provider,
    throttled: bool,
}

impl Drop for CooldownGuard<'_> {
    fn drop(&mut self) {
        *self.next = Some(Instant::now() + cooldown(self.provider, self.throttled));
    }
}

#[cfg(test)]
pub(super) type NetworkRunHook = Arc<
    dyn Fn(
            Provider,
            i64,
            Option<String>,
        ) -> Pin<Box<dyn Future<Output = Result<NetworkFound>> + Send>>
        + Send
        + Sync,
>;

pub(crate) struct MetadataNetwork {
    http: Mutex<Option<shuku_metadata::http::SharedHttp>>,
    translations: Mutex<Option<CachedTranslations>>,
    translation_update_lock: tokio::sync::Mutex<()>,
    translation_state: Mutex<TranslationUpdateState>,
    translation_fetcher: Mutex<Option<TranslationFetcher>>,
    pub(super) translation_wake: Notify,
    next: HashMap<Provider, tokio::sync::Mutex<Option<Instant>>>,
    pub(super) eh_pacer: Arc<EhRequestPacer>,
    pub(super) eh_quota: Arc<EhQuota>,
    pub(super) wake: HashMap<Provider, Notify>,
    pub(super) stop_notify: Notify,
    pub(super) status: Mutex<HashMap<Provider, QueueStatus>>,
    #[cfg(test)]
    pub(super) network_hook: Mutex<Option<NetworkRunHook>>,
}

#[derive(PartialEq, Eq)]
struct TranslationKey {
    canonical: PathBuf,
    len: u64,
    modified: SystemTime,
    stamp: i64,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

struct CachedTranslations {
    key: TranslationKey,
    translations: Arc<Translations>,
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub(crate) struct QueueStatus {
    pub(super) current: Option<i64>,
    pub(super) done: u64,
    pub(super) failed: u64,
    pub(super) last_error: Option<String>,
    pub(super) paused: Option<String>,
    #[serde(skip)]
    pub(super) generation: u64,
}

impl MetadataNetwork {
    pub(super) fn load(reader: &shuku_store::Reader) -> Self {
        let persisted =
            match reader.setting::<PersistedTranslationFetchState>(TRANSLATION_FETCH_STATE_KEY) {
                Ok(Some(state)) => state,
                Ok(None) => PersistedTranslationFetchState::default(),
                Err(error) => {
                    tracing::warn!(%error, "读取翻译库更新状态失败，将重新拉取");
                    PersistedTranslationFetchState::default()
                }
            };
        Self {
            http: Mutex::new(None),
            translations: Mutex::new(None),
            translation_update_lock: tokio::sync::Mutex::new(()),
            translation_state: Mutex::new(TranslationUpdateState {
                persisted,
                last_checked_at: None,
                last_update_error: None,
            }),
            translation_fetcher: Mutex::new(None),
            translation_wake: Notify::new(),
            next: Provider::NETWORK
                .into_iter()
                .map(|p| (p, tokio::sync::Mutex::new(None)))
                .collect(),
            eh_pacer: Arc::new(EhRequestPacer::production()),
            eh_quota: Arc::new(EhQuota::load(reader)),
            wake: Provider::NETWORK
                .into_iter()
                .map(|p| (p, Notify::new()))
                .collect(),
            stop_notify: Notify::new(),
            status: Mutex::new(HashMap::new()),
            #[cfg(test)]
            network_hook: Mutex::new(None),
        }
    }

    pub(super) fn shared_http(&self) -> Result<shuku_metadata::http::SharedHttp> {
        let mut slot = lock(&self.http);
        if let Some(shared) = slot.as_ref() {
            return Ok(shared.clone());
        }
        let shared = shuku_metadata::http::SharedHttp::new()?;
        *slot = Some(shared.clone());
        Ok(shared)
    }
}

pub(super) struct NetworkFound {
    pub(super) metadata: Metadata,
    pub(super) needs_review: bool,
    pub(super) match_info: Option<ehentai::MatchInfo>,
}

impl App {
    pub(super) fn network(&self) -> &MetadataNetwork {
        &self.0.metadata.network
    }

    pub(crate) fn queue_status<T>(
        &self,
        provider: Provider,
        work: impl FnOnce(&mut QueueStatus) -> T,
    ) -> T {
        work(lock(&self.network().status).entry(provider).or_default())
    }

    pub(super) fn eh_quota_status(&self) -> QuotaStatus {
        let rl = &self.metadata_settings().ehentai.rate_limit;
        self.network()
            .eh_quota
            .status_at(now_ms(), rl.quota_window_minutes, rl.quota_max_books)
    }

    pub(super) fn eh_cooldown_until_ms(&self) -> Option<i64> {
        self.network().eh_pacer.cooldown_until_ms()
    }

    pub(super) fn eh_throttle_streak(&self) -> u32 {
        self.network().eh_pacer.throttle_streak()
    }

    pub(super) fn eh_interval_updated(&self, interval: Duration) {
        self.network().eh_pacer.on_interval_updated(interval);
    }

    async fn wait_for_catalog_cooldown(&self, at: Instant) -> Result<()> {
        let notified = self.network().stop_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.0.stopping.load(Ordering::Relaxed) {
            return Err(Error::Http {
                status: StatusCode::SERVICE_UNAVAILABLE,
                message: "服务正在停止".into(),
            });
        }
        tokio::select! {
            () = tokio::time::sleep_until(at) => Ok(()),
            () = notified => Err(Error::Http {
                status: StatusCode::SERVICE_UNAVAILABLE,
                message: "服务正在停止".into(),
            }),
        }
    }

    pub(super) async fn run_network(
        &self,
        provider: Provider,
        id: i64,
        url: Option<String>,
    ) -> Result<NetworkFound> {
        #[cfg(test)]
        {
            let hook = lock(&self.network().network_hook).clone();
            if let Some(hook) = hook {
                return hook(provider, id, url).await;
            }
        }
        let settings = self.metadata_settings();
        if provider == Provider::Ehentai {
            if let Some(u) = url.as_deref()
                && ehentai::gallery_id(u).is_none()
            {
                return Err(shuku_metadata::Error::GalleryUrl(u.into()).into());
            }
            let use_cover = settings.ehentai.online.options.use_thumbnail && url.is_none();
            let (
                archive,
                page_count,
                cover_hash,
                eh_source_url,
                eh_tags,
                source_records,
                force_review,
            ) = self
                .blocking(move |app| {
                    let reader = app.reader()?;
                    let (archive, pages) = reader
                        .archive_with_pages(id)?
                        .ok_or_else(Error::not_found)?;
                    let source_records = reader.archive_sources(id)?;
                    drop(reader);
                    // Fast fail when the rolling book quota is already exhausted so we do not
                    // hash the cover or wait on the per-request pacer before returning 429.
                    let now = now_ms();
                    let rl = &app.metadata_settings().ehentai.rate_limit;
                    let q = app.network().eh_quota.status_at(
                        now,
                        rl.quota_window_minutes,
                        rl.quota_max_books,
                    );
                    if q.reset_at.is_some() {
                        return Err(quota_exceeded_error(&q, now));
                    }
                    let page_count = u32::try_from(pages.len()).ok().filter(|&n| n > 0);
                    let raw_src = archive.metadata.source_url.as_deref();
                    let has_placeholder = raw_src.is_some_and(shuku_store::is_placeholder_source);
                    let conflicts = shuku_store::detect_source_record_conflicts(
                        raw_src,
                        archive.image_revision,
                        &source_records,
                    );
                    let has_conflict = !conflicts.is_empty();

                    // Authoritative E-Hentai source for direct lookup: ONLY a confirmed
                    // current/repacked EH source or a non-conflicting non-placeholder `source_url`
                    // — never legacy tags, rejected candidates, or confirmed historical/other-translation
                    // sources.
                    let confirmed_current_eh = source_records
                        .iter()
                        .find(|r| {
                            r.site == shuku_store::SourceSite::Ehentai
                                && r.status == shuku_store::SourceStatus::Confirmed
                                && r.role.can_be_primary()
                                && r.url.is_some()
                        })
                        .and_then(|r| r.url.clone());
                    let eh_source_url = if has_conflict || has_placeholder {
                        None
                    } else {
                        confirmed_current_eh
                            .or_else(|| raw_src.filter(|u| !u.trim().is_empty()).map(str::to_owned))
                    };

                    // Strip source/gid/eh_gid tags that correspond to rejected or confirmed
                    // non-current (historical / other-translation) sources so they never hijack
                    // E-Hentai lookups.
                    let eh_tags: Vec<shuku_store::Tag> = archive
                        .tags
                        .iter()
                        .filter(|t| !tag_is_blocked_for_eh_lookup(t, &source_records))
                        .cloned()
                        .collect();

                    let known = !has_conflict
                        && ehentai::known_gallery(eh_source_url.as_deref(), &[]).is_some();
                    let cover_hash = match pages.first() {
                        Some(page) if use_cover && !known => app
                            .cover_hash(&archive, page)
                            .inspect_err(
                                |e| tracing::warn!(id, error = %e, "读不了封面，不用封面搜索"),
                            )
                            .ok(),
                        _ => None,
                    };
                    Ok((
                        archive,
                        page_count,
                        cover_hash,
                        eh_source_url,
                        eh_tags,
                        source_records,
                        has_conflict || has_placeholder,
                    ))
                })
                .await?;
            let translations = if settings.translation.enabled {
                Some(self.blocking(|app| app.translations()).await?)
            } else {
                None
            };
            let s = self.metadata_settings();
            let explicit_url = url.is_some();
            let shared_http = self.network().shared_http()?;
            let http = EhPacedHttp::new(
                ehentai::client_with(&shared_http, &s.ehentai.cookies),
                self.clone(),
            );
            let result = ehentai::lookup(
                &http,
                &s.ehentai.online.options,
                &ehentai::Lookup {
                    title: &archive.metadata.title,
                    tags: &eh_tags,
                    source_url: eh_source_url.as_deref(),
                    gallery_url: url.as_deref(),
                    cover_hash: cover_hash.as_deref(),
                    page_count,
                },
                translations.as_deref(),
            )
            .await;
            if let Some(abort) = http.take_abort() {
                return Err(match abort {
                    EhAbort::QuotaExceeded(status) => quota_exceeded_error(&status, now_ms()),
                    EhAbort::Stopping => Error::Http {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        message: "服务正在停止".into(),
                    },
                });
            }
            let clean_response = matches!(&result, Ok(f) if !f.slow_down)
                || matches!(
                    &result,
                    Err(shuku_metadata::Error::NotFound)
                        | Err(shuku_metadata::Error::Uncertain {
                            slow_down: false,
                            ..
                        })
                );
            if !http.saw_throttle() && clean_response {
                self.network().eh_pacer.clear_throttle_streak();
            }
            let found = result?;
            let mut needs_review = found.confidence == ehentai::MatchConfidence::NeedsReview;
            let mut match_info = Some(found.match_info);
            apply_network_source_guard(
                archive.metadata.source_url.as_deref(),
                &source_records,
                explicit_url,
                force_review,
                found.metadata.source_url.as_deref(),
                &mut needs_review,
                &mut match_info,
            );
            return Ok(NetworkFound {
                metadata: proposal(found.metadata, self.metadata_settings().replace_title),
                needs_review,
                match_info,
            });
        }

        let limiter = self
            .network()
            .next
            .get(&provider)
            .ok_or_else(|| Error::bad_request(format!("{} 不是在线来源", provider.as_str())))?;
        let (archive, series, source_records, force_review) = self
            .blocking(move |app| {
                let reader = app.reader()?;
                let archive = reader.archive(id)?.ok_or_else(Error::not_found)?;
                let series = reader.archive_series(id)?.map(|s| s.name);
                let source_records = reader.archive_sources(id)?;
                let raw_src = archive.metadata.source_url.as_deref();
                let has_placeholder = raw_src.is_some_and(shuku_store::is_placeholder_source);
                let has_conflict = !shuku_store::detect_source_record_conflicts(
                    raw_src,
                    archive.image_revision,
                    &source_records,
                )
                .is_empty();
                Ok((
                    archive,
                    series,
                    source_records,
                    has_conflict || has_placeholder,
                ))
            })
            .await?;
        let source =
            direct_source_for_catalog(archive.metadata.source_url.as_deref(), force_review);
        let query = series_query(&archive.metadata.title, &archive.tags, series.as_deref());
        let next = limiter.lock().await;
        if let Some(at) = *next {
            self.wait_for_catalog_cooldown(at).await?;
        }
        let mut guard = CooldownGuard {
            next,
            provider,
            throttled: false,
        };
        let s = self.metadata_settings();
        let explicit_url = url.is_some();
        let shared_http = self.network().shared_http()?;
        let result = match provider {
            Provider::Bangumi => {
                bangumi::lookup(
                    &bangumi::client_with(&shared_http, &s.bangumi.token),
                    &s.bangumi.online.options,
                    &bangumi::Lookup {
                        query: query.as_deref(),
                        source_url: source,
                        subject_url: url.as_deref(),
                    },
                )
                .await
            }
            Provider::Anilist => {
                anilist::lookup(
                    &anilist::client_with(&shared_http),
                    &s.anilist.options,
                    &anilist::Lookup {
                        query: query.as_deref(),
                        source_url: source,
                        media_url: url.as_deref(),
                    },
                )
                .await
            }
            _ => return Err(Error::bad_request("本地来源不联网")),
        };
        guard.throttled = matches!(&result, Err(shuku_metadata::Error::Throttled));
        drop(guard);
        let metadata = result?;
        let mut needs_review = false;
        let mut match_info = None;
        apply_network_source_guard(
            archive.metadata.source_url.as_deref(),
            &source_records,
            explicit_url,
            force_review,
            metadata.source_url.as_deref(),
            &mut needs_review,
            &mut match_info,
        );
        Ok(NetworkFound {
            metadata: proposal(metadata, self.metadata_settings().replace_title),
            needs_review,
            match_info,
        })
    }

    pub(super) fn cover_hash(
        &self,
        archive: &shuku_store::Archive,
        page: &shuku_store::Page,
    ) -> Result<String> {
        let (source, mtime) = self.source_file(archive)?;
        let path = self.0.config.content_dir.join(source);
        let identity = shuku_archive::identity(&path)?;
        if identity.size != archive.metadata.file_size || identity.modified != mtime {
            return Err(Error::File("文件在扫描后变了，重新扫描后再查".into()));
        }
        Ok(ehentai::image_hash(&shuku_archive::read_page(
            &path,
            &to_archive_page(page),
        )?))
    }

    /// 翻译表：按规范路径 + `(dev, ino, len, mtime, stamp)` 缓存，兼容 NixOS 符号链接切换。
    /// 磁盘读取与 JSON 解析在释放缓存锁后进行，避免阻塞并发查询。
    pub(super) fn translations(&self) -> Result<Arc<Translations>> {
        let path = self.translation_path();
        let unavailable = |e: &dyn std::fmt::Display| {
            Error::Config(format!("翻译数据库 {}：{e}", path.display()))
        };
        let key = translation_key(&path).map_err(|e| unavailable(&e))?;
        if let Some(c) = &*lock(&self.network().translations)
            && c.key == key
        {
            return Ok(c.translations.clone());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(&key.canonical)
            .and_then(|f| f.take(TRANSLATION_LIMIT + 1).read_to_end(&mut bytes))
            .map_err(|e| unavailable(&e))?;
        if bytes.len() as u64 > TRANSLATION_LIMIT {
            return Err(unavailable(&"文件太大，不像是 db.text.json"));
        }
        let translations = Arc::new(Translations::from_json(&bytes).map_err(|e| unavailable(&e))?);
        tracing::info!(path = %path.display(), entries = translations.len(), "载入标签翻译数据库");
        *lock(&self.network().translations) = Some(CachedTranslations {
            key,
            translations: translations.clone(),
        });
        Ok(translations)
    }

    pub(super) fn translation_path(&self) -> PathBuf {
        self.0.config.data_dir.join(TRANSLATION_FILE)
    }

    pub(super) fn translation_file_info(&self) -> Option<(u64, i64)> {
        let meta = std::fs::metadata(self.translation_path()).ok()?;
        if !meta.is_file() {
            return None;
        }
        let modified = meta.modified().ok()?;
        Some((meta.len(), crate::unix_ms(modified)))
    }

    pub(super) fn translation_updated_at(&self) -> Option<i64> {
        self.translation_file_info().map(|(_, mtime_ms)| mtime_ms)
    }

    pub(super) fn translation_last_update_error(&self) -> Option<String> {
        lock(&self.network().translation_state)
            .last_update_error
            .clone()
    }

    pub(crate) fn wake_translation_updater(&self) {
        self.network().translation_wake.notify_waiters();
    }

    pub(super) fn on_translation_url_changed(&self) {
        let mut st = lock(&self.network().translation_state);
        st.persisted = PersistedTranslationFetchState::default();
        st.last_checked_at = None;
        st.last_update_error = None;
    }

    #[doc(hidden)]
    pub fn set_translation_fetcher(&self, fetcher: Option<TranslationFetcher>) {
        *lock(&self.network().translation_fetcher) = fetcher;
    }

    fn record_translation_update_error(&self, message: String) {
        let mut st = lock(&self.network().translation_state);
        st.last_checked_at = Some(now_ms());
        st.last_update_error = Some(message);
    }

    /// Download, validate, and atomically replace `data_dir/db.text.json` from the configured
    /// HTTPS URL. Fails closed on network, HTTP, size, or JSON validation errors without touching
    /// any existing valid `db.text.json`.
    pub(super) async fn update_translations_from_remote(&self) -> Result<TranslationUpdateReport> {
        let _update_guard = self.network().translation_update_lock.lock().await;
        let url = self.metadata_settings().translation.url.trim().to_owned();
        if url.is_empty() {
            return Err(Error::bad_request("未配置远程翻译库地址"));
        }
        shuku_metadata::translate::validate_remote_url(&url).map_err(Error::bad_request)?;

        let (etag, last_modified) = self
            .blocking({
                let url = url.clone();
                move |app| {
                    let disk_info = app.translation_file_info();
                    let persisted = lock(&app.network().translation_state).persisted.clone();
                    let reusable = disk_info.is_some_and(|(size, mtime)| {
                        persisted.url == url
                            && persisted.size_bytes == Some(size)
                            && persisted.mtime_ms == Some(mtime)
                    }) && app.translations().is_ok();
                    Ok(if reusable {
                        (persisted.etag, persisted.last_modified)
                    } else {
                        (None, None)
                    })
                }
            })
            .await?;

        let custom_fetcher = lock(&self.network().translation_fetcher).clone();
        let outcome = match custom_fetcher {
            Some(fetcher) => fetcher(url.clone(), etag.clone(), last_modified.clone()).await,
            None => {
                shuku_metadata::translate::fetch_remote(
                    &url,
                    TRANSLATION_LIMIT as usize,
                    TRANSLATION_FETCH_TIMEOUT,
                    etag.as_deref(),
                    last_modified.as_deref(),
                )
                .await
            }
        };

        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                self.record_translation_update_error(error.to_string());
                return Err(error.into());
            }
        };

        match outcome {
            FetchOutcome::NotModified => {
                let url_clone = url.clone();
                let res = self
                    .blocking(move |app| {
                        let tr = app.translations()?;
                        let (size_bytes, mtime_ms) = app
                            .translation_file_info()
                            .ok_or_else(|| Error::Config("本地翻译数据库不存在".into()))?;
                        {
                            let mut st = lock(&app.network().translation_state);
                            st.last_checked_at = Some(now_ms());
                            st.last_update_error = None;
                        }
                        tracing::info!(
                            entries = tr.len(),
                            size_bytes,
                            url = %url_clone,
                            "远程标签翻译数据库未变化（304）"
                        );
                        Ok(TranslationUpdateReport {
                            updated: false,
                            entries: tr.len(),
                            size_bytes,
                            updated_at: Some(mtime_ms),
                            source_url: url_clone,
                        })
                    })
                    .await;
                if let Err(error) = &res {
                    self.record_translation_update_error(error.to_string());
                }
                res
            }
            FetchOutcome::Downloaded(fetch) => {
                let url_clone = url.clone();
                let res = self
                    .blocking(move |app| {
                        let parsed =
                            Arc::new(Translations::from_json(&fetch.bytes).map_err(|e| {
                                Error::Http {
                                    status: StatusCode::BAD_GATEWAY,
                                    message: format!("远程翻译库解析失败，未替换本地文件：{e}"),
                                }
                            })?);
                        if parsed.is_empty() {
                            return Err(Error::Http {
                                status: StatusCode::BAD_GATEWAY,
                                message: "远程翻译库内容为空，未替换本地文件".into(),
                            });
                        }

                        let target = app.translation_path();
                        let same_bytes = std::fs::read(&target)
                            .ok()
                            .is_some_and(|cur| cur == fetch.bytes);
                        let updated = if same_bytes {
                            false
                        } else {
                            let mut tmp = tempfile::NamedTempFile::new_in(&app.0.config.data_dir)?;
                            tmp.write_all(&fetch.bytes)?;
                            tmp.flush()?;
                            tmp.as_file().sync_all()?;
                            tmp.persist(&target).map_err(|e| Error::Io(e.error))?;
                            true
                        };

                        // Reuse the already-parsed `Translations` directly instead of re-reading
                        // and double-parsing the multi-megabyte `db.text.json` from disk.
                        match translation_key(&target) {
                            Ok(key) => {
                                *lock(&app.network().translations) = Some(CachedTranslations {
                                    key,
                                    translations: parsed.clone(),
                                });
                            }
                            Err(_) => {
                                *lock(&app.network().translations) = None;
                            }
                        }
                        let entries = parsed.len();
                        let (size_bytes, mtime_ms) = app
                            .translation_file_info()
                            .unwrap_or((fetch.bytes.len() as u64, now_ms()));
                        let persisted = PersistedTranslationFetchState {
                            url: url_clone.clone(),
                            etag: fetch.etag,
                            last_modified: fetch.last_modified,
                            size_bytes: Some(size_bytes),
                            mtime_ms: Some(mtime_ms),
                        };
                        if let Err(error) = app
                            .write(|w| Ok(w.set_setting(TRANSLATION_FETCH_STATE_KEY, &persisted)?))
                        {
                            tracing::warn!(%error, "保存翻译库更新元数据失败");
                        }
                        {
                            let mut st = lock(&app.network().translation_state);
                            st.persisted = persisted;
                            st.last_checked_at = Some(now_ms());
                            st.last_update_error = None;
                        }
                        tracing::info!(
                            updated,
                            entries,
                            size_bytes,
                            url = %url_clone,
                            "标签翻译数据库远程同步完成"
                        );
                        Ok(TranslationUpdateReport {
                            updated,
                            entries,
                            size_bytes,
                            updated_at: Some(mtime_ms),
                            source_url: url_clone,
                        })
                    })
                    .await;
                if let Err(error) = &res {
                    self.record_translation_update_error(error.to_string());
                }
                res
            }
        }
    }

    /// Spawn the background auto-updater for `db.text.json` (checks when missing or older than 24h
    /// whenever `translation.enabled && translation.auto_update && !translation.url.is_empty()`).
    pub fn spawn_translation_updater(&self) {
        let app = self.clone();
        tokio::spawn(async move {
            app.translation_updater_loop().await;
        });
    }

    async fn translation_updater_loop(&self) {
        let wake = &self.network().translation_wake;
        loop {
            let notified = wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.0.stopping.load(Ordering::Relaxed) {
                return;
            }
            let setting = self.metadata_settings().translation.clone();
            if !setting.enabled || !setting.auto_update || setting.url.trim().is_empty() {
                notified.await;
                continue;
            }
            let delay = self.next_translation_check_delay().await;
            if delay > Duration::ZERO {
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = notified => {}
                }
                continue;
            }
            match self.update_translations_from_remote().await {
                Ok(report) => {
                    tracing::info!(
                        updated = report.updated,
                        entries = report.entries,
                        "后台标签翻译库检查完成"
                    );
                }
                Err(error) => {
                    tracing::warn!(%error, "后台自动更新标签翻译库失败，稍后重试");
                }
            }
        }
    }

    async fn next_translation_check_delay(&self) -> Duration {
        let now = now_ms();
        let (last_checked_at, has_error) = {
            let st = lock(&self.network().translation_state);
            (st.last_checked_at, st.last_update_error.is_some())
        };
        if let Some(checked) = last_checked_at {
            let interval = if has_error {
                TRANSLATION_AUTO_UPDATE_RETRY
            } else {
                TRANSLATION_AUTO_UPDATE_INTERVAL
            };
            let elapsed_ms = now.saturating_sub(checked).max(0) as u64;
            let elapsed = Duration::from_millis(elapsed_ms);
            if elapsed < interval {
                return (interval - elapsed).max(TRANSLATION_MIN_SLEEP);
            }
        }
        let disk = self
            .blocking(|app| {
                let valid = app.translations().is_ok();
                Ok((valid, app.translation_file_info()))
            })
            .await
            .ok();
        if let Some((true, Some((_, mtime_ms)))) = disk {
            let elapsed_ms = now.saturating_sub(mtime_ms).max(0) as u64;
            let elapsed = Duration::from_millis(elapsed_ms);
            if elapsed < TRANSLATION_AUTO_UPDATE_INTERVAL {
                return (TRANSLATION_AUTO_UPDATE_INTERVAL - elapsed).max(TRANSLATION_MIN_SLEEP);
            }
        }
        Duration::ZERO
    }
}

fn translation_key(path: &std::path::Path) -> std::result::Result<TranslationKey, String> {
    let canonical = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&canonical).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("不是普通文件".into());
    }
    let modified = meta.modified().map_err(|e| e.to_string())?;
    let stamp = crate::copies::file_stamp(&meta).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(TranslationKey {
            canonical,
            len: meta.len(),
            modified,
            stamp,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        Ok(TranslationKey {
            canonical,
            len: meta.len(),
            modified,
            stamp,
        })
    }
}

fn direct_source_for_catalog(raw_source: Option<&str>, force_review: bool) -> Option<&str> {
    (!force_review)
        .then_some(raw_source)
        .flatten()
        .filter(|u| !u.trim().is_empty())
}

fn apply_network_source_guard(
    archive_source_url: Option<&str>,
    source_records: &[shuku_store::ArchiveSourceRecord],
    explicit_url: bool,
    force_review: bool,
    found_source_url: Option<&str>,
    needs_review: &mut bool,
    match_info: &mut Option<ehentai::MatchInfo>,
) {
    if explicit_url {
        return;
    }
    let blocked = force_review
        || super::queue::source_requires_review(
            archive_source_url,
            source_records,
            found_source_url,
        );
    if blocked && !*needs_review {
        *needs_review = true;
        if let Some(info) = match_info.as_mut() {
            info.confidence = ehentai::MatchConfidence::NeedsReview;
            info.reason.get_or_insert_with(|| {
                "候选来源与已拒绝记录、历史占位或现有来源线索冲突，不能自动确认主来源，需人工复核"
                    .into()
            });
        }
    }
}

/// Returns `true` when a legacy `source:`/`gid:`/`eh_gid:` tag points to a source that has
/// already been explicitly rejected or confirmed as non-current (`other_translation` /
/// `revision_or_historical`), so it must not be fed into E-Hentai direct/gid lookup.
fn tag_is_blocked_for_eh_lookup(
    tag: &shuku_store::Tag,
    records: &[shuku_store::ArchiveSourceRecord],
) -> bool {
    let is_blocked = |r: &shuku_store::ArchiveSourceRecord| {
        r.status == shuku_store::SourceStatus::Rejected
            || (r.status == shuku_store::SourceStatus::Confirmed && r.role.is_non_current())
    };
    if tag.namespace.eq_ignore_ascii_case("source") {
        if shuku_store::is_placeholder_source(&tag.value) {
            return true;
        }
        if let Some(norm) = shuku_store::normalize_source_url(&tag.value) {
            return super::matches_excluded_source(records, &norm);
        }
    } else if (tag.namespace.eq_ignore_ascii_case("gid")
        || tag.namespace.eq_ignore_ascii_case("eh_gid"))
        && let Some(gid) = shuku_store::parse_positive_gid(&tag.value)
    {
        let gid_str = gid.to_string();
        return records.iter().any(|r| {
            is_blocked(r)
                && r.site == shuku_store::SourceSite::Ehentai
                && r.external_id.as_deref() == Some(gid_str.as_str())
        });
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use shuku_metadata::http::Http;

    struct ScriptedHttp {
        replies: Mutex<Vec<shuku_metadata::Result<String>>>,
        times: Mutex<Vec<Instant>>,
    }

    impl ScriptedHttp {
        fn new(replies: Vec<shuku_metadata::Result<String>>) -> Self {
            Self {
                replies: Mutex::new(replies.into_iter().rev().collect()),
                times: Mutex::new(Vec::new()),
            }
        }

        fn times(&self) -> Vec<Instant> {
            lock(&self.times).clone()
        }

        fn next_reply(&self) -> shuku_metadata::Result<String> {
            lock(&self.times).push(Instant::now());
            lock(&self.replies).pop().expect("unexpected request")
        }
    }

    impl Http for ScriptedHttp {
        async fn get(&self, _url: &str) -> shuku_metadata::Result<String> {
            self.next_reply()
        }

        async fn post_json(
            &self,
            _url: &str,
            _body: &serde_json::Value,
        ) -> shuku_metadata::Result<String> {
            self.next_reply()
        }
    }

    #[tokio::test]
    async fn the_cover_hash_works_for_folder_books_and_notices_changes() {
        let root = tempfile::tempdir().unwrap();
        let config = crate::Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        let folder = config.content_dir.join("Vol.1");
        std::fs::create_dir_all(&folder).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 6))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        for name in ["1.png", "2.png"] {
            std::fs::write(folder.join(name), png.get_ref()).unwrap();
        }
        let app = App::open(config).await.unwrap();
        app.scan().await.unwrap();
        let id = app
            .reader()
            .unwrap()
            .find_by_path("Vol.1")
            .unwrap()
            .unwrap();
        let cover = || {
            let (archive, pages) = app
                .reader()
                .unwrap()
                .archive_with_pages(id)
                .unwrap()
                .unwrap();
            app.cover_hash(&archive, &pages[0])
        };
        assert_eq!(cover().unwrap(), ehentai::image_hash(png.get_ref()));
        std::fs::write(folder.join("3.png"), png.get_ref()).unwrap();
        assert!(cover().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn eh_pacer_enforces_per_request_interval_across_same_and_next_book() {
        let pacer = Arc::new(EhRequestPacer::new(
            false,
            [
                Duration::from_secs(120),
                Duration::from_secs(300),
                Duration::from_secs(600),
            ],
            Duration::from_secs(600),
        ));
        let quota = Arc::new(EhQuota::new(Vec::new(), now_ms()));
        let rl = Arc::new(Mutex::new(EhRateLimit {
            request_interval_secs: 10,
            quota_window_minutes: 60,
            quota_max_books: 30,
        }));
        let stopping = Arc::new(AtomicBool::new(false));

        // Book 1 sends 3 HTTP requests (e.g., cover GET + gdata POST + title GET).
        let book1 = EhPacedHttp::for_test(
            ScriptedHttp::new(vec![Ok("ok1".into()), Ok("ok2".into()), Ok("ok3".into())]),
            pacer.clone(),
            quota.clone(),
            rl.clone(),
            stopping.clone(),
        );
        book1.get("https://exhentai.org/?f_shash=1").await.unwrap();
        book1
            .post_json("https://api.e-hentai.org/api.php", &serde_json::json!({}))
            .await
            .unwrap();
        book1
            .get("https://exhentai.org/?f_search=title")
            .await
            .unwrap();
        let t1 = book1.inner.times();
        assert_eq!(t1.len(), 3);
        assert!(t1[1].duration_since(t1[0]) >= Duration::from_secs(10));
        assert!(t1[2].duration_since(t1[1]) >= Duration::from_secs(10));

        // Book 1 consumed only 1 book slot in the rolling quota despite making 3 HTTP requests.
        assert_eq!(quota.status_at(now_ms(), 60, 30).used, 1);

        // Book 2's first HTTP request also waits at least 10s after Book 1's last HTTP request.
        let book2 = EhPacedHttp::for_test(
            ScriptedHttp::new(vec![Ok("ok4".into())]),
            pacer.clone(),
            quota.clone(),
            rl.clone(),
            stopping.clone(),
        );
        book2.get("https://exhentai.org/?f_shash=2").await.unwrap();
        let t2 = book2.inner.times();
        assert!(t2[0].duration_since(t1[2]) >= Duration::from_secs(10));
        assert_eq!(quota.status_at(now_ms(), 60, 30).used, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn eh_pacer_escalates_throttle_backoff_immediately_before_next_http_request() {
        let pacer = Arc::new(EhRequestPacer::new(
            false,
            [
                Duration::from_secs(120),
                Duration::from_secs(300),
                Duration::from_secs(600),
            ],
            Duration::from_secs(600),
        ));
        let quota = Arc::new(EhQuota::new(Vec::new(), now_ms()));
        let rl = Arc::new(Mutex::new(EhRateLimit {
            request_interval_secs: 10,
            quota_window_minutes: 60,
            quota_max_books: 30,
        }));
        let stopping = Arc::new(AtomicBool::new(false));

        // Soft throttle in request 1 forces 120s backoff before request 2 of the SAME book,
        // and a second throttle escalates to 300s, then 600s.
        let http = EhPacedHttp::for_test(
            ScriptedHttp::new(vec![
                Ok("You are opening pages too fast".into()),
                Err(shuku_metadata::Error::Throttled),
                Ok(r#"{"error":"You are opening pages too fast"}"#.into()),
                Ok("ok".into()),
            ]),
            pacer.clone(),
            quota.clone(),
            rl.clone(),
            stopping.clone(),
        );
        http.get("https://exhentai.org/?f_shash=1").await.unwrap();
        assert_eq!(pacer.throttle_streak(), 1);
        assert!(http.saw_throttle());

        let _ = http.get("https://exhentai.org/?f_search=a").await;
        assert_eq!(pacer.throttle_streak(), 2);

        http.post_json("https://api.e-hentai.org/api.php", &serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(pacer.throttle_streak(), 3);

        http.get("https://exhentai.org/?f_search=b").await.unwrap();
        let times = http.inner.times();
        assert_eq!(times.len(), 4);
        assert!(times[1].duration_since(times[0]) >= Duration::from_secs(120));
        assert!(times[2].duration_since(times[1]) >= Duration::from_secs(300));
        assert!(times[3].duration_since(times[2]) >= Duration::from_secs(600));
    }

    #[tokio::test(start_paused = true)]
    async fn eh_pacer_enforces_cooldown_when_in_flight_request_is_cancelled() {
        struct PendingHttp;
        impl Http for PendingHttp {
            async fn get(&self, _url: &str) -> shuku_metadata::Result<String> {
                std::future::pending().await
            }
            async fn post_json(
                &self,
                _url: &str,
                _body: &serde_json::Value,
            ) -> shuku_metadata::Result<String> {
                std::future::pending().await
            }
        }

        let pacer = Arc::new(EhRequestPacer::new(false, EH_BACKOFF, EH_BAN_BACKOFF));
        let quota = Arc::new(EhQuota::new(Vec::new(), now_ms()));
        let rl = Arc::new(Mutex::new(EhRateLimit {
            request_interval_secs: 15,
            quota_window_minutes: 60,
            quota_max_books: 30,
        }));
        let stopping = Arc::new(AtomicBool::new(false));
        let pending = EhPacedHttp::for_test(
            PendingHttp,
            pacer.clone(),
            quota.clone(),
            rl.clone(),
            stopping.clone(),
        );
        let t0 = Instant::now();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(50),
                pending.get("https://exhentai.org/?f_search=cancel")
            )
            .await
            .is_err()
        );
        drop(pending);

        let next = EhPacedHttp::for_test(
            ScriptedHttp::new(vec![Ok("ok".into())]),
            pacer.clone(),
            quota.clone(),
            rl,
            stopping,
        );
        next.get("https://exhentai.org/?f_search=after")
            .await
            .unwrap();
        let t1 = next.inner.times()[0];
        assert!(t1.duration_since(t0) >= Duration::from_secs(15));
    }

    #[test]
    fn eh_quota_tracks_rolling_window_and_lowered_limit_reset() {
        let base = 1_700_000_000_000i64;
        let q = EhQuota::new(Vec::new(), base);
        assert!(q.try_acquire_at(base, 60, 2).is_ok());
        assert!(q.try_acquire_at(base + 10_000, 60, 2).is_ok());
        // Third book within 60 min is blocked until the oldest entry expires.
        let blocked = q.try_acquire_at(base + 20_000, 60, 2).unwrap_err();
        assert_eq!(blocked.used, 2);
        assert_eq!(blocked.limit, 2);
        assert_eq!(blocked.reset_at, Some(base + 3_600_000));

        // Lowering limit to 1 while 2 entries are active requires BOTH entries to drop below 1
        // -> reset_at is the 2nd entry's expiration (`base + 10_000 + 3_600_000`).
        let tightened = q.status_at(base + 20_000, 60, 1);
        assert_eq!(tightened.used, 2);
        assert_eq!(tightened.reset_at, Some(base + 10_000 + 3_600_000));

        // Setting limit = 0 disables blocking while still reporting usage.
        let unlimited = q.status_at(base + 20_000, 60, 0);
        assert_eq!(unlimited.used, 2);
        assert_eq!(unlimited.reset_at, None);

        // Once base + 3_600_000 arrives, entry 0 expires strictly and a new slot opens.
        let open = q.status_at(base + 3_600_000, 60, 2);
        assert_eq!(open.used, 1);
        assert_eq!(open.reset_at, None);
        assert!(q.try_acquire_at(base + 3_600_000, 60, 2).is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn eh_pacer_resume_and_interval_updates_preserve_backoff_invariants() {
        let pacer = Arc::new(EhRequestPacer::new(false, EH_BACKOFF, EH_BAN_BACKOFF));
        let quota = Arc::new(EhQuota::new(Vec::new(), now_ms()));
        let rl = Arc::new(Mutex::new(EhRateLimit {
            request_interval_secs: 10,
            quota_window_minutes: 60,
            quota_max_books: 30,
        }));
        let stopping = Arc::new(AtomicBool::new(false));
        let http = EhPacedHttp::for_test(
            ScriptedHttp::new(vec![Err(shuku_metadata::Error::Throttled)]),
            pacer.clone(),
            quota.clone(),
            rl.clone(),
            stopping.clone(),
        );
        assert!(http.get("https://exhentai.org/?f_search=a").await.is_err());
        assert_eq!(pacer.throttle_streak(), 1);
        let backoff_at = pacer.next_at().unwrap();

        // Saving unrelated settings while throttled MUST NOT shorten active throttle backoff.
        pacer.on_interval_updated(Duration::from_secs(5));
        assert_eq!(pacer.throttle_streak(), 1);
        assert_eq!(pacer.next_at().unwrap(), backoff_at);

        // Explicit resume resets streak and caps backoff to base interval (never 0).
        let before_resume = Instant::now();
        pacer.on_resume(Duration::from_secs(10));
        assert_eq!(pacer.throttle_streak(), 0);
        let capped = pacer.next_at().unwrap();
        assert!(capped >= before_resume + Duration::from_secs(10));
        assert!(capped < backoff_at);
    }

    #[tokio::test(start_paused = true)]
    async fn eh_pacer_aborts_when_quota_full_without_sending_http_or_setting_cooldown() {
        let now = now_ms();
        let pacer = Arc::new(EhRequestPacer::new(false, EH_BACKOFF, EH_BAN_BACKOFF));
        let quota = Arc::new(EhQuota::new(vec![now - 1_000, now - 500], now));
        let rl = Arc::new(Mutex::new(EhRateLimit {
            request_interval_secs: 10,
            quota_window_minutes: 60,
            quota_max_books: 2,
        }));
        let stopping = Arc::new(AtomicBool::new(false));
        let http = EhPacedHttp::for_test(
            ScriptedHttp::new(vec![]),
            pacer.clone(),
            quota,
            rl,
            stopping,
        );
        let err = http.get("https://exhentai.org/?f_search=blocked").await;
        assert!(err.is_err());
        assert!(http.inner.times().is_empty());
        assert!(pacer.next_at().is_none());
        assert!(
            matches!(http.take_abort(), Some(EhAbort::QuotaExceeded(st)) if st.used == 2 && st.limit == 2)
        );
    }

    #[test]
    fn eh_lookup_blocks_historical_other_translation_rejected_and_placeholder_tags() {
        let mk_rec = |id: i64,
                      url: Option<&str>,
                      gid: Option<&str>,
                      role: shuku_store::SourceRole,
                      status: shuku_store::SourceStatus| {
            shuku_store::ArchiveSourceRecord {
                id,
                archive_id: 18,
                site: shuku_store::SourceSite::Ehentai,
                kind: if url.is_some() {
                    shuku_store::SourceKind::Url
                } else {
                    shuku_store::SourceKind::EhGid
                },
                key: url
                    .map(str::to_owned)
                    .or_else(|| gid.map(str::to_owned))
                    .unwrap(),
                url: url.map(str::to_owned),
                external_id: gid.map(str::to_owned),
                role,
                status,
                is_primary: false,
                linked_image_revision: Some(1),
                stale_revision: false,
                note: String::new(),
                created_at: 0,
                updated_at: 0,
                reviewed_at: None,
                evidence: Vec::new(),
                raw_value: None,
            }
        };
        let records = vec![
            mk_rec(
                1,
                Some("https://e-hentai.org/g/999/aaaa/"),
                Some("999"),
                shuku_store::SourceRole::CurrentVersion,
                shuku_store::SourceStatus::Confirmed,
            ),
            mk_rec(
                2,
                Some("https://e-hentai.org/g/998/bbbb/"),
                Some("998"),
                shuku_store::SourceRole::RevisionOrHistorical,
                shuku_store::SourceStatus::Confirmed,
            ),
            mk_rec(
                3,
                Some("https://e-hentai.org/g/1234/cccc/"),
                Some("1234"),
                shuku_store::SourceRole::OtherTranslation,
                shuku_store::SourceStatus::Confirmed,
            ),
            mk_rec(
                4,
                Some("https://e-hentai.org/g/777/dddd/"),
                Some("777"),
                shuku_store::SourceRole::UnverifiedLead,
                shuku_store::SourceStatus::Rejected,
            ),
            mk_rec(
                5,
                Some("https://e-hentai.org/g/555/eeee/"),
                Some("555"),
                shuku_store::SourceRole::UnverifiedLead,
                shuku_store::SourceStatus::Unverified,
            ),
        ];
        let tag = |ns: &str, v: &str| shuku_store::Tag {
            namespace: ns.into(),
            value: v.into(),
        };

        // Blocked: historical, other_translation, rejected, and placeholder marker.
        for blocked in [
            tag("source", "https://exhentai.org/g/998/bbbb/"),
            tag("gid", "998"),
            tag("eh_gid", "998"),
            tag("source", "https://e-hentai.org/g/1234/cccc/"),
            tag("gid", "1234"),
            tag("source", "https://e-hentai.org/g/777/dddd/"),
            tag("eh_gid", "777"),
            tag("source", "nogalleryinehentai"),
        ] {
            assert!(
                tag_is_blocked_for_eh_lookup(&blocked, &records),
                "expected blocked: {blocked:?}"
            );
        }

        // Not blocked: confirmed current, unverified lead, and non-source tags.
        for allowed in [
            tag("source", "https://e-hentai.org/g/999/aaaa/"),
            tag("gid", "999"),
            tag("source", "https://e-hentai.org/g/555/eeee/"),
            tag("gid", "555"),
            tag("artist", "someone"),
        ] {
            assert!(
                !tag_is_blocked_for_eh_lookup(&allowed, &records),
                "expected allowed: {allowed:?}"
            );
        }
    }

    #[test]
    fn network_source_guard_blocks_rejected_non_current_and_competing_leads() {
        let mk_rec = |id: i64,
                      url: &str,
                      gid: Option<&str>,
                      role: shuku_store::SourceRole,
                      status: shuku_store::SourceStatus| {
            shuku_store::ArchiveSourceRecord {
                id,
                archive_id: 1,
                site: if gid.is_some() {
                    shuku_store::SourceSite::Ehentai
                } else {
                    shuku_store::SourceSite::Url
                },
                kind: shuku_store::SourceKind::Url,
                key: url.into(),
                url: Some(url.into()),
                external_id: gid.map(str::to_owned),
                role,
                status,
                is_primary: false,
                linked_image_revision: Some(0),
                stale_revision: false,
                note: String::new(),
                created_at: 0,
                updated_at: 0,
                reviewed_at: None,
                evidence: Vec::new(),
                raw_value: None,
            }
        };
        let high_info = || {
            Some(ehentai::MatchInfo {
                confidence: ehentai::MatchConfidence::High,
                candidate_url: "https://exhentai.org/g/777/dddd/".into(),
                candidate_title: Some("T".into()),
                candidate_title_jpn: None,
                candidate_pages: None,
                reason: None,
                signals: None,
                candidates: Vec::new(),
            })
        };

        // 1. Incoming matches rejected source -> forces needs_review even when archive has a real source_url.
        let rejected = vec![mk_rec(
            1,
            "https://e-hentai.org/g/777/dddd/",
            Some("777"),
            shuku_store::SourceRole::UnverifiedLead,
            shuku_store::SourceStatus::Rejected,
        )];
        let (mut nr, mut info) = (false, high_info());
        apply_network_source_guard(
            Some("https://www.dlsite.com/maniax/work/=/product_id/RJ1.html"),
            &rejected,
            false,
            false,
            Some("https://exhentai.org/g/777/dddd/"),
            &mut nr,
            &mut info,
        );
        assert!(nr);
        assert_eq!(
            info.unwrap().confidence,
            ehentai::MatchConfidence::NeedsReview
        );

        // 2. Incoming matches confirmed non-current (`other_translation`) -> forces needs_review.
        let non_current = vec![mk_rec(
            2,
            "https://e-hentai.org/g/778/eeee/",
            Some("778"),
            shuku_store::SourceRole::OtherTranslation,
            shuku_store::SourceStatus::Confirmed,
        )];
        let (mut nr, mut info) = (false, high_info());
        apply_network_source_guard(
            None,
            &non_current,
            false,
            false,
            Some("https://exhentai.org/g/778/eeee/"),
            &mut nr,
            &mut info,
        );
        assert!(nr);

        // 3. Archive has no real source_url + competing unverified lead -> forces needs_review.
        let lead = vec![mk_rec(
            3,
            "https://e-hentai.org/g/800/aaaa/",
            Some("800"),
            shuku_store::SourceRole::UnverifiedLead,
            shuku_store::SourceStatus::Unverified,
        )];
        let (mut nr, mut info) = (false, high_info());
        apply_network_source_guard(
            None,
            &lead,
            false,
            false,
            Some("https://exhentai.org/g/777/dddd/"),
            &mut nr,
            &mut info,
        );
        assert!(nr);

        // 4. Archive already has a real non-placeholder source_url and incoming is NOT rejected -> allowed.
        let real = vec![mk_rec(
            4,
            "https://www.dlsite.com/maniax/work/=/product_id/RJ1.html",
            None,
            shuku_store::SourceRole::CurrentVersion,
            shuku_store::SourceStatus::Unverified,
        )];
        let (mut nr, mut info) = (false, high_info());
        apply_network_source_guard(
            Some("https://www.dlsite.com/maniax/work/=/product_id/RJ1.html"),
            &real,
            false,
            false,
            Some("https://exhentai.org/g/777/dddd/"),
            &mut nr,
            &mut info,
        );
        assert!(!nr);

        // 5. Explicit user-supplied URL (`explicit_url = true`) is not blocked by automatic guard.
        let (mut nr, mut info) = (false, high_info());
        apply_network_source_guard(
            None,
            &rejected,
            true,
            true,
            Some("https://exhentai.org/g/777/dddd/"),
            &mut nr,
            &mut info,
        );
        assert!(!nr);

        // 6. Bangumi/AniList direct source_url lookup is suppressed whenever force_review is true
        // (including unresolved conflicts, not just placeholders — INV-M6).
        assert_eq!(
            direct_source_for_catalog(Some("https://bgm.tv/subject/123"), false),
            Some("https://bgm.tv/subject/123")
        );
        assert_eq!(
            direct_source_for_catalog(Some("https://bgm.tv/subject/123"), true),
            None
        );
        assert_eq!(direct_source_for_catalog(Some("   "), false), None);
    }

    #[tokio::test(start_paused = true)]
    async fn catalog_cooldown_ignores_queue_wakeups_and_aborts_promptly_on_stop() {
        let root = tempfile::tempdir().unwrap();
        let content_dir = root.path().join("content");
        std::fs::create_dir(&content_dir).unwrap();
        let app = App::open(crate::Config {
            content_dir,
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        })
        .await
        .unwrap();

        // 1) Enqueue notifications (`metadata_queued`) must NOT truncate Bangumi/AniList cooldown.
        let at1 = Instant::now() + Duration::from_secs(30);
        let a1 = app.clone();
        let wait1 = tokio::spawn(async move { a1.wait_for_catalog_cooldown(at1).await });
        tokio::task::yield_now().await;

        app.metadata_queued();
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        assert!(
            !wait1.is_finished(),
            "metadata_queued must not cut short catalog cooldown"
        );

        tokio::time::advance(Duration::from_secs(20)).await;
        wait1.await.unwrap().unwrap();

        // 2) `App::stop()` must abort a long cooldown immediately with 503 Service Unavailable.
        let at2 = Instant::now() + Duration::from_secs(60);
        let a2 = app.clone();
        let wait2 = tokio::spawn(async move { a2.wait_for_catalog_cooldown(at2).await });
        tokio::task::yield_now().await;

        app.stop();
        let err = wait2.await.unwrap().unwrap_err();
        assert!(matches!(
            err,
            Error::Http {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..
            }
        ));
        app.shutdown().await;
    }
}
