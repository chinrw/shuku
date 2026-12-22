//! 完整指纹相同的文件共用归档 ID。主路径仍在 archive，额外路径不另存页面清单。
use rusqlite::params;

use crate::{Archive, Reader, Result, Writer, exec, query_opt, query_vec};

impl Reader {
    pub fn books_with_copies(&self) -> Result<Vec<i64>> {
        query_vec(
            &self.connection,
            "SELECT DISTINCT archive_id FROM archive_copy",
            [],
            |r| r.get(0),
        )
    }

    pub fn redirected_archive(&self, old: i64) -> Result<Option<i64>> {
        query_opt(
            &self.connection,
            "SELECT archive_id FROM archive_redirect WHERE old_id=?1",
            [old],
            |r| r.get(0),
        )
    }

    /// 只在保留书仍是合并时的版本时，返回其 ID、共同的快速指纹和合并前后的图片代次。
    pub fn redirected_image(&self, old: i64) -> Result<Option<(i64, String, i64, i64)>> {
        query_opt(
            &self.connection,
            "SELECT a.id, a.quick_hash, r.old_image_revision, a.image_revision
             FROM archive_redirect r JOIN archive a ON a.id = r.archive_id
             WHERE r.old_id = ?1 AND r.target_image_revision = a.image_revision",
            [old],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    }

    /// 只把没有导入 LRR 资料的新记录归到更早的 ID；已有独立资料的书留给用户决定。
    pub fn automatic_copy_pairs(&self) -> Result<Vec<(i64, i64)>> {
        query_vec(
            &self.connection,
            "SELECT min(a.id), b.id FROM archive b JOIN archive a
             ON a.content_hash=b.content_hash AND a.id<b.id
             WHERE b.auto_copy=1 AND b.lrr_id IS NULL AND b.content_hash IS NOT NULL
             GROUP BY b.id ORDER BY b.id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }
}

impl Writer<'_> {
    /// 归并前已经打开的阅读器仍可能上报旧 ID。和进度写入放在同一个事务。
    pub fn progress_archive_id(&self, id: i64) -> Result<i64> {
        Ok(query_opt(
            self.connection,
            "SELECT archive_id FROM archive_redirect WHERE old_id=?1",
            [id],
            |r| r.get(0),
        )?
        .unwrap_or(id))
    }

    pub fn set_copy_stamp(&mut self, id: i64, stamp: Option<i64>) -> Result<()> {
        exec(
            self.connection,
            "UPDATE archive SET copy_stamp=?2 WHERE id=?1",
            params![id, stamp],
        )?;
        Ok(())
    }

    /// 删掉硬链接后的路径可能已升为主路径；只更新原记录，不能把已移除的路径重新插入。
    pub fn refresh_link_stamp(
        &mut self,
        id: i64,
        path: &str,
        old: Option<i64>,
        stamp: i64,
    ) -> Result<()> {
        let values = params![id, path, old, stamp];
        if exec(
            self.connection,
            "UPDATE archive SET copy_stamp=?4 WHERE id=?1 AND path=?2 AND copy_stamp IS ?3",
            values,
        )? == 0
        {
            exec(
                self.connection,
                "UPDATE archive_copy SET stamp=?4 WHERE archive_id=?1 AND path=?2 AND stamp IS ?3",
                values,
            )?;
        }
        Ok(())
    }

    pub fn allow_auto_copy(&mut self, id: i64) -> Result<()> {
        exec(
            self.connection,
            "UPDATE archive SET auto_copy=1 WHERE id=?1",
            [id],
        )?;
        Ok(())
    }

    pub fn remove_copy(&mut self, id: i64, path: &str) -> Result<()> {
        exec(
            self.connection,
            "DELETE FROM archive_copy WHERE archive_id=?1 AND path=?2",
            params![id, path],
        )?;
        Ok(())
    }

    pub fn record_copy(
        &mut self,
        id: i64,
        path: &str,
        mtime: i64,
        stamp: Option<i64>,
    ) -> Result<()> {
        exec(
            self.connection,
            "INSERT INTO archive_copy (archive_id, path, mtime, stamp) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(archive_id, path) DO UPDATE SET mtime=excluded.mtime, stamp=excluded.stamp",
            params![id, path, mtime, stamp],
        )?;
        Ok(())
    }

    pub fn set_primary_file(
        &mut self,
        id: i64,
        path: &str,
        mtime: i64,
        stamp: Option<i64>,
    ) -> Result<()> {
        self.remove_copy(id, path)?;
        exec(
            self.connection,
            "UPDATE archive SET path=?2,mtime=?3,copy_stamp=?4,missing=0 WHERE id=?1",
            params![id, path, mtime, stamp],
        )?;
        Ok(())
    }

    /// 调用方已经核对磁盘上的指纹。事务内再读元数据，保留核对期间提交的进度和编辑。
    pub fn merge_copy(
        &mut self,
        keep: i64,
        other: i64,
        hash: &str,
        target_stamp: Option<i64>,
        source_stamp: Option<i64>,
        automatic: bool,
    ) -> Result<bool> {
        let (Some(target), Some(source)) = (self.archive(keep)?, self.archive(other)?) else {
            return Ok(false);
        };
        // 核对磁盘指纹时，迁移工具可能已给这个候选写入独立的标题等资料。
        if (automatic && source.metadata.lrr_id.is_some())
            || keep == other
            || [&target, &source]
                .iter()
                .any(|a| a.metadata.content_hash.as_deref() != Some(hash))
        {
            return Ok(false);
        }
        for sql in [
            "INSERT INTO archive_tag (tag_id, archive_id)
             SELECT tag_id, ?1 FROM archive_tag WHERE archive_id=?2 ON CONFLICT DO NOTHING",
            "INSERT INTO category_archive (category_id, archive_id)
             SELECT category_id, ?1 FROM category_archive WHERE archive_id=?2 ON CONFLICT DO NOTHING",
            "INSERT INTO tankoubon_archive (tankoubon_id, archive_id, position)
             SELECT tankoubon_id, ?1, position FROM tankoubon_archive WHERE archive_id=?2 ON CONFLICT DO NOTHING",
            "INSERT INTO metadata_candidate (archive_id, provider, found, fetched_at)
             SELECT ?1, provider, found, fetched_at FROM metadata_candidate WHERE archive_id=?2
             ON CONFLICT(archive_id, provider) DO UPDATE SET
                 found=excluded.found, fetched_at=excluded.fetched_at
             WHERE excluded.fetched_at > metadata_candidate.fetched_at",
            "UPDATE archive_copy SET archive_id=?1 WHERE archive_id=?2",
        ] {
            exec(self.connection, sql, [keep, other])?;
        }
        // 压平合并链时只延续仍有效的图片映射；无效的保留书号跳转，不再恢复图片跳转。
        exec(
            self.connection,
            "UPDATE archive_redirect SET archive_id=?1,
                 target_image_revision=CASE WHEN target_image_revision=?3 THEN ?4 END
             WHERE archive_id=?2",
            params![keep, other, source.image_revision, target.image_revision],
        )?;
        // 相同文件可能由不同版本扫描，进度以保留的页面清单为界。
        if let Some(p) = source.progress
            && let Some(last) = target.page_count.checked_sub(1)
        {
            exec(
                self.connection,
                "INSERT INTO progress (archive_id, page, client_time, updated_at, finished)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(archive_id) DO UPDATE SET
                     page=CASE WHEN excluded.client_time > progress.client_time THEN excluded.page ELSE progress.page END,
                     client_time=max(progress.client_time, excluded.client_time),
                     updated_at=max(progress.updated_at, excluded.updated_at),
                     finished=max(progress.finished, excluded.finished)",
                params![keep, p.page.min(last), p.client_time, p.updated_at, p.finished || p.page > last],
            )?;
        }
        // 手动合并也可能把另一侧的 LRR 身份带给主书。先撤销旧自动任务，再转移明确请求。
        let imported = target.metadata.lrr_id.is_some() || source.metadata.lrr_id.is_some();
        if imported {
            self.cancel_auto_metadata(keep)?;
        }
        let queued_providers: Vec<(String, bool)> = query_vec(
            self.connection,
            "SELECT provider, manual FROM metadata_queue WHERE archive_id=?1 ORDER BY provider",
            [other],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        for (provider, manual) in queued_providers {
            if manual || !imported {
                self.enqueue_metadata(keep, &provider, manual)?;
            }
        }
        crate::source::transfer_sources_on_copy_merge(self.connection, keep, other)?;
        crate::editions::reconcile_edition_groups_on_copy_merge(self.connection, keep, other)?;
        exec(
            self.connection,
            "UPDATE archive AS a SET copy_stamp=?3, summary=coalesce(nullif(a.summary,''), b.summary),
                 lrr_id=coalesce(a.lrr_id, b.lrr_id),
                 series_id=coalesce(a.series_id, b.series_id),
                 volume=CASE WHEN a.series_id IS NULL THEN b.volume ELSE a.volume END
             FROM archive AS b WHERE a.id=?1 AND b.id=?2",
            params![keep, other, target_stamp],
        )?;
        self.delete_archive(other)?;
        crate::source::sync_after_tag_change(self.connection, keep, None)?;
        self.record_copy(
            keep,
            &source.metadata.path,
            source.metadata.mtime,
            source_stamp,
        )?;
        exec(
            self.connection,
            "INSERT INTO archive_redirect(old_id, archive_id, old_image_revision, target_image_revision)
             VALUES (?1, ?2, ?3, ?4)",
            params![other, keep, source.image_revision, target.image_revision],
        )?;
        Ok(true)
    }
}

impl Archive {
    pub fn file_paths(&self) -> impl Iterator<Item = (&str, i64, Option<i64>)> {
        std::iter::once((
            self.metadata.path.as_str(),
            self.metadata.mtime,
            self.copy_stamp,
        ))
        .chain(self.copies.iter().map(|(p, m, s)| (p.as_str(), *m, *s)))
    }
}
