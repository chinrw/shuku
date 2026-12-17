//! 在线来源的后台队列。每个来源一条队列、一个后台任务、各自限速。

use super::Provider;
use crate::{App, Error, Result, now_ms};
use std::{sync::atomic::Ordering, time::Duration};

const RETRY_DELAY: Duration = Duration::from_secs(10);

impl App {
    pub(crate) fn metadata_queued(&self) {
        for p in Provider::NETWORK {
            self.wake_provider(p);
        }
    }

    fn wake_provider(&self, provider: Provider) {
        if let Some(wake) = self.0.metadata.network.wake.get(&provider) {
            wake.notify_one();
        }
    }

    /// 让暂停的来源继续，并推进单调代次使旧在途失败不再覆盖此次恢复。
    pub(crate) fn resume_metadata(&self, provider: Option<Provider>) {
        for each in Provider::NETWORK {
            if provider.is_none_or(|p| p == each) {
                self.queue_status(each, |s| {
                    s.generation = s.generation.wrapping_add(1);
                    s.paused = None;
                });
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
                Ok(Some((id, version))) => self.process_queued(provider, id, version).await,
                Ok(None) => wake.notified().await,
                Err(error) => {
                    tracing::error!(provider = name, %error, "读元数据队列失败");
                    tokio::time::sleep(RETRY_DELAY).await;
                }
            }
        }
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
            // Store as a candidate whenever review is enabled, inferred match confidence requires
            // manual review, or a non-manual job targets an LRR archive.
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
                let (_, changed) = super::apply_in(writer, settings, &archive, found)?;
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
        let throttled = matches!(
            &result,
            Err(Error::Metadata(shuku_metadata::Error::Throttled))
        );
        let paused = result.as_ref().is_err_and(stops_queue);
        let message = result.as_ref().err().map(ToString::to_string);
        match &message {
            Some(error) if paused => tracing::error!(id, provider = name, %error, "元数据队列暂停"),
            Some(error) => tracing::warn!(id, provider = name, %error, "元数据查找失败"),
            None => {}
        }
        self.queue_status(provider, |s| {
            s.current = None;
            match &result {
                Ok(true) => s.done += 1,
                Ok(false) => {}
                Err(_) if throttled => {}
                Err(_) if paused => {
                    if s.generation == generation {
                        s.paused = message.clone();
                    }
                }
                Err(_) => {
                    s.failed += 1;
                    s.last_error = message.clone();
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
