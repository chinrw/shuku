use crate::{App, Error, Result, ValidPath, ValidQuery, lock, to_archive_page};
use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::Response,
};
use fast_image_resize::{PixelType, Resizer, images::Image};
use image::ImageEncoder;
use serde::Deserialize;
use shuku_store::{Archive, Page};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

const WIDTHS: [u32; 4] = [720, 1080, 1440, 2160];
pub(crate) const MAX_PIXELS: u64 = 64_000_000;
const MAX_HEALED_ANIMATED_PAGES: usize = 4096;
const HEADER_UPSCALED: HeaderName = HeaderName::from_static("x-shuku-upscaled");
const HEADER_SERVER_TIMING: HeaderName = HeaderName::from_static("server-timing");
const TIMING_UPSCALED: &str = "shuku-upscaled;desc=1";
const TIMING_SKIPPED: &str = "shuku-upscaled;desc=skipped";
const TIMING_FALLBACK: &str = "shuku-upscaled;desc=fallback";
const CC_PUBLIC_IMMUTABLE: &str = "public, max-age=31536000, immutable";
const CC_PRIVATE_IMMUTABLE: &str = "private, max-age=31536000, immutable";
const CC_NO_STORE: &str = "no-store";

fn set_upscaled_headers(headers: &mut HeaderMap, status: &'static str, timing: &'static str) {
    headers.insert(HEADER_UPSCALED, HeaderValue::from_static(status));
    headers.insert(HEADER_SERVER_TIMING, HeaderValue::from_static(timing));
}

/// 第 0 代沿用旧库已经分发的 URL 和缓存键。
pub(crate) fn version(quick_hash: &str, revision: i64) -> Cow<'_, str> {
    if revision == 0 {
        Cow::Borrowed(quick_hash)
    } else {
        Cow::Owned(format!("{quick_hash}.{revision}"))
    }
}

pub(crate) fn cover_url(id: i64, quick_hash: &str, revision: i64) -> String {
    let v = version(quick_hash, revision);
    format!("/api/archives/{id}/thumbnail?v={v}")
}

struct Flight {
    done: Mutex<bool>,
    ready: Condvar,
}

#[derive(Default)]
struct AnimatedHealDedup {
    seen: HashSet<(i64, String, usize)>,
    order: VecDeque<(i64, String, usize)>,
}

impl AnimatedHealDedup {
    fn insert(&mut self, key: (i64, String, usize)) -> bool {
        if self.seen.contains(&key) {
            return false;
        }
        while self.seen.len() >= MAX_HEALED_ANIMATED_PAGES {
            let Some(oldest) = self.order.pop_front() else {
                self.seen.clear();
                break;
            };
            self.seen.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.seen.insert(key);
        true
    }

    fn remove(&mut self, key: &(i64, String, usize)) {
        if self.seen.remove(key)
            && let Some(pos) = self.order.iter().position(|k| k == key)
        {
            self.order.remove(pos);
        }
    }
}

#[derive(Clone)]
pub(crate) struct AnimatedHealTarget {
    pub(crate) archive_id: i64,
    pub(crate) version: String,
    pub(crate) page_index: usize,
    pub(crate) expected_quick_hash: String,
    pub(crate) expected_image_revision: i64,
    pub(crate) expected_content_hash: Option<String>,
}

impl App {
    /// Best-effort deduplicated enqueue of a legacy animated-page bitmap self-heal write.
    /// Never blocks or fails the HTTP image response.
    pub(crate) fn enqueue_mark_page_animated(&self, target: &AnimatedHealTarget) {
        let key = (target.archive_id, target.version.clone(), target.page_index);
        if !lock(&self.0.image_cache.animated_heals).insert(key.clone()) {
            return;
        }
        let req = crate::db::Request::MarkPageAnimated(crate::db::MarkPageAnimatedRequest {
            archive_id: target.archive_id,
            page_index: target.page_index,
            expected_quick_hash: target.expected_quick_hash.clone(),
            expected_image_revision: target.expected_image_revision,
            expected_content_hash: target.expected_content_hash.clone(),
        });
        if let Err(error) = self.0.writes.try_send(req) {
            lock(&self.0.image_cache.animated_heals).remove(&key);
            tracing::warn!(
                archive_id = target.archive_id,
                page_index = target.page_index,
                %error,
                "入队动图页面自愈回写失败，本次仍正常返回原图"
            );
        }
    }
}

#[derive(Default)]
pub(crate) struct ImageCache {
    pub(crate) folders: shuku_archive::FolderProbes,
    // 避免同一缩放键被并发重复解码。
    flights: Mutex<HashMap<String, Arc<Flight>>>,
    // 避免旧书动图页连续翻页时重复向写队列投递同一条自愈任务。
    animated_heals: Mutex<AnimatedHealDedup>,
}

struct FlightGuard<'a> {
    cache: &'a ImageCache,
    key: String,
    flight: Arc<Flight>,
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        lock(&self.cache.flights).remove(&self.key);
        *lock(&self.flight.done) = true;
        self.flight.ready.notify_all();
    }
}

impl ImageCache {
    fn enter_flight(&self, key: &str) -> Option<FlightGuard<'_>> {
        let waiter = {
            let mut flights = lock(&self.flights);
            if let Some(existing) = flights.get(key) {
                Some(existing.clone())
            } else {
                let flight = Arc::new(Flight {
                    done: Mutex::new(false),
                    ready: Condvar::new(),
                });
                flights.insert(key.to_owned(), flight.clone());
                return Some(FlightGuard {
                    cache: self,
                    key: key.to_owned(),
                    flight,
                });
            }
        };
        if let Some(flight) = waiter {
            let mut done = lock(&flight.done);
            while !*done {
                done = flight
                    .ready
                    .wait(done)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        None
    }

    #[cfg(test)]
    fn waiter_count(&self, key: &str) -> usize {
        // flights 表和领航者的 FlightGuard 各持有一份 Arc，多出来的即等待中的并发请求数。
        lock(&self.flights)
            .get(key)
            .map_or(0, |f| Arc::strong_count(f).saturating_sub(2))
    }
}

#[derive(Deserialize)]
pub(crate) struct ImageParams {
    v: String,
    w: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_flag")]
    upscale: bool,
}

fn deserialize_flag<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<bool, D::Error> {
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw.as_deref() {
        None | Some("") => Ok(false),
        Some(s) if s.eq_ignore_ascii_case("true") || s == "1" => Ok(true),
        Some(s) if s.eq_ignore_ascii_case("false") || s == "0" => Ok(false),
        Some(other) => Err(serde::de::Error::custom(format!(
            "upscale 只能是 1、0、true 或 false：{other}"
        ))),
    }
}

#[derive(Default, Deserialize)]
pub(crate) struct PageShaParams {
    v: Option<String>,
}

/// Read-only SHA-256 of the uncompressed image bytes for 0-based page `n` without returning
/// image bytes, absolute paths, or mutating any database state.
pub(crate) async fn page_sha256(
    State(app): State<App>,
    ValidPath((id, n)): ValidPath<(i64, usize)>,
    ValidQuery(p): ValidQuery<PageShaParams>,
) -> Result<axum::Json<serde_json::Value>> {
    app.blocking(move |app| {
        let (archive, pages) = app
            .reader()?
            .archive_with_pages(id)?
            .ok_or_else(Error::not_found)?;
        let current_version = version(&archive.metadata.quick_hash, archive.image_revision);
        if let Some(expected) = p.v.as_deref()
            && expected != current_version.as_ref()
        {
            return Err(Error::Http {
                status: StatusCode::CONFLICT,
                message: "归档版本已过期，请刷新后重试".into(),
            });
        }
        let page_count = pages.len();
        let page = pages.into_iter().nth(n).ok_or_else(Error::not_found)?;
        let (source, mtime) = app.source_file(&archive)?;
        let path = app.0.config.content_dir.join(source);
        let is_folder = page.data_offset == 0;
        let before_stamp = verify_source_readonly(&app, &archive, is_folder, source, &path, mtime)?;
        if page.width == 0 {
            return Err(broken_page());
        }
        let ap = to_archive_page(&page);
        let mut sha1 = shuku_metadata::ehentai::Sha1Hasher::new();
        let digest = shuku_archive::page_sha256_with_sink(&path, &ap, &mut |chunk| {
            sha1.update(chunk);
        })
        .map_err(|e| match e {
            shuku_archive::Error::CorruptEntry { .. } => broken_page(),
            shuku_archive::Error::Io(io) => file_error(io),
            other => other.into(),
        })?;
        // Re-verify source and file stamp after hashing so concurrent replacement cannot return a stale digest.
        let after_stamp = verify_source_readonly(&app, &archive, is_folder, source, &path, mtime)?;
        if before_stamp != after_stamp {
            return Err(changed_file());
        }
        Ok(axum::Json(serde_json::json!({
            "id": archive.id,
            "page": n,
            "page_count": page_count,
            "version": current_version.as_ref(),
            "entry_name": page.entry_name,
            "size": page.size,
            "width": page.width,
            "height": page.height,
            "sha256": shuku_archive::sha256_hex(&digest),
            "sha1": sha1.finalize_hex(),
        })))
    })
    .await
}

pub(crate) async fn page(
    State(app): State<App>,
    ValidPath((id, n)): ValidPath<(i64, usize)>,
    ValidQuery(p): ValidQuery<ImageParams>,
    headers: HeaderMap,
) -> Result<Response> {
    if p.w.is_some_and(|w| !WIDTHS.contains(&w)) {
        return Err(Error::bad_request("w 只能是 720、1080、1440 或 2160"));
    }
    serve(app, id, Which::Page(n), p, headers).await
}

pub(crate) async fn thumbnail(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidQuery(p): ValidQuery<ImageParams>,
    headers: HeaderMap,
) -> Result<Response> {
    serve(app, id, Which::Cover, p, headers).await
}

pub(crate) async fn page_thumbnail(
    State(app): State<App>,
    ValidPath((id, n)): ValidPath<(i64, usize)>,
    ValidQuery(p): ValidQuery<ImageParams>,
    headers: HeaderMap,
) -> Result<Response> {
    serve(app, id, Which::Thumbnail(n), p, headers).await
}

#[derive(Clone, Copy, Debug)]
enum Which {
    Page(usize),
    Thumbnail(usize),
    Cover,
}

async fn serve(
    app: App,
    id: i64,
    which: Which,
    params: ImageParams,
    headers: HeaderMap,
) -> Result<Response> {
    if let Which::Page(n) = which
        && params.upscale
    {
        return serve_upscaled(app, id, n, params, headers).await;
    }
    let queued = Instant::now();
    app.blocking(move |app| {
        let started = Instant::now();
        let mut verified = None;
        let response = respond(&app, id, which, params, headers, &mut verified);
        let done = Instant::now();
        if done.duration_since(queued) >= Duration::from_secs(1) {
            // 只统计响应就绪前的时间，不含发往客户端的网络传输。
            let split = verified.unwrap_or(done);
            tracing::warn!(
                id,
                ?which,
                queue_ms = (started - queued).as_millis(),
                lookup_verify_ms = (split - started).as_millis(),
                image_ms = (done - split).as_millis(),
                "图片响应准备缓慢"
            );
        }
        response
    })
    .await
}

struct PreparedUpscale {
    version: String,
    heal_target: AnimatedHealTarget,
    page: Page,
    path: PathBuf,
    verified: VerifiedZip,
}

enum UpscalePrep {
    Skipped(Response),
    Ready(PreparedUpscale),
}

async fn serve_upscaled(
    app: App,
    id: i64,
    n: usize,
    params: ImageParams,
    headers: HeaderMap,
) -> Result<Response> {
    let v_param = params.v.clone();
    let w_param = params.w;
    let headers_for_prep = headers.clone();
    let prep = app
        .blocking(move |app| {
            let (archive, pages) = app
                .reader()?
                .archive_with_pages(id)?
                .ok_or_else(Error::not_found)?;
            let version = version(&archive.metadata.quick_hash, archive.image_revision);
            if v_param != version {
                return Err(Error::not_found());
            }
            let page = pages.into_iter().nth(n).ok_or_else(Error::not_found)?;
            let (source, mtime) = app.source_file(&archive)?;
            let path = app.0.config.content_dir.join(source);
            let mut verified = verify_source(&app, &archive, &page, &path, mtime)?;
            if page.width == 0 {
                return Err(broken_page());
            }
            enum SkipKind {
                RuntimeConfig,
                Permanent,
            }
            let scale_sq = u64::from(crate::upscale::SCALE) * u64::from(crate::upscale::SCALE);
            let skip = match &app.0.upscaler {
                None => Some(SkipKind::RuntimeConfig),
                Some(upscaler) => {
                    if page.animated
                        || page.height == 0
                        || u64::from(page.width)
                            .saturating_mul(u64::from(page.height))
                            .saturating_mul(scale_sq)
                            > MAX_PIXELS
                    {
                        Some(SkipKind::Permanent)
                    } else if page.width.max(page.height) > upscaler.max_edge() {
                        Some(SkipKind::RuntimeConfig)
                    } else {
                        None
                    }
                }
            };
            if let Some(kind) = skip {
                let empty_headers = HeaderMap::new();
                let req_headers = match kind {
                    SkipKind::RuntimeConfig => &empty_headers,
                    SkipKind::Permanent => &headers_for_prep,
                };
                let mut resp = respond_verified(
                    &app,
                    id,
                    Which::Page(n),
                    version.as_ref(),
                    &page,
                    &path,
                    &mut verified,
                    w_param,
                    req_headers,
                    None,
                )?;
                match kind {
                    SkipKind::RuntimeConfig => {
                        resp.headers_mut()
                            .insert(header::CACHE_CONTROL, HeaderValue::from_static(CC_NO_STORE));
                        resp.headers_mut().remove(header::ETAG);
                    }
                    SkipKind::Permanent => {
                        resp.headers_mut().insert(
                            header::CACHE_CONTROL,
                            HeaderValue::from_static(CC_PRIVATE_IMMUTABLE),
                        );
                    }
                }
                set_upscaled_headers(resp.headers_mut(), "skipped", TIMING_SKIPPED);
                return Ok(UpscalePrep::Skipped(resp));
            }
            let version_owned = version.into_owned();
            let heal_target = AnimatedHealTarget {
                archive_id: archive.id,
                version: version_owned.clone(),
                page_index: n,
                expected_quick_hash: archive.metadata.quick_hash,
                expected_image_revision: archive.image_revision,
                expected_content_hash: archive.metadata.content_hash,
            };
            Ok(UpscalePrep::Ready(PreparedUpscale {
                version: version_owned,
                heal_target,
                page,
                path,
                verified,
            }))
        })
        .await?;

    let prep = match prep {
        UpscalePrep::Skipped(resp) => return Ok(resp),
        UpscalePrep::Ready(p) => p,
    };

    let upscaler = app
        .0
        .upscaler
        .as_ref()
        .ok_or_else(|| Error::File("超分器未初始化".into()))?;
    let base_key = upscaler.base_key(id, &prep.version, n);

    // Fast warm-cache hit path (after verify_source has already passed).
    if let Some(target_w) = params.w {
        let resized_key = format!("{base_key}-w{target_w}");
        let resized_path = upscaler.cache_path(&resized_key);
        if let Some(resp) =
            try_serve_cached_upscale(&app, resized_path, &resized_key, &headers).await?
        {
            return Ok(resp);
        }
    } else {
        let base_path = upscaler.cache_path(&base_key);
        if let Some(resp) = try_serve_cached_upscale(&app, base_path, &base_key, &headers).await? {
            return Ok(resp);
        }
    }

    let verified_slot = Arc::new(Mutex::new(prep.verified));
    let probe_path = prep.path.clone();
    let probe_page = prep.page.clone();
    let probe_verified = verified_slot.clone();
    let read_path = prep.path.clone();
    let read_page = prep.page.clone();
    let read_verified = verified_slot.clone();
    let outcome = upscaler
        .get_or_upscale(
            &app,
            &base_key,
            prep.heal_target,
            move || {
                let mut v = lock(&probe_verified);
                probe_source_animated(&probe_path, &probe_page, &mut v)
            },
            move || {
                let mut v = lock(&read_verified);
                read_source(&read_path, &read_page, &mut v)
            },
        )
        .await?;

    match outcome {
        crate::upscale::UpscaleOutcome::Skipped(cached_original) => {
            app.blocking(move |app| {
                let mut v = lock(&verified_slot);
                let mut resp = respond_verified(
                    &app,
                    id,
                    Which::Page(n),
                    &prep.version,
                    &prep.page,
                    &prep.path,
                    &mut v,
                    params.w,
                    &headers,
                    cached_original,
                )?;
                resp.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static(CC_PRIVATE_IMMUTABLE),
                );
                set_upscaled_headers(resp.headers_mut(), "skipped", TIMING_SKIPPED);
                Ok(resp)
            })
            .await
        }
        crate::upscale::UpscaleOutcome::Fallback(cached_original) => {
            app.blocking(move |app| {
                let mut v = lock(&verified_slot);
                respond_normal_fallback(
                    &app,
                    id,
                    n,
                    &prep.version,
                    &prep.page,
                    &prep.path,
                    &mut v,
                    params.w,
                    cached_original,
                )
            })
            .await
        }
        crate::upscale::UpscaleOutcome::Upscaled(base_bytes) => {
            let Some(target_w) = params.w else {
                return upscaled_response(&base_key, base_bytes, &headers);
            };
            let resized_key = format!("{base_key}-w{target_w}");
            let base_for_resize = base_bytes.clone();
            let resized_key_owned = resized_key.clone();
            let chosen = app
                .blocking(move |app| {
                    let (up_w, _) =
                        image::ImageReader::new(Cursor::new(base_for_resize.as_slice()))
                            .with_guessed_format()?
                            .into_dimensions()?;
                    if target_w >= up_w {
                        return Ok(None);
                    }
                    let bytes = serve_upscaled_resized(
                        &app,
                        &resized_key_owned,
                        target_w,
                        &base_for_resize,
                    )?;
                    Ok(Some(bytes))
                })
                .await?;
            match chosen {
                Some(resized_bytes) => {
                    upscaled_response(&resized_key, Arc::new(resized_bytes), &headers)
                }
                None => upscaled_response(&base_key, base_bytes, &headers),
            }
        }
    }
}

async fn try_serve_cached_upscale(
    app: &App,
    path: PathBuf,
    key: &str,
    headers: &HeaderMap,
) -> Result<Option<Response>> {
    let etag = format!("\"{key}\"");
    let matched = etag_matches(headers, &etag)?;
    if matched {
        let exists = app
            .blocking(move |_| {
                Ok(if path.is_file() {
                    crate::upscale::touch_lru_if_stale(&path);
                    true
                } else {
                    false
                })
            })
            .await?;
        if exists {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(CC_PRIVATE_IMMUTABLE),
            );
            response.headers_mut().insert(
                header::ETAG,
                HeaderValue::from_str(&etag).map_err(|e| Error::File(e.to_string()))?,
            );
            set_upscaled_headers(response.headers_mut(), "1", TIMING_UPSCALED);
            return Ok(Some(response));
        }
        return Ok(None);
    }
    let bytes = app
        .blocking(move |_| match fs::read(&path) {
            Ok(b) => {
                crate::upscale::touch_lru_if_stale(&path);
                Ok(Some(b))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::from(e)),
        })
        .await?;
    match bytes {
        Some(b) => Ok(Some(upscaled_response(key, Arc::new(b), headers)?)),
        None => Ok(None),
    }
}

fn upscaled_response(key: &str, bytes: Arc<Vec<u8>>, headers: &HeaderMap) -> Result<Response> {
    let etag = format!("\"{key}\"");
    let mut response = Response::new(Body::empty());
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CC_PRIVATE_IMMUTABLE),
    );
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).map_err(|e| Error::File(e.to_string()))?,
    );
    set_upscaled_headers(response.headers_mut(), "1", TIMING_UPSCALED);
    if etag_matches(headers, &etag)? {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return Ok(response);
    }
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    *response.body_mut() = match Arc::try_unwrap(bytes) {
        Ok(vec) => Body::from(vec),
        Err(shared) => Body::from((*shared).clone()),
    };
    Ok(response)
}

fn serve_upscaled_resized(
    app: &App,
    key: &str,
    width: u32,
    upscaled_base: &[u8],
) -> Result<Vec<u8>> {
    let dir = app.0.config.data_dir.join("cache/upscale");
    let cache_path = dir.join(format!("{key}.jpg"));
    let flight_key = format!("upscale:{key}");
    loop {
        match fs::read(&cache_path) {
            Ok(bytes) => {
                crate::upscale::touch_lru_if_stale(&cache_path);
                return Ok(bytes);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let flight = app.0.image_cache.enter_flight(&flight_key);
        if let Ok(bytes) = fs::read(&cache_path) {
            crate::upscale::touch_lru_if_stale(&cache_path);
            return Ok(bytes);
        }
        if flight.is_none() {
            continue;
        }
        let bytes = resize_jpeg(upscaled_base, width, crate::upscale::UPSCALE_JPEG_QUALITY)?;
        crate::upscale::persist_atomic(&dir, &cache_path, &bytes)?;
        *lock(&app.0.cache_usage) = None;
        crate::upscale::schedule_upscale_eviction(app);
        return Ok(bytes);
    }
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> Result<bool> {
    for cond in headers.get_all(header::IF_NONE_MATCH) {
        if cond
            .to_str()
            .map_err(Error::bad_request)?
            .split(',')
            .any(|t| {
                let t = t.trim();
                t == "*" || t.strip_prefix("W/").unwrap_or(t) == etag
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

type VerifiedZip = Option<(Option<fs::File>, i64)>;

pub(crate) fn verify_source_readonly(
    app: &App,
    archive: &Archive,
    is_folder: bool,
    rel: &str,
    path: &Path,
    mtime: i64,
) -> Result<Option<i64>> {
    if is_folder {
        let id = app
            .0
            .image_cache
            .folders
            .identity(path)
            .map_err(|e| match e {
                shuku_archive::Error::Io(io) => file_error(io),
                other => other.into(),
            })?;
        if id.size != archive.metadata.file_size || id.modified != mtime {
            return Err(changed_file());
        }
        return Ok(None);
    }
    let meta = fs::metadata(path).map_err(file_error)?;
    if !meta.is_file()
        || meta.len() != archive.metadata.file_size
        || shuku_archive::unix_seconds(meta.modified()?) != mtime
    {
        return Err(changed_file());
    }
    let stamp = crate::copies::file_stamp(&meta)?;
    let known_stamp = if rel == archive.metadata.path {
        archive.copy_stamp
    } else {
        archive
            .copies
            .iter()
            .find(|(p, ..)| p == rel)
            .and_then(|(_, _, st)| *st)
    };
    match known_stamp {
        Some(known) if stamp == known => {}
        Some(_) => return Err(changed_file()),
        None => {
            let mut file = fs::File::open(path).map_err(file_error)?;
            if shuku_archive::quick_hash_file(&mut file)? != archive.metadata.quick_hash {
                return Err(changed_file());
            }
        }
    }
    Ok(Some(stamp))
}

fn verify_source(
    app: &App,
    archive: &Archive,
    page: &Page,
    path: &Path,
    mtime: i64,
) -> Result<VerifiedZip> {
    if page.data_offset == 0 {
        let id = app
            .0
            .image_cache
            .folders
            .identity(path)
            .map_err(|e| match e {
                shuku_archive::Error::Io(io) => file_error(io),
                other => other.into(),
            })?;
        if id.size != archive.metadata.file_size || id.modified != mtime {
            return Err(changed_file());
        }
        return Ok(None);
    }
    let meta = fs::metadata(path).map_err(file_error)?;
    if !meta.is_file()
        || meta.len() != archive.metadata.file_size
        || shuku_archive::unix_seconds(meta.modified()?) != mtime
    {
        return Err(changed_file());
    }
    let stamp = crate::copies::file_stamp(&meta)?;
    let open = if archive.copies.is_empty() {
        match archive.copy_stamp {
            Some(known) if stamp == known => None,
            Some(_) => return Err(changed_file()),
            None => {
                let mut file = fs::File::open(path).map_err(file_error)?;
                if shuku_archive::quick_hash_file(&mut file)? != archive.metadata.quick_hash {
                    app.write(|w| Ok(w.request_archive_rescan(archive)?))?;
                    return Err(changed_file());
                }
                Some(file)
            }
        }
    } else {
        None
    };
    Ok(Some((open, stamp)))
}

fn probe_source_animated(path: &Path, page: &Page, verified: &mut VerifiedZip) -> Result<bool> {
    let ap = to_archive_page(page);
    let Some((open, stamp)) = verified else {
        return Ok(shuku_archive::probe_page_animated(path, &ap)?);
    };
    let mut file = match open.take() {
        Some(f) => f,
        None => {
            let f = fs::File::open(path).map_err(file_error)?;
            if crate::copies::file_stamp(&f.metadata()?)? != *stamp {
                return Err(changed_file());
            }
            f
        }
    };
    let animated = shuku_archive::probe_zip_page_animated(&mut file, &ap);
    if crate::copies::file_stamp(&file.metadata()?)? != *stamp {
        return Err(changed_file());
    }
    let animated = animated?;
    // `read_zip_page` seeks with `SeekFrom::Start(page.data_offset)`, so returning the
    // verified handle avoids an extra `open` + `file_stamp` check on cold cache misses.
    *open = Some(file);
    Ok(animated)
}

fn read_source(path: &Path, page: &Page, verified: &mut VerifiedZip) -> Result<Vec<u8>> {
    let ap = to_archive_page(page);
    let Some((open, stamp)) = verified else {
        return Ok(shuku_archive::read_page(path, &ap)?);
    };
    let mut file = match open.take() {
        Some(f) => f,
        None => {
            let f = fs::File::open(path).map_err(file_error)?;
            if crate::copies::file_stamp(&f.metadata()?)? != *stamp {
                return Err(changed_file());
            }
            f
        }
    };
    let bytes = shuku_archive::read_zip_page(&mut file, &ap);
    if crate::copies::file_stamp(&file.metadata()?)? != *stamp {
        return Err(changed_file());
    }
    Ok(bytes?)
}

fn respond(
    app: &App,
    id: i64,
    which: Which,
    params: ImageParams,
    headers: HeaderMap,
    verified_at: &mut Option<Instant>,
) -> Result<Response> {
    let (archive, pages) = app
        .reader()?
        .archive_with_pages(id)?
        .ok_or_else(Error::not_found)?;
    let version = version(&archive.metadata.quick_hash, archive.image_revision);
    if params.v != version {
        return Err(Error::not_found());
    }
    let n = match which {
        Which::Page(n) | Which::Thumbnail(n) => n,
        Which::Cover => pages.iter().position(|p| p.width > 0).unwrap_or(0),
    };
    let page = pages.into_iter().nth(n).ok_or_else(Error::not_found)?;
    let (source, mtime) = app.source_file(&archive)?;
    let path = app.0.config.content_dir.join(source);
    let mut verified = verify_source(app, &archive, &page, &path, mtime)?;
    *verified_at = Some(Instant::now());
    if page.width == 0 {
        return Err(broken_page());
    }
    respond_verified(
        app,
        id,
        match which {
            Which::Cover => Which::Thumbnail(n),
            other => other,
        },
        version.as_ref(),
        &page,
        &path,
        &mut verified,
        params.w,
        &headers,
        None,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "shared verified image response builder for normal and skipped-upscale paths"
)]
fn respond_verified(
    app: &App,
    id: i64,
    which: Which,
    version: &str,
    page: &Page,
    path: &Path,
    verified: &mut VerifiedZip,
    requested_w: Option<u32>,
    headers: &HeaderMap,
    mut cached_original: Option<Vec<u8>>,
) -> Result<Response> {
    let thumbnail = !matches!(which, Which::Page(_));
    let n = match which {
        Which::Page(n) | Which::Thumbnail(n) => n,
        Which::Cover => 0,
    };
    let width = if thumbnail {
        Some(500.min(page.width))
    } else {
        requested_w.filter(|w| *w < page.width)
    };
    if width.is_some() && u64::from(page.width) * u64::from(page.height) > MAX_PIXELS {
        return Err(too_many_pixels());
    }
    let variant = match width {
        Some(w) if thumbnail => format!("jpeg-{w}"),
        Some(w) => format!("w{w}"),
        None => "original".into(),
    };
    let key = format!("{id}-{version}-{n}-{variant}");
    let etag = format!("\"{key}\"");
    let mut response = Response::new(Body::empty());
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(CC_PUBLIC_IMMUTABLE),
    );
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).map_err(|e| Error::File(e.to_string()))?,
    );
    if etag_matches(headers, &etag)? {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return Ok(response);
    }
    let mut read_or_cached = || match cached_original.take() {
        Some(bytes) => Ok(bytes),
        None => read_source(path, page, verified),
    };
    let (bytes, mime) = match width {
        Some(w) => serve_resized(app, &key, w, thumbnail, read_or_cached)?,
        None => {
            let bytes = read_or_cached()?;
            let mime = content_type(&bytes)?;
            (bytes, mime)
        }
    };
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    *response.body_mut() = Body::from(bytes);
    Ok(response)
}

#[allow(
    clippy::too_many_arguments,
    reason = "fallback response builder reusing verified archive handle"
)]
fn respond_normal_fallback(
    app: &App,
    id: i64,
    n: usize,
    version: &str,
    page: &Page,
    path: &Path,
    verified: &mut VerifiedZip,
    requested_w: Option<u32>,
    mut cached_original: Option<Vec<u8>>,
) -> Result<Response> {
    let width = requested_w.filter(|w| *w < page.width);
    let mut read_or_cached = || match cached_original.take() {
        Some(bytes) => Ok(bytes),
        None => read_source(path, page, verified),
    };
    let (bytes, mime) = match width {
        Some(w) => {
            let key = format!("{id}-{version}-{n}-w{w}");
            serve_resized(app, &key, w, false, read_or_cached)?
        }
        None => {
            let bytes = read_or_cached()?;
            let mime = content_type(&bytes)?;
            (bytes, mime)
        }
    };
    let mut response = Response::new(Body::from(bytes));
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(CC_NO_STORE));
    set_upscaled_headers(response.headers_mut(), "fallback", TIMING_FALLBACK);
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    Ok(response)
}

fn serve_resized(
    app: &App,
    key: &str,
    width: u32,
    thumbnail: bool,
    read_original: impl FnMut() -> Result<Vec<u8>>,
) -> Result<(Vec<u8>, &'static str)> {
    serve_resized_with(app, key, width, thumbnail, read_original, resize)
}

fn serve_resized_with(
    app: &App,
    key: &str,
    width: u32,
    thumbnail: bool,
    mut read_original: impl FnMut() -> Result<Vec<u8>>,
    mut transcode: impl FnMut(&[u8], u32) -> Result<Vec<u8>>,
) -> Result<(Vec<u8>, &'static str)> {
    let dir = app.0.config.data_dir.join("cache/images");
    let cache_path = dir.join(format!("{key}.jpg"));
    loop {
        match fs::read(&cache_path) {
            Ok(bytes) => return Ok((bytes, "image/jpeg")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let flight = app.0.image_cache.enter_flight(key);
        if let Ok(bytes) = fs::read(&cache_path) {
            return Ok((bytes, "image/jpeg"));
        }
        let original = read_original()?;
        if !thumbnail && animated(&original) {
            let mime = content_type(&original)?;
            return Ok((original, mime));
        }
        if flight.is_none() {
            continue;
        }
        let bytes = transcode(&original, width)?;
        fs::create_dir_all(&dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        tmp.write_all(&bytes)?;
        tmp.persist(&cache_path).map_err(|e| e.error)?;
        return Ok((bytes, "image/jpeg"));
    }
}

pub(crate) fn too_many_pixels() -> Error {
    Error::Http {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        message: "图片像素太多，不能缩放".into(),
    }
}

fn resize(bytes: &[u8], width: u32) -> Result<Vec<u8>> {
    resize_jpeg(bytes, width, 85)
}

fn resize_jpeg(bytes: &[u8], width: u32, quality: u8) -> Result<Vec<u8>> {
    let decoded = crate::decode::decode_with_icc(bytes, MAX_PIXELS)?;
    let (sw, sh) = (decoded.image.width(), decoded.image.height());
    let mut w = width.min(sw).max(1);
    let mut h = (u64::from(sh) * u64::from(w) / u64::from(sw)).max(1) as u32;
    if h > u32::from(u16::MAX) {
        h = u32::from(u16::MAX);
        w = (u64::from(sw) * u64::from(h) / u64::from(sh)).max(1) as u32;
    }
    let mut out = Vec::new();
    if matches!(
        decoded.image,
        image::DynamicImage::ImageLuma8(_) | image::DynamicImage::ImageLuma16(_)
    ) {
        let source = decoded.image.into_luma8();
        let mut target = Image::new(w, h, PixelType::U8);
        Resizer::new().resize(&source, &mut target, None)?;
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode(
            target.buffer(),
            w,
            h,
            image::ExtendedColorType::L8,
        )?;
    } else {
        let source = decoded.image.into_rgb8();
        let mut target = Image::new(w, h, PixelType::U8x3);
        Resizer::new().resize(&source, &mut target, None)?;
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        if let Some(icc) = decoded.icc_profile
            && let Err(error) = encoder.set_icc_profile(icc)
        {
            tracing::debug!(%error, "缩放 JPEG 忽略不支持的 ICC 色彩配置");
        }
        encoder.encode(target.buffer(), w, h, image::ExtendedColorType::Rgb8)?;
    }
    Ok(out)
}

pub(crate) fn animated(bytes: &[u8]) -> bool {
    shuku_archive::is_animated(bytes)
}

fn content_type(bytes: &[u8]) -> Result<&'static str> {
    if crate::decode::is_jxl(bytes) {
        return Ok("image/jxl");
    }
    image::guess_format(bytes)
        .map(|f| f.to_mime_type())
        .map_err(|_| broken_page())
}

pub(crate) fn broken_page() -> Error {
    Error::Http {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        message: "页面图片已损坏".into(),
    }
}
fn changed_file() -> Error {
    Error::Http {
        status: StatusCode::CONFLICT,
        message: "归档文件已变化，需要重新扫描".into(),
    }
}
fn file_error(e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        Error::not_found()
    } else {
        e.into()
    }
}

#[cfg(test)]
mod tests {
    use super::animated;

    fn png(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in chunks {
            out.extend((data.len() as u32).to_be_bytes());
            out.extend(*kind);
            out.extend(*data);
            out.extend([0; 4]);
        }
        out
    }

    #[test]
    fn detects_apng_and_animated_webp() {
        let hdr: &[u8] = &[0; 13];
        assert!(animated(&png(&[
            (b"IHDR", hdr),
            (b"acTL", &[0; 8]),
            (b"IDAT", &[1])
        ])));
        assert!(!animated(&png(&[
            (b"IHDR", hdr),
            (b"IDAT", &[1]),
            (b"acTL", &[0; 8])
        ])));
        assert!(!animated(&png(&[(b"IHDR", hdr), (b"IDAT", &[1])])));
        let mut trunc = png(&[(b"IHDR", hdr)]);
        trunc[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(!animated(&trunc));
        let webp = |f: u8| {
            let mut b = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
            b.push(f);
            b.extend([0; 9]);
            b
        };
        assert!(animated(&webp(0x02)) && !animated(&webp(0x10)));
        assert!(!animated(b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\0\0\0"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_cold_resize_transcodes_exactly_once() {
        use super::{resize, serve_resized_with};
        use crate::{App, Config};
        use std::{
            io::Cursor,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
                mpsc,
            },
            time::{Duration, Instant},
        };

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

        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::new(600, 400))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let source = Arc::new(png.into_inner());
        let read_calls = Arc::new(AtomicUsize::new(0));
        let transcode_calls = Arc::new(AtomicUsize::new(0));
        let (leader_entered_tx, leader_entered_rx) = mpsc::channel();
        let key = "singleflight-cold-w200";

        let t1 = std::thread::spawn({
            let app = app.clone();
            let source = source.clone();
            let read_calls = read_calls.clone();
            let transcode_calls = transcode_calls.clone();
            move || {
                serve_resized_with(
                    &app,
                    key,
                    200,
                    false,
                    || {
                        read_calls.fetch_add(1, Ordering::SeqCst);
                        Ok((*source).clone())
                    },
                    |bytes, w| {
                        transcode_calls.fetch_add(1, Ordering::SeqCst);
                        leader_entered_tx.send(()).unwrap();
                        let started = Instant::now();
                        while app.0.image_cache.waiter_count(key) < 1 {
                            assert!(
                                started.elapsed() < Duration::from_secs(5),
                                "等待第二条并发请求进入 singleflight 超时"
                            );
                            std::thread::yield_now();
                        }
                        resize(bytes, w)
                    },
                )
            }
        });

        let t2 = std::thread::spawn({
            let app = app.clone();
            let source = source.clone();
            let read_calls = read_calls.clone();
            let transcode_calls = transcode_calls.clone();
            move || {
                leader_entered_rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                serve_resized_with(
                    &app,
                    key,
                    200,
                    false,
                    || {
                        read_calls.fetch_add(1, Ordering::SeqCst);
                        Ok((*source).clone())
                    },
                    |bytes, w| {
                        transcode_calls.fetch_add(1, Ordering::SeqCst);
                        resize(bytes, w)
                    },
                )
            }
        });

        let (b1, m1) = t1.join().unwrap().unwrap();
        let (b2, m2) = t2.join().unwrap().unwrap();
        assert_eq!((m1, m2), ("image/jpeg", "image/jpeg"));
        assert!(!b1.is_empty());
        assert_eq!(b1, b2);
        assert_eq!(read_calls.load(Ordering::SeqCst), 1);
        assert_eq!(transcode_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            std::fs::read_dir(app.0.config.data_dir.join("cache/images"))
                .unwrap()
                .count(),
            1
        );
    }
}
