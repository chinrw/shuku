//! 单本元数据编辑、标签改名合并与记录/文件删除。

use crate::{App, Error, Result, ValidJson, ValidPath, ValidQuery, files};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use shuku_store::Tag;
use std::sync::TryLockError;

pub(crate) const TITLE_LIMIT: usize = 1000;
const SUMMARY_LIMIT: usize = 20_000;
pub(crate) const SOURCE_LIMIT: usize = 2000;
const TAG_LIMIT: usize = 500;
pub(crate) const BATCH_LIMIT: usize = 1000;

#[derive(Debug, Default)]
pub(crate) struct ArchiveEdit {
    pub(crate) title: Option<String>,
    pub(crate) summary: Option<String>,
    pub(crate) source_url: Option<Option<String>>,
    pub(crate) tags: TagEdit,
}

#[derive(Debug, Default)]
pub(crate) enum TagEdit {
    #[default]
    Keep,
    Replace(Vec<Tag>),
    Merge {
        add: Vec<Tag>,
        remove: Vec<Tag>,
    },
}

impl ArchiveEdit {
    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(title) = &self.title {
            if title.trim().is_empty() || title.trim() != title {
                return Err(Error::bad_request("标题为空或带首尾空白"));
            }
            if title.chars().count() > TITLE_LIMIT {
                return Err(Error::bad_request(format!(
                    "标题不能超过 {TITLE_LIMIT} 个字"
                )));
            }
        }
        if let Some(summary) = &self.summary
            && summary.chars().count() > SUMMARY_LIMIT
        {
            return Err(Error::bad_request(format!(
                "简介不能超过 {SUMMARY_LIMIT} 个字"
            )));
        }
        if let Some(Some(url)) = &self.source_url {
            if url.trim() != url || url.is_empty() || url.contains(char::is_whitespace) {
                return Err(Error::bad_request("来源不能为空或含空白"));
            }
            if url.chars().count() > SOURCE_LIMIT {
                return Err(Error::bad_request(format!(
                    "来源不能超过 {SOURCE_LIMIT} 个字"
                )));
            }
        }
        match &self.tags {
            TagEdit::Keep => Ok(()),
            TagEdit::Replace(tags) => valid_tags(tags),
            TagEdit::Merge { add, remove } => {
                valid_tags(add)?;
                valid_tags(remove)
            }
        }
    }

    pub(crate) fn apply(&self, writer: &mut shuku_store::Writer<'_>, id: i64) -> Result<()> {
        self.apply_with_source_evidence(
            writer,
            id,
            shuku_store::SourceEvidenceKind::LegacySourceUrl,
            "source_url",
        )
    }

    pub(crate) fn apply_with_source_evidence(
        &self,
        writer: &mut shuku_store::Writer<'_>,
        id: i64,
        evidence_kind: shuku_store::SourceEvidenceKind,
        ref_label: &str,
    ) -> Result<()> {
        if self.title.is_some() || self.summary.is_some() {
            writer.edit_archive(id, self.title.as_deref(), self.summary.as_deref())?;
        }
        if let Some(url) = &self.source_url {
            writer.set_source_url_with_evidence(id, url.as_deref(), evidence_kind, ref_label)?;
        }
        match &self.tags {
            TagEdit::Keep => {}
            TagEdit::Replace(tags) => writer.replace_tags(id, tags)?,
            TagEdit::Merge { add, remove } => {
                writer.add_tags(id, add)?;
                writer.remove_tags(id, remove)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Deletion {
    Deleted,
    FilePresent,
    NotFound,
}

impl App {
    pub(crate) fn edit_router(&self) -> Router<App> {
        Router::new()
            .route(
                "/api/archives/{id}",
                get(crate::api::detail).patch(edit).delete(delete),
            )
            .route("/api/admin/missing/delete", post(delete_missing))
            .route("/api/admin/tags/rename", post(rename_tag))
            .layer(axum::middleware::from_fn(crate::admin::same_origin))
    }

    pub(crate) fn edit_archive(&self, id: i64, edit: &ArchiveEdit) -> Result<()> {
        edit.validate()?;
        self.write(|w| edit.apply(w, id))?;
        self.listing_changed();
        Ok(())
    }

    pub(crate) fn delete_missing(&self, ids: &[i64]) -> Result<Vec<Deletion>> {
        let _scan = self.scan_lock_for_delete()?;
        self.content_mounted()?;
        let content = &self.0.config.content_dir;
        let outcomes = {
            let reader = self.reader()?;
            ids.iter()
                .map(|&id| {
                    Ok(match reader.archive(id)? {
                        None => Deletion::NotFound,
                        Some(archive) => {
                            if archive.file_paths().all(|(p, ..)| {
                                matches!(files::path_missing(&content.join(p)), Ok(true))
                            }) {
                                Deletion::Deleted
                            } else {
                                Deletion::FilePresent
                            }
                        }
                    })
                })
                .collect::<Result<Vec<_>>>()?
        };
        let mut deleted: Vec<i64> = ids
            .iter()
            .zip(&outcomes)
            .filter(|(_, o)| **o == Deletion::Deleted)
            .map(|(&id, _)| id)
            .collect();
        deleted.sort_unstable();
        deleted.dedup();
        if deleted.is_empty() {
            return Ok(outcomes);
        }
        self.write(|w| {
            for &id in &deleted {
                w.delete_archive(id)?;
            }
            Ok(())
        })?;
        tracing::info!(count = deleted.len(), ids = ?deleted, "删除了文件已不在的记录");
        self.refresh_after_delete();
        Ok(outcomes)
    }

    pub(crate) fn content_mounted(&self) -> Result<()> {
        if std::fs::read_dir(&self.0.config.content_dir)?
            .next()
            .transpose()?
            .is_none()
        {
            return Err(conflict("内容目录是空的，可能没有挂载"));
        }
        Ok(())
    }

    fn scan_lock_for_delete(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        match self.0.scan_lock.try_lock() {
            Ok(guard) => Ok(guard),
            Err(TryLockError::WouldBlock) => Err(conflict("扫描正在进行，结束后再删除")),
            Err(TryLockError::Poisoned(_)) => Err(Error::Lock),
        }
    }

    pub(crate) fn delete_with_file(&self, id: i64, selected: Option<&str>) -> Result<Deletion> {
        let _scan = self.scan_lock_for_delete()?;
        let Some((archive, pages)) = self.reader()?.archive_with_pages(id)? else {
            return Ok(Deletion::NotFound);
        };
        let content = &self.0.config.content_dir;
        if !archive.copies.is_empty() && selected.is_none() {
            return Err(conflict("这本书有多个文件，请指定要删除的路径"));
        }
        if archive.copies.is_empty() && selected.is_some() {
            return Err(conflict("只剩一个文件，请刷新详情后再确认是否删除整本书"));
        }
        let name = selected.unwrap_or(&archive.metadata.path);
        let (_, mtime, _) = archive
            .file_paths()
            .find(|(p, ..)| *p == name)
            .ok_or_else(|| conflict("所选路径已不属于这本书"))?;
        let path = content.join(name);
        let mut metadata = archive.metadata.clone();
        name.clone_into(&mut metadata.path);
        metadata.mtime = mtime;
        #[cfg(unix)]
        let mut links = Vec::new();
        match std::fs::symlink_metadata(&path) {
            Ok(kind) => {
                if !archive.copies.is_empty()
                    && (!kind.is_file()
                        || Some(shuku_archive::content_hash(&path)?).as_ref()
                            != metadata.content_hash.as_ref())
                {
                    return Err(conflict("所选文件已不是这本书的副本，请重新扫描"));
                }
                files::remove_book(content, &path, &metadata, &pages)?;
                #[cfg(unix)]
                if !archive.copies.is_empty() {
                    links = self.surviving_links(&archive, &kind);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                self.content_mounted()?;
            }
            Err(e) => return Err(e.into()),
        }
        self.write(|w| {
            if archive.copies.is_empty() {
                w.delete_archive(id)?;
            } else if name == archive.metadata.path {
                let (next, t, stamp) = archive
                    .copies
                    .iter()
                    .find(|(n, ..)| {
                        content
                            .join(n)
                            .symlink_metadata()
                            .is_ok_and(|m| m.is_file())
                    })
                    .unwrap_or(&archive.copies[0]);
                w.set_primary_file(id, next, *t, *stamp)?;
                if matches!(files::try_exists(&content.join(next)), Ok(false)) {
                    w.set_missing(id, true)?;
                }
            } else {
                w.remove_copy(id, name)?;
            }
            #[cfg(unix)]
            for (path, old, stamp) in links {
                w.refresh_link_stamp(id, path, old, stamp)?;
            }
            Ok(())
        })?;
        tracing::info!(id, path = %name, "移除了归档文件路径");
        self.refresh_after_delete();
        Ok(Deletion::Deleted)
    }

    fn refresh_after_delete(&self) {
        if let Err(error) = self.refresh_blocking() {
            tracing::error!(%error, "删除后重建快照失败，稍后重试");
            self.listing_changed();
        }
    }
}

pub(crate) fn conflict(message: &str) -> Error {
    Error::Http {
        status: StatusCode::CONFLICT,
        message: message.into(),
    }
}

pub(crate) fn parse_tag(text: &str) -> Result<Tag> {
    let (ns, val) = text.split_once(':').unwrap_or(("", text));
    let tag = Tag {
        namespace: ns.trim().into(),
        value: val.trim().into(),
    };
    valid_tags(std::slice::from_ref(&tag))?;
    Ok(tag)
}

pub(crate) fn valid_tags(tags: &[Tag]) -> Result<()> {
    if tags.len() > BATCH_LIMIT {
        return Err(Error::bad_request(format!("一次最多 {BATCH_LIMIT} 个标签")));
    }
    let show = |t: &Tag| {
        if t.namespace.is_empty() {
            t.value.clone()
        } else {
            format!("{}:{}", t.namespace, t.value)
        }
    };
    for tag in tags {
        if tag.value.trim().is_empty() || tag.value.trim() != tag.value {
            return Err(Error::bad_request(format!(
                "标签“{}”的值为空或带首尾空白",
                show(tag)
            )));
        }
        if tag.namespace.trim() != tag.namespace {
            return Err(Error::bad_request(format!(
                "标签“{}”的命名空间带首尾空白",
                show(tag)
            )));
        }
        if tag.namespace.contains(',') || tag.value.contains(',') {
            return Err(Error::bad_request(format!(
                "标签“{}”里不能有逗号",
                show(tag)
            )));
        }
        if tag.namespace.chars().any(char::is_control) || tag.value.chars().any(char::is_control) {
            return Err(Error::bad_request(format!(
                "标签“{}”里有换行或控制字符",
                show(tag)
            )));
        }
        if tag.namespace.contains(':') {
            return Err(Error::bad_request(format!(
                "标签“{}”的命名空间里不能有冒号",
                show(tag)
            )));
        }
        let len = tag.value.chars().count()
            + if tag.namespace.is_empty() {
                0
            } else {
                tag.namespace.chars().count() + 1
            };
        if len > TAG_LIMIT {
            return Err(Error::bad_request(format!("标签不能超过 {TAG_LIMIT} 个字")));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditBody {
    title: Option<String>,
    summary: Option<String>,
    source_url: Option<String>,
    tags: Option<Vec<String>>,
    add_tags: Option<Vec<String>>,
    remove_tags: Option<Vec<String>>,
}

impl EditBody {
    fn into_edit(self) -> Result<ArchiveEdit> {
        let parse = |xs: &[String]| xs.iter().map(|s| parse_tag(s)).collect::<Result<Vec<_>>>();
        let tags = match (self.tags, self.add_tags, self.remove_tags) {
            (None, None, None) => TagEdit::Keep,
            (Some(t), None, None) => TagEdit::Replace(parse(&t)?),
            (None, add, rem) => TagEdit::Merge {
                add: parse(&add.unwrap_or_default())?,
                remove: parse(&rem.unwrap_or_default())?,
            },
            (Some(_), _, _) => {
                return Err(Error::bad_request(
                    "tags 整体替换标签，不能和 add_tags、remove_tags 同时给出",
                ));
            }
        };
        Ok(ArchiveEdit {
            title: self.title.map(|t| t.trim().to_owned()),
            summary: self.summary,
            source_url: self
                .source_url
                .map(|u| Some(u.trim().to_owned()).filter(|u| !u.is_empty())),
            tags,
        })
    }
}

async fn edit(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidJson(body): ValidJson<EditBody>,
) -> Result<Json<Value>> {
    let edit = body.into_edit()?;
    app.blocking(move |app| {
        app.edit_archive(id, &edit)?;
        crate::api::detail_json(&app, id).map(Json)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteQuery {
    #[serde(default)]
    file: bool,
    path: Option<String>,
}

async fn delete(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidQuery(query): ValidQuery<DeleteQuery>,
) -> Result<StatusCode> {
    if !query.file && query.path.is_some() {
        return Err(Error::bad_request("只有删除文件时才能指定路径"));
    }
    if query.file {
        return app
            .blocking(
                move |app| match app.delete_with_file(id, query.path.as_deref())? {
                    Deletion::NotFound => Err(Error::not_found()),
                    _ => Ok(StatusCode::NO_CONTENT),
                },
            )
            .await;
    }
    app.blocking(move |app| match app.delete_missing(&[id])?[..] {
        [Deletion::Deleted] => Ok(StatusCode::NO_CONTENT),
        [Deletion::NotFound] => Err(Error::not_found()),
        _ => Err(conflict(
            "文件还在内容目录里，删掉记录后下次扫描会把它当作新书重新入库",
        )),
    })
    .await
}

#[derive(Deserialize)]
struct DeleteMissingBody {
    ids: Vec<i64>,
}

async fn delete_missing(
    State(app): State<App>,
    ValidJson(body): ValidJson<DeleteMissingBody>,
) -> Result<Json<Value>> {
    if body.ids.len() > BATCH_LIMIT {
        return Err(Error::bad_request(format!(
            "一次最多删除 {BATCH_LIMIT} 条记录"
        )));
    }
    app.blocking(move |app| {
        let outcomes = app.delete_missing(&body.ids)?;
        let pick = |wanted: Deletion| -> Vec<i64> {
            body.ids
                .iter()
                .zip(&outcomes)
                .filter(|(_, o)| **o == wanted)
                .map(|(&id, _)| id)
                .collect()
        };
        Ok(Json(json!({
            "deleted": pick(Deletion::Deleted),
            "present": pick(Deletion::FilePresent),
            "not_found": pick(Deletion::NotFound),
        })))
    })
    .await
}

#[derive(Deserialize)]
struct RenameBody {
    from: String,
    to: String,
}

async fn rename_tag(
    State(app): State<App>,
    ValidJson(body): ValidJson<RenameBody>,
) -> Result<Json<Value>> {
    let (from, to) = (parse_tag(&body.from)?, parse_tag(&body.to)?);
    app.blocking(move |app| {
        let archives = app.write(|w| Ok(w.rename_tag(&from, &to)?))?;
        tracing::info!(from = %body.from, to = %body.to, archives, "标签改名");
        if let Err(error) = app.refresh_blocking() {
            tracing::error!(%error, "改名后重建快照失败，稍后重试");
            app.listing_changed();
        }
        Ok(Json(json!({ "archives": archives })))
    })
    .await
}

#[cfg(test)]
mod tests {
    use crate::{App, Config, Error};

    #[tokio::test]
    async fn records_are_not_deleted_while_a_scan_holds_the_lock() {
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
        let _scan = app.0.scan_lock.lock().unwrap();
        let result = app.delete_missing(&[1]);
        assert!(
            matches!(&result, Err(Error::Http { status, .. }) if status.as_u16() == 409),
            "{result:?}"
        );
    }
}
