//! 元数据的 HTTP 接口。

use super::{Provider, StoredCandidate, apply_in, metadata_json, settings_json, tags_json};
use crate::{App, Error, Result, ValidJson, ValidPath, ValidQuery};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use shuku_metadata::Metadata;

const QUEUE_LIMIT: usize = 1000;
const DEFAULT_PAGE: usize = 50;
const MAX_PAGE: usize = 500;

impl App {
    pub(crate) fn metadata_router(&self) -> Router<App> {
        Router::new()
            .route("/api/archives/{id}/metadata", post(run))
            .route(
                "/api/admin/settings/metadata",
                get(get_settings).put(put_settings),
            )
            .route("/api/admin/metadata", get(status))
            .route("/api/admin/metadata/resume", post(resume))
            .route(
                "/api/admin/metadata/translation/update",
                post(update_translation),
            )
            .route(
                "/api/admin/metadata/translation/apply",
                post(apply_translation),
            )
            .route(
                "/api/metadata/queue",
                get(list_queue).post(add_to_queue).delete(clear_queue),
            )
            .route("/api/metadata/candidates", get(list_candidates))
            .route(
                "/api/metadata/candidates/{id}/{provider}",
                get(get_candidate).put(put_candidate).delete(reject),
            )
            .route(
                "/api/metadata/candidates/{id}/{provider}/approve",
                post(approve),
            )
            .route("/api/admin/metadata/queue", delete(clear_queue))
            .layer(axum::middleware::from_fn(crate::admin::same_origin))
    }

    fn approve_candidate(
        &self,
        id: i64,
        provider: Provider,
        found: Option<Metadata>,
    ) -> Result<Metadata> {
        self.write_metadata(|writer, settings| {
            let candidate = writer
                .take_metadata_candidate(id, provider.as_str())?
                .ok_or_else(Error::not_found)?;
            let metadata = match found {
                Some(found) => found,
                None => parse_stored_candidate(&candidate.found)?.metadata,
            };
            let archive = writer.archive(id)?.ok_or_else(Error::not_found)?;
            apply_in(writer, settings, &archive, provider, metadata)
        })
    }
}

fn parse_stored_candidate(json: &str) -> Result<StoredCandidate> {
    serde_json::from_str(json).map_err(|e| Error::Write(format!("候选内容损坏：{e}")))
}

fn validated(found: Metadata) -> Result<Metadata> {
    super::edit_from(found.clone(), false, false).validate()?;
    Ok(found)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunBody {
    provider: Provider,
    url: Option<String>,
    #[serde(default = "yes")]
    apply: bool,
    #[serde(default)]
    save_candidate: bool,
}
fn yes() -> bool {
    true
}

async fn run(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidJson(body): ValidJson<RunBody>,
) -> Result<Json<Value>> {
    let provider = body.provider;
    if body.save_candidate && body.apply {
        return Err(Error::bad_request(
            "save_candidate 不能与 apply: true 同时使用",
        ));
    }
    if body.save_candidate && !provider.is_network() {
        return Err(Error::bad_request("只有在线来源支持 save_candidate"));
    }
    let url = body
        .url
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty());
    let explicit_url = url.is_some();
    let (found, needs_review, match_info) = match url {
        _ if provider.is_network() => {
            let net = app.run_network(provider, id, url).await?;
            (net.metadata, net.needs_review, net.match_info)
        }
        Some(_) => return Err(Error::bad_request("只有在线来源能指定地址")),
        None => (
            app.blocking(move |app| app.run_local(id, provider)).await?,
            false,
            None,
        ),
    };
    Ok(Json(
        app.finalize_run_with_options(
            id,
            provider,
            body.apply,
            body.save_candidate,
            explicit_url,
            found,
            needs_review,
            match_info,
        )
        .await?,
    ))
}

impl App {
    #[cfg(test)]
    pub(super) async fn finalize_run(
        &self,
        id: i64,
        provider: Provider,
        apply: bool,
        found: Metadata,
        needs_review: bool,
        match_info: Option<shuku_metadata::ehentai::MatchInfo>,
    ) -> Result<Value> {
        self.finalize_run_with_options(
            id,
            provider,
            apply,
            false,
            false,
            found,
            needs_review,
            match_info,
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal metadata preview/apply/stage helper"
    )]
    pub(super) async fn finalize_run_with_options(
        &self,
        id: i64,
        provider: Provider,
        apply: bool,
        save_candidate: bool,
        explicit_url: bool,
        found: Metadata,
        needs_review: bool,
        match_info: Option<shuku_metadata::ehentai::MatchInfo>,
    ) -> Result<Value> {
        if apply && needs_review {
            let candidate_url = match_info
                .as_ref()
                .map(|m| m.candidate_url.as_str())
                .or(found.source_url.as_deref());
            let hint = match candidate_url {
                Some(url) => format!(
                    "候选匹配证据不足，需要人工或 Agent 复核，未自动写入（候选：{url}；请核对后指定画廊地址，或放入后台队列审阅）"
                ),
                None => "候选匹配证据不足，需要人工或 Agent 复核，未自动写入（请核对后指定画廊地址，或放入后台队列审阅）".into(),
            };
            return Err(super::nothing_found(&hint));
        }
        let stored_for_save = if save_candidate && !apply {
            super::edit_from(found.clone(), false, false).validate()?;
            Some(
                serde_json::to_string(&StoredCandidate {
                    metadata: found.clone(),
                    needs_review,
                    match_info: match_info.clone(),
                })
                .map_err(|e| Error::Write(e.to_string()))?,
            )
        } else {
            None
        };
        let applied = self
            .blocking(move |app| {
                if let Some(json) = stored_for_save {
                    app.write(|w| {
                        let _ = w.archive(id)?.ok_or_else(Error::not_found)?;
                        w.save_metadata_candidate(id, provider.as_str(), &json, crate::now_ms())?;
                        Ok(())
                    })?;
                }
                if apply {
                    app.apply_found(id, provider, explicit_url, found)
                } else {
                    app.preview_found(id, provider, found)
                }
            })
            .await?;
        let mut body_json = metadata_json(&applied);
        if let Some(obj) = body_json.as_object_mut() {
            if save_candidate && !apply {
                obj.insert("saved_candidate".into(), json!(true));
            }
            if needs_review {
                obj.insert("needs_review".into(), json!(true));
            }
            if let Some(info) = match_info {
                obj.insert(
                    "match_info".into(),
                    serde_json::to_value(info).map_err(|e| Error::Write(e.to_string()))?,
                );
            }
        }
        Ok(body_json)
    }
}

async fn get_settings(State(app): State<App>) -> Result<Json<Value>> {
    Ok(Json(settings_json(&app.metadata_settings())?))
}

async fn put_settings(
    State(app): State<App>,
    ValidJson(patch): ValidJson<Value>,
) -> Result<Json<Value>> {
    let settings = app
        .blocking(move |app| app.save_metadata_settings(&patch))
        .await?;
    Ok(Json(settings_json(&settings)?))
}

async fn status(State(app): State<App>) -> Result<Json<Value>> {
    app.blocking(|app| {
        let reader = app.reader()?;
        let (queued, candidates) = (
            reader.metadata_queue_counts()?,
            reader.metadata_candidate_counts()?,
        );
        drop(reader);
        let count = |counts: &[(String, u64)], p: Provider| {
            counts
                .iter()
                .find(|(n, _)| n == p.as_str())
                .map_or(0, |(_, c)| *c)
        };
        let settings = app.metadata_settings();
        let providers: serde_json::Map<_, _> = Provider::NETWORK
            .into_iter()
            .map(|p| {
                let s = app.queue_status(p, |s| s.clone());
                let mut entry = json!({
                    "auto": settings.auto(p), "review": settings.review(p),
                    "queued": count(&queued, p), "candidates": count(&candidates, p),
                    "current": s.current, "done": s.done, "failed": s.failed,
                    "last_error": s.last_error, "paused": s.paused,
                });
                if p == Provider::Ehentai
                    && let Some(obj) = entry.as_object_mut()
                {
                    obj.insert("cooldown_until".into(), json!(app.eh_cooldown_until_ms()));
                    obj.insert("quota".into(), json!(app.eh_quota_status()));
                }
                (p.as_str().into(), entry)
            })
            .collect();
        let (entries, error) = if settings.translation.enabled {
            match app.translations() {
                Ok(t) => (json!(t.len()), Value::Null),
                Err(e) => (Value::Null, json!(e.to_string())),
            }
        } else {
            (Value::Null, Value::Null)
        };
        let updated_at = app.translation_updated_at();
        let last_update_error = app.translation_last_update_error();
        Ok(Json(json!({
            "providers": providers,
            "translation": {
                "enabled": settings.translation.enabled,
                "url": settings.translation.url,
                "auto_update": settings.translation.auto_update,
                "path": app.translation_path(),
                "entries": entries,
                "updated_at": updated_at,
                "error": error,
                "last_update_error": last_update_error,
            },
            "cookies": settings.ehentai.cookies.is_set(),
        })))
    })
    .await
}

#[derive(Deserialize)]
struct ProviderParam {
    provider: Option<String>,
}

fn provider_param(provider: Option<&str>) -> Result<Option<Provider>> {
    provider.map(Provider::network).transpose()
}

async fn resume(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<ProviderParam>,
) -> Result<StatusCode> {
    app.resume_metadata(provider_param(p.provider.as_deref())?);
    Ok(StatusCode::NO_CONTENT)
}

const TRANSLATION_SAMPLE_LIMIT: usize = 30;

async fn update_translation(State(app): State<App>) -> Result<Json<Value>> {
    let report = app.update_translations_from_remote().await?;
    Ok(Json(
        serde_json::to_value(report).map_err(|e| Error::Write(e.to_string()))?,
    ))
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyTranslationBody {
    #[serde(default)]
    dry_run: bool,
}

async fn apply_translation(State(app): State<App>, body: axum::body::Bytes) -> Result<Json<Value>> {
    let opts: ApplyTranslationBody = if body.iter().all(u8::is_ascii_whitespace) {
        ApplyTranslationBody::default()
    } else {
        serde_json::from_slice(&body).map_err(Error::bad_request)?
    };
    let report = app
        .blocking(move |app| {
            if !app.metadata_settings().translation.enabled {
                return Err(Error::bad_request("尚未启用标签翻译，请先开启并保存设置"));
            }
            let tr = app.translations().map_err(|e| Error::Http {
                status: StatusCode::SERVICE_UNAVAILABLE,
                message: format!("翻译数据库不可用：{e}"),
            })?;
            let transform = |tag: &shuku_store::Tag| super::translate_tag_safe(&tr, tag);
            let report = if opts.dry_run {
                app.reader()?
                    .preview_rewrite_tags(transform, TRANSLATION_SAMPLE_LIMIT)?
            } else {
                let report =
                    app.write(|w| Ok(w.rewrite_tags(transform, TRANSLATION_SAMPLE_LIMIT)?))?;
                if report.tags_matched > 0 {
                    tracing::info!(
                        tags_matched = report.tags_matched,
                        archives_affected = report.archives_affected,
                        tags_merged = report.tags_merged,
                        "批量翻译存量标签完成"
                    );
                    if let Err(error) = app.refresh_blocking() {
                        tracing::error!(%error, "批量翻译后重建快照失败，稍后重试");
                        app.listing_changed();
                    }
                }
                report
            };
            Ok(report)
        })
        .await?;
    Ok(Json(
        serde_json::to_value(report).map_err(|e| Error::Write(e.to_string()))?,
    ))
}

#[derive(Deserialize)]
struct PageParams {
    provider: Option<String>,
    after: Option<i64>,
    after_provider: Option<String>,
    limit: Option<usize>,
}

impl PageParams {
    fn limit(&self) -> Result<usize> {
        let limit = self.limit.unwrap_or(DEFAULT_PAGE);
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(Error::bad_request(format!(
                "limit 必须在 1 到 {MAX_PAGE} 之间"
            )));
        }
        Ok(limit)
    }

    /// 空串 `after_provider` 视同未提供，避免 `(after, "")` 引起翻页死循环。
    fn after(&self) -> Option<(i64, &str)> {
        self.after.map(|id| {
            let p = self
                .after_provider
                .as_deref()
                .filter(|p| !p.is_empty())
                .unwrap_or("\u{10ffff}");
            (id, p)
        })
    }
}

async fn list_queue(
    State(app): State<App>,
    ValidQuery(params): ValidQuery<PageParams>,
) -> Result<Json<Value>> {
    let (provider, limit) = (provider_param(params.provider.as_deref())?, params.limit()?);
    app.blocking(move |app| {
        let reader = app.reader()?;
        let rows = reader.metadata_queue(provider.map(Provider::as_str), params.after(), limit + 1)?;
        let counts: serde_json::Map<_, _> = reader
            .metadata_queue_counts()?
            .into_iter()
            .map(|(p, c)| (p, c.into()))
            .collect();
        drop(reader);
        let more = rows.len() > limit;
        let snapshot = app.snapshot();
        let items: Vec<_> = rows
            .iter()
            .take(limit)
            .map(|(id, p)| json!({"id": id, "provider": p, "title": snapshot.item(*id).map(|i| i.archive.title.as_str())}))
            .collect();
        Ok(Json(json!({"counts": counts, "items": items, "more": more})))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueBody {
    provider: String,
    ids: Vec<i64>,
}

async fn add_to_queue(
    State(app): State<App>,
    ValidJson(body): ValidJson<QueueBody>,
) -> Result<Json<Value>> {
    let provider = Provider::network(&body.provider)?;
    if body.ids.is_empty() || body.ids.len() > QUEUE_LIMIT {
        return Err(Error::bad_request(format!(
            "ids 要有 1 到 {QUEUE_LIMIT} 本"
        )));
    }
    let (queued, missing) = app
        .blocking(move |app| {
            app.write(|writer| {
                let (mut queued, mut missing) = (Vec::new(), Vec::new());
                for id in body.ids {
                    if writer.request_metadata(id, provider.as_str())? {
                        queued.push(id);
                    } else {
                        missing.push(id);
                    }
                }
                Ok((queued, missing))
            })
        })
        .await?;
    if !queued.is_empty() {
        app.metadata_queued();
    }
    Ok(Json(json!({"queued": queued, "not_found": missing})))
}

async fn clear_queue(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<ProviderParam>,
) -> Result<Json<Value>> {
    let provider = provider_param(p.provider.as_deref())?;
    app.blocking(move |app| {
        let removed = app.write(|w| Ok(w.clear_metadata_queue(provider.map(Provider::as_str))?))?;
        Ok(Json(json!({ "removed": removed })))
    })
    .await
}

pub(crate) fn format_candidate_for_audit(c: &shuku_store::MetadataCandidate) -> Result<Value> {
    let stored = parse_stored_candidate(&c.found)?;
    let mut obj = serde_json::Map::new();
    obj.insert("provider".into(), json!(c.provider));
    obj.insert("fetched_at".into(), json!(c.fetched_at));
    obj.insert("needs_review".into(), json!(stored.needs_review));
    if let Some(info) = stored.match_info {
        obj.insert(
            "match_info".into(),
            serde_json::to_value(info).map_err(|e| Error::Write(e.to_string()))?,
        );
    }
    obj.insert("found".into(), metadata_json(&stored.metadata));
    Ok(Value::Object(obj))
}

pub(super) fn candidate_json(
    reader: &shuku_store::Reader,
    c: &shuku_store::MetadataCandidate,
) -> Result<Value> {
    let stored = parse_stored_candidate(&c.found)?;
    let current = reader
        .archive_with_source_snapshot(c.archive_id)?
        .map(|(a, snap)| {
            json!({
                "title": a.metadata.title,
                "summary": a.metadata.summary,
                "source_url": a.metadata.source_url,
                "tags": tags_json(&a.tags),
                "path": a.metadata.path,
                "page_count": a.page_count,
                "file_size": a.metadata.file_size,
                "image_revision": a.image_revision,
                "source_version": snap.source_version,
                "source_placeholder": snap.source_placeholder,
                "source_conflict": snap.source_conflict,
                "conflict_reasons": snap.conflict_reasons,
            })
        });
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(c.archive_id));
    obj.insert("provider".into(), json!(c.provider));
    obj.insert("fetched_at".into(), json!(c.fetched_at));
    obj.insert("needs_review".into(), json!(stored.needs_review));
    if let Some(info) = stored.match_info {
        obj.insert(
            "match_info".into(),
            serde_json::to_value(info).map_err(|e| Error::Write(e.to_string()))?,
        );
    }
    obj.insert("archive".into(), json!(current));
    obj.insert("found".into(), metadata_json(&stored.metadata));
    Ok(Value::Object(obj))
}

async fn list_candidates(
    State(app): State<App>,
    ValidQuery(params): ValidQuery<PageParams>,
) -> Result<Json<Value>> {
    let (provider, limit) = (provider_param(params.provider.as_deref())?, params.limit()?);
    app.blocking(move |app| {
        let reader = app.reader()?;
        let rows = reader.metadata_candidates(
            provider.map(Provider::as_str),
            params.after(),
            limit + 1,
        )?;
        let more = rows.len() > limit;
        let items = rows
            .iter()
            .take(limit)
            .map(|c| candidate_json(&reader, c))
            .collect::<Result<Vec<_>>>()?;
        Ok(Json(json!({"items": items, "more": more})))
    })
    .await
}

async fn get_candidate(
    State(app): State<App>,
    ValidPath((id, provider)): ValidPath<(i64, String)>,
) -> Result<Json<Value>> {
    let provider = Provider::network(&provider)?;
    app.blocking(move |app| {
        let reader = app.reader()?;
        let c = reader
            .metadata_candidate(id, provider.as_str())?
            .ok_or_else(Error::not_found)?;
        Ok(Json(candidate_json(&reader, &c)?))
    })
    .await
}

async fn put_candidate(
    State(app): State<App>,
    ValidPath((id, provider)): ValidPath<(i64, String)>,
    ValidJson(found): ValidJson<Metadata>,
) -> Result<StatusCode> {
    let provider = Provider::network(&provider)?;
    let clean = validated(found)?;
    let updated = app
        .blocking(move |app| {
            app.write(|w| {
                let Some(existing) = w.metadata_candidate(id, provider.as_str())? else {
                    return Ok(false);
                };
                let mut stored = parse_stored_candidate(&existing.found)?;
                stored.metadata = clean;
                let json =
                    serde_json::to_string(&stored).map_err(|e| Error::Write(e.to_string()))?;
                Ok(w.update_metadata_candidate(id, provider.as_str(), &json)?)
            })
        })
        .await?;
    if !updated {
        return Err(Error::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn approve(
    State(app): State<App>,
    ValidPath((id, provider)): ValidPath<(i64, String)>,
    body: axum::body::Bytes,
) -> Result<Json<Value>> {
    let provider = Provider::network(&provider)?;
    let found: Option<Metadata> = if body.iter().all(u8::is_ascii_whitespace) {
        None
    } else {
        serde_json::from_slice(&body).map_err(Error::bad_request)?
    };
    let found = found.map(validated).transpose()?;
    let applied = app
        .blocking(move |app| app.approve_candidate(id, provider, found))
        .await?;
    Ok(Json(metadata_json(&applied)))
}

async fn reject(
    State(app): State<App>,
    ValidPath((id, provider)): ValidPath<(i64, String)>,
) -> Result<StatusCode> {
    let provider = Provider::network(&provider)?;
    let removed = app
        .blocking(move |app| app.write(|w| Ok(w.take_metadata_candidate(id, provider.as_str())?)))
        .await?;
    if removed.is_none() {
        return Err(Error::not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}
