//! 内置元数据功能：本地文件名解析、ComicInfo.xml，以及在线 E-Hentai/Bangumi/AniList。
//! 结果均经 `ArchiveEdit` 写入：只加不删标签，来源和简介仅在缺失时填入。

mod network;
mod queue;
mod routes;

use crate::{
    App, Error, Result,
    edit::{ArchiveEdit, BATCH_LIMIT, SOURCE_LIMIT, TITLE_LIMIT, TagEdit},
    lock,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shuku_metadata::{
    Metadata,
    anilist::AnilistOptions,
    bangumi::BangumiOptions,
    comicinfo,
    ehentai::{Cookies, EhOptions},
    filename::{FilenameOptions, FilenameParser},
};
use std::{
    collections::HashSet,
    io::Read,
    path::Path as FilePath,
    sync::{Arc, Mutex},
};

pub(crate) use network::MetadataNetwork;
#[doc(hidden)]
pub use network::TranslationFetcher;
pub(crate) use routes::format_candidate_for_audit;

const SETTING_KEY: &str = "metadata";
pub(crate) const COMICINFO_LIMIT: u64 = 1024 * 1024;
const SUMMARY_LIMIT: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Provider {
    Filename,
    Comicinfo,
    Ehentai,
    Bangumi,
    Anilist,
}

impl Provider {
    pub(crate) const NETWORK: [Provider; 3] =
        [Provider::Ehentai, Provider::Bangumi, Provider::Anilist];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Filename => "filename",
            Self::Comicinfo => "comicinfo",
            Self::Ehentai => "ehentai",
            Self::Bangumi => "bangumi",
            Self::Anilist => "anilist",
        }
    }

    pub(crate) fn network(name: &str) -> Result<Self> {
        Self::NETWORK
            .into_iter()
            .find(|p| p.as_str() == name)
            .ok_or_else(|| {
                Error::bad_request(format!(
                    "provider 必须是 ehentai、bangumi 或 anilist，收到 {name}"
                ))
            })
    }

    fn is_network(self) -> bool {
        Self::NETWORK.contains(&self)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct OnlineSettings<O> {
    pub(crate) auto: bool,
    pub(crate) review: bool,
    #[serde(flatten)]
    pub(crate) options: O,
}

pub(crate) const EH_DEFAULT_REQUEST_INTERVAL_SECS: u64 = 10;
pub(crate) const EH_MIN_REQUEST_INTERVAL_SECS: u64 = 2;
pub(crate) const EH_MAX_REQUEST_INTERVAL_SECS: u64 = 300;
pub(crate) const EH_DEFAULT_QUOTA_WINDOW_MINUTES: u64 = 60;
pub(crate) const EH_MIN_QUOTA_WINDOW_MINUTES: u64 = 1;
pub(crate) const EH_MAX_QUOTA_WINDOW_MINUTES: u64 = 10_080;
pub(crate) const EH_DEFAULT_QUOTA_MAX_BOOKS: u32 = 30;
pub(crate) const EH_MAX_QUOTA_MAX_BOOKS: u32 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EhRateLimit {
    /// Minimum spacing in seconds between consecutive E-Hentai/ExHentai HTTP requests.
    pub(crate) request_interval_secs: u64,
    /// Rolling quota window length in minutes.
    pub(crate) quota_window_minutes: u64,
    /// Maximum books scraped per rolling window (`0` disables the window cap).
    pub(crate) quota_max_books: u32,
}

impl Default for EhRateLimit {
    fn default() -> Self {
        Self {
            request_interval_secs: EH_DEFAULT_REQUEST_INTERVAL_SECS,
            quota_window_minutes: EH_DEFAULT_QUOTA_WINDOW_MINUTES,
            quota_max_books: EH_DEFAULT_QUOTA_MAX_BOOKS,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EhSettings {
    #[serde(flatten)]
    pub(crate) online: OnlineSettings<EhOptions>,
    #[serde(flatten)]
    pub(crate) rate_limit: EhRateLimit,
    pub(crate) cookies: Cookies,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BangumiSettings {
    #[serde(flatten)]
    pub(crate) online: OnlineSettings<BangumiOptions>,
    pub(crate) token: String,
}

impl std::fmt::Debug for BangumiSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BangumiSettings")
            .field("online", &self.online)
            .field(
                "token",
                if self.token.trim().is_empty() {
                    &""
                } else {
                    &"[REDACTED]"
                },
            )
            .finish()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FilenameSettings {
    pub(crate) auto: bool,
    #[serde(flatten)]
    pub(crate) options: FilenameOptions,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FlagSetting {
    pub(crate) auto: bool,
}

pub(crate) const DEFAULT_TRANSLATION_URL: &str = shuku_metadata::translate::DEFAULT_URL;

fn default_translation_url() -> String {
    DEFAULT_TRANSLATION_URL.to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TranslationSetting {
    pub(crate) enabled: bool,
    #[serde(default = "default_translation_url")]
    pub(crate) url: String,
    #[serde(default = "default_true")]
    pub(crate) auto_update: bool,
}

impl Default for TranslationSetting {
    fn default() -> Self {
        Self {
            enabled: false,
            url: default_translation_url(),
            auto_update: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub(crate) replace_title: bool,
    pub(crate) filename: FilenameSettings,
    pub(crate) comicinfo: FlagSetting,
    pub(crate) ehentai: EhSettings,
    pub(crate) translation: TranslationSetting,
    pub(crate) bangumi: BangumiSettings,
    pub(crate) anilist: OnlineSettings<AnilistOptions>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            replace_title: true,
            filename: Default::default(),
            comicinfo: Default::default(),
            ehentai: Default::default(),
            translation: Default::default(),
            bangumi: Default::default(),
            anilist: Default::default(),
        }
    }
}

impl Settings {
    // 读本次写事务可见的设置，避免持写锁时再拿 metadata.settings。
    fn committed(writer: &shuku_store::Writer<'_>) -> Result<Self> {
        Ok(writer.setting(SETTING_KEY)?.unwrap_or_default())
    }

    fn auto(&self, provider: Provider) -> bool {
        match provider {
            Provider::Filename => self.filename.auto,
            Provider::Comicinfo => self.comicinfo.auto,
            Provider::Ehentai => self.ehentai.online.auto,
            Provider::Bangumi => self.bangumi.online.auto,
            Provider::Anilist => self.anilist.auto,
        }
    }

    fn review(&self, provider: Provider) -> bool {
        match provider {
            Provider::Ehentai => self.ehentai.online.review,
            Provider::Bangumi => self.bangumi.online.review,
            Provider::Anilist => self.anilist.review,
            Provider::Filename | Provider::Comicinfo => false,
        }
    }
}

pub(crate) struct MetadataState {
    settings: Mutex<Arc<Settings>>,
    network: MetadataNetwork,
}

impl MetadataState {
    pub(crate) fn load(reader: &shuku_store::Reader) -> Result<Self> {
        let settings = reader.setting::<Settings>(SETTING_KEY)?.unwrap_or_default();
        Ok(Self {
            settings: Mutex::new(Arc::new(settings)),
            network: MetadataNetwork::load(reader),
        })
    }
}

pub(crate) struct ScanPlugins {
    filename: Option<FilenameParser>,
    comicinfo: bool,
    translations: Option<Arc<shuku_metadata::translate::Translations>>,
    queued: Vec<Provider>,
}

impl ScanPlugins {
    pub(crate) fn wants_comicinfo(&self) -> bool {
        self.comicinfo
    }

    pub(crate) fn parse_comicinfo(
        &self,
        path: &FilePath,
        raw: shuku_archive::Result<Option<Vec<u8>>>,
    ) -> Option<Metadata> {
        let parsed = raw.map_err(Error::from).and_then(|bytes| {
            bytes
                .map(|b| comicinfo::parse(&b))
                .transpose()
                .map_err(Error::from)
        });
        parsed
            .inspect_err(
                |e| tracing::warn!(path = %path.display(), error = %e, "ComicInfo.xml 读取失败"),
            )
            .ok()
            .flatten()
    }

    pub(crate) fn comicinfo(&self, path: &FilePath) -> Option<Metadata> {
        if !self.comicinfo {
            return None;
        }
        read_comicinfo(path)
            .inspect_err(
                |e| tracing::warn!(path = %path.display(), error = %e, "ComicInfo.xml 读取失败"),
            )
            .ok()
            .flatten()
    }

    pub(crate) fn replace_title(&self, writer: &shuku_store::Writer<'_>) -> Result<bool> {
        Ok((self.filename.is_some() || self.comicinfo)
            && Settings::committed(writer)?.replace_title)
    }

    pub(crate) fn edit_for_new(
        &self,
        relative: &str,
        name: &str,
        comicinfo: Option<Metadata>,
        replace_title: bool,
    ) -> Option<ArchiveEdit> {
        let parsed = self.filename.as_ref().and_then(|p| p.parse(name));
        let mut metadata = match (parsed, comicinfo) {
            (Some(mut parsed), Some(info)) => {
                parsed.merge(info);
                parsed
            }
            (parsed, info) => parsed.or(info)?,
        };
        if let Some(tr) = &self.translations {
            translate_tags(&mut metadata.tags, tr);
        }
        let metadata = proposal(metadata, replace_title);
        if metadata.is_empty() {
            return None;
        }
        let edit = edit_from(metadata, false, false);
        edit.validate()
            .inspect_err(|e| tracing::warn!(path = relative, error = %e, "文件名或 ComicInfo 的元数据无效，没有写入"))
            .ok()
            .map(|()| edit)
    }

    pub(crate) fn queued_providers(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.queued.iter().map(|p| p.as_str())
    }
}

impl App {
    fn metadata_settings(&self) -> Arc<Settings> {
        lock(&self.0.metadata.settings).clone()
    }

    pub(crate) fn scan_plugins(&self) -> Result<ScanPlugins> {
        let s = self.metadata_settings();
        let translations = if s.translation.enabled {
            match self.translations() {
                Ok(tr) => Some(tr),
                Err(error) => {
                    tracing::warn!(%error, "载入标签翻译数据库失败，本次扫描不自动翻译标签");
                    None
                }
            }
        } else {
            None
        };
        Ok(ScanPlugins {
            filename: s
                .filename
                .auto
                .then(|| FilenameParser::new(&s.filename.options))
                .transpose()?,
            comicinfo: s.comicinfo.auto,
            translations,
            queued: Provider::NETWORK
                .into_iter()
                .filter(|p| s.auto(*p))
                .collect(),
        })
    }

    fn run_local(&self, id: i64, provider: Provider) -> Result<Metadata> {
        let settings = self.metadata_settings();
        let archive = crate::api::require_archive(&*self.reader()?, id)?;
        let path = self
            .0
            .config
            .content_dir
            .join(self.source_file(&archive)?.0);
        let mut metadata = match provider {
            Provider::Filename => FilenameParser::new(&settings.filename.options)?
                .parse(&book_name(&path))
                .ok_or_else(|| nothing_found("文件名和正则匹配不上"))?,
            Provider::Comicinfo => {
                read_comicinfo(&path)?.ok_or_else(|| nothing_found("这本书里没有 ComicInfo.xml"))?
            }
            _ => return Err(Error::bad_request("在线来源要联网，走 run_network")),
        };
        if settings.translation.enabled {
            match self.translations() {
                Ok(tr) => translate_tags(&mut metadata.tags, &tr),
                Err(error) => {
                    tracing::warn!(%error, "载入标签翻译数据库失败，本次本地元数据运行不自动翻译标签");
                }
            }
        }
        Ok(proposal(metadata, settings.replace_title))
    }

    fn preview_found(&self, id: i64, provider: Provider, metadata: Metadata) -> Result<Metadata> {
        let reader = self.reader()?;
        let archive = crate::api::require_archive(&reader, id)?;
        Ok(applied(changes_for(&archive, provider, metadata, || {
            reader.archive_sources(id)
        })?))
    }

    fn apply_found(
        &self,
        id: i64,
        provider: Provider,
        explicit_url: bool,
        metadata: Metadata,
    ) -> Result<Metadata> {
        self.write_metadata(|w, settings| {
            let archive = w.archive(id)?.ok_or_else(Error::not_found)?;
            if provider.is_network() && !explicit_url {
                let existing_sources = w.archive_sources(id)?;
                if queue::network_apply_requires_review(
                    &archive,
                    &existing_sources,
                    metadata.source_url.as_deref(),
                ) {
                    let hint = match metadata.source_url.as_deref() {
                        Some(url) => format!(
                            "来源记录存在冲突、占位或已拒绝记录，需要人工或 Agent 复核，未自动写入（候选：{url}；请核对后指定来源地址，或放入后台队列审阅）"
                        ),
                        None => "来源记录存在冲突、占位或已拒绝记录，需要人工或 Agent 复核，未自动写入（请核对后指定来源地址，或放入后台队列审阅）".into(),
                    };
                    return Err(nothing_found(&hint));
                }
            }
            apply_in(w, settings, &archive, provider, metadata)
        })
    }

    // 只有列表字段发生变化才重建书库；候选、队列和简介都不在搜索快照中。
    fn write_metadata<T>(
        &self,
        work: impl FnOnce(&mut shuku_store::Writer<'_>, &Settings) -> Result<(T, bool)>,
    ) -> Result<T> {
        let (value, changed) = self.write(|writer| {
            let settings = Settings::committed(writer)?;
            work(writer, &settings)
        })?;
        if changed {
            self.listing_changed();
        }
        Ok(value)
    }

    fn save_metadata_settings(&self, patch: &Value) -> Result<Arc<Settings>> {
        let mut cached = lock(&self.0.metadata.settings);
        let current = serde_json::to_value(&**cached).map_err(|e| Error::Write(e.to_string()))?;
        check_keys(patch, &current, "")?;
        let mut merged = current;
        merge(&mut merged, patch);
        let mut settings: Settings = serde_json::from_value(merged).map_err(Error::bad_request)?;
        settings.translation.url = settings.translation.url.trim().to_owned();
        if !settings.translation.url.is_empty() {
            shuku_metadata::translate::validate_remote_url(&settings.translation.url)
                .map_err(Error::bad_request)?;
        }
        FilenameParser::new(&settings.filename.options).map_err(Error::bad_request)?;
        for (name, value) in [
            (
                "anilist.min_tag_rank",
                usize::from(settings.anilist.options.min_tag_rank),
            ),
            (
                "bangumi.tag_limit",
                settings.bangumi.online.options.tag_limit,
            ),
        ] {
            if value > 100 {
                return Err(Error::bad_request(format!("{name} 必须在 0 到 100 之间")));
            }
        }
        if !(EH_MIN_REQUEST_INTERVAL_SECS..=EH_MAX_REQUEST_INTERVAL_SECS)
            .contains(&settings.ehentai.rate_limit.request_interval_secs)
        {
            return Err(Error::bad_request(format!(
                "ehentai.request_interval_secs 必须在 {EH_MIN_REQUEST_INTERVAL_SECS} 到 {EH_MAX_REQUEST_INTERVAL_SECS} 之间"
            )));
        }
        if !(EH_MIN_QUOTA_WINDOW_MINUTES..=EH_MAX_QUOTA_WINDOW_MINUTES)
            .contains(&settings.ehentai.rate_limit.quota_window_minutes)
        {
            return Err(Error::bad_request(format!(
                "ehentai.quota_window_minutes 必须在 {EH_MIN_QUOTA_WINDOW_MINUTES} 到 {EH_MAX_QUOTA_WINDOW_MINUTES} 之间"
            )));
        }
        if settings.ehentai.rate_limit.quota_max_books > EH_MAX_QUOTA_MAX_BOOKS {
            return Err(Error::bad_request(format!(
                "ehentai.quota_max_books 必须在 0 到 {EH_MAX_QUOTA_MAX_BOOKS} 之间"
            )));
        }
        for (name, value) in [
            (
                "ehentai.cookies.ipb_member_id",
                settings.ehentai.cookies.ipb_member_id.as_str(),
            ),
            (
                "ehentai.cookies.ipb_pass_hash",
                settings.ehentai.cookies.ipb_pass_hash.as_str(),
            ),
            (
                "ehentai.cookies.star",
                settings.ehentai.cookies.star.as_str(),
            ),
            (
                "ehentai.cookies.igneous",
                settings.ehentai.cookies.igneous.as_str(),
            ),
            ("bangumi.token", settings.bangumi.token.as_str()),
        ] {
            if value.chars().any(char::is_control) {
                return Err(Error::bad_request(format!("{name} 不能包含换行或控制字符")));
            }
            let trimmed = value.trim();
            if axum::http::HeaderValue::from_str(trimmed).is_err() {
                return Err(Error::bad_request(format!(
                    "{name} 只能包含可写入 HTTP 请求头的 ASCII 字符"
                )));
            }
            if name.starts_with("ehentai.cookies.") && trimmed.contains(';') {
                return Err(Error::bad_request(format!("{name} 不能包含分号 `;`")));
            }
        }
        let eh_interval =
            std::time::Duration::from_secs(settings.ehentai.rate_limit.request_interval_secs);
        let url_changed = cached.translation.url != settings.translation.url;
        let settings = Arc::new(settings);
        self.write(|w| Ok(w.set_setting(SETTING_KEY, &*settings)?))?;
        *cached = settings.clone();
        drop(cached);
        self.eh_interval_updated(eh_interval);
        self.resume_metadata_with_backoff(None, false);
        if url_changed {
            self.on_translation_url_changed();
        }
        self.wake_translation_updater();
        Ok(settings)
    }
}

/// Translate one tag safely while preserving Shuku's tag-syntax invariants (no commas, colons in
/// namespace, control chars, or oversized values). Falls back to namespace-only translation when a
/// dictionary entry's localized value violates tag validation, keeping translation strictly idempotent.
pub(crate) fn translate_tag_safe(
    tr: &shuku_metadata::translate::Translations,
    tag: &shuku_store::Tag,
) -> shuku_store::Tag {
    let translated = tr.translate_safe(tag);
    if crate::edit::valid_tags(std::slice::from_ref(&translated)).is_ok() {
        return translated;
    }
    tag.clone()
}

fn translate_tags(tags: &mut [shuku_store::Tag], tr: &shuku_metadata::translate::Translations) {
    for tag in tags.iter_mut() {
        *tag = translate_tag_safe(tr, tag);
    }
}

fn apply_in(
    writer: &mut shuku_store::Writer<'_>,
    settings: &Settings,
    archive: &shuku_store::Archive,
    provider: Provider,
    mut metadata: Metadata,
) -> Result<(Metadata, bool)> {
    if !settings.replace_title {
        metadata.title = None;
    }
    let edit = changes_for(archive, provider, metadata, || {
        writer.archive_sources(archive.id)
    })?;
    let changed = edit
        .title
        .as_ref()
        .is_some_and(|t| t != &archive.metadata.title)
        || edit.source_url.is_some()
        || matches!(&edit.tags, TagEdit::Merge { add, .. } if !add.is_empty());
    if changed || edit.summary.is_some() {
        let ref_label = format!("provider:{}", provider.as_str());
        edit.apply_with_source_evidence(
            writer,
            archive.id,
            shuku_store::SourceEvidenceKind::MetadataFetch,
            &ref_label,
        )?;
    }
    Ok((applied(edit), changed))
}

fn matches_excluded_source(
    sources: &[shuku_store::ArchiveSourceRecord],
    url: &shuku_store::NormalizedUrl,
) -> bool {
    sources.iter().any(|s| {
        let excluded = s.status == shuku_store::SourceStatus::Rejected
            || (s.status == shuku_store::SourceStatus::Confirmed && s.role.is_non_current());
        excluded
            && (s.url.as_deref() == Some(url.canonical.as_str())
                || (url.eh_gid.is_some()
                    && s.site == shuku_store::SourceSite::Ehentai
                    && s.external_id == url.external_id))
    })
}

/// Compute the same field-level changes for preview and transactional apply.
fn changes_for(
    archive: &shuku_store::Archive,
    provider: Provider,
    metadata: Metadata,
    sources: impl FnOnce() -> shuku_store::Result<Vec<shuku_store::ArchiveSourceRecord>>,
) -> Result<ArchiveEdit> {
    let has_source = archive
        .metadata
        .source_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty() && !shuku_store::is_placeholder_source(u));
    let has_summary = !archive.metadata.summary.trim().is_empty();
    let mut edit = edit_from(metadata, has_source, has_summary);
    // Embedded metadata can still supply tags and a summary, but its Web field
    // is not an explicit user override of a reviewed source.
    if !provider.is_network()
        && let Some(Some(raw)) = &edit.source_url
        && let Some(url) = shuku_store::normalize_source_url(raw)
        && matches_excluded_source(&sources()?, &url)
    {
        edit.source_url = None;
    }
    if let TagEdit::Merge { add, .. } = &mut edit.tags
        && !add.is_empty()
    {
        let mut seen: HashSet<_> = archive
            .tags
            .iter()
            .map(shuku_store::Tag::full_name)
            .collect();
        add.retain(|tag| seen.insert(tag.full_name()));
    }
    edit.validate()?;
    Ok(edit)
}

fn nothing_found(message: &str) -> Error {
    Error::Http {
        status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        message: message.into(),
    }
}

fn read_comicinfo(path: &FilePath) -> Result<Option<Metadata>> {
    let bytes = if path.is_dir() {
        let wanted = comicinfo::FILE_NAME.to_lowercase();
        let mut found = None;
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().to_lowercase() == wanted
                && entry.file_type()?.is_file()
            {
                let mut bytes = Vec::new();
                open_folder_file_readonly(&entry.path())?
                    .take(COMICINFO_LIMIT + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > COMICINFO_LIMIT {
                    return Err(nothing_found("ComicInfo.xml 超过大小限制"));
                }
                found = Some(bytes);
                break;
            }
        }
        found
    } else {
        shuku_archive::read_named_entry(path, comicinfo::FILE_NAME, COMICINFO_LIMIT)?
    };
    bytes.map(|b| Ok(comicinfo::parse(&b)?)).transpose()
}

fn book_name(path: &FilePath) -> String {
    let name = if path.is_dir() {
        path.file_name()
    } else {
        path.file_stem()
    };
    name.map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// 清洗外部元数据确保通过 `ArchiveEdit::validate`：裁剪长度、去重并限制标签数。
fn proposal(mut metadata: Metadata, replace_title: bool) -> Metadata {
    metadata.title = replace_title
        .then_some(metadata.title)
        .flatten()
        .and_then(|raw| {
            let t = raw.trim();
            if t.is_empty() || t.chars().any(char::is_control) {
                return None;
            }
            let capped = t.chars().take(TITLE_LIMIT).collect::<String>();
            let capped = capped.trim().to_owned();
            (!capped.is_empty()).then_some(capped)
        });
    metadata.source_url = metadata.source_url.and_then(|raw| {
        let t = raw.trim();
        (!t.is_empty()
            && !t.contains(char::is_whitespace)
            && !t.chars().any(char::is_control)
            && t.chars().count() <= SOURCE_LIMIT)
            .then(|| t.to_owned())
    });
    if let Some(s) = &mut metadata.summary
        && s.chars().count() > SUMMARY_LIMIT
    {
        *s = s.chars().take(SUMMARY_LIMIT).collect();
    }
    let (mut seen, mut clean) = (HashSet::new(), Vec::new());
    for mut tag in metadata.tags {
        tag.namespace = tag.namespace.trim().to_owned();
        tag.value = tag.value.trim().to_owned();
        if crate::edit::valid_tags(std::slice::from_ref(&tag)).is_ok()
            && seen.insert(tag.full_name())
        {
            clean.push(tag);
            if clean.len() >= BATCH_LIMIT {
                break;
            }
        }
    }
    metadata.tags = clean;
    metadata
}

fn edit_from(metadata: Metadata, has_source: bool, has_summary: bool) -> ArchiveEdit {
    ArchiveEdit {
        title: metadata.title,
        summary: metadata.summary.filter(|_| !has_summary),
        source_url: metadata.source_url.filter(|_| !has_source).map(Some),
        tags: TagEdit::Merge {
            add: metadata.tags,
            remove: Vec::new(),
        },
    }
}

fn applied(edit: ArchiveEdit) -> Metadata {
    Metadata {
        title: edit.title,
        summary: edit.summary,
        tags: match edit.tags {
            TagEdit::Merge { add, .. } => add,
            _ => Vec::new(),
        },
        source_url: edit.source_url.flatten(),
        volume: None,
    }
}

fn check_keys(patch: &Value, current: &Value, prefix: &str) -> Result<()> {
    let Some(patch) = patch.as_object() else {
        return if prefix.is_empty() {
            Err(Error::bad_request("设置必须是 JSON 对象"))
        } else {
            Ok(())
        };
    };
    for (key, value) in patch {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        let Some(existing) = current.get(key) else {
            return Err(Error::bad_request(format!("没有这项设置：{path}")));
        };
        if existing.is_object() {
            if !value.is_object() {
                return Err(Error::bad_request(format!("{path} 必须是 JSON 对象")));
            }
            check_keys(value, existing, &path)?;
        }
    }
    Ok(())
}

fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t), Value::Object(p)) => {
            for (k, v) in p {
                merge(t.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (t, p) => *t = p.clone(),
    }
}

fn settings_json(settings: &Settings) -> Result<Value> {
    let mut value = serde_json::to_value(settings).map_err(|e| Error::Write(e.to_string()))?;
    let c = &settings.ehentai.cookies;
    if let Some(eh) = value.get_mut("ehentai").and_then(Value::as_object_mut) {
        eh.remove("cookies");
        eh.insert("cookies_set".into(), json!({
            "ipb_member_id": !c.ipb_member_id.is_empty(), "ipb_pass_hash": !c.ipb_pass_hash.is_empty(),
            "star": !c.star.is_empty(), "igneous": !c.igneous.is_empty(),
        }));
    }
    if let Some(bgm) = value.get_mut("bangumi").and_then(Value::as_object_mut) {
        bgm.remove("token");
        bgm.insert(
            "token_set".into(),
            json!(!settings.bangumi.token.trim().is_empty()),
        );
    }
    Ok(value)
}

fn tags_json(tags: &[shuku_store::Tag]) -> Vec<Value> {
    tags.iter()
        .map(|t| json!({"namespace": t.namespace, "value": t.value}))
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct StoredCandidate {
    #[serde(flatten)]
    pub(super) metadata: Metadata,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) needs_review: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) match_info: Option<shuku_metadata::ehentai::MatchInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AuditTag {
    pub(crate) namespace: String,
    pub(crate) value: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FilenameAudit {
    pub(crate) stem: String,
    pub(crate) matched: bool,
    pub(crate) title: Option<String>,
    pub(crate) tags: Vec<AuditTag>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ComicInfoAudit {
    pub(crate) status: &'static str,
    pub(crate) title: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) source_url: Option<String>,
    pub(crate) web_urls: Vec<String>,
    pub(crate) has_placeholder_web: bool,
    pub(crate) has_unparseable_web: bool,
    pub(crate) tags: Vec<AuditTag>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<&'static str>,
}

#[derive(Serialize)]
pub(crate) struct EmbeddedMetadataAudit {
    pub(crate) filename: FilenameAudit,
    pub(crate) comicinfo: ComicInfoAudit,
    pub(crate) comic18: crate::comic18::Comic18PreviewResponse,
}

fn audit_tags(tags: Vec<shuku_store::Tag>) -> Vec<AuditTag> {
    tags.into_iter()
        .map(|t| AuditTag {
            namespace: t.namespace,
            value: t.value,
        })
        .collect()
}

fn relative_stem(rel_path: &str, is_folder: bool) -> String {
    let p = FilePath::new(rel_path);
    let name = if is_folder {
        p.file_name()
    } else {
        p.file_stem()
    };
    name.map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn open_folder_file_readonly(path: &FilePath) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

enum RawComicInfo {
    Found(Vec<u8>),
    NotFound,
    Oversized,
    ReadError,
}

fn read_comicinfo_bytes_readonly(path: &FilePath, is_folder: bool) -> RawComicInfo {
    if is_folder {
        let wanted = comicinfo::FILE_NAME.to_lowercase();
        let Ok(entries) = std::fs::read_dir(path) else {
            return RawComicInfo::ReadError;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().to_lowercase() != wanted {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                return RawComicInfo::ReadError;
            };
            if !ft.is_file() {
                continue;
            }
            let Ok(file) = open_folder_file_readonly(&entry.path()) else {
                return RawComicInfo::ReadError;
            };
            let mut bytes = Vec::new();
            if file
                .take(COMICINFO_LIMIT + 1)
                .read_to_end(&mut bytes)
                .is_err()
            {
                return RawComicInfo::ReadError;
            }
            if bytes.len() as u64 > COMICINFO_LIMIT {
                return RawComicInfo::Oversized;
            }
            return RawComicInfo::Found(bytes);
        }
        RawComicInfo::NotFound
    } else {
        match shuku_archive::read_named_entry(path, comicinfo::FILE_NAME, COMICINFO_LIMIT) {
            Ok(Some(bytes)) => RawComicInfo::Found(bytes),
            Ok(None) => RawComicInfo::NotFound,
            Err(shuku_archive::Error::CorruptEntry { reason, .. })
                if reason.contains("上限") || reason.contains("太大") =>
            {
                RawComicInfo::Oversized
            }
            Err(_) => RawComicInfo::ReadError,
        }
    }
}

fn empty_comicinfo(status: &'static str, error: Option<&'static str>) -> ComicInfoAudit {
    ComicInfoAudit {
        status,
        title: None,
        summary: None,
        source_url: None,
        web_urls: Vec::new(),
        has_placeholder_web: false,
        has_unparseable_web: false,
        tags: Vec::new(),
        error,
    }
}

/// Strictly read-only inspection of local embedded clues (`filename`, raw `ComicInfo.xml`, and
/// `18comic_metadata.json`) without stripping already-populated archive fields, mutating disk/DB,
/// or leaking credentials or absolute server paths.
pub(crate) fn inspect_embedded_metadata(
    app: &App,
    archive: &shuku_store::Archive,
    pages: &[shuku_store::Page],
    source_records: &[shuku_store::ArchiveSourceRecord],
) -> EmbeddedMetadataAudit {
    let settings = app.metadata_settings();
    let is_folder_hint = pages.first().map(|p| p.data_offset == 0);
    let stem = relative_stem(
        &archive.metadata.path,
        is_folder_hint.unwrap_or_else(|| {
            app.0
                .config
                .content_dir
                .join(&archive.metadata.path)
                .is_dir()
        }),
    );
    let parser = FilenameParser::new(&settings.filename.options)
        .or_else(|_| FilenameParser::new(&FilenameOptions::default()));
    let filename = match parser.ok().and_then(|p| p.parse(&stem)) {
        Some(raw) => {
            let clean = proposal(raw, true);
            FilenameAudit {
                stem,
                matched: true,
                title: clean.title,
                tags: audit_tags(clean.tags),
            }
        }
        None => FilenameAudit {
            stem,
            matched: false,
            title: None,
            tags: Vec::new(),
        },
    };

    let comicinfo = inspect_comicinfo_readonly(app, archive, pages);
    let comic18 = crate::comic18::build_preview_for(app, archive, pages, source_records);
    EmbeddedMetadataAudit {
        filename,
        comicinfo,
        comic18,
    }
}

fn inspect_comicinfo_readonly(
    app: &App,
    archive: &shuku_store::Archive,
    pages: &[shuku_store::Page],
) -> ComicInfoAudit {
    if archive.missing {
        return empty_comicinfo("file_unavailable", None);
    }
    let Ok((source_rel, mtime)) = app.source_file(archive) else {
        return empty_comicinfo("file_unavailable", None);
    };
    let path = app.0.config.content_dir.join(source_rel);
    let is_folder = pages
        .first()
        .map_or_else(|| path.is_dir(), |p| p.data_offset == 0);
    let Ok(before_stamp) =
        crate::images::verify_source_readonly(app, archive, is_folder, source_rel, &path, mtime)
    else {
        return empty_comicinfo("file_unavailable", None);
    };
    let raw = read_comicinfo_bytes_readonly(&path, is_folder);
    let Ok(after_stamp) =
        crate::images::verify_source_readonly(app, archive, is_folder, source_rel, &path, mtime)
    else {
        return empty_comicinfo("file_unavailable", None);
    };
    if before_stamp != after_stamp {
        return empty_comicinfo("file_unavailable", None);
    }
    let bytes = match raw {
        RawComicInfo::Found(b) => b,
        RawComicInfo::NotFound => return empty_comicinfo("not_found", None),
        RawComicInfo::Oversized => {
            return empty_comicinfo("invalid", Some("ComicInfo.xml 超过 1 MiB 大小上限"));
        }
        RawComicInfo::ReadError => {
            return empty_comicinfo("invalid", Some("ComicInfo.xml 读取失败"));
        }
    };
    let (meta, raw_webs) = match comicinfo::inspect(&bytes) {
        Ok(pair) => pair,
        Err(_) => return empty_comicinfo("invalid", Some("ComicInfo.xml 无法解析或编码无效")),
    };
    let clean = proposal(meta, true);
    let mut web_urls = Vec::new();
    let mut seen_urls = HashSet::new();
    let mut has_placeholder_web = false;
    let mut has_unparseable_web = false;
    for raw_web in raw_webs {
        if shuku_store::is_placeholder_source(&raw_web) {
            has_placeholder_web = true;
        } else if let Some(sanitized) = shuku_store::sanitize_source_url(&raw_web) {
            if seen_urls.insert(sanitized.clone()) {
                web_urls.push(sanitized);
            }
        } else {
            has_unparseable_web = true;
        }
    }
    ComicInfoAudit {
        status: "found",
        title: clean.title,
        summary: clean.summary,
        source_url: web_urls.first().cloned(),
        web_urls,
        has_placeholder_web,
        has_unparseable_web,
        tags: audit_tags(clean.tags),
        error: None,
    }
}

fn metadata_json(m: &Metadata) -> Value {
    json!({"title": m.title, "summary": m.summary, "tags": tags_json(&m.tags), "source_url": m.source_url})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write, sync::atomic::Ordering};

    async fn test_library() -> (tempfile::TempDir, App) {
        let root = tempfile::tempdir().unwrap();
        let config = crate::Config {
            content_dir: root.path().join("content"),
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        };
        fs::create_dir(&config.content_dir).unwrap();
        (root, App::open(config).await.unwrap())
    }

    #[tokio::test]
    async fn scan_rechecks_replace_title_at_each_batch() {
        for initial in [true, false] {
            let (_root, app) = test_library().await;
            let dir = &app.0.config.content_dir;
            let empty = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let bytes = empty.finish().unwrap().into_inner();
            for n in 0..64 {
                fs::write(dir.join(format!("{n:02}.cbz")), &bytes).unwrap();
            }
            fs::write(dir.join("[Artist] Title.cbz"), &bytes).unwrap();
            let mut zip = zip::ZipWriter::new(fs::File::create(dir.join("book.cbz")).unwrap());
            zip.start_file("ComicInfo.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"<ComicInfo><Title>XML</Title><Genre>Magic</Genre></ComicInfo>")
                .unwrap();
            zip.finish().unwrap();
            app.save_metadata_settings(&json!({
                "filename":{"auto":true}, "comicinfo":{"auto":true}, "replace_title":initial
            }))
            .unwrap();
            let weak = Arc::downgrade(&app.0);
            let mut first = true;
            *app.0.scan_batch_hook.lock().unwrap() = Some(Box::new(move || {
                if first {
                    first = false;
                    App(weak.upgrade().unwrap())
                        .save_metadata_settings(&json!({"replace_title":!initial}))
                        .unwrap();
                }
            }));
            assert_eq!(app.scan().await.unwrap().added, 66);
            let reader = app.reader().unwrap();
            for (stem, title, tag) in [
                ("[Artist] Title", "Title", "Artist"),
                ("book", "XML", "Magic"),
            ] {
                let id = reader
                    .find_by_path(&format!("{stem}.cbz"))
                    .unwrap()
                    .unwrap();
                let book = reader.archive(id).unwrap().unwrap();
                assert_eq!(book.metadata.title, if initial { stem } else { title });
                assert_eq!(book.tags[0].value, tag);
            }
        }
    }

    #[tokio::test]
    async fn legacy_lrr_jobs_cannot_replace_titles_without_an_explicit_request() {
        let (_root, app) = test_library().await;
        let path = app.0.config.data_dir.join("shuku.sqlite");
        // 模拟升级前就已排在 LRR 主书上的任务，无法区分用户手动请求和副本转移。
        shuku_store::open_connection(path)
            .unwrap()
            .execute_batch(
                "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new,lrr_id)
                 VALUES(1,'a.cbz','LRR','',1,1,'q',1,1,0,'book');
                 INSERT INTO metadata_queue(archive_id,provider) VALUES(1,'ehentai');",
            )
            .unwrap();
        let provider = Provider::Ehentai;
        let found = || Metadata {
            title: Some("新标题".into()),
            ..Default::default()
        };
        assert!(
            app.finish_metadata_job(provider, 1, 0, found(), false, None)
                .unwrap()
        );
        let reader = app.reader().unwrap();
        let title = || reader.archive(1).unwrap().unwrap().metadata.title;
        assert_eq!(title(), "LRR");
        assert!(reader.metadata_candidate(1, "ehentai").unwrap().is_some());

        app.write(|w| Ok(w.request_metadata(1, "ehentai")?))
            .unwrap();
        let (_, version) = reader
            .next_queued_metadata_entry("ehentai")
            .unwrap()
            .unwrap();
        assert!(
            !app.finish_metadata_job(provider, 1, 0, found(), false, None)
                .unwrap()
        );
        assert!(
            app.finish_metadata_job(provider, 1, version, found(), false, None)
                .unwrap()
        );
        assert_eq!(title(), "新标题");
    }

    #[tokio::test]
    async fn review_and_needs_review_keep_candidates_without_auto_apply() {
        let (_root, app) = test_library().await;
        let path = app.0.config.data_dir.join("shuku.sqlite");
        shuku_store::open_connection(path)
            .unwrap()
            .execute_batch(
                "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
                 VALUES(10,'orig.cbz','Orig Title','',1,1,'q1',28,1,1),
                       (11,'rev.cbz','Rev Title','',1,1,'q2',28,1,1);",
            )
            .unwrap();
        let found = |name: &str| Metadata {
            title: Some(name.into()),
            source_url: Some("https://exhentai.org/g/200/bbbbbbbbbb/".into()),
            ..Default::default()
        };

        let sample_info = |confidence: shuku_metadata::ehentai::MatchConfidence| {
            shuku_metadata::ehentai::MatchInfo {
                confidence,
                candidate_url: "https://exhentai.org/g/200/bbbbbbbbbb/".into(),
                candidate_title: Some("[Artist] Midnight Tea".into()),
                candidate_title_jpn: Some("[Artist] 真夜中の紅茶".into()),
                candidate_pages: Some(28),
                reason: (confidence == shuku_metadata::ehentai::MatchConfidence::NeedsReview)
                    .then(|| "跨语言候选缺少标题字面重合，建议复核".into()),
                signals: None,
                candidates: Vec::new(),
            }
        };

        // Even with ehentai.review=false, an inferred `needs_review` match must go to candidate
        // review instead of silently overwriting the archive, preserving `needs_review` and `match_info`.
        app.write(|w| Ok(w.request_metadata(10, "ehentai")?))
            .unwrap();
        let reader = app.reader().unwrap();
        let (id, ver) = reader
            .next_queued_metadata_entry("ehentai")
            .unwrap()
            .unwrap();
        assert_eq!(id, 10);
        assert!(
            app.finish_metadata_job(
                Provider::Ehentai,
                10,
                ver,
                found("Cross Lang"),
                true,
                Some(sample_info(
                    shuku_metadata::ehentai::MatchConfidence::NeedsReview
                )),
            )
            .unwrap()
        );
        assert_eq!(
            reader.archive(10).unwrap().unwrap().metadata.title,
            "Orig Title"
        );
        let c10 = reader.metadata_candidate(10, "ehentai").unwrap().unwrap();
        let c10_json = routes::candidate_json(&reader, &c10).unwrap();
        assert_eq!(c10_json["needs_review"], true);
        assert_eq!(c10_json["match_info"]["confidence"], "needs_review");
        assert_eq!(
            c10_json["match_info"]["candidate_url"],
            "https://exhentai.org/g/200/bbbbbbbbbb/"
        );

        // Preview (`apply: false`) never modifies the archive or stores a candidate, and keeps
        // `match_info.candidate_url` even when the archive already has a non-EH `source_url`.
        app.write(|w| {
            Ok(w.set_source_url(
                11,
                Some("https://www.dlsite.com/maniax/work/=/product_id/RJ1.html"),
            )?)
        })
        .unwrap();
        let preview = app
            .finalize_run(
                11,
                Provider::Ehentai,
                false,
                found("Preview Only"),
                true,
                Some(sample_info(
                    shuku_metadata::ehentai::MatchConfidence::NeedsReview,
                )),
            )
            .await
            .unwrap();
        assert_eq!(preview["title"], "Preview Only");
        assert_eq!(preview["source_url"], Value::Null);
        assert_eq!(preview["needs_review"], true);
        assert_eq!(
            preview["match_info"]["candidate_url"],
            "https://exhentai.org/g/200/bbbbbbbbbb/"
        );
        assert_eq!(
            reader.archive(11).unwrap().unwrap().metadata.title,
            "Rev Title"
        );
        assert!(reader.metadata_candidate(11, "ehentai").unwrap().is_none());

        // Direct apply (`apply: true`) with `needs_review: true` refuses silent overwrite with HTTP 422.
        let err = app
            .finalize_run(
                11,
                Provider::Ehentai,
                true,
                found("Should Not Apply"),
                true,
                Some(sample_info(
                    shuku_metadata::ehentai::MatchConfidence::NeedsReview,
                )),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::Http {
                status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                ..
            }
        ));
        assert!(
            err.to_string()
                .contains("https://exhentai.org/g/200/bbbbbbbbbb/")
        );
        assert_eq!(
            reader.archive(11).unwrap().unwrap().metadata.title,
            "Rev Title"
        );
        assert!(reader.metadata_candidate(11, "ehentai").unwrap().is_none());

        // Confident preview (`needs_review: false`) omits `needs_review` and still does not write.
        let confident_preview = app
            .finalize_run(
                11,
                Provider::Ehentai,
                false,
                found("Confident Preview"),
                false,
                Some(sample_info(shuku_metadata::ehentai::MatchConfidence::High)),
            )
            .await
            .unwrap();
        assert!(confident_preview.get("needs_review").is_none());
        assert_eq!(confident_preview["match_info"]["confidence"], "high");
        assert_eq!(
            reader.archive(11).unwrap().unwrap().metadata.title,
            "Rev Title"
        );
        assert!(reader.metadata_candidate(11, "ehentai").unwrap().is_none());

        // With ehentai.review=true, even a high-confidence match (`needs_review=false`) stays in
        // candidates and is distinguishable from low-confidence `needs_review=true` entries.
        app.save_metadata_settings(&json!({"ehentai": {"review": true}}))
            .unwrap();
        app.write(|w| Ok(w.request_metadata(11, "ehentai")?))
            .unwrap();
        let (id2, ver2) = reader
            .next_queued_metadata_entry("ehentai")
            .unwrap()
            .unwrap();
        assert_eq!(id2, 11);
        assert!(
            app.finish_metadata_job(
                Provider::Ehentai,
                11,
                ver2,
                found("High Match"),
                false,
                Some(sample_info(shuku_metadata::ehentai::MatchConfidence::High)),
            )
            .unwrap()
        );
        assert_eq!(
            reader.archive(11).unwrap().unwrap().metadata.title,
            "Rev Title"
        );
        let c11 = reader.metadata_candidate(11, "ehentai").unwrap().unwrap();
        let c11_json = routes::candidate_json(&reader, &c11).unwrap();
        assert_eq!(c11_json["needs_review"], false);
        assert_eq!(c11_json["match_info"]["confidence"], "high");
    }

    #[tokio::test]
    async fn only_changes_to_listing_fields_invalidate_the_index() {
        let (_root, app) = test_library().await;
        let dir = app.0.config.content_dir.join("[Artist] Title");
        fs::create_dir(&dir).unwrap();
        image::RgbImage::new(4, 6).save(dir.join("1.png")).unwrap();
        app.scan().await.unwrap();
        let id = app
            .reader()
            .unwrap()
            .find_by_path("[Artist] Title")
            .unwrap()
            .unwrap();
        let changed = || app.0.listing_changed.load(Ordering::Acquire);
        let run = || {
            app.apply_found(
                id,
                Provider::Filename,
                false,
                app.run_local(id, Provider::Filename).unwrap(),
            )
            .unwrap()
        };
        assert_eq!(run().tags.len(), 1);
        assert!(changed());
        app.refresh().await.unwrap();
        assert!(run().tags.is_empty());
        assert!(!changed());
        let summary = Metadata {
            summary: Some("简介".into()),
            ..Metadata::default()
        };
        app.apply_found(id, Provider::Comicinfo, false, summary)
            .unwrap();
        assert_eq!(
            app.reader()
                .unwrap()
                .archive(id)
                .unwrap()
                .unwrap()
                .metadata
                .summary,
            "简介"
        );
        assert!(!changed());
    }

    #[test]
    fn unknown_setting_keys_are_rejected_and_objects_merge() {
        let current = serde_json::to_value(Settings::default()).unwrap();
        assert!(check_keys(&json!({"filename": {"auto": true}}), &current, "").is_ok());
        assert!(check_keys(&json!({"bangumi": {"tag_limit": 3}}), &current, "").is_ok());
        for bad in [
            json!({"filename": {"atuo": true}}),
            json!({"filename": true}),
            json!([]),
        ] {
            assert!(check_keys(&bad, &current, "").is_err());
        }
        let mut merged = current;
        merge(
            &mut merged,
            &json!({"ehentai": {"exhentai": true, "cookies": {"igneous": "x"}}, "anilist": {"title": "romaji"}}),
        );
        let settings: Settings = serde_json::from_value(merged).unwrap();
        assert!(settings.ehentai.online.options.exhentai);
        assert_eq!(settings.ehentai.cookies.igneous, "x");
        assert_eq!(
            settings.anilist.options.title,
            shuku_metadata::anilist::TitleLanguage::Romaji
        );
        assert!(
            settings.ehentai.online.options.use_thumbnail
                && settings.replace_title
                && settings.bangumi.online.options.prefer_chinese
        );
    }

    #[test]
    fn secrets_are_reported_but_not_returned() {
        let mut settings = Settings::default();
        settings.ehentai.cookies.ipb_pass_hash = "secret".into();
        settings.bangumi.token = "token-secret".into();
        let value = settings_json(&settings).unwrap();
        assert!(!value.to_string().contains("secret"));
        assert_eq!(value["ehentai"]["cookies_set"]["ipb_pass_hash"], true);
        assert_eq!(value["ehentai"]["cookies_set"]["igneous"], false);
        assert_eq!(value["bangumi"]["token_set"], true);
    }

    #[test]
    fn found_metadata_only_adds_and_sanitizes_invalid_fields() {
        let tag = |ns: &str, v: &str| shuku_store::Tag {
            namespace: ns.into(),
            value: v.into(),
        };
        let metadata = Metadata {
            title: Some("  New  ".into()),
            summary: Some("Summary".into()),
            tags: vec![tag("artist", "a"), tag("ARTIST", "a"), tag("", "bad, tag")],
            source_url: Some(" https://e-hentai.org/g/1/a/ ".into()),
            volume: None,
        };
        let kept = proposal(metadata.clone(), false);
        assert_eq!((kept.title.as_deref(), kept.tags.len()), (None, 1));
        let edit = edit_from(kept, true, true);
        assert_eq!((edit.summary, edit.source_url), (None, None));
        let edit = edit_from(proposal(metadata, true), false, false);
        assert_eq!(edit.title.as_deref(), Some("New"));
        assert_eq!(edit.summary.as_deref(), Some("Summary"));
        assert_eq!(
            edit.source_url,
            Some(Some("https://e-hentai.org/g/1/a/".into()))
        );
        assert!(edit.validate().is_ok());
    }

    #[tokio::test]
    async fn finish_metadata_job_guards_rejected_placeholder_and_competing_leads() {
        let (_root, app) = test_library().await;
        let reader = app.reader().unwrap();

        // Create 3 archives: (a) placeholder source_url, (b) empty source_url with unverified lead,
        // (c) real source_url with rejected candidate matching the incoming found URL.
        let (a, b, c) = app
            .write(|w| {
                let mk = |name: &str, src: Option<&str>| shuku_store::ArchiveMetadata {
                    path: name.into(),
                    title: name.into(),
                    summary: String::new(),
                    file_size: 100,
                    mtime: 1,
                    quick_hash: name.into(),
                    content_hash: None,
                    date_added: 1,
                    source_url: src.map(str::to_owned),
                    is_new: false,
                    lrr_id: None,
                };
                let a = w.save_archive(None, &mk("a.cbz", Some("nogalleryinehentai")), &[])?;
                let b = w.save_archive(None, &mk("b.cbz", None), &[])?;
                w.add_tags(
                    b,
                    &[shuku_store::Tag {
                        namespace: "source".into(),
                        value: "https://e-hentai.org/g/700/aaaa/".into(),
                    }],
                )?;
                let c = w.save_archive(
                    None,
                    &mk(
                        "c.cbz",
                        Some("https://www.dlsite.com/maniax/work/=/product_id/RJ9.html"),
                    ),
                    &[],
                )?;
                w.apply_source_review(
                    c,
                    0,
                    0,
                    &shuku_store::SourceReviewAction::AddSource {
                        url_or_gid: "https://exhentai.org/g/200/bbbbbbbbbb/".into(),
                        role: shuku_store::SourceRole::UnverifiedLead,
                        status: shuku_store::SourceStatus::Rejected,
                        set_primary: false,
                        demote_existing_primary_role: None,
                        demote_existing_primary_status: None,
                        note: None,
                        evidence_kind: None,
                        evidence_summary: None,
                        evidence_ref: None,
                        related_archive_id: None,
                    },
                )?;
                Ok((a, b, c))
            })
            .unwrap();

        let incoming = Metadata {
            title: Some("Found".into()),
            source_url: Some("https://exhentai.org/g/200/bbbbbbbbbb/".into()),
            ..Metadata::default()
        };

        // Even with review=false and incoming needs_review=false, all 3 MUST be held as
        // `needs_review=true` candidates (placeholder, competing lead without real source, rejected match).
        for id in [a, b, c] {
            app.write(|w| Ok(w.request_metadata(id, "ehentai")?))
                .unwrap();
            let (qid, ver) = reader
                .next_queued_metadata_entry("ehentai")
                .unwrap()
                .unwrap();
            assert_eq!(qid, id);
            assert!(
                app.finish_metadata_job(Provider::Ehentai, id, ver, incoming.clone(), false, None,)
                    .unwrap()
            );
            let cand = reader.metadata_candidate(id, "ehentai").unwrap().unwrap();
            let cand_json = routes::candidate_json(&reader, &cand).unwrap();
            assert_eq!(cand_json["needs_review"], true, "archive {id}");
        }
        // None of the three archives had source_url silently overwritten.
        assert_eq!(
            reader
                .archive(a)
                .unwrap()
                .unwrap()
                .metadata
                .source_url
                .as_deref(),
            Some("nogalleryinehentai")
        );
        assert!(
            reader
                .archive(b)
                .unwrap()
                .unwrap()
                .metadata
                .source_url
                .is_none()
        );
        assert_eq!(
            reader
                .archive(c)
                .unwrap()
                .unwrap()
                .metadata
                .source_url
                .as_deref(),
            Some("https://www.dlsite.com/maniax/work/=/product_id/RJ9.html")
        );
    }

    #[tokio::test]
    async fn save_candidate_preview_and_uncertain_422_response_preserve_candidates() {
        use axum::response::IntoResponse as _;

        let (_root, app) = test_library().await;
        let path = app.0.config.data_dir.join("shuku.sqlite");
        shuku_store::open_connection(path)
            .unwrap()
            .execute_batch(
                "INSERT INTO archive(id,path,title,summary,file_size,mtime,quick_hash,page_count,date_added,is_new)
                 VALUES(20,'stage.cbz','Stage Title','',1,1,'q20',24,1,1);",
            )
            .unwrap();

        let scored = shuku_metadata::ehentai::ScoredCandidate {
            url: "https://exhentai.org/g/900/aaaaaaaaaa/".into(),
            title: Some("[Artist] Stage Book".into()),
            title_jpn: Some("[Artist] ステージ本".into()),
            pages: Some(24),
            qualified: true,
            rejection_reason: None,
            tags: vec!["artist:artist".into()],
            signals: shuku_metadata::ehentai::MatchSignals {
                title: "exact".into(),
                creator: "exact".into(),
                volume: "unknown".into(),
                pages: "exact".into(),
                language: "match".into(),
                scanlator: "unknown".into(),
                from_cover: true,
                from_title: false,
                score: 120,
                runner_up_score: None,
            },
        };
        let info = shuku_metadata::ehentai::MatchInfo {
            confidence: shuku_metadata::ehentai::MatchConfidence::NeedsReview,
            candidate_url: scored.url.clone(),
            candidate_title: scored.title.clone(),
            candidate_title_jpn: scored.title_jpn.clone(),
            candidate_pages: scored.pages,
            reason: Some("建议复核".into()),
            signals: Some(scored.signals.clone()),
            candidates: vec![scored.clone()],
        };
        let found = Metadata {
            title: Some("Staged New Title".into()),
            source_url: Some(scored.url.clone()),
            ..Metadata::default()
        };

        // `apply=false, save_candidate=true` stages StoredCandidate without touching the archive.
        let preview = app
            .finalize_run_with_options(
                20,
                Provider::Ehentai,
                false,
                true,
                false,
                found,
                true,
                Some(info),
            )
            .await
            .unwrap();
        assert_eq!(preview["saved_candidate"], true);
        assert_eq!(preview["needs_review"], true);
        assert_eq!(
            preview["match_info"]["candidates"][0]["url"],
            "https://exhentai.org/g/900/aaaaaaaaaa/"
        );

        let reader = app.reader().unwrap();
        assert_eq!(
            reader.archive(20).unwrap().unwrap().metadata.title,
            "Stage Title"
        );
        let cand = reader.metadata_candidate(20, "ehentai").unwrap().unwrap();
        let cand_json = routes::candidate_json(&reader, &cand).unwrap();
        assert_eq!(cand_json["needs_review"], true);
        assert_eq!(
            cand_json["match_info"]["candidates"][0]["url"],
            "https://exhentai.org/g/900/aaaaaaaaaa/"
        );
        assert_eq!(cand_json["archive"]["path"], "stage.cbz");
        assert_eq!(cand_json["archive"]["page_count"], 24);
        assert_eq!(cand_json["archive"]["image_revision"], 0);
        assert_eq!(cand_json["archive"]["source_version"], 0);

        // `Error::Metadata(Uncertain { candidates })` serializes 422 JSON with both `error` and `candidates`.
        let err = Error::Metadata(shuku_metadata::Error::Uncertain {
            reason: "有多个同样接近的候选".into(),
            slow_down: false,
            candidates: vec![scored],
        });
        let resp = err.into_response();
        assert_eq!(resp.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "有多个同样接近的候选");
        assert_eq!(
            body["candidates"][0]["url"],
            "https://exhentai.org/g/900/aaaaaaaaaa/"
        );
        assert_eq!(body["candidates"][0]["qualified"], true);
    }

    #[tokio::test]
    async fn manual_network_apply_rechecks_rejected_and_conflicting_sources_in_tx() {
        let (_root, app) = test_library().await;
        app.write(|w| {
            w.save_archive(
                None,
                &shuku_store::ArchiveMetadata {
                    path: "toctou.cbz".into(),
                    title: "TOCTOU Book".into(),
                    summary: String::new(),
                    file_size: 10,
                    mtime: 1,
                    quick_hash: "q-toctou".into(),
                    content_hash: None,
                    date_added: 1,
                    source_url: None,
                    is_new: false,
                    lrr_id: None,
                },
                &[],
            )?;
            Ok(())
        })
        .unwrap();
        let id = app
            .reader()
            .unwrap()
            .find_by_path("toctou.cbz")
            .unwrap()
            .unwrap();

        // Simulate a reviewer rejecting gallery 777 WHILE a manual online lookup was in flight
        // (so `needs_review` computed before the review was `false`).
        let rejected_url = "https://exhentai.org/g/777/aaaaaaaaaa/";
        let snap = match app.reader().unwrap().archive_source_snapshot(id).unwrap() {
            shuku_store::ArchiveSourceState::Found(s) => *s,
            other => panic!("unexpected state: {other:?}"),
        };
        app.write(|w| {
            w.apply_source_review(
                id,
                snap.image_revision,
                snap.source_version,
                &shuku_store::SourceReviewAction::AddSource {
                    url_or_gid: rejected_url.into(),
                    role: shuku_store::SourceRole::UnverifiedLead,
                    status: shuku_store::SourceStatus::Rejected,
                    set_primary: false,
                    demote_existing_primary_role: None,
                    demote_existing_primary_status: None,
                    note: Some("wrong gallery".into()),
                    evidence_kind: None,
                    evidence_summary: None,
                    evidence_ref: None,
                    related_archive_id: None,
                },
            )?;
            Ok(())
        })
        .unwrap();

        let found = Metadata {
            title: Some("Fetched Title".into()),
            source_url: Some(rejected_url.into()),
            ..Metadata::default()
        };

        // Without explicit_url, transactional guard must block reviving the rejected source with 422.
        let err = app
            .finalize_run_with_options(
                id,
                Provider::Ehentai,
                true,
                false,
                false,
                found.clone(),
                false,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::Http {
                status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                ..
            }
        ));
        assert!(
            app.reader()
                .unwrap()
                .archive(id)
                .unwrap()
                .unwrap()
                .metadata
                .source_url
                .is_none()
        );

        // With explicit_url = true, an explicit user override is still permitted.
        app.finalize_run_with_options(id, Provider::Ehentai, true, false, true, found, false, None)
            .await
            .unwrap();
        assert_eq!(
            app.reader()
                .unwrap()
                .archive(id)
                .unwrap()
                .unwrap()
                .metadata
                .source_url
                .as_deref(),
            Some(rejected_url)
        );
        app.shutdown().await;
    }

    #[tokio::test]
    async fn metadata_settings_rejects_non_ascii_and_semicolon_credentials() {
        let (_root, app) = test_library().await;
        for patch in [
            json!({"bangumi": {"token": "Bearer 令牌"}}),
            json!({"ehentai": {"cookies": {"ipb_member_id": "123; evil=1"}}}),
            json!({"ehentai": {"cookies": {"ipb_pass_hash": "非法值"}}}),
            json!({"ehentai": {"cookies": {"igneous": "abc\r\nX: 1"}}}),
        ] {
            let err = app.save_metadata_settings(&patch).unwrap_err();
            assert!(
                matches!(
                    err,
                    Error::Http {
                        status: axum::http::StatusCode::BAD_REQUEST,
                        ..
                    }
                ),
                "expected 400 for {patch}, got {err:?}"
            );
        }
        // Valid ASCII credentials and empty clear strings are accepted.
        app.save_metadata_settings(&json!({
            "bangumi": {"token": "valid-ascii-token-123"},
            "ehentai": {"cookies": {"ipb_member_id": "12345", "ipb_pass_hash": "abcdef"}}
        }))
        .unwrap();
        assert!(
            !format!("{:?}", app.metadata_settings().bangumi).contains("valid-ascii-token-123")
        );
        app.shutdown().await;
    }

    #[test]
    fn folder_comicinfo_oversized_returns_422_without_host_path_and_skips_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("ComicInfo.xml");
        fs::write(&big, vec![b'x'; (COMICINFO_LIMIT as usize) + 16]).unwrap();
        let err = read_comicinfo(dir.path()).unwrap_err();
        assert!(matches!(
            err,
            Error::Http {
                status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                ..
            }
        ));
        let msg = err.to_string();
        assert!(!msg.contains(&dir.path().display().to_string()), "{msg}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link_dir = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let secret = outside.path().join("ComicInfo.xml");
            fs::write(
                &secret,
                b"<ComicInfo><Title>Outside Secret</Title></ComicInfo>",
            )
            .unwrap();
            symlink(&secret, link_dir.path().join("ComicInfo.xml")).unwrap();
            assert!(read_comicinfo(link_dir.path()).unwrap().is_none());
        }
    }
}
