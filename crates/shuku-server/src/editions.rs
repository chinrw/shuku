//! HTTP endpoints for parallel edition groups (`/api/editions`).

use std::collections::HashMap;

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shuku_store::{
    CreateEditionGroupOutcome, EditionGroupRecord, NearVersionMemberRev, extract_languages,
};

use crate::{
    App, Error, Result, ValidJson, ValidPath,
    api::{ProgressView, progress_view},
};

#[derive(Serialize)]
pub(crate) struct EditionMemberView {
    pub(crate) id: i64,
    pub(crate) title: String,
    pub(crate) label: String,
    pub(crate) sort_order: i64,
    pub(crate) is_primary: bool,
    pub(crate) page_count: u32,
    pub(crate) file_size: u64,
    pub(crate) cover_url: String,
    pub(crate) image_revision: i64,
    pub(crate) missing: bool,
    pub(crate) deletable: bool,
    pub(crate) progress: Option<ProgressView>,
    pub(crate) languages: Vec<String>,
    pub(crate) categories: Vec<i64>,
    pub(crate) source_url: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct EditionGroupDetailView {
    pub(crate) group_id: i64,
    pub(crate) primary_id: i64,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) members: Vec<EditionMemberView>,
}

pub(crate) fn hydrate_edition_group(
    app: &App,
    record: EditionGroupRecord,
) -> EditionGroupDetailView {
    let primary_id = record.primary_id;
    let members = record
        .members
        .into_iter()
        .map(|member| {
            let archive = member.archive;
            let resolved = app.source_file(&archive);
            let (source, _) = resolved
                .as_ref()
                .copied()
                .unwrap_or((&archive.metadata.path, archive.metadata.mtime));
            let path = app.0.config.content_dir.join(source);
            let missing = (archive.missing && (archive.copies.is_empty() || resolved.is_err()))
                || matches!(crate::files::path_missing(&path), Ok(true));
            let deletable = crate::files::can_delete(&path);
            let languages = extract_languages(&archive.tags, &archive.metadata.title);
            let cover_url = crate::images::cover_url(
                archive.id,
                &archive.metadata.quick_hash,
                archive.image_revision,
            );
            EditionMemberView {
                id: archive.id,
                title: archive.metadata.title,
                label: member.label,
                sort_order: member.sort_order,
                is_primary: archive.id == primary_id,
                page_count: archive.page_count,
                file_size: archive.metadata.file_size,
                cover_url,
                image_revision: archive.image_revision,
                missing,
                deletable,
                progress: progress_view(archive.progress.as_ref()),
                languages,
                categories: member.categories,
                source_url: archive.metadata.source_url,
            }
        })
        .collect();
    EditionGroupDetailView {
        group_id: record.group_id,
        primary_id,
        created_at: record.created_at,
        updated_at: record.updated_at,
        members,
    }
}

impl App {
    pub(crate) fn editions_router(&self) -> Router<App> {
        Router::new()
            .route("/api/editions", post(create_or_merge))
            .route(
                "/api/editions/{id}",
                get(get_group).patch(update_group).delete(dissolve_group),
            )
            .layer(axum::middleware::from_fn(crate::admin::same_origin))
    }

    fn refresh_editions_or_mark_dirty(&self) {
        if let Err(error) = self.refresh_editions() {
            tracing::error!(%error, "failed to refresh edition group snapshot, scheduling rebuild");
            self.listing_changed();
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateEditionRequest {
    archive_ids: Vec<i64>,
    #[serde(default)]
    primary_id: Option<i64>,
    #[serde(default)]
    labels: HashMap<i64, String>,
    #[serde(default)]
    expected_revisions: Option<Vec<NearVersionMemberRev>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateEditionRequest {
    #[serde(default)]
    primary_id: Option<i64>,
    #[serde(default)]
    add_archive_ids: Vec<i64>,
    #[serde(default)]
    remove_archive_ids: Vec<i64>,
    #[serde(default)]
    labels: HashMap<i64, String>,
}

async fn get_group(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
) -> Result<Json<EditionGroupDetailView>> {
    app.blocking(move |app| {
        let record = app
            .reader()?
            .edition_group(id)?
            .ok_or_else(Error::not_found)?;
        Ok(Json(hydrate_edition_group(&app, record)))
    })
    .await
}

async fn create_or_merge(
    State(app): State<App>,
    ValidJson(body): ValidJson<CreateEditionRequest>,
) -> Result<(StatusCode, Json<Value>)> {
    app.blocking(move |app| {
        let outcome = app.write(|w| {
            Ok(w.create_or_merge_edition_group(
                &body.archive_ids,
                body.primary_id,
                &body.labels,
                body.expected_revisions.as_deref(),
            )?)
        })?;
        match outcome {
            CreateEditionGroupOutcome::Conflict { live_members } => {
                let data_version = app.db_version()?;
                Ok((
                    StatusCode::CONFLICT,
                    Json(json!({
                        "error": "archive image revisions changed; refresh before retrying",
                        "live_members": live_members,
                        "data_version": data_version,
                    })),
                ))
            }
            CreateEditionGroupOutcome::Saved(record) => {
                app.refresh_editions_or_mark_dirty();
                let data_version = app.db_version()?;
                let group = hydrate_edition_group(&app, record);
                Ok((
                    StatusCode::OK,
                    Json(json!({
                        "group": group,
                        "data_version": data_version,
                    })),
                ))
            }
        }
    })
    .await
}

async fn update_group(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
    ValidJson(body): ValidJson<UpdateEditionRequest>,
) -> Result<Json<Value>> {
    app.blocking(move |app| {
        let outcome = app.write(|w| {
            Ok(w.update_edition_group(
                id,
                body.primary_id,
                &body.add_archive_ids,
                &body.remove_archive_ids,
                &body.labels,
            )?)
        })?;
        app.refresh_editions_or_mark_dirty();
        let data_version = app.db_version()?;
        let group = outcome.group.map(|g| hydrate_edition_group(&app, g));
        Ok(Json(json!({
            "dissolved": outcome.dissolved,
            "group": group,
            "data_version": data_version,
        })))
    })
    .await
}

async fn dissolve_group(
    State(app): State<App>,
    ValidPath(id): ValidPath<i64>,
) -> Result<Json<Value>> {
    app.blocking(move |app| {
        let deleted = app.write(|w| Ok(w.dissolve_edition_group(id)?))?;
        if deleted {
            app.refresh_editions_or_mark_dirty();
        }
        let data_version = app.db_version()?;
        Ok(Json(json!({
            "deleted": deleted,
            "data_version": data_version,
        })))
    })
    .await
}
