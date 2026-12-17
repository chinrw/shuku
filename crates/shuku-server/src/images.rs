use crate::{App, Error, Result, ValidPath, ValidQuery, lock, to_archive_page};
use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use fast_image_resize::{PixelType, Resizer, images::Image};
use serde::Deserialize;
use shuku_store::{Archive, Page};
use std::{
    borrow::Cow,
    collections::HashMap,
    fs,
    io::Write,
    path::Path,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

const WIDTHS: [u32; 4] = [720, 1080, 1440, 2160];
pub(crate) const MAX_PIXELS: u64 = 64_000_000;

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
pub(crate) struct ImageCache {
    pub(crate) folders: shuku_archive::FolderProbes,
    // 避免同一缩放键被并发重复解码。
    flights: Mutex<HashMap<String, Arc<Flight>>>,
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
        let digest = shuku_archive::page_sha256(&path, &ap).map_err(|e| match e {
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
    let thumbnail = !matches!(which, Which::Page(_));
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
    let width = if thumbnail {
        Some(500.min(page.width))
    } else {
        params.w.filter(|w| *w < page.width)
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
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).map_err(|e| Error::File(e.to_string()))?,
    );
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
            *response.status_mut() = StatusCode::NOT_MODIFIED;
            return Ok(response);
        }
    }
    let (bytes, mime) = match width {
        Some(w) => serve_resized(app, &key, w, thumbnail, || {
            read_source(&path, &page, &mut verified)
        })?,
        None => {
            let bytes = read_source(&path, &page, &mut verified)?;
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
    let source = crate::decode::decode(bytes, MAX_PIXELS)?.into_rgb8();
    let (sw, sh) = (source.width(), source.height());
    let mut w = width.min(sw).max(1);
    let mut h = (u64::from(sh) * u64::from(w) / u64::from(sw)).max(1) as u32;
    if h > u32::from(u16::MAX) {
        h = u32::from(u16::MAX);
        w = (u64::from(sw) * u64::from(h) / u64::from(sh)).max(1) as u32;
    }
    let mut target = Image::new(w, h, PixelType::U8x3);
    Resizer::new().resize(&source, &mut target, None)?;
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode(
        target.buffer(),
        w,
        h,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(out)
}

fn animated(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"GIF8") {
        return true;
    }
    if let Some(mut chunks) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") {
        while let [a, b, c, d, kind @ ..] = chunks
            && kind.len() >= 4
        {
            let len = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
            match &kind[..4] {
                b"acTL" => return true,
                b"IDAT" => return false,
                _ => {}
            }
            let Some(rest) = kind.get(len.saturating_add(8)..) else {
                return false;
            };
            chunks = rest;
        }
        return false;
    }
    bytes.len() > 20
        && &bytes[..4] == b"RIFF"
        && &bytes[8..16] == b"WEBPVP8X"
        && bytes[20] & 0x02 != 0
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
