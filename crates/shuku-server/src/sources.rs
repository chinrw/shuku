//! Multi-source inspection, read-only diff preview, transactional human review,
//! and read-only migration/audit preview endpoints.

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde::Deserialize;
use shuku_store::{
    ArchiveSourceSnapshot, ArchiveSourceState, SourceMigrationPreview, SourceReviewAction,
    SourceReviewFilter, SourceReviewPage, SourceReviewResult,
};

use crate::{App, Error, Result, ValidJson, ValidPath, ValidQuery};

const DEFAULT_REVIEW_LIMIT: usize = 50;
const MAX_REVIEW_LIMIT: usize = 200;
const DEFAULT_MIGRATION_SAMPLES: usize = 50;
const MAX_MIGRATION_SAMPLES: usize = 200;

impl App {
    pub(crate) fn sources_router(&self) -> Router<App> {
        Router::new()
            .route("/api/archives/{id}/sources", get(get_archive_sources))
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
                "filter 必须是 needs_review、conflicts、placeholders、multi_source、confirmed 或 rejected",
            )
        })?,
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
        let mut page = app.reader()?.source_review_page(filter, p.after, limit)?;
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
