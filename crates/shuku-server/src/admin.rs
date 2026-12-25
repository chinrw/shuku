//! 控制台接口：状态、任务、扫描问题、重复文件、命名空间统计和日志。

use crate::{
    App, Error, HashReport, Result, ScanReport, ValidJson, ValidQuery, lock, logs, now_ms,
    preflight::Coverage, unix_ms,
};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shuku_store::LibraryStats;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const ISSUE_LIMIT: usize = 1000;
const CACHE_USAGE_TTL: Duration = Duration::from_secs(60);
const RECENT_READ_WINDOW_MS: i64 = 7 * 24 * 3600 * 1000;

#[derive(Default)]
pub(crate) struct Tasks {
    pub(crate) scan: ScanTask,
    pub(crate) hash: HashTask,
}

#[derive(Default)]
pub(crate) struct TaskRun<R> {
    pub(crate) running: bool,
    pub(crate) started_at: Option<i64>,
    pub(crate) finished_at: Option<i64>,
    pub(crate) report: R,
    pub(crate) error: Option<String>,
}

impl<R: Default + Clone> TaskRun<R> {
    pub(crate) fn claim(&mut self) -> bool {
        if std::mem::replace(&mut self.running, true) {
            return false;
        }
        *self = Self {
            running: true,
            ..Self::default()
        };
        true
    }
    pub(crate) fn start(&mut self) {
        *self = Self {
            running: true,
            started_at: Some(now_ms()),
            ..Self::default()
        };
    }
    pub(crate) fn finish(&mut self, result: &Result<R>) {
        match result {
            Ok(report) => {
                self.running = false;
                self.finished_at = Some(now_ms());
                self.report = report.clone();
            }
            Err(error) => self.fail(error),
        }
    }
    pub(crate) fn fail(&mut self, error: &Error) {
        self.running = false;
        self.finished_at = Some(now_ms());
        self.error = Some(error.to_string());
    }
}

#[derive(Default)]
pub(crate) struct ScanTask {
    generation: u64,
    pub(crate) run: TaskRun<ScanReport>,
    pub(crate) total: usize,
    processed: usize,
    pub(crate) pending: usize,
    pub(crate) issues: ScanIssues,
}

#[derive(Default)]
pub(crate) struct HashTask {
    pub(crate) run: TaskRun<HashReport>,
    pub(crate) total: u64,
    pub(crate) pending: usize,
}

impl HashTask {
    pub(crate) fn claim(&mut self) -> bool {
        if self.pending > 0 || !self.run.claim() {
            return false;
        }
        self.pending = 1;
        self.total = 0;
        true
    }
    pub(crate) fn finish(&mut self, result: &Result<HashReport>) {
        self.pending = self.pending.saturating_sub(1);
        self.run.finish(result);
        self.run.running = self.pending > 0;
    }
    pub(crate) fn fail(&mut self, error: &Error) {
        self.pending = self.pending.saturating_sub(1);
        self.run.fail(error);
        self.run.running = self.pending > 0;
    }
}

#[derive(Default)]
pub(crate) struct ScanIssues {
    pub(crate) failed: Capped<FileIssue>,
    pub(crate) unreadable: Capped<FileIssue>,
}

pub(crate) struct Capped<T> {
    items: Vec<T>,
    total: usize,
}
impl<T> Default for Capped<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total: 0,
        }
    }
}
impl<T> Capped<T> {
    pub(crate) fn push(&mut self, item: T) {
        self.total += 1;
        if self.items.len() < ISSUE_LIMIT {
            self.items.push(item);
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct FileIssue {
    pub(crate) path: String,
    pub(crate) error: String,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct CacheUsage {
    bytes: u64,
    files: u64,
    upscale_bytes: u64,
    upscale_files: u64,
}

#[derive(Default)]
pub(crate) struct CacheUsageCache {
    generation: u64,
    cached: Option<(Instant, CacheUsage)>,
}

pub(crate) struct StatsCache {
    stamp: crate::db::DbStamp,
    stats: LibraryStats,
}

impl ScanTask {
    pub(crate) fn inventory(&self) -> (u64, Option<Coverage>) {
        let coverage = if self.run.running {
            Some(Coverage::ScanInProgress)
        } else if self.run.finished_at.is_none() {
            Some(Coverage::ScanNotStarted)
        } else if self.run.error.is_some() {
            Some(Coverage::ScanFailed)
        } else if self.run.report.failed == 0 {
            None
        } else if self.run.report.failed == self.run.report.archive_format_failures {
            Some(Coverage::ArchiveFormatFailures {
                failed_archives: self.run.report.failed,
            })
        } else {
            Some(Coverage::ScanFailed)
        };
        (self.generation, coverage)
    }

    pub(crate) fn claim(&mut self) -> bool {
        if self.pending > 0 || !self.run.claim() {
            return false;
        }
        self.pending = 1;
        self.total = 0;
        self.processed = 0;
        self.issues = ScanIssues::default();
        true
    }
    pub(crate) fn timing(&self) -> (bool, Option<i64>) {
        (self.run.running, self.run.finished_at)
    }

    pub(crate) fn start(&mut self) {
        self.generation += 1;
        self.run.start();
        self.total = 0;
        self.processed = 0;
        self.issues = ScanIssues::default();
    }

    pub(crate) fn progress(&mut self, files: usize, report: &ScanReport) {
        self.processed += files;
        self.run.report = report.clone();
    }

    pub(crate) fn finish(&mut self, result: &Result<ScanReport>) {
        self.pending = self.pending.saturating_sub(1);
        if result.is_ok() {
            self.processed = self.total;
        }
        self.run.finish(result);
        self.run.running = self.pending > 0;
    }

    pub(crate) fn fail(&mut self, error: &Error) {
        self.pending = self.pending.saturating_sub(1);
        self.run.fail(error);
        self.run.running = self.pending > 0;
    }
}

pub(crate) struct FailOnUnwind<'a> {
    app: &'a App,
    hash: bool,
}

impl<'a> FailOnUnwind<'a> {
    pub(crate) fn scan(app: &'a App) -> Self {
        Self { app, hash: false }
    }
    pub(crate) fn hash(app: &'a App) -> Self {
        Self { app, hash: true }
    }
}

impl Drop for FailOnUnwind<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let err = Error::Write("任务意外中断，详情见日志".into());
            self.app.tasks(|t| {
                if self.hash {
                    t.hash.fail(&err)
                } else {
                    t.scan.fail(&err)
                }
            });
        }
    }
}

impl App {
    pub(crate) fn tasks<T>(&self, work: impl FnOnce(&mut Tasks) -> T) -> T {
        work(&mut lock(&self.0.tasks))
    }

    pub(crate) fn admin_router(&self) -> Router<App> {
        Router::new()
            .route("/api/admin/status", get(status))
            .route("/api/admin/issues", get(issues))
            .route("/api/admin/duplicates/merge", post(crate::copies::merge))
            .route("/api/admin/duplicates", get(duplicates))
            .route(
                "/api/admin/near-versions",
                get(crate::near_versions::report),
            )
            .route(
                "/api/admin/near-versions/review",
                post(crate::near_versions::save_review).delete(crate::near_versions::delete_review),
            )
            .route("/api/admin/namespaces", get(namespaces))
            .route("/api/admin/logs", get(logs))
            .route(
                "/api/admin/settings/scan",
                get(|State(app): State<App>| async move { Json(app.settings().scan.clone()) })
                    .put(write_scan_settings),
            )
            .route(
                "/api/admin/settings/server",
                get(|State(app): State<App>| async move { Json(app.settings().server.clone()) })
                    .put(write_server_settings),
            )
            .route("/api/admin/scan", post(start_scan))
            .route("/api/admin/hash", post(start_hash))
            .route("/api/admin/refresh", post(refresh))
            .route("/api/admin/cache", axum::routing::delete(clear_cache))
            .layer(axum::middleware::from_fn(same_origin))
    }

    fn cache_dirs(&self) -> [std::path::PathBuf; 2] {
        [
            self.0.config.data_dir.join("cache/images"),
            self.0.config.data_dir.join("cache/upscale"),
        ]
    }

    pub(crate) fn invalidate_cache_usage(&self) {
        let mut cache = lock(&self.0.cache_usage);
        cache.generation = cache.generation.wrapping_add(1);
        cache.cached = None;
    }

    fn cache_usage(&self) -> Result<CacheUsage> {
        let start_gen = {
            let cache = lock(&self.0.cache_usage);
            if let Some((at, usage)) = cache.cached
                && at.elapsed() < CACHE_USAGE_TTL
            {
                return Ok(usage);
            }
            cache.generation
        };
        let [images_dir, upscale_dir] = self.cache_dirs();
        let (img_files, img_bytes) = cache_dir_usage(&images_dir)?;
        let (up_files, up_bytes) = cache_dir_usage(&upscale_dir)?;
        let usage = CacheUsage {
            bytes: img_bytes.saturating_add(up_bytes),
            files: img_files.saturating_add(up_files),
            upscale_bytes: up_bytes,
            upscale_files: up_files,
        };
        let mut cache = lock(&self.0.cache_usage);
        if cache.generation == start_gen {
            cache.cached = Some((Instant::now(), usage));
        }
        Ok(usage)
    }

    fn library_stats(&self) -> Result<(LibraryStats, u64, u64)> {
        let stamp = self.0.database.stamp()?;
        let (db_bytes, wal_bytes) = self.0.database.storage_bytes()?;
        if let Some(c) = lock(&self.0.stats_cache).as_ref()
            && c.stamp == stamp
        {
            return Ok((c.stats.clone(), db_bytes, wal_bytes));
        }
        let stats = self.reader()?.stats()?;
        *lock(&self.0.stats_cache) = Some(StatsCache {
            stamp,
            stats: stats.clone(),
        });
        Ok((stats, db_bytes, wal_bytes))
    }

    pub fn start_background_scan(&self) -> bool {
        let claimed = self.tasks(|t| t.scan.claim());
        if claimed {
            let app = self.clone();
            tokio::spawn(async move {
                match app.scan_claimed().await {
                    Ok(_) => {
                        if let Err(e) = app.hash_contents().await {
                            tracing::error!(error = %e, "计算完整指纹失败");
                        }
                    }
                    Err(e) => tracing::error!(error = %e, "扫描失败"),
                }
            });
        }
        claimed
    }
}

/// 拒绝别的网站发来的写请求：同时校验全部 `Sec-Fetch-Site` 与 `Origin` 头（非 UTF-8 或重复头一律拒绝），忽略默认端口与大小写。
pub(crate) async fn same_origin(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !same_origin_allowed(request.method(), request.headers()) {
        return Error::Http {
            status: StatusCode::FORBIDDEN,
            message: "写操作只接受同源请求".into(),
        }
        .into_response();
    }
    next.run(request).await
}

fn same_origin_allowed(method: &axum::http::Method, headers: &axum::http::HeaderMap) -> bool {
    if method.is_safe() {
        return true;
    }
    let mut fetch_sites = headers.get_all("sec-fetch-site").iter();
    if let Some(first) = fetch_sites.next() {
        if fetch_sites.next().is_some() {
            return false;
        }
        let Ok(site) = first.to_str() else {
            return false;
        };
        if !matches!(site, "same-origin" | "none") {
            return false;
        }
    }
    let mut origins = headers.get_all("origin").iter();
    if let Some(first) = origins.next() {
        if origins.next().is_some() {
            return false;
        }
        let Ok(origin) = first.to_str() else {
            return false;
        };
        let mut hosts = headers.get_all(axum::http::header::HOST).iter();
        let host = match (hosts.next(), hosts.next()) {
            (Some(h), None) => h.to_str().ok(),
            _ => None,
        };
        if !origin_matches_host(origin, host) {
            return false;
        }
    }
    true
}

fn origin_matches_host(origin: &str, host: Option<&str>) -> bool {
    let (Some(host), Some((scheme, auth))) = (host, origin.split_once("://")) else {
        return false;
    };
    let port = if scheme.eq_ignore_ascii_case("http") {
        ":80"
    } else if scheme.eq_ignore_ascii_case("https") {
        ":443"
    } else {
        return false;
    };
    auth.strip_suffix(port)
        .unwrap_or(auth)
        .eq_ignore_ascii_case(host.strip_suffix(port).unwrap_or(host))
}

fn cache_dir_usage(directory: &Path) -> Result<(u64, u64)> {
    let entries = match fs::read_dir(directory) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, 0)),
        Err(e) => return Err(e.into()),
    };
    let (mut files, mut bytes) = (0u64, 0u64);
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if Path::new(&name).extension().is_none_or(|ext| ext != "jpg") {
            continue;
        }
        match fs::metadata(entry.path()) {
            Ok(m) if m.is_file() => {
                files += 1;
                bytes = bytes.saturating_add(m.len());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok((files, bytes))
}

fn cached_images(directory: &Path) -> Result<Vec<(std::path::PathBuf, u64)>> {
    let entries = match fs::read_dir(directory) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut images = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "jpg") {
            continue;
        }
        match fs::metadata(&path) {
            Ok(m) if m.is_file() => images.push((path, m.len())),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(images)
}

async fn status(State(app): State<App>) -> Result<Json<Value>> {
    app.blocking(|app| {
        let (stats, db_bytes, wal_bytes) = app.library_stats()?;
        let snap = app.snapshot();
        let cache = app.cache_usage()?;
        let (tags, namespaces) = snap.tag_counts();
        let cfg = &app.0.config;
        let (scan, hash) = app.tasks(|t| {
            let (s, h) = (&t.scan, &t.hash);
            (
                json!({
                    "running": s.run.running, "started_at": s.run.started_at, "finished_at": s.run.finished_at,
                    "total": s.total, "processed": s.processed, "report": s.run.report, "error": s.run.error,
                    "issues": { "failed": s.issues.failed.total, "unreadable": s.issues.unreadable.total,
                        "missing": stats.missing, "broken": stats.with_broken_pages },
                }),
                json!({
                    "running": h.run.running, "started_at": h.run.started_at, "finished_at": h.run.finished_at,
                    "total": h.total, "report": h.run.report, "error": h.run.error,
                }),
            )
        });
        Ok(Json(json!({
            "server": { "version": env!("CARGO_PKG_VERSION"), "started_at": unix_ms(app.0.started_at),
                "content_dir": cfg.content_dir, "data_dir": cfg.data_dir, "web_dir": cfg.web_dir, "listen": cfg.listen.to_string() },
            "library": {
                "archives": stats.archives, "pages": stats.pages, "bytes": stats.bytes, "hashed": stats.hashed,
                "lrr_imported": stats.lrr_imported, "lrr_pending": stats.lrr_pending, "with_progress": stats.with_progress,
                "read_last_week": snap.read_since(now_ms() - RECENT_READ_WINDOW_MS),
                "categories": stats.categories, "tankoubons": stats.tankoubons, "tags": tags, "namespaces": namespaces,
            },
            "storage": {
                "database_bytes": db_bytes,
                "wal_bytes": wal_bytes,
                "cache_bytes": cache.bytes,
                "cache_files": cache.files,
                "upscale_cache_bytes": cache.upscale_bytes,
                "upscale_cache_files": cache.upscale_files,
            },
            "upscale": app.upscale_admin_status(),
            "snapshot": snap.timing(), "scan": scan, "hash": hash,
        })))
    })
    .await
}

async fn issues(State(app): State<App>) -> Result<Json<Value>> {
    app.blocking(|app| {
        let reader = app.reader()?;
        let (missing_total, missing) = reader.missing_archives(ISSUE_LIMIT)?;
        let (broken_total, broken) = reader.broken_archives(ISSUE_LIMIT)?;
        let broken: Vec<_> = broken
            .into_iter()
            .map(|a| json!({"id": a.id, "path": a.path, "title": a.title, "pages": a.pages}))
            .collect();
        Ok(Json(app.tasks(|t| {
            let i = &t.scan.issues;
            json!({
                "scanning": t.scan.run.running, "finished_at": t.scan.run.finished_at,
                "failed": {"total": i.failed.total, "items": i.failed.items},
                "unreadable": {"total": i.unreadable.total, "items": i.unreadable.items},
                "missing": {"total": missing_total, "items": missing},
                "broken": {"total": broken_total, "items": broken},
            })
        })))
    })
    .await
}

#[derive(Default, Deserialize)]
struct DuplicateParams {
    limit: Option<usize>,
    cursor: Option<String>,
}

async fn duplicates(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<DuplicateParams>,
) -> Result<Json<Value>> {
    let limit = p.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(Error::bad_request("limit 必须在 1 到 500 之间"));
    }
    let cursor = match p.cursor.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            shuku_store::DuplicatesCursor::decode(raw)
                .ok_or_else(|| Error::bad_request("cursor 格式无效"))?,
        ),
        None => None,
    };
    app.blocking(move |app| {
        let page = app.reader()?.duplicates_page(limit, cursor.as_ref())?;
        let groups: Vec<_> = page
            .groups
            .into_iter()
            .map(|g| {
                let files: Vec<_> = g
                    .files
                    .into_iter()
                    .map(|f| {
                        json!({
                            "id": f.id, "path": f.path, "title": f.title, "file_size": f.file_size
                        })
                    })
                    .collect();
                json!({ "hash": g.content_hash, "pending": g.pending, "files": files })
            })
            .collect();
        Ok(Json(json!({
            "total": page.total,
            "version": page.version,
            "next_cursor": page.next_cursor,
            "more": page.more,
            "groups": groups,
        })))
    })
    .await
}

async fn namespaces(State(app): State<App>) -> Json<Value> {
    Json(json!({ "namespaces": app.snapshot().namespaces() }))
}

#[derive(Default, Deserialize)]
struct LogParams {
    level: Option<String>,
    #[serde(default)]
    after: u64,
    limit: Option<usize>,
}

async fn logs(State(app): State<App>, ValidQuery(p): ValidQuery<LogParams>) -> Result<Json<Value>> {
    let level = match p.level.as_deref() {
        None | Some("info") => tracing::Level::INFO,
        Some("warn") => tracing::Level::WARN,
        Some("error") => tracing::Level::ERROR,
        _ => return Err(Error::bad_request("level 必须是 info、warn 或 error")),
    };
    let limit = p.limit.unwrap_or(200);
    if !(1..=1000).contains(&limit) {
        return Err(Error::bad_request("limit 必须在 1 到 1000 之间"));
    }
    let entries: Vec<_> = logs::recent(level, p.after, limit)
        .into_iter()
        .map(|e| json!({"seq": e.seq, "time": e.time, "level": e.level.as_str().to_ascii_lowercase(), "message": e.message}))
        .collect();
    Ok(Json(
        json!({ "entries": entries, "started_at": unix_ms(app.0.started_at) }),
    ))
}

fn already_running(task: &str) -> Error {
    Error::Http {
        status: StatusCode::CONFLICT,
        message: format!("{task}已在运行"),
    }
}

async fn start_scan(State(app): State<App>) -> Result<(StatusCode, Json<Value>)> {
    if !app.start_background_scan() {
        return Err(already_running("扫描"));
    }
    Ok((StatusCode::ACCEPTED, Json(json!({"started": true}))))
}

async fn write_scan_settings(
    State(app): State<App>,
    ValidJson(patch): ValidJson<crate::settings::ScanPatch>,
) -> Result<Json<crate::settings::ScanSettings>> {
    app.blocking(move |app| {
        let updated = app.update_settings(patch, |all| &mut all.scan)?;
        app.sync_watcher();
        Ok(Json(updated))
    })
    .await
}

async fn write_server_settings(
    State(app): State<App>,
    ValidJson(patch): ValidJson<crate::settings::ServerPatch>,
) -> Result<Json<crate::settings::ServerSettings>> {
    if let (Some(mode), Some(upscaler)) = (patch.upscale_mode, &app.0.upscaler) {
        upscaler.validate_mode_choice(mode)?;
    }
    let updated = app
        .blocking(move |app| app.update_settings(patch, |all| &mut all.server))
        .await?;
    if updated.upscale_cache_max_mb > 0 {
        crate::upscale::schedule_upscale_eviction(&app);
    }
    Ok(Json(updated))
}

async fn start_hash(State(app): State<App>) -> Result<(StatusCode, Json<Value>)> {
    if !app.tasks(|t| t.hash.claim()) {
        return Err(already_running("补算指纹"));
    }
    tokio::spawn(async move {
        if let Err(e) = app.hash_contents_claimed().await {
            tracing::error!(error = %e, "计算完整指纹失败");
        }
    });
    Ok((StatusCode::ACCEPTED, Json(json!({"started": true}))))
}

async fn refresh(State(app): State<App>) -> Result<Json<Value>> {
    app.refresh().await?;
    Ok(Json(json!({ "snapshot": app.snapshot().timing() })))
}

async fn clear_cache(State(app): State<App>) -> Result<Json<Value>> {
    app.blocking(|app| {
        let mut removed = CacheUsage::default();
        for dir in app.cache_dirs() {
            for (path, size) in cached_images(&dir)? {
                match fs::remove_file(path) {
                    Ok(()) => {
                        removed.bytes += size;
                        removed.files += 1;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        app.invalidate_cache_usage();
        Ok(Json(
            json!({"removed_files": removed.files, "removed_bytes": removed.bytes}),
        ))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::origin_matches_host;
    use crate::{App, Config};
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[test]
    fn origin_matching_normalizes_case_and_default_ports() {
        assert!(origin_matches_host("http://Library:80", Some("library")));
        assert!(origin_matches_host("https://library:443", Some("LIBRARY")));
        assert!(origin_matches_host(
            "http://library:3002",
            Some("LIBRARY:3002")
        ));
        assert!(!origin_matches_host("http://evil.example", Some("library")));
        assert!(!origin_matches_host("null", Some("library")));
        assert!(!origin_matches_host("http://library", None));
    }

    #[test]
    fn same_origin_fails_closed_on_non_utf8_and_duplicate_headers() {
        use axum::http::{HeaderMap, HeaderValue, Method, header};

        let mut ok = HeaderMap::new();
        ok.insert(header::HOST, HeaderValue::from_static("library:3002"));
        ok.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://library:3002"),
        );
        ok.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(super::same_origin_allowed(&Method::POST, &ok));

        // Non-UTF-8 Origin or Sec-Fetch-Site must fail closed on mutating methods.
        let non_utf8 = HeaderValue::from_bytes(b"http://\xff.example").unwrap();
        let mut bad_origin = HeaderMap::new();
        bad_origin.insert(header::HOST, HeaderValue::from_static("library"));
        bad_origin.insert(header::ORIGIN, non_utf8.clone());
        assert!(!super::same_origin_allowed(&Method::POST, &bad_origin));
        assert!(super::same_origin_allowed(&Method::GET, &bad_origin));

        let mut bad_sfs = HeaderMap::new();
        bad_sfs.insert("sec-fetch-site", non_utf8);
        assert!(!super::same_origin_allowed(&Method::DELETE, &bad_sfs));

        // Duplicate Origin, Sec-Fetch-Site, or Host headers must fail closed.
        let mut dup_origin = HeaderMap::new();
        dup_origin.insert(header::HOST, HeaderValue::from_static("library"));
        dup_origin.append(header::ORIGIN, HeaderValue::from_static("http://library"));
        dup_origin.append(
            header::ORIGIN,
            HeaderValue::from_static("http://evil.example"),
        );
        assert!(!super::same_origin_allowed(&Method::POST, &dup_origin));

        let mut dup_sfs = HeaderMap::new();
        dup_sfs.append("sec-fetch-site", HeaderValue::from_static("same-origin"));
        dup_sfs.append("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!super::same_origin_allowed(&Method::PUT, &dup_sfs));

        let mut dup_host = HeaderMap::new();
        dup_host.insert(header::ORIGIN, HeaderValue::from_static("http://library"));
        dup_host.append(header::HOST, HeaderValue::from_static("library"));
        dup_host.append(header::HOST, HeaderValue::from_static("other"));
        assert!(!super::same_origin_allowed(&Method::POST, &dup_host));
    }

    #[tokio::test]
    async fn a_second_trigger_while_a_task_runs_is_rejected() {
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
        app.tasks(|t| {
            t.scan.run.running = true;
            t.hash.run.running = true;
        });
        for uri in ["/api/admin/scan", "/api/admin/hash"] {
            let r = app
                .router()
                .oneshot(Request::post(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(r.status(), axum::http::StatusCode::CONFLICT, "{uri}");
        }
        app.shutdown().await;
    }

    #[tokio::test]
    async fn fail_on_unwind_clears_running_and_records_error_on_panic() {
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

        // 1) ScanTask unwind clears running & pending and records error (INV-V8).
        assert!(app.tasks(|t| t.scan.claim()));
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = super::FailOnUnwind::scan(&app);
            panic!("simulated scan panic");
        }));
        assert!(res.is_err());
        app.tasks(|t| {
            assert!(!t.scan.run.running);
            assert_eq!(t.scan.pending, 0);
            assert!(t.scan.run.error.is_some());
            assert!(t.scan.run.finished_at.is_some());
        });
        assert!(app.tasks(|t| t.scan.claim()));

        // 2) HashTask unwind with pending=2 decrements pending to 1 and keeps running=true;
        // a second unwind drops pending to 0 and clears running.
        app.tasks(|t| {
            t.hash.pending = 2;
            t.hash.run.running = true;
        });
        let res1 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = super::FailOnUnwind::hash(&app);
            panic!("simulated hash panic #1");
        }));
        assert!(res1.is_err());
        app.tasks(|t| {
            assert!(t.hash.run.running);
            assert_eq!(t.hash.pending, 1);
            assert!(t.hash.run.error.is_some());
        });
        let res2 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = super::FailOnUnwind::hash(&app);
            panic!("simulated hash panic #2");
        }));
        assert!(res2.is_err());
        app.tasks(|t| {
            assert!(!t.hash.run.running);
            assert_eq!(t.hash.pending, 0);
        });
        assert!(app.tasks(|t| t.hash.claim()));
        app.shutdown().await;
    }
}
