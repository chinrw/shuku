//! 在线来源的后台队列。每个来源一条队列、一个后台任务、各自限速。

use super::Provider;
use crate::{App, Error, now_ms};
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

    async fn process_queued(&self, provider: Provider, id: i64, version: i64) {
        let generation = self.queue_status(provider, |s| {
            s.current = Some(id);
            s.generation
        });
        let name = provider.as_str();
        let result = match self.run_network(provider, id, None).await {
            Ok(found) => {
                // 联网结束后重读 review 设置，并按 `(id, provider, version)` 原子条件出队并落盘，
                // 清空再入队时旧在途任务绝不消费新条目或写入旧结果。
                self.blocking(move |app| {
                    let review = app.metadata_settings().review(provider);
                    let candidate_json = if review {
                        super::edit_from(found.clone(), false, false).validate()?;
                        Some(
                            serde_json::to_string(&found)
                                .map_err(|e| Error::Write(e.to_string()))?,
                        )
                    } else {
                        None
                    };
                    let (dequeued, applied) = app.write(|writer| {
                        if !writer.dequeue_metadata_version(id, name, version)? {
                            return Ok((false, false));
                        }
                        if let Some(json) = &candidate_json {
                            writer.archive(id)?.ok_or_else(Error::not_found)?;
                            writer.save_metadata_candidate(id, name, json, now_ms())?;
                            Ok((true, false))
                        } else {
                            super::apply_in(writer, id, found)?;
                            Ok((true, true))
                        }
                    })?;
                    if applied {
                        app.listing_changed();
                    }
                    Ok(dequeued)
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
