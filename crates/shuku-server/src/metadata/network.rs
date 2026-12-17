//! 在线查找：E-Hentai（可选译成中文）、Bangumi 和 AniList。每个来源各自限速。

use super::{Provider, proposal};
use crate::{App, Error, Result, lock, to_archive_page};
use shuku_metadata::{
    Metadata, anilist, bangumi, ehentai, series::series_query, translate::Translations,
};
use std::{
    collections::HashMap,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{sync::Notify, time::Instant};

const TRANSLATION_FILE: &str = "db.text.json";
const TRANSLATION_LIMIT: u64 = 64 * 1024 * 1024;
/// Minimum spacing between consecutive HTTP calls inside a single multi-step E-Hentai lookup.
const EH_INTERNAL_PACE: Duration = Duration::from_secs(1);

struct PacedHttp<H> {
    inner: H,
    interval: Duration,
    next: tokio::sync::Mutex<Option<Instant>>,
}

impl<H> PacedHttp<H> {
    fn new(inner: H, interval: Duration) -> Self {
        Self {
            inner,
            interval,
            next: tokio::sync::Mutex::new(None),
        }
    }

    async fn wait(&self) {
        let mut guard = self.next.lock().await;
        if let Some(at) = *guard {
            tokio::time::sleep_until(at).await;
        }
        *guard = Some(Instant::now() + self.interval);
    }
}

impl<H: shuku_metadata::http::Http + Sync> shuku_metadata::http::Http for PacedHttp<H> {
    async fn get(&self, url: &str) -> shuku_metadata::Result<String> {
        self.wait().await;
        self.inner.get(url).await
    }

    async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
    ) -> shuku_metadata::Result<String> {
        self.wait().await;
        self.inner.post_json(url, body).await
    }
}

fn cooldown(provider: Provider, throttled: bool) -> Duration {
    Duration::from_secs(match (provider, throttled) {
        (Provider::Ehentai, false) => 4,
        (Provider::Ehentai, true) => 40,
        (Provider::Bangumi, false) => 1,
        (Provider::Bangumi, true) => 30,
        (Provider::Anilist, false) => 2,
        (Provider::Anilist, true) => 60,
        _ => 0,
    })
}

/// 限速守卫：即使请求 Future 在联网中途被取消，析构时仍写入冷却时间，避免连发触发封禁。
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

pub(crate) struct MetadataNetwork {
    translations: Mutex<Option<CachedTranslations>>,
    next: HashMap<Provider, tokio::sync::Mutex<Option<Instant>>>,
    pub(super) wake: HashMap<Provider, Notify>,
    pub(super) status: Mutex<HashMap<Provider, QueueStatus>>,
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

impl Default for MetadataNetwork {
    fn default() -> Self {
        Self {
            translations: Mutex::new(None),
            next: Provider::NETWORK
                .into_iter()
                .map(|p| (p, tokio::sync::Mutex::new(None)))
                .collect(),
            wake: Provider::NETWORK
                .into_iter()
                .map(|p| (p, Notify::new()))
                .collect(),
            status: Mutex::new(HashMap::new()),
        }
    }
}

pub(super) struct NetworkFound {
    pub(super) metadata: Metadata,
    pub(super) needs_review: bool,
    pub(super) match_info: Option<ehentai::MatchInfo>,
}

impl App {
    fn network(&self) -> &MetadataNetwork {
        &self.0.metadata.network
    }

    pub(crate) fn queue_status<T>(
        &self,
        provider: Provider,
        work: impl FnOnce(&mut QueueStatus) -> T,
    ) -> T {
        work(lock(&self.network().status).entry(provider).or_default())
    }

    pub(super) async fn run_network(
        &self,
        provider: Provider,
        id: i64,
        url: Option<String>,
    ) -> Result<NetworkFound> {
        let limiter = self
            .network()
            .next
            .get(&provider)
            .ok_or_else(|| Error::bad_request(format!("{} 不是在线来源", provider.as_str())))?;
        let settings = self.metadata_settings();
        let use_cover = provider == Provider::Ehentai
            && settings.ehentai.online.options.use_thumbnail
            && url.is_none();
        let (archive, page_count, cover_hash, series) = self
            .blocking(move |app| {
                let reader = app.reader()?;
                let (archive, pages) = reader
                    .archive_with_pages(id)?
                    .ok_or_else(Error::not_found)?;
                let series = reader.archive_series(id)?.map(|s| s.name);
                drop(reader);
                let page_count = u32::try_from(pages.len()).ok().filter(|&n| n > 0);
                let known =
                    ehentai::known_gallery(archive.metadata.source_url.as_deref(), &archive.tags)
                        .is_some();
                let cover_hash = match pages.first() {
                    Some(page) if use_cover && !known => app
                        .cover_hash(&archive, page)
                        .inspect_err(|e| tracing::warn!(id, error = %e, "读不了封面，不用封面搜索"))
                        .ok(),
                    _ => None,
                };
                Ok((archive, page_count, cover_hash, series))
            })
            .await?;
        let translations = if provider == Provider::Ehentai && settings.translation.enabled {
            Some(self.blocking(|app| app.translations()).await?)
        } else {
            None
        };
        let source = archive.metadata.source_url.as_deref();
        let query = series_query(&archive.metadata.title, &archive.tags, series.as_deref());
        let next = limiter.lock().await;
        if let Some(at) = *next {
            tokio::time::sleep_until(at).await;
        }
        let mut guard = CooldownGuard {
            next,
            provider,
            throttled: false,
        };
        let s = self.metadata_settings();
        let result = match provider {
            Provider::Ehentai => {
                let http = PacedHttp::new(ehentai::client(&s.ehentai.cookies)?, EH_INTERNAL_PACE);
                ehentai::lookup(
                    &http,
                    &s.ehentai.online.options,
                    &ehentai::Lookup {
                        title: &archive.metadata.title,
                        tags: &archive.tags,
                        source_url: source,
                        gallery_url: url.as_deref(),
                        cover_hash: cover_hash.as_deref(),
                        page_count,
                    },
                    translations.as_deref(),
                )
                .await
                .map(|f| {
                    (
                        f.metadata,
                        f.slow_down,
                        f.confidence == ehentai::MatchConfidence::NeedsReview,
                        Some(f.match_info),
                    )
                })
            }
            Provider::Bangumi => bangumi::lookup(
                &bangumi::client(&s.bangumi.token)?,
                &s.bangumi.online.options,
                &bangumi::Lookup {
                    query: query.as_deref(),
                    source_url: source,
                    subject_url: url.as_deref(),
                },
            )
            .await
            .map(|m| (m, false, false, None)),
            Provider::Anilist => anilist::lookup(
                &anilist::client()?,
                &s.anilist.options,
                &anilist::Lookup {
                    query: query.as_deref(),
                    source_url: source,
                    media_url: url.as_deref(),
                },
            )
            .await
            .map(|m| (m, false, false, None)),
            _ => return Err(Error::bad_request("本地来源不联网")),
        };
        guard.throttled = match &result {
            Ok((_, slow, _, _)) => *slow,
            Err(shuku_metadata::Error::Throttled) => true,
            Err(shuku_metadata::Error::Uncertain { slow_down, .. }) => *slow_down,
            Err(_) => false,
        };
        drop(guard);
        let (metadata, _, needs_review, match_info) = result?;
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
    pub(super) fn translations(&self) -> Result<Arc<Translations>> {
        let path = self.translation_path();
        let unavailable = |e: &dyn std::fmt::Display| {
            Error::Config(format!("翻译数据库 {}：{e}", path.display()))
        };
        let canonical = std::fs::canonicalize(&path).map_err(|e| unavailable(&e))?;
        let meta = std::fs::metadata(&canonical).map_err(|e| unavailable(&e))?;
        if !meta.is_file() {
            return Err(unavailable(&"不是普通文件"));
        }
        let modified = meta.modified().map_err(|e| unavailable(&e))?;
        let stamp = crate::copies::file_stamp(&meta).map_err(|e| unavailable(&e))?;
        #[cfg(unix)]
        let key = {
            use std::os::unix::fs::MetadataExt;
            TranslationKey {
                canonical,
                len: meta.len(),
                modified,
                stamp,
                dev: meta.dev(),
                ino: meta.ino(),
            }
        };
        #[cfg(not(unix))]
        let key = TranslationKey {
            canonical,
            len: meta.len(),
            modified,
            stamp,
        };
        let mut cached = lock(&self.network().translations);
        if let Some(c) = &*cached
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
        *cached = Some(CachedTranslations {
            key,
            translations: translations.clone(),
        });
        Ok(translations)
    }

    pub(super) fn translation_path(&self) -> PathBuf {
        self.0.config.data_dir.join(TRANSLATION_FILE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_cover_hash_works_for_folder_books_and_notices_changes() {
        let root = tempfile::tempdir().unwrap();
        let config = crate::Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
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
}
