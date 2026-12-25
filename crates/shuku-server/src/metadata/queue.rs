//! 在线来源的后台队列。每个来源一条队列、一个后台任务、各自限速。

use super::{Provider, network::EH_PAUSE_AFTER_THROTTLES};
use crate::{App, Error, Result, now_ms};
use axum::http::StatusCode;
use std::{sync::atomic::Ordering, time::Duration};

const RETRY_DELAY: Duration = Duration::from_secs(10);
const MAX_QUOTA_SLEEP_MS: i64 = 60_000;
const EH_THROTTLE_PAUSE_MSG: &str =
    "E-Hentai 连续多次提示请求过快，已自动暂停队列以保护 IP；请稍后手动继续或调慢请求间隔";

impl App {
    pub(crate) fn metadata_queued(&self) {
        for p in Provider::NETWORK {
            self.wake_provider(p);
        }
        self.network().eh_pacer.notify.notify_waiters();
    }

    pub(crate) fn stop_metadata(&self) {
        for wake in self.0.metadata.network.wake.values() {
            wake.notify_waiters();
        }
        self.network().stop_notify.notify_waiters();
        self.network().eh_pacer.notify.notify_waiters();
    }

    fn wake_provider(&self, provider: Provider) {
        if let Some(wake) = self.0.metadata.network.wake.get(&provider) {
            wake.notify_one();
        }
    }

    /// 让暂停的来源继续，并推进单调代次使旧在途失败不再覆盖此次恢复。
    pub(crate) fn resume_metadata(&self, provider: Option<Provider>) {
        self.resume_metadata_with_backoff(provider, true);
    }

    pub(super) fn resume_metadata_with_backoff(
        &self,
        provider: Option<Provider>,
        reset_backoff: bool,
    ) {
        let eh_interval = Duration::from_secs(
            self.metadata_settings()
                .ehentai
                .rate_limit
                .request_interval_secs,
        );
        for each in Provider::NETWORK {
            if provider.is_none_or(|p| p == each) {
                let was_paused = self.queue_status(each, |s| {
                    let paused = s.paused.is_some();
                    s.generation = s.generation.wrapping_add(1);
                    s.paused = None;
                    paused
                });
                if each == Provider::Ehentai && (was_paused || reset_backoff) {
                    self.network().eh_pacer.on_resume(eh_interval);
                }
                self.wake_provider(each);
            }
        }
    }

    pub fn spawn_metadata_worker(&self) {
        for provider in Provider::NETWORK {
            let app = self.clone();
            tokio::spawn(async move { app.metadata_worker(provider).await });
        }
    }

    async fn metadata_worker(&self, provider: Provider) {
        let Some(wake) = self.0.metadata.network.wake.get(&provider) else {
            return;
        };
        let name = provider.as_str();
        loop {
            if self.0.stopping.load(Ordering::Relaxed) {
                return;
            }
            if self.queue_status(provider, |s| s.paused.is_some()) {
                wake.notified().await;
                continue;
            }
            match self
                .blocking(move |app| Ok(app.reader()?.next_queued_metadata_entry(name)?))
                .await
            {
                Ok(Some((id, version))) => {
                    if provider == Provider::Ehentai && self.wait_for_eh_quota(wake).await {
                        continue;
                    }
                    self.process_queued(provider, id, version).await;
                }
                Ok(None) => wake.notified().await,
                Err(error) => {
                    tracing::error!(provider = name, %error, "读元数据队列失败");
                    tokio::time::sleep(RETRY_DELAY).await;
                }
            }
        }
    }

    /// Wait without erroring when E-Hentai's rolling book quota is full.
    /// Returns `true` if the worker slept or should re-check state before dequeuing.
    async fn wait_for_eh_quota(&self, wake: &tokio::sync::Notify) -> bool {
        if self.eh_quota_status().reset_at.is_none() {
            return false;
        }
        let notified = wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.0.stopping.load(Ordering::Relaxed)
            || self.queue_status(Provider::Ehentai, |s| s.paused.is_some())
        {
            return true;
        }
        // Re-check after enabling `notified` so quota-widening settings updates never sleep past.
        let Some(reset_at) = self.eh_quota_status().reset_at else {
            return false;
        };
        let wait_ms = reset_at
            .saturating_sub(now_ms())
            .clamp(1, MAX_QUOTA_SLEEP_MS) as u64;
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
            _ = notified => {}
        }
        true
    }

    // 审核设置、队列版本和归档身份必须属于同一写事务。
    pub(super) fn finish_metadata_job(
        &self,
        provider: Provider,
        id: i64,
        version: i64,
        found: shuku_metadata::Metadata,
        needs_review: bool,
        match_info: Option<shuku_metadata::ehentai::MatchInfo>,
    ) -> Result<bool> {
        let name = provider.as_str();
        self.write_metadata(|writer, settings| {
            let Some(manual) = writer.take_metadata_job(id, name, version)? else {
                return Ok((false, false));
            };
            let archive = writer.archive(id)?.ok_or_else(Error::not_found)?;
            let existing_sources = writer.archive_sources(id)?;
            let needs_review = needs_review
                || network_apply_requires_review(
                    &archive,
                    &existing_sources,
                    found.source_url.as_deref(),
                );

            // Store as a candidate whenever review is enabled, inferred match confidence requires
            // manual review, an existing placeholder/conflict/rejection blocks silent source writes,
            // or a non-manual job targets an LRR archive.
            if settings.review(provider)
                || needs_review
                || (!manual && archive.metadata.lrr_id.is_some())
            {
                super::edit_from(found.clone(), false, false).validate()?;
                let stored = super::StoredCandidate {
                    metadata: found,
                    needs_review,
                    match_info,
                };
                let json =
                    serde_json::to_string(&stored).map_err(|e| Error::Write(e.to_string()))?;
                writer.save_metadata_candidate(id, name, &json, now_ms())?;
                Ok((true, false))
            } else {
                let (_, changed) = super::apply_in(writer, settings, &archive, provider, found)?;
                Ok((true, changed))
            }
        })
    }

    async fn process_queued(&self, provider: Provider, id: i64, version: i64) {
        let generation = self.queue_status(provider, |s| {
            s.current = Some(id);
            s.generation
        });
        let name = provider.as_str();
        let result = match self.run_network(provider, id, None).await {
            Ok(found) => {
                self.blocking(move |app| {
                    app.finish_metadata_job(
                        provider,
                        id,
                        version,
                        found.metadata,
                        found.needs_review,
                        found.match_info,
                    )
                })
                .await
            }
            Err(error) => Err(error),
        };
        if self.0.stopping.load(Ordering::Relaxed) {
            self.queue_status(provider, |s| s.current = None);
            return;
        }
        let quota_exceeded = matches!(
            &result,
            Err(Error::Http {
                status: StatusCode::TOO_MANY_REQUESTS,
                ..
            })
        );
        if quota_exceeded {
            self.queue_status(provider, |s| s.current = None);
            return;
        }
        let throttled = matches!(
            &result,
            Err(Error::Metadata(shuku_metadata::Error::Throttled))
        );
        let throttle_auto_pause =
            provider == Provider::Ehentai && self.eh_throttle_streak() >= EH_PAUSE_AFTER_THROTTLES;
        let paused = result.as_ref().is_err_and(stops_queue);
        let message = result.as_ref().err().map(ToString::to_string);
        match &message {
            Some(error) if paused => tracing::error!(id, provider = name, %error, "元数据队列暂停"),
            Some(error) if throttle_auto_pause => {
                tracing::error!(id, provider = name, %error, "E-Hentai 连续触发限速，自动暂停队列");
            }
            Some(error) => tracing::warn!(id, provider = name, %error, "元数据查找失败"),
            None if throttle_auto_pause => {
                tracing::warn!(
                    id,
                    provider = name,
                    "E-Hentai 连续收到慢速提示，自动暂停队列"
                );
            }
            None => {}
        }
        self.queue_status(provider, |s| {
            s.current = None;
            match &result {
                Ok(true) => {
                    s.done += 1;
                    if throttle_auto_pause && s.generation == generation {
                        s.paused = Some(EH_THROTTLE_PAUSE_MSG.into());
                    }
                }
                Ok(false) => {}
                Err(_) if throttled => {
                    s.last_error = message.clone();
                    if throttle_auto_pause && s.generation == generation {
                        s.paused = Some(EH_THROTTLE_PAUSE_MSG.into());
                    }
                }
                Err(_) if paused => {
                    if s.generation == generation {
                        s.paused = message.clone();
                    }
                }
                Err(_) => {
                    s.failed += 1;
                    s.last_error = message.clone();
                    if throttle_auto_pause && s.generation == generation {
                        s.paused = Some(EH_THROTTLE_PAUSE_MSG.into());
                    }
                }
            }
        });
        if result.is_err()
            && !paused
            && !throttled
            && let Err(error) = self
                .blocking(move |app| {
                    app.write(|w| Ok(w.dequeue_metadata_version(id, name, version)?))
                })
                .await
        {
            tracing::error!(id, provider = name, %error, "从元数据队列去掉归档失败");
            tokio::time::sleep(RETRY_DELAY).await;
        }
    }
}

pub(super) fn network_apply_requires_review(
    archive: &shuku_store::Archive,
    existing_sources: &[shuku_store::ArchiveSourceRecord],
    found_source_url: Option<&str>,
) -> bool {
    let raw_src = archive.metadata.source_url.as_deref();
    let has_placeholder = raw_src.is_some_and(shuku_store::is_placeholder_source);
    let has_conflict = !shuku_store::detect_source_record_conflicts(
        raw_src,
        archive.image_revision,
        existing_sources,
    )
    .is_empty();
    has_conflict
        || has_placeholder
        || source_requires_review(raw_src, existing_sources, found_source_url)
}

/// Returns `true` when an automatically fetched `found_source_url` must be held for human review:
/// - whenever it matches an already `rejected` or confirmed non-current (`other_translation` /
///   `revision_or_historical`) record on the archive, OR
/// - whenever the archive has no real non-placeholder `source_url` (so `found_source_url` would be
///   written) and the archive has a `nogalleryinehentai` placeholder or competing source record.
pub(super) fn source_requires_review(
    archive_source_url: Option<&str>,
    existing_sources: &[shuku_store::ArchiveSourceRecord],
    found_source_url: Option<&str>,
) -> bool {
    let found_norm = found_source_url.and_then(shuku_store::normalize_source_url);
    if found_norm
        .as_ref()
        .is_some_and(|n| super::matches_excluded_source(existing_sources, n))
    {
        return true;
    }
    let has_placeholder = archive_source_url.is_some_and(shuku_store::is_placeholder_source);
    let archive_has_real_source = archive_source_url
        .is_some_and(|u| !u.trim().is_empty() && !shuku_store::is_placeholder_source(u));
    let has_competing_source = found_norm.as_ref().is_some_and(|n| {
        existing_sources.iter().any(|s| {
            s.status != shuku_store::SourceStatus::Rejected
                && s.url.as_deref() != Some(n.canonical.as_str())
        })
    });
    found_source_url.is_some()
        && !archive_has_real_source
        && (has_placeholder || has_competing_source)
}

fn stops_queue(error: &Error) -> bool {
    use shuku_metadata::Error as M;
    match error {
        Error::Metadata(M::Banned | M::EmptyPage | M::Http(_)) => true,
        Error::Metadata(M::Status(s)) => matches!(s, 401 | 403) || *s >= 500,
        Error::Config(_) | Error::Lock => true,
        Error::Store(e) => !matches!(e, shuku_store::Error::ArchiveNotFound(_)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Config, lock,
        metadata::network::{NetworkFound, NetworkRunHook},
    };
    use axum::{body::Body, http::Request};
    use shuku_metadata::{Error as MetaErr, Metadata};
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };
    use tokio::sync::Notify;
    use tower::ServiceExt;

    async fn queue_test_app() -> (tempfile::TempDir, App, i64) {
        let root = tempfile::tempdir().unwrap();
        let content_dir = root.path().join("content");
        std::fs::create_dir(&content_dir).unwrap();
        let app = App::open(Config {
            content_dir,
            data_dir: root.path().join("data"),
            web_dir: root.path().join("web"),
            listen: "127.0.0.1:0".parse().unwrap(),
            upscale: None,
        })
        .await
        .unwrap();
        let id = app
            .write(|w| {
                Ok(w.save_archive(
                    None,
                    &shuku_store::ArchiveMetadata {
                        path: "q.cbz".into(),
                        title: "Initial".into(),
                        summary: String::new(),
                        file_size: 10,
                        mtime: 1,
                        quick_hash: "qq".into(),
                        content_hash: None,
                        date_added: 1,
                        source_url: None,
                        is_new: false,
                        lrr_id: None,
                    },
                    &[],
                )?)
            })
            .unwrap();
        (root, app, id)
    }

    async fn wait_until(msg: &str, mut cond: impl FnMut() -> bool) {
        let start = std::time::Instant::now();
        while !cond() {
            assert!(start.elapsed() < Duration::from_secs(5), "{msg}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn stops_queue_classifies_fatal_vs_nonfatal_errors() {
        assert!(stops_queue(&Error::Metadata(MetaErr::Banned)));
        assert!(stops_queue(&Error::Metadata(MetaErr::EmptyPage)));
        assert!(stops_queue(&Error::Metadata(MetaErr::Status(401))));
        assert!(stops_queue(&Error::Metadata(MetaErr::Status(403))));
        assert!(stops_queue(&Error::Metadata(MetaErr::Status(500))));
        assert!(stops_queue(&Error::Metadata(MetaErr::Status(503))));
        assert!(stops_queue(&Error::Config("bad db".into())));
        assert!(stops_queue(&Error::Lock));
        assert!(stops_queue(&Error::Store(shuku_store::Error::StaleCursor)));

        assert!(!stops_queue(&Error::Metadata(MetaErr::NotFound)));
        assert!(!stops_queue(&Error::Metadata(MetaErr::Throttled)));
        assert!(!stops_queue(&Error::Metadata(MetaErr::Status(404))));
        assert!(!stops_queue(&Error::Metadata(MetaErr::Status(400))));
        assert!(!stops_queue(&Error::Store(
            shuku_store::Error::ArchiveNotFound(1)
        )));
    }

    #[tokio::test]
    async fn worker_wakes_on_enqueue_pauses_on_fatal_and_resumes_cleanly() {
        let (_root, app, id) = queue_test_app().await;
        // Disable review for Bangumi so direct apply runs on worker completion.
        app.save_metadata_settings(&serde_json::json!({
            "bangumi": {"review": false}
        }))
        .unwrap();

        let scripted: Arc<Mutex<VecDeque<Result<NetworkFound>>>> =
            Arc::new(Mutex::new(VecDeque::from([
                // 1) Non-fatal NotFound -> increments failed and dequeues without pausing.
                Err(Error::Metadata(MetaErr::NotFound)),
                // 2) Fatal Banned -> pauses queue WITHOUT dequeuing the job.
                Err(Error::Metadata(MetaErr::Banned)),
                // 3) After resume -> succeeds and applies metadata!
                Ok(NetworkFound {
                    metadata: Metadata {
                        summary: Some("Synced summary".into()),
                        ..Metadata::default()
                    },
                    needs_review: false,
                    match_info: None,
                }),
            ])));
        let hook_replies = scripted.clone();
        let hook: NetworkRunHook = Arc::new(move |_, _, _| {
            let next = lock(&hook_replies)
                .pop_front()
                .expect("unexpected extra run_network call");
            Box::pin(async move { next })
        });
        *lock(&app.network().network_hook) = Some(hook);

        // INV-Q2: Spawn worker while queue is EMPTY so it sleeps on `wake.notified()`.
        app.spawn_metadata_worker();
        tokio::task::yield_now().await;

        // Enqueue job #1 (NotFound): sleeping worker must wake, fail, dequeue, and stay unpaused.
        app.write(|w| Ok(w.request_metadata(id, "bangumi")?))
            .unwrap();
        app.metadata_queued();
        wait_until("worker did not process non-fatal job", || {
            app.queue_status(Provider::Bangumi, |s| s.failed == 1 && s.current.is_none())
        })
        .await;
        assert!(app.queue_status(Provider::Bangumi, |s| s.paused.is_none()));
        assert!(
            app.reader()
                .unwrap()
                .next_queued_metadata_entry("bangumi")
                .unwrap()
                .is_none()
        );

        // INV-Q5: Enqueue job #2 (Banned): worker must pause AND keep job in SQLite queue.
        app.write(|w| Ok(w.request_metadata(id, "bangumi")?))
            .unwrap();
        app.metadata_queued();
        wait_until("worker did not pause on fatal error", || {
            app.queue_status(Provider::Bangumi, |s| {
                s.paused.is_some() && s.current.is_none()
            })
        })
        .await;
        assert_eq!(
            app.reader()
                .unwrap()
                .next_queued_metadata_entry("bangumi")
                .unwrap()
                .map(|(aid, _)| aid),
            Some(id),
            "fatal error must not dequeue job"
        );

        // INV-Q1: POST /api/admin/metadata/resume clears pause, wakes worker, and completes retained job.
        let resp = app
            .router()
            .oneshot(
                Request::post("/api/admin/metadata/resume")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provider":"bangumi"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        wait_until("resumed worker did not finish retained job", || {
            app.queue_status(Provider::Bangumi, |s| s.done == 1 && s.current.is_none())
        })
        .await;
        assert_eq!(
            app.reader()
                .unwrap()
                .archive(id)
                .unwrap()
                .unwrap()
                .metadata
                .summary,
            "Synced summary"
        );
        app.shutdown().await;
    }

    #[tokio::test]
    async fn resume_generation_fences_stale_in_flight_fatal_error() {
        // Dedicated isolated app without a background metadata_worker so `resume_metadata`
        // cannot race with a second worker picking up the same queued job.
        let (_root, app, id) = queue_test_app().await;
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let started_c = started.clone();
        let release_c = release.clone();
        *lock(&app.network().network_hook) = Some(Arc::new(move |_, _, _| {
            let started = started_c.clone();
            let release = release_c.clone();
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                Err(Error::Metadata(MetaErr::Banned))
            })
        }));

        app.write(|w| Ok(w.request_metadata(id, "bangumi")?))
            .unwrap();
        let version = app
            .reader()
            .unwrap()
            .next_queued_metadata_entry("bangumi")
            .unwrap()
            .unwrap()
            .1;
        let app_for_job = app.clone();
        let job = tokio::spawn(async move {
            app_for_job
                .process_queued(Provider::Bangumi, id, version)
                .await;
        });
        started.notified().await;
        let gen_before = app.queue_status(Provider::Bangumi, |s| s.generation);
        app.resume_metadata(Some(Provider::Bangumi));
        assert_eq!(
            app.queue_status(Provider::Bangumi, |s| s.generation),
            gen_before.wrapping_add(1)
        );
        release.notify_one();
        job.await.unwrap();
        assert!(
            app.queue_status(Provider::Bangumi, |s| s.paused.is_none()),
            "stale in-flight error must not re-pause after generation advanced"
        );
        app.shutdown().await;
    }

    #[tokio::test]
    async fn eh_consecutive_throttles_auto_pause_without_dequeuing() {
        let (_root, app, id) = queue_test_app().await;
        let pacer = app.network().eh_pacer.clone();
        *lock(&app.network().network_hook) = Some(Arc::new(move |_, _, _| {
            // Simulate E-Hentai pacer recording a throttle streak alongside Err(Throttled).
            let pacer = pacer.clone();
            Box::pin(async move {
                for _ in 0..EH_PAUSE_AFTER_THROTTLES {
                    pacer.record_throttle_for_test();
                }
                Err(Error::Metadata(MetaErr::Throttled))
            })
        }));

        app.write(|w| Ok(w.request_metadata(id, "ehentai")?))
            .unwrap();
        let version = app
            .reader()
            .unwrap()
            .next_queued_metadata_entry("ehentai")
            .unwrap()
            .unwrap()
            .1;
        app.process_queued(Provider::Ehentai, id, version).await;

        let paused_msg = app.queue_status(Provider::Ehentai, |s| s.paused.clone());
        assert_eq!(paused_msg.as_deref(), Some(EH_THROTTLE_PAUSE_MSG));
        assert_eq!(
            app.reader()
                .unwrap()
                .next_queued_metadata_entry("ehentai")
                .unwrap()
                .map(|(aid, _)| aid),
            Some(id),
            "throttled job must remain queued for retry after resume"
        );
        app.shutdown().await;
    }
}
