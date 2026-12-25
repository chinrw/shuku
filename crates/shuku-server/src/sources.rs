//! Multi-source inspection, single-archive audit context, batch source snapshots,
//! read-only diff preview, transactional human review, and read-only migration/audit preview.

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shuku_store::{
    ArchiveSourceAuditState, ArchiveSourceSnapshot, ArchiveSourceState, RelatedArchiveSummary,
    SOURCE_CONFLICT_REASONS, SourceBatchResult, SourceMigrationPreview, SourceReviewAction,
    SourceReviewFilter, SourceReviewPage, SourceReviewResult, SourceSite, parse_conflict_reason,
};

use crate::{
    App, Error, Result, ValidJson, ValidPath, ValidQuery,
    api::{TagGroupView, VolumeNumber, tag_groups},
    metadata::{EmbeddedMetadataAudit, format_candidate_for_audit, inspect_embedded_metadata},
    version_preview::extract_languages,
};

const DEFAULT_REVIEW_LIMIT: usize = 50;
const MAX_REVIEW_LIMIT: usize = 200;
const DEFAULT_MIGRATION_SAMPLES: usize = 50;
const MAX_MIGRATION_SAMPLES: usize = 200;
const MAX_BATCH_SOURCES: usize = 200;
const MAX_AUDIT_RELATED: usize = 24;

impl App {
    pub(crate) fn sources_router(&self) -> Router<App> {
        Router::new()
            .route("/api/archives/{id}/sources", get(get_archive_sources))
            .route(
                "/api/archives/{id}/sources/audit",
                get(get_archive_source_audit),
            )
            .route("/api/archives/{id}/sources/review", post(review_sources))
            .route("/api/admin/sources/review", get(list_source_reviews))
            .route(
                "/api/admin/sources/migration-preview",
                get(migration_preview),
            )
            .layer(axum::middleware::from_fn(crate::admin::same_origin))
    }
}

async fn get_archive_sources(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
) -> Result<Json<ArchiveSourceSnapshot>> {
    app.blocking(
        move |app| match app.reader()?.archive_source_snapshot(id)? {
            ArchiveSourceState::Found(snapshot) => Ok(Json(*snapshot)),
            // Returning 404 lets `redirect_old_link` middleware emit 307 Temporary Redirect for merged IDs.
            ArchiveSourceState::Redirected(_) | ArchiveSourceState::NotFound => {
                Err(Error::not_found())
            }
        },
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BatchSourcesRequest {
    ids: Vec<i64>,
}

pub(crate) async fn batch_sources(
    State(app): State<App>,
    ValidJson(body): ValidJson<BatchSourcesRequest>,
) -> Result<Json<SourceBatchResult>> {
    if body.ids.is_empty() || body.ids.len() > MAX_BATCH_SOURCES {
        return Err(Error::bad_request(format!(
            "ids 必须在 1 到 {MAX_BATCH_SOURCES} 条之间"
        )));
    }
    app.blocking(move |app| {
        let mut res = app.reader()?.archive_source_snapshots_batch(&body.ids)?;
        res.data_version = app.db_version()?;
        Ok(Json(res))
    })
    .await
}

#[derive(Default, Deserialize)]
struct AuditParams {
    include_embedded: Option<bool>,
}

#[derive(Serialize)]
struct AuditCategoryView {
    id: i64,
    name: String,
}

#[derive(Serialize)]
struct AuditSeriesView {
    id: i64,
    name: String,
    volume: Option<VolumeNumber>,
    previous: Option<i64>,
    next: Option<i64>,
    unit: Option<crate::series::SeriesUnit>,
}

#[derive(Serialize)]
struct AuditArchiveContext {
    summary: String,
    date_added: i64,
    is_new: bool,
    broken_pages: u32,
    copies: Vec<String>,
    quick_hash: String,
    content_hash: Option<String>,
    has_page_fingerprint: bool,
    image_version: String,
    cover_url: String,
    languages: Vec<String>,
    tags: Vec<TagGroupView>,
    categories: Vec<AuditCategoryView>,
    series: Option<AuditSeriesView>,
}

#[derive(Serialize)]
struct SourceAuditResponse {
    read_only: bool,
    data_version: i64,
    snapshot: ArchiveSourceSnapshot,
    archive: AuditArchiveContext,
    metadata_candidates: Vec<Value>,
    related_archives: Vec<RelatedArchiveSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    embedded: Option<EmbeddedMetadataAudit>,
}

async fn get_archive_source_audit(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidQuery(p): ValidQuery<AuditParams>,
) -> Result<Json<SourceAuditResponse>> {
    let include_embedded = p.include_embedded.unwrap_or(true);
    app.blocking(move |app| {
        let data = match app
            .reader()?
            .archive_source_audit_data(id, MAX_AUDIT_RELATED)?
        {
            ArchiveSourceAuditState::Found(data) => *data,
            // Returning 404 lets `redirect_old_link` middleware emit 307 Temporary Redirect for merged IDs.
            ArchiveSourceAuditState::Redirected(_) | ArchiveSourceAuditState::NotFound => {
                return Err(Error::not_found());
            }
        };
        let data_version = app.db_version()?;
        let image_version = crate::images::version(
            &data.archive.metadata.quick_hash,
            data.archive.image_revision,
        )
        .into_owned();
        let cover_url = crate::images::cover_url(
            data.archive.id,
            &data.archive.metadata.quick_hash,
            data.archive.image_revision,
        );
        let languages = extract_languages(&data.archive);
        let snap = app.snapshot();
        let series = data.series.map(|s| AuditSeriesView {
            id: s.id,
            name: s.name,
            volume: s.volume.map(VolumeNumber),
            previous: s.previous,
            next: s.next,
            unit: snap.series_unit(s.id),
        });
        let categories = data
            .categories
            .into_iter()
            .map(|(id, name)| AuditCategoryView { id, name })
            .collect();
        let metadata_candidates = data
            .metadata_candidates
            .iter()
            .map(format_candidate_for_audit)
            .collect::<Result<Vec<_>>>()?;
        let embedded = include_embedded.then(|| {
            inspect_embedded_metadata(&app, &data.archive, &data.pages, &data.snapshot.sources)
        });
        let copies = data
            .archive
            .copies
            .iter()
            .map(|(p, ..)| p.clone())
            .collect();
        let tags = tag_groups(&data.archive.tags);
        Ok(Json(SourceAuditResponse {
            read_only: true,
            data_version,
            snapshot: data.snapshot,
            archive: AuditArchiveContext {
                summary: data.archive.metadata.summary,
                date_added: data.archive.metadata.date_added,
                is_new: data.archive.metadata.is_new,
                broken_pages: data.broken_pages,
                copies,
                quick_hash: data.archive.metadata.quick_hash,
                content_hash: data.archive.metadata.content_hash,
                has_page_fingerprint: data.has_page_fingerprint,
                image_version,
                cover_url,
                languages,
                tags,
                categories,
                series,
            },
            metadata_candidates,
            related_archives: data.related_archives,
            embedded,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewSourcesRequest {
    expected_image_revision: i64,
    expected_source_version: i64,
    #[serde(default)]
    apply: bool,
    action: SourceReviewAction,
}

async fn review_sources(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidJson(body): ValidJson<ReviewSourcesRequest>,
) -> Result<Json<SourceReviewResult>> {
    if !body.apply {
        return app
            .blocking(move |app| {
                let res = app.reader()?.preview_source_review(
                    id,
                    body.expected_image_revision,
                    body.expected_source_version,
                    &body.action,
                )?;
                Ok(Json(res))
            })
            .await;
    }
    app.blocking(move |app| {
        let (result, source_url_changed) = app.write(|w| {
            Ok(w.apply_source_review(
                id,
                body.expected_image_revision,
                body.expected_source_version,
                &body.action,
            )?)
        })?;
        if source_url_changed {
            app.listing_changed();
        }
        Ok(Json(result))
    })
    .await
}

#[derive(Default, Deserialize)]
struct ReviewListParams {
    filter: Option<String>,
    site: Option<String>,
    conflict_reason: Option<String>,
    #[serde(default)]
    after: i64,
    limit: Option<usize>,
}

async fn list_source_reviews(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<ReviewListParams>,
) -> Result<Json<SourceReviewPage>> {
    let filter = match p.filter.as_deref() {
        None | Some("") => SourceReviewFilter::NeedsReview,
        Some(raw) => SourceReviewFilter::parse(raw).ok_or_else(|| {
            Error::bad_request(
                "filter 必须是 needs_review、conflicts、placeholders、multi_source、unverified、stale、confirmed 或 rejected",
            )
        })?,
    };
    let site = match p.site.as_deref() {
        None | Some("") => None,
        Some(raw) => Some(SourceSite::from_db(raw).ok_or_else(|| {
            Error::bad_request("site 必须是 ehentai、18comic、bangumi、anilist、nhentai 或 url")
        })?),
    };
    let conflict_reason = match p.conflict_reason.as_deref() {
        None | Some("") => None,
        Some(raw) => Some(parse_conflict_reason(raw).ok_or_else(|| {
            Error::bad_request(format!(
                "conflict_reason 必须是 {} 之一",
                SOURCE_CONFLICT_REASONS.join("、")
            ))
        })?),
    };
    if p.after < 0 {
        return Err(Error::bad_request("after 不能为负数"));
    }
    let limit = p.limit.unwrap_or(DEFAULT_REVIEW_LIMIT);
    if !(1..=MAX_REVIEW_LIMIT).contains(&limit) {
        return Err(Error::bad_request(format!(
            "limit 必须在 1 到 {MAX_REVIEW_LIMIT} 之间"
        )));
    }
    app.blocking(move |app| {
        let mut page = app.reader()?.source_review_page_filtered(
            filter,
            site,
            conflict_reason,
            p.after,
            limit,
        )?;
        page.data_version = app.db_version()?;
        Ok(Json(page))
    })
    .await
}

#[derive(Default, Deserialize)]
struct MigrationPreviewParams {
    limit: Option<usize>,
}

async fn migration_preview(
    State(app): State<App>,
    ValidQuery(p): ValidQuery<MigrationPreviewParams>,
) -> Result<Json<SourceMigrationPreview>> {
    let limit = p.limit.unwrap_or(DEFAULT_MIGRATION_SAMPLES);
    if limit > MAX_MIGRATION_SAMPLES {
        return Err(Error::bad_request(format!(
            "limit 不能超过 {MAX_MIGRATION_SAMPLES}"
        )));
    }
    app.blocking(move |app| {
        let mut preview = app.reader()?.source_migration_preview(limit)?;
        preview.data_version = app.db_version()?;
        Ok(Json(preview))
    })
    .await
}
