use crate::{App, Error, Result, ValidJson, ValidPath, ValidQuery, db};
use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, get, get_service, put},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shuku_index::{Sort, TagCount};
use shuku_store::{Archive, Progress, Tag};
use std::{collections::BTreeMap, sync::OnceLock};

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match &self {
            Self::Http { status, .. } => *status,
            Self::Store(
                shuku_store::Error::ArchiveNotFound(_)
                | shuku_store::Error::CategoryNotFound(_)
                | shuku_store::Error::TagNotFound(_)
                | shuku_store::Error::EditionGroupNotFound(_),
            ) => StatusCode::NOT_FOUND,
            Self::Store(
                shuku_store::Error::DynamicCategory(_)
                | shuku_store::Error::CategoryKindChange(_)
                | shuku_store::Error::InvalidEditionGroup(_)
                | shuku_store::Error::InvalidSourceReview(_),
            ) => StatusCode::BAD_REQUEST,
            Self::Store(
                shuku_store::Error::StaleCursor | shuku_store::Error::SourceConflict(_),
            ) => StatusCode::CONFLICT,
            Self::Image(
                image::ImageError::Decoding(_)
                | image::ImageError::Unsupported(_)
                | image::ImageError::Parameter(_)
                | image::ImageError::Limits(_),
            )
            | Self::Avif(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Image(image::ImageError::IoError(e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            Self::Metadata(e) => match e {
                shuku_metadata::Error::NotFound
                | shuku_metadata::Error::Uncertain { .. }
                | shuku_metadata::Error::Xml(_)
                | shuku_metadata::Error::XmlEncoding => StatusCode::UNPROCESSABLE_ENTITY,
                shuku_metadata::Error::GalleryUrl(_) | shuku_metadata::Error::Regex(_) => {
                    StatusCode::BAD_REQUEST
                }
                shuku_metadata::Error::Banned | shuku_metadata::Error::Throttled => {
                    StatusCode::SERVICE_UNAVAILABLE
                }
                shuku_metadata::Error::Translation(_) => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::BAD_GATEWAY,
            },
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        if status.is_server_error() {
            tracing::error!(error = %self, "请求失败");
        }
        let body = match &self {
            Self::Metadata(shuku_metadata::Error::Uncertain {
                reason, candidates, ..
            }) if !candidates.is_empty() => json!({
                "error": reason,
                "candidates": candidates,
            }),
            _ => json!({"error": self.to_string()}),
        };
        (status, Json(body)).into_response()
    }
}

/// 缓存无状态的 `/api/*` 路由表。
fn cached_api_routes(app: &App) -> Router<App> {
    static ROUTES: OnceLock<Router<App>> = OnceLock::new();
    ROUTES
        .get_or_init(|| {
            Router::new()
                .route("/api/info", get(crate::info::info))
                .route(
                    "/api/archives/check-duplicate",
                    axum::routing::post(crate::preflight::check),
                )
                .route(
                    "/api/archives/lookup",
                    axum::routing::post(crate::lookup::lookup),
                )
                .route(
                    "/api/archives/sources/batch",
                    axum::routing::post(crate::sources::batch_sources),
                )
                .route("/api/archives/files", get(crate::lookup::list_files))
                .route(
                    "/api/archives/version-preview",
                    axum::routing::post(crate::version_preview::preview),
                )
                .route("/api/search", get(search))
                .route("/api/facets", get(facets))
                .route("/api/tags", get(suggest_tags))
                .route("/api/recent", get(recent))
                .route("/api/reading/changes", get(reading_changes))
                .route("/api/random", get(random))
                .route("/api/series/{id}", get(series))
                .route("/api/archives/{id}/pages", get(pages))
                .route(
                    "/api/archives/{id}/metadata/18comic-preview",
                    get(crate::comic18::preview),
                )
                .route("/api/archives/{id}/similar", get(similar))
                .route("/api/archives/{id}/pages/{n}", get(crate::images::page))
                .route(
                    "/api/archives/{id}/pages/{n}/sha256",
                    get(crate::images::page_sha256),
                )
                .route(
                    "/api/archives/{id}/pages/{n}/thumbnail",
                    get(crate::images::page_thumbnail),
                )
                .route(
                    "/api/archives/{id}/thumbnail",
                    get(crate::images::thumbnail),
                )
                .route("/api/archives/{id}/file", get(crate::download::file))
                .route("/api/archives/{id}/progress", put(write_progress))
                .route("/api/archives/{id}/finished", put(write_finished))
                .merge(app.edit_router())
                .merge(app.editions_router())
                .merge(app.sources_router())
                .merge(app.categories_router())
                .merge(app.saved_tags_router())
                .merge(app.metadata_router())
                .merge(app.batch_router())
                .merge(app.auth_router())
                .merge(app.admin_router())
                .route("/api", any(|| async { Error::not_found() }))
                .route("/api/", any(|| async { Error::not_found() }))
                .route("/api/{*path}", any(|| async { Error::not_found() }))
                .method_not_allowed_fallback(|| async {
                    Error::Http {
                        status: StatusCode::METHOD_NOT_ALLOWED,
                        message: "不支持的请求方法".into(),
                    }
                })
        })
        .clone()
}

impl App {
    pub fn router(&self) -> Router {
        use tower_http::services::{ServeDir, ServeFile};
        let web = &self.0.config.web_dir;
        let shell =
            get_service(ServeFile::new(web.join("index.html"))).layer(axum::middleware::from_fn(
                |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
                    req.headers_mut().remove(header::IF_MODIFIED_SINCE);
                    let mut resp = next.run(req).await;
                    resp.headers_mut().insert(
                        header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    );
                    resp
                },
            ));
        cached_api_routes(self)
            .route_service("/", shell.clone())
            .route_service("/index.html", shell.clone())
            .nest_service("/_app/immutable", ServeDir::new(web.join("_app/immutable")))
            .fallback_service(ServeDir::new(web).fallback(shell))
            .layer(axum::middleware::from_fn_with_state(
                self.clone(),
                crate::copies::redirect_old_link,
            ))
            .layer(axum::middleware::from_fn_with_state(
                self.clone(),
                crate::auth::authenticate,
            ))
            .layer(axum::middleware::from_fn_with_state(
                self.clone(),
                crate::hosts::check_host,
            ))
            .with_state(self.clone())
    }
}

#[derive(Deserialize)]
struct ProgressInput {
    page: u32,
    client_time: i64,
    last_page_time: Option<i64>,
}

async fn write_progress(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidJson(b): ValidJson<ProgressInput>,
) -> Result<Json<Value>> {
    let (reply, outcome) = tokio::sync::oneshot::channel();
    app.blocking(move |app| {
        app.enqueue(db::Request::Progress(db::ProgressRequest {
            id,
            page: b.page,
            client_time: b.client_time,
            last_page_time: b.last_page_time,
            reply,
        }))
    })
    .await?;
    let out = outcome.await.map_err(|_| db::queue_stopped())??;
    Ok(Json(
        json!({"accepted": out.accepted, "progress": progress_view(out.progress.as_ref())}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishedInput {
    finished: bool,
}

async fn write_finished(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidJson(b): ValidJson<FinishedInput>,
) -> Result<Json<Value>> {
    app.blocking(move |app| {
        let progress = app
            .0
            .snapshots
            .write_progress(&app.0.database, |w, updates| {
                let id = w.progress_archive_id(id)?;
                updates.set_finished(w, id, b.finished)
            })?;
        Ok(Json(json!({"progress": progress_view(progress.as_ref())})))
    })
    .await
}

#[derive(Default, Deserialize)]
struct SearchParams {
    #[serde(default)]
    q: String,
    category: Option<i64>,
    #[serde(default)]
    filter: String,
    sort: Option<String>,
    order: Option<String>,
    after: Option<i64>,
    offset: Option<usize>,
    limit: Option<usize>,
    group: Option<String>,
    group_editions: Option<bool>,
    #[serde(default)]
    include_files: bool,
}

#[derive(Default, Deserialize)]
struct RecentParams {
    limit: Option<usize>,
    group: Option<String>,
    group_editions: Option<bool>,
}

fn parse_group(group: Option<&str>) -> Result<bool> {
    match group {
        None | Some("") => Ok(false),
        Some("series") => Ok(true),
        Some(g) => Err(Error::bad_request(format!("不支持的 group：{g}"))),
    }
}

#[derive(Default, Deserialize)]
struct ScopeParams {
    #[serde(default)]
    q: String,
    category: Option<i64>,
    #[serde(default)]
    filter: String,
    limit: Option<usize>,
}

fn exact_tags(pairs: Vec<(String, String)>) -> Vec<String> {
    pairs
        .into_iter()
        .filter(|(k, _)| k == "tag")
        .map(|(_, v)| v)
        .collect()
}

#[derive(Serialize)]
struct SearchResponse {
    reading_revision: i64,
    total: u64,
    next_after: Option<i64>,
    degraded: bool,
    items: Vec<SearchItem>,
}

#[derive(Serialize)]
struct SearchItem {
    #[serde(flatten)]
    item: ListItem,
    #[serde(flatten)]
    files: Option<shuku_store::FileSummary>,
}

async fn search(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<SearchParams>,
    ValidQuery(pairs): ValidQuery<Vec<(String, String)>>,
) -> Result<Json<SearchResponse>> {
    let tags = exact_tags(pairs);
    let limit = p.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(Error::bad_request("limit 必须在 1 到 200 之间"));
    }
    let (sort, reverse) = parse_sort(p.sort.as_deref(), p.order.as_deref())?;
    let filters = parse_filters(&p.filter)?;
    let collapse_series = parse_group(p.group.as_deref())?;
    let collapse_editions = p.group_editions.unwrap_or(true);
    app.blocking(move |app| {
        let snap = app.snapshot();
        let (mut query, degraded) = build_query(&snap, &p.q, p.category, &filters, &tags)?;
        query.sort = sort;
        query.reverse = reverse;
        query.after = p.after;
        query.offset = p.offset.unwrap_or(0);
        query.limit = limit;
        query.collapse_series = collapse_series;
        query.collapse_editions = collapse_editions;
        let res = snap.index.search(&query).map_err(Error::bad_request)?;
        let mut files = if p.include_files && !res.ids.is_empty() {
            Some(app.reader()?.file_summaries(&res.ids)?)
        } else {
            None
        };
        let items = res
            .ids
            .iter()
            .filter_map(|&id| snap.item(id))
            .map(|item| {
                let key = (item.archive.id, item.archive.image_revision);
                let mut view = list_item(&snap, &item);
                if collapse_series {
                    view.resume = snap
                        .series_resume_item(&item)
                        .map(|next| resume_view(&next));
                }
                SearchItem {
                    item: view,
                    files: files.as_mut().and_then(|map| map.remove(&key)),
                }
            })
            .collect();
        Ok(Json(SearchResponse {
            reading_revision: snap.reading_revision,
            total: res.total,
            next_after: res.next_after,
            degraded,
            items,
        }))
    })
    .await
}

fn parse_sort(sort: Option<&str>, order: Option<&str>) -> Result<(Sort, bool)> {
    let sort = match sort {
        None | Some("title") => Sort::Title,
        Some("date") => Sort::DateAddedNewest,
        Some("pages") => Sort::Pages,
        Some(other) => match other.strip_prefix("ns:") {
            Some(ns) if !ns.trim().is_empty() => Sort::Namespace(ns.trim().to_owned()),
            _ => {
                return Err(Error::bad_request(
                    "sort 必须是 title、date、pages 或 ns:<命名空间>",
                ));
            }
        },
    };
    let desc = sort == Sort::DateAddedNewest;
    let reverse = match order {
        None => false,
        Some("asc") => desc,
        Some("desc") => !desc,
        Some(_) => return Err(Error::bad_request("order 必须是 asc 或 desc")),
    };
    Ok((sort, reverse))
}

async fn random(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<ScopeParams>,
    ValidQuery(pairs): ValidQuery<Vec<(String, String)>>,
) -> Result<Json<Value>> {
    let (filters, tags) = (parse_filters(&p.filter)?, exact_tags(pairs));
    let seed = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), 0);
    app.blocking(move |app| {
        let snap = app.snapshot();
        let (query, _) = build_query(&snap, &p.q, p.category, &filters, &tags)?;
        let id = snap
            .index
            .random(&query, seed)
            .ok_or_else(Error::not_found)?;
        Ok(Json(json!({ "id": id })))
    })
    .await
}

async fn recent(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<RecentParams>,
) -> Result<Json<Value>> {
    let limit = list_limit(p.limit, 20)?;
    let collapse_series = parse_group(p.group.as_deref())?;
    let collapse_editions = p.group_editions.unwrap_or(true);
    app.blocking(move |app| {
        let snap = app.snapshot();
        let items: Vec<_> = snap
            .recently_read(limit, collapse_series, collapse_editions)
            .iter()
            .map(|item| {
                let mut view = list_item(&snap, item);
                if collapse_series
                    && let Some(next_id) = item.series_resume_id()
                    && let Some(next) = snap.item(next_id)
                {
                    view.resume = Some(resume_view(&next));
                }
                view
            })
            .collect();
        Ok(Json(
            json!({ "items": items, "reading_revision": snap.reading_revision }),
        ))
    })
    .await
}

#[derive(Deserialize)]
struct ReadingCursor {
    since: i64,
}

/// 可见的书库页一次只等一个版本，超时不返回书库内容。
async fn reading_changes(
    State(app): State<App>,
    ValidQuery(cursor): ValidQuery<ReadingCursor>,
) -> Response {
    let headers = [(header::CACHE_CONTROL, "no-store")];
    let Some(snapshot) = app.0.snapshots.wait_for_change(cursor.since).await else {
        return (StatusCode::NO_CONTENT, headers).into_response();
    };
    let patch = snapshot
        .reading_patch(cursor.since)
        .map(|(patch, progress)| {
            let mut value = json!({"id":patch.id, "progress":progress_view(Some(progress))});
            if patch.filters_changed {
                value["filters_changed"] = Value::Bool(true);
            }
            value
        });
    (
        headers,
        Json(json!({"reading_revision": snapshot.reading_revision, "patch": patch})),
    )
        .into_response()
}

fn restrict_to_category(
    snap: &crate::snapshot::Snapshot,
    query: &mut shuku_index::Query,
    id: i64,
) -> Result<bool> {
    let cat = snap
        .categories()
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| Error::bad_request(format!("分类 {id} 不存在")))?;
    Ok(crate::snapshot::apply_category_query(
        snap.progress_sets(),
        query,
        cat,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter {
    New,
    Untagged,
    MissingSource,
    Unread,
    Reading,
    Finished,
    Unfinished,
}

pub(crate) fn parse_filters(raw: &str) -> Result<Vec<Filter>> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s {
            "new" => Ok(Filter::New),
            "untagged" => Ok(Filter::Untagged),
            "missing_source" => Ok(Filter::MissingSource),
            "unread" => Ok(Filter::Unread),
            "reading" => Ok(Filter::Reading),
            "finished" => Ok(Filter::Finished),
            "unfinished" => Ok(Filter::Unfinished),
            _ => Err(Error::bad_request(format!(
                "filter 只能是 new、untagged、missing_source、unread、reading、finished、unfinished：{s}"
            ))),
        })
        .collect()
}

pub(crate) fn build_query(
    snap: &crate::snapshot::Snapshot,
    q: &str,
    category: Option<i64>,
    filters: &[Filter],
    tags: &[String],
) -> Result<(shuku_index::Query, bool)> {
    let parsed = shuku_index::parse_query(q).map_err(Error::bad_request)?;
    let (mut query, mut degraded) = (parsed.query, parsed.degraded);
    query.include.extend(
        tags.iter()
            .map(|t| shuku_index::Term::Tag(crate::saved_tags::normalize_tag(t))),
    );
    for cond in parsed.read {
        crate::snapshot::restrict_by_read(snap.progress_sets(), &mut query, cond);
    }
    if let Some(id) = category {
        degraded |= restrict_to_category(snap, &mut query, id)?;
    }
    let sets = snap.progress_sets();
    for filter in filters {
        use shuku_index::Term;
        match filter {
            Filter::New => {
                query.include.push(Term::New);
                query.exclude.push(Term::Archives(sets.read_ids()));
            }
            Filter::Untagged => query.include.push(Term::Untagged),
            Filter::MissingSource => query.include.push(Term::MissingSource),
            Filter::Unread => query.exclude.push(Term::Archives(sets.read_ids())),
            Filter::Reading => query.include.push(Term::Archives(sets.reading_ids())),
            Filter::Finished => query.include.push(Term::Archives(sets.finished_ids())),
            Filter::Unfinished => query.exclude.push(Term::Archives(sets.finished_ids())),
        }
    }
    Ok((query, degraded))
}

fn first_static(snap: &crate::snapshot::Snapshot, pred: impl Fn(&str) -> bool) -> Option<i64> {
    snap.categories()
        .iter()
        .filter(|c| c.search.is_empty() && pred(&c.name))
        .map(|c| c.id)
        .min()
}

pub(crate) fn bookmark_category(snap: &crate::snapshot::Snapshot) -> Option<i64> {
    first_static(snap, |n| {
        matches!(
            n.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
                .as_str(),
            "favorites" | "收藏"
        )
    })
}

pub(crate) fn duplicates_category(snap: &crate::snapshot::Snapshot) -> Option<i64> {
    first_static(snap, |n| n == "DuplicateArchives")
}

/// 书库页的分类按钮，直接使用快照预计算的各分类本数。
pub(crate) async fn categories(State(app): State<App>) -> Result<Json<Value>> {
    let snap = app.snapshot();
    let (bookmark, duplicates) = (bookmark_category(&snap), duplicates_category(&snap));
    let list: Vec<_> = snap
        .categories()
        .iter()
        .zip(snap.category_counts())
        .map(|(c, &count)| json!({
            "id": c.id, "name": c.name, "pinned": c.pinned, "dynamic": !c.search.is_empty(),
            "count": count, "bookmark": bookmark == Some(c.id), "duplicates": duplicates == Some(c.id),
        }))
        .collect();
    Ok(Json(
        json!({ "categories": list, "new_count": snap.progress_sets().new_count, "reading_revision": snap.reading_revision }),
    ))
}

#[derive(Serialize)]
pub(crate) struct ProgressView {
    page: u32,
    client_time: i64,
    finished: bool,
}

#[derive(Serialize)]
pub(crate) struct TagGroupView {
    pub(crate) namespace: String,
    pub(crate) values: Vec<String>,
}

pub(crate) struct VolumeNumber(pub(crate) f64);
impl Serialize for VolumeNumber {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        if self.0.fract() == 0.0 {
            s.serialize_u64(self.0 as u64)
        } else {
            s.serialize_f64(self.0)
        }
    }
}

#[derive(Serialize)]
struct SeriesSummary {
    id: i64,
    name: String,
    volume: VolumeNumber,
    volumes: usize,
    unit: Option<crate::series::SeriesUnit>,
}

#[derive(Serialize)]
struct ResumeView {
    id: i64,
    title: String,
    page_count: u32,
    progress: Option<ProgressView>,
    cover_url: String,
}

#[derive(Serialize)]
struct EditionGroupBadge {
    group_id: i64,
    count: usize,
    primary_id: i64,
    resume: Option<ResumeView>,
}

#[derive(Serialize)]
struct ListItem {
    categories: Vec<i64>,
    id: i64,
    title: String,
    page_count: u32,
    is_new: bool,
    progress: Option<ProgressView>,
    tags: Vec<TagGroupView>,
    cover_url: String,
    date_added: i64,
    source_url: Option<String>,
    series: Option<SeriesSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resume: Option<ResumeView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    editions: Option<EditionGroupBadge>,
}

fn resume_view(item: &crate::snapshot::Item<'_>) -> ResumeView {
    ResumeView {
        id: item.archive.id,
        title: item.archive.title.clone(),
        page_count: item.archive.page_count,
        progress: progress_view(item.progress),
        cover_url: crate::images::cover_url(
            item.archive.id,
            &item.archive.quick_hash,
            item.archive.image_revision,
        ),
    }
}

fn list_items(snap: &crate::snapshot::Snapshot, ids: &[i64]) -> Vec<ListItem> {
    ids.iter()
        .filter_map(|id| snap.item(*id))
        .map(|i| list_item(snap, &i))
        .collect()
}

fn list_item(snap: &crate::snapshot::Snapshot, item: &crate::snapshot::Item<'_>) -> ListItem {
    let id = item.archive.id;
    let mut categories: Vec<i64> = snap
        .categories()
        .iter()
        .filter(|c| c.search.is_empty() && c.archives.binary_search(&id).is_ok())
        .map(|c| c.id)
        .collect();
    categories.sort_unstable();
    ListItem {
        categories,
        id,
        title: item.archive.title.clone(),
        page_count: item.archive.page_count,
        is_new: item.archive.is_new,
        progress: progress_view(item.progress),
        tags: tag_groups(item.tags()),
        cover_url: crate::images::cover_url(
            id,
            &item.archive.quick_hash,
            item.archive.image_revision,
        ),
        date_added: item.archive.date_added,
        source_url: item.archive.source_url.clone(),
        series: item
            .series
            .zip(item.archive.series)
            .map(|(s, (_, vol))| SeriesSummary {
                id: s.id,
                name: s.name.clone(),
                volume: VolumeNumber(vol),
                volumes: s.volumes.len(),
                unit: item.series_unit,
            }),
        resume: None,
        editions: snap.edition_group_of(id).map(|g| EditionGroupBadge {
            group_id: g.id,
            count: g.members.len(),
            primary_id: g.primary_id,
            resume: snap.edition_resume_item(g).map(|next| resume_view(&next)),
        }),
    }
}

async fn series(State(app): State<App>, ValidPath(id): ValidPath<i64>) -> Result<Json<Value>> {
    app.blocking(move |app| {
        let snap = app.snapshot();
        let (s, unit) = snap.series_with_unit(id).ok_or_else(|| Error::Http {
            status: StatusCode::NOT_FOUND,
            message: format!("系列 {id} 不存在"),
        })?;
        Ok(Json(
            json!({"id": s.id, "name": s.name, "unit": unit, "items": list_items(&snap, &s.volumes)}),
        ))
    })
    .await
}

async fn similar(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidQuery(p): ValidQuery<ScopeParams>,
) -> Result<Json<Value>> {
    let limit = list_limit(p.limit, 12)?;
    app.blocking(move |app| {
        let snap = app.snapshot();
        let ids = snap.index.similar(id, limit);
        Ok(Json(json!({ "items": list_items(&snap, &ids) })))
    })
    .await
}

async fn facets(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<ScopeParams>,
) -> Result<Json<Value>> {
    let (limit, filters) = (list_limit(p.limit, 20)?, parse_filters(&p.filter)?);
    app.blocking(move |app| {
        let snap = app.snapshot();
        let (query, _) = build_query(&snap, &p.q, p.category, &filters, &[])?;
        Ok(Json(tag_counts(snap.index.facets(&query, limit))))
    })
    .await
}

#[derive(Deserialize)]
struct SuggestParams {
    prefix: String,
    limit: Option<usize>,
}

async fn suggest_tags(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<SuggestParams>,
) -> Result<Json<Value>> {
    let limit = list_limit(p.limit, 10)?;
    Ok(Json(tag_counts(
        app.snapshot().index.suggest_tags(&p.prefix, limit),
    )))
}

/// 最近阅读、推荐、标签统计和补全的共同上限；快照只保留这么多条最近阅读。
pub(crate) const LIST_LIMIT: usize = 100;

fn list_limit(limit: Option<usize>, default: usize) -> Result<usize> {
    let limit = limit.unwrap_or(default);
    if !(1..=LIST_LIMIT).contains(&limit) {
        return Err(Error::bad_request(format!(
            "limit 必须在 1 到 {LIST_LIMIT} 之间"
        )));
    }
    Ok(limit)
}

fn tag_counts(tags: Vec<TagCount>) -> Value {
    let tags: Vec<_> = tags
        .into_iter()
        .map(|t| json!({"tag": t.tag, "count": t.count}))
        .collect();
    json!({"tags": tags})
}

pub(crate) async fn detail(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
) -> Result<Json<Value>> {
    app.blocking(move |app| detail_json(&app, id).map(Json))
        .await
}

pub(crate) fn detail_json(app: &App, id: i64) -> Result<Value> {
    let reader = app.reader()?;
    let archive = require_archive(&reader, id)?;
    let categories = reader.archive_categories(id)?;
    let source_snapshot = match reader.archive_source_snapshot(id)? {
        shuku_store::ArchiveSourceState::Found(s) => Some(*s),
        _ => None,
    };
    let snap = app.snapshot();
    let editions = reader
        .archive_edition_group(id)?
        .map(|g| crate::editions::hydrate_edition_group(app, g));
    let series = reader.archive_series(id)?.map(|s| {
        let pos = s.volumes.iter().position(|&v| v == id);
        let at = |d: isize| {
            pos.and_then(|p| p.checked_add_signed(d))
                .and_then(|p| s.volumes.get(p))
        };
        json!({
            "id": s.id,
            "name": s.name,
            "previous": at(-1),
            "next": at(1),
            "unit": snap.series_unit(s.id),
        })
    });
    let resolved = app.source_file(&archive);
    let (source, _) = resolved
        .as_ref()
        .copied()
        .unwrap_or((&archive.metadata.path, archive.metadata.mtime));
    let path = app.0.config.content_dir.join(source);
    let missing = (archive.missing && (archive.copies.is_empty() || resolved.is_err()))
        || matches!(crate::files::path_missing(&path), Ok(true));
    let paths: Vec<_> = archive
        .file_paths()
        .map(|(name, ..)| {
            let p = app.0.config.content_dir.join(name);
            json!({"path": name, "missing": matches!(crate::files::path_missing(&p), Ok(true)), "deletable": crate::files::can_delete(&p)})
        })
        .collect();
    let (
        rescan_required,
        source_version,
        source_placeholder,
        primary_source_id,
        source_conflict,
        conflict_reasons,
        source_records,
    ) = match source_snapshot {
        Some(s) => (
            s.rescan_required,
            s.source_version,
            s.source_placeholder,
            s.primary_source_id,
            s.source_conflict,
            s.conflict_reasons,
            s.sources,
        ),
        None => (
            false,
            0,
            shuku_store::placeholder_source(archive.metadata.source_url.as_deref()),
            None,
            false,
            Vec::new(),
            Vec::new(),
        ),
    };
    Ok(json!({
        "id": archive.id, "title": archive.metadata.title, "summary": archive.metadata.summary,
        "page_count": archive.page_count, "is_new": archive.metadata.is_new,
        "date_added": archive.metadata.date_added, "source_url": archive.metadata.source_url,
        "image_revision": archive.image_revision,
        "rescan_required": rescan_required,
        "source_version": source_version,
        "source_placeholder": source_placeholder,
        "primary_source_id": primary_source_id,
        "source_conflict": source_conflict,
        "conflict_reasons": conflict_reasons,
        "source_records": source_records,
        "file_size": archive.metadata.file_size, "path": source, "files": paths,
        "missing": missing, "deletable": crate::files::can_delete(&path),
        "progress": progress_view(archive.progress.as_ref()), "tags": tag_groups(&archive.tags),
        "categories": categories,
        "cover_url": crate::images::cover_url(id, &archive.metadata.quick_hash, archive.image_revision),
        "series": series,
        "editions": editions,
    }))
}

async fn pages(State(app): State<App>, ValidPath(id): ValidPath<i64>) -> Result<Json<Value>> {
    app.blocking(move |app| {
        let (archive, pages) = app
            .reader()?
            .archive_with_pages(id)?
            .ok_or_else(Error::not_found)?;
        let version = crate::images::version(&archive.metadata.quick_hash, archive.image_revision);
        let webtoon = app.settings().server.detect_webtoons
            && crate::webtoon::looks_like_webtoon(pages.iter().map(|p| (p.width, p.height)));
        let pages: Vec<_> = pages
            .into_iter()
            .enumerate()
            .map(|(n, p)| {
                let broken = p.width == 0;
                let animated = !broken && p.animated;
                let (width, height) = if broken {
                    (1000, 1414)
                } else {
                    (p.width, p.height)
                };
                json!({
                    "width": width, "height": height, "broken": broken, "animated": animated, "size": p.size,
                    "url": format!("/api/archives/{id}/pages/{n}?v={version}"),
                    "thumbnail_url": format!("/api/archives/{id}/pages/{n}/thumbnail?v={version}"),
                })
            })
            .collect();
        Ok(Json(json!({"pages": pages, "webtoon": webtoon})))
    })
    .await
}

pub(crate) fn require_archive(reader: &shuku_store::Reader, id: i64) -> Result<Archive> {
    reader.archive(id)?.ok_or_else(Error::not_found)
}

pub(crate) fn tag_groups<'a>(tags: impl IntoIterator<Item = &'a Tag>) -> Vec<TagGroupView> {
    let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for tag in tags {
        groups
            .entry(&tag.namespace)
            .or_default()
            .push(tag.value.clone());
    }
    groups
        .into_iter()
        .map(|(ns, values)| TagGroupView {
            namespace: ns.to_owned(),
            values,
        })
        .collect()
}

pub(crate) fn progress_view(value: Option<&Progress>) -> Option<ProgressView> {
    value.map(|v| ProgressView {
        page: v.page,
        client_time: v.client_time,
        finished: v.finished,
    })
}
