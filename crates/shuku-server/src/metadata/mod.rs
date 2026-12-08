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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EhSettings {
    #[serde(flatten)]
    pub(crate) online: OnlineSettings<EhOptions>,
    pub(crate) cookies: Cookies,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BangumiSettings {
    #[serde(flatten)]
    pub(crate) online: OnlineSettings<BangumiOptions>,
    pub(crate) token: String,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct EnabledSetting {
    pub(crate) enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    pub(crate) replace_title: bool,
    pub(crate) filename: FilenameSettings,
    pub(crate) comicinfo: FlagSetting,
    pub(crate) ehentai: EhSettings,
    pub(crate) translation: EnabledSetting,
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
            network: MetadataNetwork::default(),
        })
    }
}

pub(crate) struct ScanPlugins {
    filename: Option<FilenameParser>,
    comicinfo: bool,
    replace_title: bool,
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

    pub(crate) fn edit_for_new(
        &self,
        relative: &str,
        name: &str,
        comicinfo: Option<Metadata>,
    ) -> Option<ArchiveEdit> {
        let mut metadata = Metadata::default();
        if let Some(p) = &self.filename
            && let Some(parsed) = p.parse(name)
        {
            metadata.merge(parsed);
        }
        if let Some(c) = comicinfo {
            metadata.merge(c);
        }
        if metadata.is_empty() {
            return None;
        }
        let edit = edit_from(proposal(metadata, self.replace_title), false, false);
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
        Ok(ScanPlugins {
            filename: s
                .filename
                .auto
                .then(|| FilenameParser::new(&s.filename.options))
                .transpose()?,
            comicinfo: s.comicinfo.auto,
            replace_title: s.replace_title,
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
        let metadata = match provider {
            Provider::Filename => FilenameParser::new(&settings.filename.options)?
                .parse(&book_name(&path))
                .ok_or_else(|| nothing_found("文件名和正则匹配不上"))?,
            Provider::Comicinfo => {
                read_comicinfo(&path)?.ok_or_else(|| nothing_found("这本书里没有 ComicInfo.xml"))?
            }
            _ => return Err(Error::bad_request("在线来源要联网，走 run_network")),
        };
        Ok(proposal(metadata, settings.replace_title))
    }

    fn preview_found(&self, id: i64, metadata: Metadata) -> Result<Metadata> {
        let archive = crate::api::require_archive(&*self.reader()?, id)?;
        Ok(applied(&changes_for(&archive, metadata)?))
    }

    fn apply_found(&self, id: i64, metadata: Metadata) -> Result<Metadata> {
        let applied = self.write(|w| apply_in(w, id, metadata))?;
        self.listing_changed();
        Ok(applied)
    }

    fn save_metadata_settings(&self, patch: &Value) -> Result<Arc<Settings>> {
        let mut cached = lock(&self.0.metadata.settings);
        let current = serde_json::to_value(&**cached).map_err(|e| Error::Write(e.to_string()))?;
        check_keys(patch, &current, "")?;
        let mut merged = current;
        merge(&mut merged, patch);
        let settings: Settings = serde_json::from_value(merged).map_err(Error::bad_request)?;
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
        }
        let settings = Arc::new(settings);
        self.write(|w| Ok(w.set_setting(SETTING_KEY, &*settings)?))?;
        *cached = settings.clone();
        drop(cached);
        self.resume_metadata(None);
        Ok(settings)
    }
}

fn apply_in(
    writer: &mut shuku_store::Writer<'_>,
    id: i64,
    mut metadata: Metadata,
) -> Result<Metadata> {
    let archive = writer.archive(id)?.ok_or_else(Error::not_found)?;
    // 在写事务内直接读 setting 表确认 `replace_title`，避免持有写锁时再拿 `metadata.settings`（INV-V1/M3）。
    if !writer
        .setting::<Settings>(SETTING_KEY)?
        .is_none_or(|s| s.replace_title)
    {
        metadata.title = None;
    }
    let edit = changes_for(&archive, metadata)?;
    edit.apply(writer, id)?;
    Ok(applied(&edit))
}

/// 按书眼下的资料取差集：空串/空白来源视为缺失；先对标签去重再做数量和格式校验。
fn changes_for(archive: &shuku_store::Archive, metadata: Metadata) -> Result<ArchiveEdit> {
    let has_source = archive
        .metadata
        .source_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty());
    let has_summary = !archive.metadata.summary.trim().is_empty();
    let mut edit = edit_from(metadata, has_source, has_summary);
    if let TagEdit::Merge { add, .. } = &mut edit.tags {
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
                std::fs::File::open(entry.path())?
                    .take(COMICINFO_LIMIT + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 > COMICINFO_LIMIT {
                    return Err(Error::File(format!("{} 太大", entry.path().display())));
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

fn applied(edit: &ArchiveEdit) -> Metadata {
    Metadata {
        title: edit.title.clone(),
        summary: edit.summary.clone(),
        tags: match &edit.tags {
            TagEdit::Merge { add, .. } => add.clone(),
            _ => Vec::new(),
        },
        source_url: edit.source_url.clone().flatten(),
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

fn metadata_json(m: &Metadata) -> Value {
    json!({"title": m.title, "summary": m.summary, "tags": tags_json(&m.tags), "source_url": m.source_url})
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
