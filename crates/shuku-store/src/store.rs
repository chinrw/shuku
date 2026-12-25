use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::path::Path;

use rusqlite::{Connection, Params, Row, TransactionBehavior, params};

use crate::models::{PageListWire, encode_animated_bitmap, set_animated_bit};
use crate::reader::read_archive;
use crate::{
    Archive, ArchiveMetadata, BatchTagChangeSample, BatchTagRewriteReport, Error, LrrArchive,
    LrrCategory, LrrPending, LrrTankoubon, Page, Progress, Reader, Result, ScanEntry, Tag, exec,
    open_connection, query_one, query_opt, query_vec,
};

/// 读写连接，打开时完成迁移。读方法通过 [`Deref`] 来自 [`Reader`]。
pub struct Store {
    reader: Reader,
}

/// 一个写事务里的操作。出错时不自动回滚已做修改；传出 [`Store::write`] 回滚整批，
/// 或用 [`Writer::savepoint`] 仅撤销一步。
pub struct Writer<'a> {
    pub(crate) connection: &'a Connection,
    /// 事务内标签去重键到 ID 的缓存；删/改标签或保存点回滚时清空。
    tag_cache: HashMap<String, i64>,
    tag_buf: String,
    page_buf: Vec<u8>,
}

impl Deref for Store {
    type Target = Reader;
    fn deref(&self) -> &Reader {
        &self.reader
    }
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let reader = Reader::wrap(open_connection(path)?);
        Ok(Self { reader })
    }

    /// 在一个 IMMEDIATE 事务里执行 `work`，返回 `Ok` 时提交，出错或 panic 时整个回滚。
    pub fn write<T, E: From<Error>>(
        &mut self,
        work: impl FnOnce(&mut Writer<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let tx = self
            .reader
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Error::from)?;
        let mut writer = Writer {
            connection: &tx,
            tag_cache: HashMap::new(),
            tag_buf: String::new(),
            page_buf: Vec::new(),
        };
        let value = work(&mut writer)?;
        drop(writer);
        tx.commit().map_err(Error::from)?;
        Ok(value)
    }

    /// 当前写连接累计改动的行数，包括后来回滚的改动。
    pub fn total_changes(&self) -> u64 {
        self.reader.connection.total_changes()
    }

    pub fn disable_auto_checkpoint(&self) -> Result<()> {
        let conn = &self.reader.connection;
        conn.pragma_update(None, "wal_autocheckpoint", 0)?;
        Ok(())
    }

    /// 把 WAL 里已提交的页写回数据库文件，返回是否全部写回。
    pub fn checkpoint(&self) -> Result<bool> {
        let sql = "PRAGMA wal_checkpoint(PASSIVE)";
        let (busy, log, ckpt): (i64, i64, i64) =
            query_one(&self.reader.connection, sql, [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        Ok(busy == 0 && ckpt == log)
    }

    pub fn save_archive(
        &mut self,
        id: Option<i64>,
        metadata: &ArchiveMetadata,
        pages: &[Page],
    ) -> Result<i64> {
        self.write(|w| w.save_archive(id, metadata, pages))
    }

    pub fn replace_tags(&mut self, id: i64, tags: &[Tag]) -> Result<()> {
        self.write(|w| w.replace_tags(id, tags))
    }

    pub fn import_lrr_archive(&mut self, id: i64, lrr: &LrrArchive) -> Result<()> {
        self.write(|w| w.import_lrr_archive(id, lrr))
    }

    pub fn import_lrr_category(&mut self, category: &LrrCategory) -> Result<()> {
        self.write(|w| w.import_lrr_category(category))
    }

    pub fn import_lrr_tankoubon(&mut self, tankoubon: &LrrTankoubon) -> Result<()> {
        self.write(|w| w.import_lrr_tankoubon(tankoubon))
    }

    pub fn write_progress(&mut self, id: i64, page: u32, client_time: i64) -> Result<bool> {
        self.write(|w| w.write_progress(id, page, client_time))
    }

    pub fn set_content_hash(&mut self, entry: &ScanEntry, hash: &str) -> Result<bool> {
        self.write(|w| w.set_content_hash(entry, hash))
    }

    pub fn set_finished(&mut self, id: i64, finished: bool) -> Result<()> {
        self.write(|w| w.set_finished(id, finished))
    }

    pub fn mark_page_animated(
        &mut self,
        archive_id: i64,
        page_index: usize,
        expected_quick_hash: &str,
        expected_image_revision: i64,
        expected_content_hash: Option<&str>,
    ) -> Result<bool> {
        self.write(|w| {
            w.mark_page_animated(
                archive_id,
                page_index,
                expected_quick_hash,
                expected_image_revision,
                expected_content_hash,
            )
        })
    }
}

impl Writer<'_> {
    fn exec(&self, sql: &str, p: impl Params) -> Result<usize> {
        exec(self.connection, sql, p)
    }

    fn one<T>(
        &self,
        sql: &str,
        p: impl Params,
        f: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        query_one(self.connection, sql, p, f)
    }

    fn opt<T>(
        &self,
        sql: &str,
        p: impl Params,
        f: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        query_opt(self.connection, sql, p, f)
    }

    pub fn set_missing(&mut self, id: i64, missing: bool) -> Result<()> {
        let sql = "UPDATE archive SET missing = ?2 WHERE id = ?1";
        self.exec(sql, params![id, missing])?;
        Ok(())
    }

    /// 保存点保护单步写入；若 SQLite 隐式回滚整事务则返回 `TransactionAborted`（INV-S2）。
    pub fn savepoint<T, E>(
        &mut self,
        work: impl FnOnce(&mut Self) -> std::result::Result<T, E>,
    ) -> Result<std::result::Result<T, E>> {
        self.require_transaction()?;
        self.exec("SAVEPOINT step", [])?;
        let outcome = work(self);
        self.require_transaction()?;
        if outcome.is_ok() {
            self.exec("RELEASE step", [])?;
        } else {
            self.exec("ROLLBACK TO step", [])?;
            self.exec("RELEASE step", [])?;
            self.tag_cache.clear();
        }
        Ok(outcome)
    }

    fn require_transaction(&self) -> Result<()> {
        if self.connection.is_autocommit() {
            return Err(Error::TransactionAborted);
        }
        Ok(())
    }

    pub fn archive(&self, id: i64) -> Result<Option<Archive>> {
        read_archive(self.connection, id)
    }

    pub fn archive_sources(&self, id: i64) -> Result<Vec<crate::ArchiveSourceRecord>> {
        let rev: Option<i64> = self.opt(
            "SELECT image_revision FROM archive WHERE id = ?1",
            [id],
            |r| r.get(0),
        )?;
        let Some(rev) = rev else {
            return Ok(Vec::new());
        };
        crate::source::load_archive_sources(self.connection, id, rev)
    }

    pub fn request_archive_rescan(&mut self, book: &Archive) -> Result<()> {
        let m = &book.metadata;
        let sql = "UPDATE archive SET rescan_required=1
                   WHERE id=?1 AND path=?2 AND file_size=?3 AND mtime=?4 AND quick_hash=?5
                     AND copy_stamp IS NULL AND missing=0 AND rescan_required=0";
        self.exec(
            sql,
            params![book.id, m.path, m.file_size, m.mtime, m.quick_hash],
        )?;
        Ok(())
    }

    /// 只在归档文件身份仍与 `entry` 一致时写入完整指纹，返回是否写入。
    pub fn set_content_hash(&mut self, e: &ScanEntry, hash: &str) -> Result<bool> {
        let sql = "UPDATE archive SET content_hash = ?1
                   WHERE id = ?2 AND path = ?3 AND file_size = ?4 AND mtime = ?5 AND quick_hash = ?6
                     AND copy_stamp IS ?7 AND content_hash IS NULL";
        let p = params![
            hash,
            e.id,
            e.path,
            e.file_size,
            e.mtime,
            e.quick_hash,
            e.copy_stamp
        ];
        Ok(self.exec(sql, p)? > 0)
    }

    /// Self-heal a single page's animated bit in `page_list.animated` without bumping
    /// `image_revision`.
    ///
    /// Silently returns `Ok(false)` if the archive does not exist, `page_index` is out of bounds,
    /// `quick_hash` / `image_revision` changed, `expected_content_hash` (when known) no longer
    /// matches, or the bit is already set.
    pub fn mark_page_animated(
        &mut self,
        archive_id: i64,
        page_index: usize,
        expected_quick_hash: &str,
        expected_image_revision: i64,
        expected_content_hash: Option<&str>,
    ) -> Result<bool> {
        struct AnimatedRow {
            page_count: u32,
            quick_hash: String,
            image_revision: i64,
            content_hash: Option<String>,
            animated: Option<Vec<u8>>,
        }
        let row = self.opt(
            "SELECT a.page_count, a.quick_hash, a.image_revision, a.content_hash, p.animated
             FROM archive a
             JOIN page_list p ON p.archive_id = a.id
             WHERE a.id = ?1",
            [archive_id],
            |r| {
                Ok(AnimatedRow {
                    page_count: r.get(0)?,
                    quick_hash: r.get(1)?,
                    image_revision: r.get(2)?,
                    content_hash: r.get(3)?,
                    animated: r.get(4)?,
                })
            },
        )?;
        let Some(row) = row else {
            return Ok(false);
        };
        if page_index >= row.page_count as usize
            || row.quick_hash != expected_quick_hash
            || row.image_revision != expected_image_revision
        {
            return Ok(false);
        }
        if let Some(expected) = expected_content_hash
            && row.content_hash.as_deref() != Some(expected)
        {
            return Ok(false);
        }
        let Some(updated) = set_animated_bit(row.animated, page_index) else {
            return Ok(false);
        };
        self.exec(
            "UPDATE page_list SET animated = ?2 WHERE archive_id = ?1",
            params![archive_id, updated],
        )?;
        Ok(true)
    }

    pub fn find_by_path(&self, path: &str) -> Result<Option<i64>> {
        crate::reader::find_by_path(self.connection, path)
    }

    /// `None` 插入新归档，`Some(id)` 更新已有归档；单次写入同步更新 `broken_pages`。
    pub fn save_archive(
        &mut self,
        id: Option<i64>,
        m: &ArchiveMetadata,
        pages: &[Page],
    ) -> Result<i64> {
        let broken = pages.iter().filter(|p| p.width == 0).count() as i64;
        let count = pages.len() as u64;
        let mut buf = std::mem::take(&mut self.page_buf);
        buf.clear();
        self.page_buf = postcard::to_extend(&PageListWire(pages), buf)?;
        let animated = encode_animated_bitmap(pages);
        let sanitized_source_url = m
            .source_url
            .as_deref()
            .and_then(crate::source::sanitize_archive_source_url);
        let values = params![
            m.path,
            m.title,
            m.summary,
            m.file_size,
            m.mtime,
            m.quick_hash,
            m.content_hash,
            count,
            m.date_added,
            sanitized_source_url,
            m.is_new,
            m.lrr_id,
            broken,
        ];
        let prev_source_url: Option<Option<String>> = match id {
            Some(existing_id) => Some(
                self.opt(
                    "SELECT source_url FROM archive WHERE id = ?1",
                    [existing_id],
                    |r| r.get::<_, Option<String>>(0),
                )?
                .ok_or(Error::ArchiveNotFound(existing_id))?,
            ),
            None => None,
        };
        let saved = match id {
            None => {
                let sql = "INSERT INTO archive (path, title, summary, file_size, mtime, quick_hash,
                               content_hash, page_count, date_added, source_url, is_new, lrr_id, broken_pages)
                           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)";
                self.exec(sql, values)?;
                self.connection.last_insert_rowid()
            }
            Some(id) => {
                // 原书移动或重扫且内容/页序未变时复用缓存（animated 位图属派生元数据，不触发代次推进）。
                // 快速指纹不同也要推进代次，避免 A → B → A′ 命中旧图。
                let sql = "UPDATE archive SET path=?1, title=?2, summary=?3, file_size=?4, mtime=?5,
                               quick_hash=?6, content_hash=?7, page_count=?8, date_added=?9,
                               source_url=?10, is_new=?11, lrr_id=?12, broken_pages=?13, rescan_required=0,
                               image_revision=CASE WHEN content_hash=?7 AND content_hash<>'' AND quick_hash=?6
                                   AND ?15=(SELECT pages FROM page_list WHERE archive_id=?14)
                                   THEN image_revision ELSE image_revision + 1 END
                           WHERE id=?14";
                let all = values
                    .iter()
                    .copied()
                    .chain([&id as &dyn rusqlite::ToSql, &self.page_buf]);
                if self.exec(sql, rusqlite::params_from_iter(all))? == 0 {
                    return Err(Error::ArchiveNotFound(id));
                }
                id
            }
        };
        let sql = "INSERT INTO page_list (archive_id, pages, animated) VALUES (?1, ?2, ?3)
                   ON CONFLICT(archive_id) DO UPDATE SET pages = excluded.pages, animated = excluded.animated";
        self.exec(sql, params![saved, &self.page_buf, animated])?;
        if id.is_some() {
            // 更新后页数缩减或变空时同步修正进度，维持 INV-S6。
            if pages.is_empty() {
                self.exec("DELETE FROM progress WHERE archive_id = ?1", [saved])?;
            } else {
                let sql = "UPDATE progress SET page=?2, finished=1 WHERE archive_id=?1 AND page>?2";
                self.exec(sql, params![saved, (pages.len() - 1) as u32])?;
            }
        }
        if let Some(prev_raw) = prev_source_url {
            let prev_sanitized = prev_raw
                .as_deref()
                .and_then(crate::source::sanitize_archive_source_url);
            if prev_sanitized != sanitized_source_url {
                crate::source::sync_after_set_source_url(
                    self.connection,
                    saved,
                    sanitized_source_url.as_deref(),
                    crate::source::SourceEvidenceKind::LegacySourceUrl,
                    "source_url",
                )?;
            } else {
                crate::source::sync_after_save_archive(
                    self.connection,
                    saved,
                    false,
                    sanitized_source_url.as_deref(),
                )?;
            }
        } else if sanitized_source_url.is_some() {
            crate::source::sync_after_save_archive(
                self.connection,
                saved,
                true,
                sanitized_source_url.as_deref(),
            )?;
        }
        Ok(saved)
    }

    pub fn replace_tags(&mut self, id: i64, tags: &[Tag]) -> Result<()> {
        require_archive(self.connection, id)?;
        self.set_archive_tags(id, tags)
    }

    pub fn edit_archive(
        &mut self,
        id: i64,
        title: Option<&str>,
        summary: Option<&str>,
    ) -> Result<()> {
        let sql =
            "UPDATE archive SET title=coalesce(?2,title), summary=coalesce(?3,summary) WHERE id=?1";
        if self.exec(sql, params![id, title, summary])? == 0 {
            return Err(Error::ArchiveNotFound(id));
        }
        Ok(())
    }

    pub fn set_source_url(&mut self, id: i64, source_url: Option<&str>) -> Result<()> {
        self.set_source_url_with_evidence(
            id,
            source_url,
            crate::source::SourceEvidenceKind::LegacySourceUrl,
            "source_url",
        )
    }

    pub fn set_source_url_with_evidence(
        &mut self,
        id: i64,
        source_url: Option<&str>,
        evidence_kind: crate::source::SourceEvidenceKind,
        ref_label: &str,
    ) -> Result<()> {
        let sanitized = source_url.and_then(crate::source::sanitize_archive_source_url);
        let sql = "UPDATE archive SET source_url = ?2 WHERE id = ?1";
        if self.exec(sql, params![id, sanitized])? == 0 {
            return Err(Error::ArchiveNotFound(id));
        }
        crate::source::sync_after_set_source_url(
            self.connection,
            id,
            sanitized.as_deref(),
            evidence_kind,
            ref_label,
        )?;
        Ok(())
    }

    pub fn add_tags(&mut self, id: i64, tags: &[Tag]) -> Result<()> {
        require_archive(self.connection, id)?;
        let mut stmt = self.connection.prepare_cached(
            "INSERT INTO archive_tag (tag_id, archive_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        )?;
        for tag in tags {
            let tid = ensure_tag(self.connection, &mut self.tag_cache, &mut self.tag_buf, tag)?;
            stmt.execute([tid, id])?;
        }
        drop(stmt);
        if tags
            .iter()
            .any(|t| crate::source::is_source_tag_namespace(&t.namespace))
        {
            crate::source::sync_after_tag_change(self.connection, id, None)?;
        }
        Ok(())
    }

    pub fn remove_tags(&mut self, id: i64, tags: &[Tag]) -> Result<()> {
        require_archive(self.connection, id)?;
        let mut removed = Vec::new();
        {
            let sql = "DELETE FROM archive_tag WHERE archive_id=?1
                         AND tag_id=(SELECT id FROM tag WHERE full=?2) RETURNING tag_id";
            let mut stmt = self.connection.prepare_cached(sql)?;
            for tag in tags {
                tag.write_full_name(&mut self.tag_buf);
                let ids: Vec<i64> = stmt
                    .query_map(params![id, self.tag_buf.as_str()], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                removed.extend(ids);
            }
        }
        prune_tags(self.connection, &mut self.tag_cache, &removed)?;
        if tags
            .iter()
            .any(|t| crate::source::is_source_tag_namespace(&t.namespace))
        {
            crate::source::sync_after_tag_change(self.connection, id, None)?;
        }
        Ok(())
    }

    /// 把标签 `from` 改名为 `to`，返回用到它的归档数；`to` 已存在时合并。
    pub fn rename_tag(&mut self, from: &Tag, to: &Tag) -> Result<u64> {
        let from_full = from.full_name();
        let from_id: i64 = self
            .opt("SELECT id FROM tag WHERE full = ?1", [&from_full], |r| {
                r.get(0)
            })?
            .ok_or(Error::TagNotFound(from_full))?;
        let sync_sources = crate::source::is_source_tag_namespace(&from.namespace)
            || crate::source::is_source_tag_namespace(&to.namespace);
        let affected_archives = if sync_sources {
            query_vec(
                self.connection,
                "SELECT archive_id FROM archive_tag WHERE tag_id = ?1",
                [from_id],
                |r| r.get::<_, i64>(0),
            )?
        } else {
            Vec::new()
        };
        let uses: u64 = self.one(
            "SELECT count(*) FROM archive_tag WHERE tag_id = ?1",
            [from_id],
            |r| r.get(0),
        )?;
        let to_full = to.full_name();
        let to_id: Option<i64> = self.opt(
            "SELECT id FROM tag WHERE full = ?1 AND id != ?2",
            params![to_full, from_id],
            |r| r.get(0),
        )?;
        match to_id {
            None => {
                let sql = "UPDATE tag SET namespace=?2, value=?3, full=?4 WHERE id=?1";
                self.exec(sql, params![from_id, to.namespace, to.value, to_full])?;
            }
            Some(to_id) => {
                let move_a = "INSERT INTO archive_tag (tag_id, archive_id)
                              SELECT ?2, archive_id FROM archive_tag WHERE tag_id=?1 ON CONFLICT DO NOTHING";
                let move_t = "INSERT INTO tankoubon_tag (tankoubon_id, tag_id)
                              SELECT tankoubon_id, ?2 FROM tankoubon_tag WHERE tag_id=?1 ON CONFLICT DO NOTHING";
                self.exec(move_a, [from_id, to_id])?;
                self.exec(move_t, [from_id, to_id])?;
                self.exec("DELETE FROM tag WHERE id = ?1", [from_id])?;
            }
        }
        self.tag_cache.clear();
        for archive_id in affected_archives {
            crate::source::sync_after_tag_change(self.connection, archive_id, None)?;
        }
        Ok(uses)
    }

    /// 在当前事务内批量改写/合并所有发生变化的标签，返回统计与样例；幂等且无唯一键冲突。
    pub fn rewrite_tags(
        &mut self,
        transform: impl Fn(&Tag) -> Tag,
        sample_limit: usize,
    ) -> Result<BatchTagRewriteReport> {
        let (report, source_archives) =
            batch_rewrite_tags_on_conn(self.connection, &transform, false, sample_limit)?;
        if report.tags_matched > 0 {
            self.tag_cache.clear();
            for archive_id in source_archives {
                crate::source::sync_after_tag_change(self.connection, archive_id, None)?;
            }
        }
        Ok(report)
    }

    pub fn delete_archive(&mut self, id: i64) -> Result<()> {
        let sql = "SELECT tag_id FROM archive_tag WHERE archive_id = ?1";
        let tags = query_vec(self.connection, sql, [id], |r| r.get(0))?;
        crate::editions::cleanup_edition_group_on_archive_delete(self.connection, id)?;
        if self.exec("DELETE FROM archive WHERE id = ?1", [id])? == 0 {
            return Err(Error::ArchiveNotFound(id));
        }
        prune_tags(self.connection, &mut self.tag_cache, &tags)
    }

    pub fn import_lrr_archive(&mut self, id: i64, lrr: &LrrArchive) -> Result<()> {
        self.import_lrr_archive_from(id, lrr, None)
    }

    pub fn import_lrr_archive_from(
        &mut self,
        id: i64,
        lrr: &LrrArchive,
        path: Option<&str>,
    ) -> Result<()> {
        let sql = "UPDATE archive SET title=?1, summary=?2, date_added=COALESCE(?3,
                       (SELECT mtime FROM archive_copy WHERE archive_id=?6 AND path=?7), mtime),
                       is_new=?4, lrr_id=?5 WHERE id=?6";
        let p = params![
            lrr.title,
            lrr.summary,
            lrr.date_added,
            lrr.is_new,
            lrr.lrr_id,
            id,
            path
        ];
        if self.exec(sql, p)? == 0 {
            return Err(Error::ArchiveNotFound(id));
        }
        self.cancel_auto_metadata(id)?;
        self.replace_entity_tags(
            "SELECT tag_id FROM archive_tag WHERE archive_id = ?1",
            "DELETE FROM archive_tag WHERE archive_id = ?1",
            "INSERT INTO archive_tag (archive_id, tag_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            id,
            &lrr.tags,
        )?;
        crate::source::sync_after_tag_change(self.connection, id, None)?;
        crate::source::apply_lrr_sources(self.connection, id, lrr.source_url.as_deref(), &lrr.tags)
    }

    pub fn import_lrr_category(&mut self, c: &LrrCategory) -> Result<()> {
        let sql = "INSERT INTO category (lrr_id, name, search, pinned) VALUES (?1, ?2, ?3, ?4)
                   ON CONFLICT(lrr_id) DO UPDATE SET name=excluded.name, search=excluded.search,
                       pinned=excluded.pinned RETURNING id";
        let id: i64 = self.one(sql, params![c.lrr_id, c.name, c.search, c.pinned], |r| {
            r.get(0)
        })?;
        self.exec("DELETE FROM category_archive WHERE category_id = ?1", [id])?;
        let mut stmt = self.connection.prepare_cached(
            "INSERT INTO category_archive (category_id, archive_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        )?;
        for &archive in &c.archives {
            stmt.execute([id, archive])?;
        }
        Ok(())
    }

    pub fn create_category(&mut self, name: &str, search: &str, pinned: bool) -> Result<i64> {
        let sql = "INSERT INTO category (name, search, pinned) VALUES (?1, ?2, ?3) RETURNING id";
        self.one(sql, params![name, search, pinned], |r| r.get(0))
    }

    pub fn update_category(
        &mut self,
        id: i64,
        name: Option<&str>,
        search: Option<&str>,
        pinned: Option<bool>,
    ) -> Result<()> {
        let dynamic = category_is_dynamic(self.connection, id)?;
        if search.is_some_and(|s| s.is_empty() == dynamic) {
            return Err(Error::CategoryKindChange(id));
        }
        let sql = "UPDATE category SET name=coalesce(?2,name), search=coalesce(?3,search),
                       pinned=coalesce(?4,pinned) WHERE id=?1";
        self.exec(sql, params![id, name, search, pinned])?;
        Ok(())
    }

    pub fn delete_category(&mut self, id: i64) -> Result<()> {
        if self.exec("DELETE FROM category WHERE id = ?1", [id])? == 0 {
            return Err(Error::CategoryNotFound(id));
        }
        Ok(())
    }

    pub fn require_static_category(&self, id: i64) -> Result<()> {
        if category_is_dynamic(self.connection, id)? {
            return Err(Error::DynamicCategory(id));
        }
        Ok(())
    }

    pub fn set_category_member(
        &mut self,
        category: i64,
        archive: i64,
        member: bool,
    ) -> Result<bool> {
        self.require_static_category(category)?;
        require_archive(self.connection, archive)?;
        let sql = if member {
            "INSERT INTO category_archive (category_id, archive_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM category_archive WHERE category_id = ?1 AND archive_id = ?2"
        };
        Ok(self.exec(sql, [category, archive])? > 0)
    }

    /// 按 LRR ID 新建或更新 Tankoubon，整体替换标签与成员并清理孤立标签（INV-S3）。
    pub fn import_lrr_tankoubon(&mut self, t: &LrrTankoubon) -> Result<()> {
        let sql = "INSERT INTO tankoubon (lrr_id, name, summary) VALUES (?1, ?2, ?3)
                   ON CONFLICT(lrr_id) DO UPDATE SET name=excluded.name, summary=excluded.summary
                   RETURNING id";
        let id: i64 = self.one(sql, params![t.lrr_id, t.name, t.summary], |r| r.get(0))?;
        self.replace_entity_tags(
            "SELECT tag_id FROM tankoubon_tag WHERE tankoubon_id = ?1",
            "DELETE FROM tankoubon_tag WHERE tankoubon_id = ?1",
            "INSERT INTO tankoubon_tag (tankoubon_id, tag_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            id,
            &t.tags,
        )?;
        self.exec(
            "DELETE FROM tankoubon_archive WHERE tankoubon_id = ?1",
            [id],
        )?;
        let mut stmt = self.connection.prepare_cached(
            "INSERT INTO tankoubon_archive (tankoubon_id, archive_id, position) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
        )?;
        for (member, pos) in &t.archives {
            stmt.execute(params![id, member, pos])?;
        }
        Ok(())
    }

    pub fn setting<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        crate::reader::read_setting(self.connection, key)
    }

    pub fn set_setting<T: serde::Serialize>(&mut self, key: &str, value: &T) -> Result<()> {
        let val = serde_json::to_string(value).map_err(|source| Error::Setting {
            key: key.into(),
            source,
        })?;
        let sql = "INSERT INTO setting (key, value) VALUES (?1, ?2)
                   ON CONFLICT(key) DO UPDATE SET value = excluded.value";
        self.exec(sql, params![key, val])?;
        Ok(())
    }

    pub fn create_device_token(&mut self, name: &str, hash: &str, now: i64) -> Result<i64> {
        let sql =
            "INSERT INTO device_token (name, hash, created_at) VALUES (?1, ?2, ?3) RETURNING id";
        self.one(sql, params![name, hash, now], |r| r.get(0))
    }

    pub fn delete_device_token(&mut self, id: i64) -> Result<bool> {
        Ok(self.exec("DELETE FROM device_token WHERE id = ?1", [id])? > 0)
    }

    pub fn touch_device_token(&mut self, id: i64, now: i64) -> Result<()> {
        let sql = "UPDATE device_token SET last_used_at = ?2 WHERE id = ?1";
        self.exec(sql, [id, now])?;
        Ok(())
    }

    pub fn delete_setting(&mut self, key: &str) -> Result<()> {
        self.exec("DELETE FROM setting WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn clear_lrr_pending(&mut self) -> Result<()> {
        self.exec("DELETE FROM lrr_pending", [])?;
        Ok(())
    }

    pub fn stage_lrr_pending(&mut self, path: &str, pending: &LrrPending) -> Result<()> {
        let sql = "INSERT INTO lrr_pending (path, data) VALUES (?1, ?2)
                   ON CONFLICT(path) DO UPDATE SET data = excluded.data";
        self.exec(sql, params![path, postcard::to_stdvec(pending)?])?;
        Ok(())
    }

    pub fn apply_lrr_pending(&mut self, id: i64, path: &str) -> Result<bool> {
        let sql = "DELETE FROM lrr_pending WHERE path = ?1 RETURNING data";
        let Some(data): Option<Vec<u8>> = self.opt(sql, [path], |r| r.get(0))? else {
            return Ok(false);
        };
        let pending = decode_lrr_pending(&data)?;
        self.import_lrr_archive(id, &pending.archive)?;
        self.write_lrr_progress(id, pending.progress, pending.max_page)?;
        self.add_lrr_memberships(id, &pending.categories, &pending.tankoubons)?;
        Ok(true)
    }

    pub fn add_lrr_memberships(
        &mut self,
        id: i64,
        categories: &[String],
        tankoubons: &[(String, u32)],
    ) -> Result<()> {
        let mut cat = self.connection.prepare_cached(
            "INSERT INTO category_archive (category_id, archive_id)
             SELECT id, ?2 FROM category WHERE lrr_id = ?1 ON CONFLICT DO NOTHING",
        )?;
        for lrr_id in categories {
            cat.execute(params![lrr_id, id])?;
        }
        let mut tank = self.connection.prepare_cached(
            "INSERT INTO tankoubon_archive (tankoubon_id, archive_id, position)
             SELECT id, ?2, ?3 FROM tankoubon WHERE lrr_id = ?1 ON CONFLICT DO NOTHING",
        )?;
        for (lrr_id, pos) in tankoubons {
            tank.execute(params![lrr_id, id, pos])?;
        }
        Ok(())
    }

    /// 把归档放进 `key` 对应的系列；已有系列先查再插，避免无谓改写 `series` B-tree。
    pub fn set_series(&mut self, id: i64, key: &str, name: &str, volume: f64) -> Result<()> {
        require_archive(self.connection, id)?;
        let series: i64 =
            match self.opt("SELECT id FROM series WHERE key = ?1", [key], |r| r.get(0))? {
                Some(series) => series,
                None => self.one(
                    "INSERT INTO series (name, key) VALUES (?1, ?2) RETURNING id",
                    params![name, key],
                    |r| r.get(0),
                )?,
            };
        let sql = "UPDATE archive SET series_id = ?1, volume = ?2 WHERE id = ?3";
        self.exec(sql, params![series, volume, id])?;
        Ok(())
    }

    pub fn series_key_exists(&self, key: &str) -> Result<bool> {
        Ok(self
            .opt("SELECT 1 FROM series WHERE key = ?1", [key], |_| Ok(()))?
            .is_some())
    }

    pub fn series_has_volume_below(&self, key: &str, below: f64) -> Result<bool> {
        let sql = "SELECT 1 FROM archive JOIN series ON series.id = archive.series_id
                   WHERE series.key = ?1 AND archive.volume < ?2 LIMIT 1";
        Ok(self.opt(sql, params![key, below], |_| Ok(()))?.is_some())
    }

    pub fn move_series(&mut self, id: i64, key: &str) -> Result<()> {
        let sql = "UPDATE series SET key = ?1
                   WHERE id = (SELECT series_id FROM archive WHERE id = ?2)
                     AND substr(key, 1, 1) != '/'
                     AND NOT EXISTS (SELECT 1 FROM series WHERE key = ?1)";
        self.exec(sql, params![key, id])?;
        Ok(())
    }

    /// 同一批次一起变更的分类和进度要从同一个事务取值。
    pub fn categories(&self) -> Result<Vec<crate::Category>> {
        crate::reader::read_categories(self.connection)
    }

    /// 进度上报需要按同一写事务里的页数检查越界。
    pub fn page_count(&self, id: i64) -> Result<u32> {
        archive_page_count(self.connection, id)
    }

    /// 在当前写事务里取进度，不读取书名、标签和副本。
    pub fn progress(&self, id: i64) -> Result<Option<Progress>> {
        self.opt(
            "SELECT page, client_time, updated_at, finished FROM progress WHERE archive_id=?1",
            [id],
            |r| {
                Ok(Progress {
                    page: r.get(0)?,
                    client_time: r.get(1)?,
                    updated_at: r.get(2)?,
                    finished: r.get(3)?,
                })
            },
        )
    }

    /// 仅接受翻页时间严格更新的上报；空归档返回 `Ok(false)`，越界页码钳制至末页（INV-S6）。
    pub fn write_progress(&mut self, id: i64, page: u32, client_time: i64) -> Result<bool> {
        self.write_progress_inner(id, page, client_time, false)
    }

    /// 写入 LRR 同路径归并后的进度，并在历史最高页 `max_page` 达到末页时同步保留已读完标记。
    pub fn write_lrr_progress(
        &mut self,
        id: i64,
        progress: Option<(u32, i64)>,
        max_page: Option<u32>,
    ) -> Result<bool> {
        let page_count = archive_page_count(self.connection, id)?;
        if page_count == 0 {
            return Ok(false);
        }
        let reached_end = max_page.is_some_and(|m| m.saturating_add(1) >= page_count);
        match progress {
            Some((page, client_time)) => {
                let wrote = self.write_progress_inner(id, page, client_time, reached_end)?;
                if reached_end {
                    // 同时间戳重跑或未改页码时仍补齐历史已读完状态，但不覆写更新的 Shuku 进度。
                    let repaired = self.exec(
                        "UPDATE progress SET finished = 1
                         WHERE archive_id = ?1 AND client_time <= ?2 AND finished = 0",
                        params![id, client_time],
                    )? > 0;
                    return Ok(wrote || repaired);
                }
                Ok(wrote)
            }
            None if reached_end => {
                self.set_finished(id, true)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn write_progress_inner(
        &mut self,
        id: i64,
        page: u32,
        client_time: i64,
        force_finished: bool,
    ) -> Result<bool> {
        let page_count = archive_page_count(self.connection, id)?;
        if page_count == 0 {
            return Ok(false);
        }
        let page = page.min(page_count - 1);
        let finished = force_finished || page + 1 >= page_count;
        let sql = "INSERT INTO progress (archive_id, page, client_time, updated_at, finished)
                   VALUES (?1, ?2, ?3, CAST(unixepoch('subsec') * 1000 AS INTEGER), ?4)
                   ON CONFLICT(archive_id) DO UPDATE SET page = excluded.page,
                      client_time = excluded.client_time, updated_at = excluded.updated_at,
                      finished = progress.finished OR excluded.finished
                   WHERE excluded.client_time > progress.client_time";
        Ok(self.exec(sql, params![id, page, client_time, finished])? > 0)
    }

    /// 手动标记读完或取消；空归档无有效页码，不插入非法进度行（INV-S6）。
    pub fn set_finished(&mut self, id: i64, finished: bool) -> Result<()> {
        let page_count = archive_page_count(self.connection, id)?;
        if finished {
            if page_count == 0 {
                return Ok(());
            }
            let sql = "INSERT INTO progress (archive_id, page, client_time, updated_at, finished)
                       VALUES (?1, ?2, CAST(unixepoch('subsec') * 1000 AS INTEGER),
                          CAST(unixepoch('subsec') * 1000 AS INTEGER), 1)
                       ON CONFLICT(archive_id) DO UPDATE SET finished = 1";
            self.exec(sql, params![id, page_count - 1])?;
        } else {
            self.exec(
                "UPDATE progress SET finished = 0 WHERE archive_id = ?1",
                [id],
            )?;
        }
        Ok(())
    }

    fn set_archive_tags(&mut self, id: i64, tags: &[Tag]) -> Result<()> {
        self.replace_entity_tags(
            "SELECT tag_id FROM archive_tag WHERE archive_id = ?1",
            "DELETE FROM archive_tag WHERE archive_id = ?1",
            "INSERT INTO archive_tag (archive_id, tag_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            id,
            tags,
        )?;
        crate::source::sync_after_tag_change(self.connection, id, None)
    }

    fn replace_entity_tags(
        &mut self,
        select_sql: &str,
        delete_sql: &str,
        insert_sql: &str,
        owner_id: i64,
        tags: &[Tag],
    ) -> Result<()> {
        let old = query_vec(self.connection, select_sql, [owner_id], |r| {
            r.get::<_, i64>(0)
        })?;
        if !old.is_empty() {
            self.exec(delete_sql, [owner_id])?;
        }
        let mut kept = Vec::with_capacity(if old.is_empty() { 0 } else { tags.len() });
        {
            let mut insert = self.connection.prepare_cached(insert_sql)?;
            for tag in tags {
                let tid = ensure_tag(self.connection, &mut self.tag_cache, &mut self.tag_buf, tag)?;
                insert.execute([owner_id, tid])?;
                if !old.is_empty() {
                    kept.push(tid);
                }
            }
        }
        if !old.is_empty() {
            let removed: Vec<i64> = old.into_iter().filter(|id| !kept.contains(id)).collect();
            prune_tags(self.connection, &mut self.tag_cache, &removed)?;
        }
        Ok(())
    }
}

/// 迁移 003 的 Rust 步骤：把每页一行的 page 表按归档打包成 BLOB，再删掉旧表。
#[derive(serde::Deserialize)]
struct LrrPendingV1 {
    archive: LrrArchive,
    progress: Option<(u32, i64)>,
    categories: Vec<String>,
    tankoubons: Vec<(String, u32)>,
}

/// 兼容旧库未含 `max_page` 的 4 字段 postcard 编码与新 5 字段编码。
fn decode_lrr_pending(data: &[u8]) -> Result<LrrPending> {
    let (v1, rest) = postcard::take_from_bytes::<LrrPendingV1>(data)?;
    let max_page = if rest.is_empty() {
        None
    } else {
        let (max_page, trailing) = postcard::take_from_bytes::<Option<u32>>(rest)?;
        if !trailing.is_empty() {
            return Err(Error::PageList(postcard::Error::DeserializeBadEncoding));
        }
        max_page
    };
    Ok(LrrPending {
        archive: v1.archive,
        progress: v1.progress,
        categories: v1.categories,
        tankoubons: v1.tankoubons,
        max_page,
    })
}

pub(crate) fn pack_page_lists(conn: &Connection) -> Result<()> {
    let mut rows = conn.prepare(
        "SELECT archive_id, entry_name, data_offset, compressed_size, size, method, width, height
         FROM page ORDER BY archive_id, page_no",
    )?;
    let mut rows = rows.query([])?;
    let mut insert = conn.prepare("INSERT INTO page_list (archive_id, pages) VALUES (?1, ?2)")?;
    let mut current: Option<(i64, Vec<Page>)> = None;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        if current.as_ref().map(|(c, _)| *c) != Some(id) {
            if let Some((id, pages)) = current.take() {
                insert.execute(params![id, postcard::to_stdvec(&PageListWire(&pages))?])?;
            }
            current = Some((id, Vec::new()));
        }
        if let Some((_, pages)) = &mut current {
            pages.push(Page {
                entry_name: r.get(1)?,
                data_offset: r.get(2)?,
                compressed_size: r.get(3)?,
                size: r.get(4)?,
                method: r.get(5)?,
                width: r.get(6)?,
                height: r.get(7)?,
                animated: false,
            });
        }
    }
    if let Some((id, pages)) = current {
        insert.execute(params![id, postcard::to_stdvec(&PageListWire(&pages))?])?;
    }
    conn.execute(
        "INSERT INTO page_list (archive_id, pages)
         SELECT id, ?1 FROM archive WHERE id NOT IN (SELECT archive_id FROM page_list)",
        [postcard::to_stdvec(&PageListWire(&[]))?],
    )?;
    conn.execute_batch("DROP TABLE page")?;
    Ok(())
}

pub(crate) fn batch_rewrite_tags_on_conn(
    conn: &Connection,
    transform: &impl Fn(&Tag) -> Tag,
    dry_run: bool,
    sample_limit: usize,
) -> Result<(BatchTagRewriteReport, Vec<i64>)> {
    struct PlannedRewrite {
        id: i64,
        from: Tag,
        from_full: String,
        to: Tag,
        to_full: String,
        archive_count: u64,
    }

    let rows: Vec<(i64, String, String, String)> = query_vec(
        conn,
        "SELECT id, namespace, value, full FROM tag ORDER BY id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;

    let mut untouched_full_to_id: HashMap<String, i64> = HashMap::with_capacity(rows.len());
    let mut rewrites = Vec::new();
    for (id, namespace, value, from_full) in rows {
        let from = Tag { namespace, value };
        let to = transform(&from);
        if to != from {
            let to_full = to.full_name();
            rewrites.push(PlannedRewrite {
                id,
                from,
                from_full,
                to,
                to_full,
                archive_count: 0,
            });
        } else {
            untouched_full_to_id.insert(from_full, id);
        }
    }

    if rewrites.is_empty() {
        return Ok((
            BatchTagRewriteReport {
                dry_run,
                tags_matched: 0,
                archives_affected: 0,
                tags_merged: 0,
                sample: Vec::new(),
            },
            Vec::new(),
        ));
    }

    let mut affected_archives: HashSet<i64> = HashSet::new();
    let mut source_archives: HashSet<i64> = HashSet::new();
    {
        let mut stmt =
            conn.prepare_cached("SELECT archive_id FROM archive_tag WHERE tag_id = ?1")?;
        for r in &mut rewrites {
            let sync_source = crate::source::is_source_tag_namespace(&r.from.namespace)
                || crate::source::is_source_tag_namespace(&r.to.namespace);
            let mut count = 0u64;
            let mut iter = stmt.query([r.id])?;
            while let Some(row) = iter.next()? {
                let archive_id: i64 = row.get(0)?;
                affected_archives.insert(archive_id);
                if sync_source {
                    source_archives.insert(archive_id);
                }
                count += 1;
            }
            r.archive_count = count;
        }
    }

    // Group all rewrites simultaneously by final lowercase `to_full` so chains (`A->B, B->C`)
    // and swaps (`A<->B`) are strictly independent of SQLite `tag.id` order.
    let mut groups: std::collections::BTreeMap<&str, Vec<usize>> =
        std::collections::BTreeMap::new();
    for (idx, r) in rewrites.iter().enumerate() {
        groups.entry(r.to_full.as_str()).or_default().push(idx);
    }

    let mut merges: Vec<(i64, i64)> = Vec::new(); // (from_id, target_id)
    let mut survivors: Vec<usize> = Vec::new();
    for (to_full, group) in &groups {
        if let Some(&untouched_id) = untouched_full_to_id.get(*to_full) {
            for &idx in group {
                merges.push((rewrites[idx].id, untouched_id));
            }
        } else {
            // Prefer a tag whose `full` is already `to_full` (case-only rename) as the survivor;
            // otherwise keep the lowest-ID rewrite in the group.
            let survivor_pos = group
                .iter()
                .position(|&idx| rewrites[idx].from_full == *to_full)
                .unwrap_or(0);
            let survivor_idx = group[survivor_pos];
            let survivor_id = rewrites[survivor_idx].id;
            survivors.push(survivor_idx);
            for (pos, &idx) in group.iter().enumerate() {
                if pos != survivor_pos {
                    merges.push((rewrites[idx].id, survivor_id));
                }
            }
        }
    }

    let tags_merged = merges.len() as u64;
    if !dry_run {
        let mut update_tag = conn
            .prepare_cached("UPDATE tag SET namespace = ?2, value = ?3, full = ?4 WHERE id = ?1")?;
        let mut park_tag = conn.prepare_cached("UPDATE tag SET full = ?2 WHERE id = ?1")?;
        let mut move_archive_tags = conn.prepare_cached(
            "INSERT INTO archive_tag (tag_id, archive_id)
             SELECT ?2, archive_id FROM archive_tag WHERE tag_id = ?1
             ON CONFLICT DO NOTHING",
        )?;
        let mut move_tankoubon_tags = conn.prepare_cached(
            "INSERT INTO tankoubon_tag (tankoubon_id, tag_id)
             SELECT tankoubon_id, ?2 FROM tankoubon_tag WHERE tag_id = ?1
             ON CONFLICT DO NOTHING",
        )?;
        let mut delete_tag = conn.prepare_cached("DELETE FROM tag WHERE id = ?1")?;

        // Pass 1: merge all non-survivors into their final surviving/untouched target and delete
        // them, freeing their old `full` keys.
        for &(from_id, target_id) in &merges {
            move_archive_tags.execute([from_id, target_id])?;
            move_tankoubon_tags.execute([from_id, target_id])?;
            delete_tag.execute([from_id])?;
        }

        // Pass 2a: park any survivor whose `from_full` collides with another survivor's `to_full`
        // onto a NUL-prefixed sentinel key so chains and cycles never hit `UNIQUE(full)`.
        let incoming_to_fulls: HashSet<&str> = survivors
            .iter()
            .map(|&idx| &rewrites[idx])
            .filter(|r| r.from_full != r.to_full)
            .map(|r| r.to_full.as_str())
            .collect();
        for &idx in &survivors {
            let r = &rewrites[idx];
            if r.from_full != r.to_full && incoming_to_fulls.contains(r.from_full.as_str()) {
                let sentinel = format!("\0tmp:{}", r.id);
                park_tag.execute(params![r.id, sentinel])?;
            }
        }

        // Pass 2b: apply final `(namespace, value, full)` to all survivors.
        for &idx in &survivors {
            let r = &rewrites[idx];
            update_tag.execute(params![r.id, r.to.namespace, r.to.value, r.to_full])?;
        }
    }

    let mut sample: Vec<BatchTagChangeSample> = rewrites
        .iter()
        .map(|r| BatchTagChangeSample {
            from: r.from.display_name(),
            to: r.to.display_name(),
            count: r.archive_count,
        })
        .collect();
    sample.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.from.cmp(&b.from)));
    sample.truncate(sample_limit);

    let mut source_archives: Vec<i64> = source_archives.into_iter().collect();
    source_archives.sort_unstable();

    Ok((
        BatchTagRewriteReport {
            dry_run,
            tags_matched: rewrites.len() as u64,
            archives_affected: affected_archives.len() as u64,
            tags_merged,
            sample,
        },
        source_archives,
    ))
}

fn prune_tags(conn: &Connection, cache: &mut HashMap<String, i64>, ids: &[i64]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut prune = conn.prepare_cached(
        "DELETE FROM tag WHERE id = ?1
            AND NOT EXISTS (SELECT 1 FROM archive_tag WHERE tag_id = ?1)
            AND NOT EXISTS (SELECT 1 FROM tankoubon_tag WHERE tag_id = ?1)",
    )?;
    let mut deleted = 0usize;
    for id in ids {
        deleted += prune.execute([id])?;
    }
    if deleted > 0 {
        cache.clear();
    }
    Ok(())
}

/// 返回标签 ID，没有时新建。先查事务缓存和只读索引，命中时不改写 `tag` B-tree。
fn ensure_tag(
    conn: &Connection,
    cache: &mut HashMap<String, i64>,
    buf: &mut String,
    tag: &Tag,
) -> Result<i64> {
    tag.write_full_name(buf);
    if let Some(&id) = cache.get(buf.as_str()) {
        return Ok(id);
    }
    let id = match query_opt(
        conn,
        "SELECT id FROM tag WHERE full = ?1",
        [buf.as_str()],
        |r| r.get(0),
    )? {
        Some(id) => id,
        None => query_one(
            conn,
            "INSERT INTO tag (namespace, value, full) VALUES (?1, ?2, ?3) RETURNING id",
            params![tag.namespace, tag.value, buf.as_str()],
            |r| r.get(0),
        )?,
    };
    cache.insert(buf.clone(), id);
    Ok(id)
}

fn category_is_dynamic(conn: &Connection, id: i64) -> Result<bool> {
    let sql = "SELECT search != '' FROM category WHERE id = ?1";
    query_opt(conn, sql, [id], |r| r.get(0))?.ok_or(Error::CategoryNotFound(id))
}

fn require_archive(conn: &Connection, id: i64) -> Result<()> {
    let sql = "SELECT EXISTS(SELECT 1 FROM archive WHERE id = ?1)";
    if !query_one(conn, sql, [id], |r| r.get::<_, bool>(0))? {
        return Err(Error::ArchiveNotFound(id));
    }
    Ok(())
}

fn archive_page_count(conn: &Connection, id: i64) -> Result<u32> {
    let sql = "SELECT page_count FROM archive WHERE id = ?1";
    query_opt(conn, sql, [id], |r| r.get(0))?.ok_or(Error::ArchiveNotFound(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ArchiveMetadata, Error};

    fn meta(path: &str) -> ArchiveMetadata {
        ArchiveMetadata {
            path: path.into(),
            title: path.into(),
            summary: String::new(),
            file_size: 1,
            mtime: 1,
            quick_hash: "quick".into(),
            content_hash: None,
            date_added: 1,
            source_url: None,
            is_new: true,
            lrr_id: None,
        }
    }

    #[test]
    fn a_transaction_rolled_back_by_sqlite_fails_the_whole_batch() {
        let mut store = Store::open(":memory:").unwrap();
        let result = store.write(|w| {
            w.save_archive(None, &meta("before.cbz"), &[])?;
            let aborted = w.savepoint(|w| {
                w.connection.execute_batch("ROLLBACK")?;
                Err::<(), Error>(Error::ArchiveNotFound(0))
            });
            assert!(matches!(aborted, Err(Error::TransactionAborted)));
            assert!(matches!(
                w.savepoint(|w| w.save_archive(None, &meta("after.cbz"), &[])),
                Err(Error::TransactionAborted)
            ));
            aborted?.map(|_| ())
        });
        assert!(result.is_err());
        assert_eq!(store.find_by_path("before.cbz").unwrap(), None);
        assert_eq!(store.find_by_path("after.cbz").unwrap(), None);
    }

    #[test]
    fn lrr_pending_preserves_max_page_finished_and_decodes_legacy_v1_blobs() {
        let mut store = Store::open(":memory:").unwrap();
        let pages: Vec<Page> = (0..8)
            .map(|i| Page {
                entry_name: format!("{i}.jpg"),
                data_offset: 0,
                compressed_size: 1,
                size: 1,
                method: crate::CompressionMethod::Stored,
                width: 10,
                height: 10,
                animated: false,
            })
            .collect();
        let id = store.save_archive(None, &meta("book.cbz"), &pages).unwrap();
        let pending = LrrPending {
            archive: LrrArchive {
                lrr_id: "lrr1".into(),
                title: "书".into(),
                summary: String::new(),
                date_added: Some(100),
                source_url: None,
                is_new: false,
                tags: vec![],
            },
            progress: Some((1, 2000)),
            categories: vec![],
            tankoubons: vec![],
            max_page: Some(7),
        };
        store
            .write(|w| {
                w.stage_lrr_pending("book.cbz", &pending)?;
                assert!(w.apply_lrr_pending(id, "book.cbz")?);
                Ok::<_, Error>(())
            })
            .unwrap();
        let prog = store.archive(id).unwrap().unwrap().progress.unwrap();
        assert_eq!(
            (prog.page, prog.client_time, prog.finished),
            (1, 2000, true)
        );

        // 兼容旧版 4 字段（无 max_page）的 postcard 二进制记录。
        #[derive(serde::Serialize)]
        struct LegacyPending {
            archive: LrrArchive,
            progress: Option<(u32, i64)>,
            categories: Vec<String>,
            tankoubons: Vec<(String, u32)>,
        }
        let legacy_bytes = postcard::to_stdvec(&LegacyPending {
            archive: LrrArchive {
                lrr_id: "lrr2".into(),
                title: "旧书".into(),
                summary: String::new(),
                date_added: Some(100),
                source_url: None,
                is_new: false,
                tags: vec![],
            },
            progress: Some((2, 3000)),
            categories: vec![],
            tankoubons: vec![],
        })
        .unwrap();
        let id2 = store
            .save_archive(None, &meta("legacy.cbz"), &pages)
            .unwrap();
        store
            .write(|w| {
                w.exec(
                    "INSERT INTO lrr_pending (path, data) VALUES (?1, ?2)",
                    params!["legacy.cbz", legacy_bytes],
                )?;
                assert!(w.apply_lrr_pending(id2, "legacy.cbz")?);
                Ok::<_, Error>(())
            })
            .unwrap();
        let prog2 = store.archive(id2).unwrap().unwrap().progress.unwrap();
        assert_eq!(
            (prog2.page, prog2.client_time, prog2.finished),
            (2, 3000, false)
        );

        // 已有 (page=1, client_time=2_000_000, finished=false) 时重跑带 max_page=7（8 页书），
        // 应保留 page=1 与原时间戳并补齐 finished=true；若库里已有更新的 Shuku 进度则不覆写。
        let id3 = store
            .save_archive(None, &meta("rerun.cbz"), &pages)
            .unwrap();
        store
            .write(|w| {
                assert!(w.write_progress(id3, 1, 2_000_000)?);
                Ok::<_, Error>(())
            })
            .unwrap();
        assert!(
            !store
                .archive(id3)
                .unwrap()
                .unwrap()
                .progress
                .unwrap()
                .finished
        );
        assert!(
            store
                .write(|w| w.write_lrr_progress(id3, Some((1, 2_000_000)), Some(7)))
                .unwrap()
        );
        let prog3 = store.archive(id3).unwrap().unwrap().progress.unwrap();
        assert_eq!(
            (prog3.page, prog3.client_time, prog3.finished),
            (1, 2_000_000, true)
        );
        assert!(
            !store
                .write(|w| w.write_lrr_progress(id3, Some((1, 2_000_000)), Some(7)))
                .unwrap(),
            "已读完时同时间戳重跑不再重复写入"
        );

        // 更新的 Shuku 阅读进度（手动取消读完后时间更新）不受较旧 LRR max_page 覆写。
        let id4 = store
            .save_archive(None, &meta("newer.cbz"), &pages)
            .unwrap();
        store
            .write(|w| w.write_progress(id4, 3, 5_000_000))
            .unwrap();
        assert!(
            !store
                .write(|w| w.write_lrr_progress(id4, Some((1, 2_000_000)), Some(7)))
                .unwrap()
        );
        let prog4 = store.archive(id4).unwrap().unwrap().progress.unwrap();
        assert_eq!(
            (prog4.page, prog4.client_time, prog4.finished),
            (3, 5_000_000, false)
        );
    }

    #[test]
    fn batch_rewrite_tags_handles_merges_case_updates_and_is_idempotent() {
        let mut store = Store::open(":memory:").unwrap();
        let mk_tag = |ns: &str, v: &str| Tag {
            namespace: ns.into(),
            value: v.into(),
        };
        let a1 = store.save_archive(None, &meta("a1.cbz"), &[]).unwrap();
        let a2 = store.save_archive(None, &meta("a2.cbz"), &[]).unwrap();
        let a3 = store.save_archive(None, &meta("a3.cbz"), &[]).unwrap();

        // a1 has BOTH English `female:big breasts` and already-Chinese `女性:巨乳` (collision!),
        // plus already-Chinese namespace with English value `其他:ai generated`.
        store
            .replace_tags(
                a1,
                &[
                    mk_tag("female", "big breasts"),
                    mk_tag("女性", "巨乳"),
                    mk_tag("其他", "ai generated"),
                    mk_tag("重新分类", "cosplay"),
                    mk_tag("source", "https://example.org/1"),
                ],
            )
            .unwrap();
        // a2 has `female:big breasts` + `reclass:cosplay` (merges with a1's `重新分类:cosplay` -> `Cosplay`!)
        // + pure rename `male:glasses` -> `男性:眼镜`.
        store
            .replace_tags(
                a2,
                &[
                    mk_tag("female", "big breasts"),
                    mk_tag("reclass", "cosplay"),
                    mk_tag("male", "glasses"),
                ],
            )
            .unwrap();
        // a3 only has untouched tags.
        store
            .replace_tags(a3, &[mk_tag("女性", "巨乳"), mk_tag("event", "C100")])
            .unwrap();

        let translate = |t: &Tag| match (t.namespace.as_str(), t.value.as_str()) {
            ("female", "big breasts") => mk_tag("女性", "巨乳"),
            ("其他", "ai generated") => mk_tag("其他", "AI生成"),
            ("reclass", "cosplay") | ("重新分类", "cosplay") => mk_tag("重新分类", "Cosplay"),
            ("male", "glasses") => mk_tag("男性", "眼镜"),
            _ => t.clone(),
        };

        let dry = store.preview_rewrite_tags(translate, 30).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.tags_matched, 5);
        assert_eq!(dry.archives_affected, 2);
        assert_eq!(dry.tags_merged, 2); // female:big breasts -> 女性:巨乳, reclass:cosplay -> 重新分类:cosplay
        assert_eq!(dry.sample[0].from, "female:big breasts");
        assert_eq!(dry.sample[0].to, "女性:巨乳");
        assert_eq!(dry.sample[0].count, 2);

        // Dry run did not modify DB.
        assert!(
            store
                .archive(a1)
                .unwrap()
                .unwrap()
                .tags
                .contains(&mk_tag("female", "big breasts"))
        );

        let live = store.write(|w| w.rewrite_tags(translate, 30)).unwrap();
        assert!(!live.dry_run);
        assert_eq!(live.tags_matched, dry.tags_matched);
        assert_eq!(live.archives_affected, dry.archives_affected);
        assert_eq!(live.tags_merged, dry.tags_merged);
        assert_eq!(live.sample, dry.sample);

        assert_eq!(
            store.archive(a1).unwrap().unwrap().tags,
            vec![
                mk_tag("source", "https://example.org/1"),
                mk_tag("其他", "AI生成"),
                mk_tag("女性", "巨乳"),
                mk_tag("重新分类", "Cosplay"),
            ]
        );
        assert_eq!(
            store.archive(a2).unwrap().unwrap().tags,
            vec![
                mk_tag("女性", "巨乳"),
                mk_tag("男性", "眼镜"),
                mk_tag("重新分类", "Cosplay"),
            ]
        );
        assert_eq!(
            store.archive(a3).unwrap().unwrap().tags,
            vec![mk_tag("event", "C100"), mk_tag("女性", "巨乳")]
        );

        // Strictly idempotent second run.
        let second_dry = store.preview_rewrite_tags(translate, 30).unwrap();
        assert_eq!(second_dry.tags_matched, 0);
        assert_eq!(second_dry.archives_affected, 0);
        assert_eq!(second_dry.tags_merged, 0);
        assert!(second_dry.sample.is_empty());
        let second_live = store.write(|w| w.rewrite_tags(translate, 30)).unwrap();
        assert_eq!(second_live.tags_matched, 0);
    }

    #[test]
    fn batch_rewrite_tags_handles_chains_swaps_and_dry_run_parity_regardless_of_tag_id_order() {
        let mk_tag = |ns: &str, v: &str| Tag {
            namespace: ns.into(),
            value: v.into(),
        };

        // Test chain (`A -> B`, `B -> C`) in BOTH tag insertion orders (`id(A) < id(B)` and
        // `id(B) < id(A)`), including a source-namespace boundary on the second hop (`B -> source:...`)
        // to prove A's archive is never transitively dragged onto C or into `archive_source`.
        for insert_a_first in [true, false] {
            let mut store = Store::open(":memory:").unwrap();
            let a1 = store.save_archive(None, &meta("chain1.cbz"), &[]).unwrap();
            let a2 = store.save_archive(None, &meta("chain2.cbz"), &[]).unwrap();
            let tag_a = mk_tag("artist", "alpha");
            let tag_b = mk_tag("artist", "beta");
            let tag_c = mk_tag("source", "https://e-hentai.org/g/555/aaaaaaaaaa/");
            if insert_a_first {
                store
                    .replace_tags(a1, std::slice::from_ref(&tag_a))
                    .unwrap();
                store
                    .replace_tags(a2, std::slice::from_ref(&tag_b))
                    .unwrap();
            } else {
                store
                    .replace_tags(a2, std::slice::from_ref(&tag_b))
                    .unwrap();
                store
                    .replace_tags(a1, std::slice::from_ref(&tag_a))
                    .unwrap();
            }

            let chain = |t: &Tag| {
                if *t == tag_a {
                    tag_b.clone()
                } else if *t == tag_b {
                    tag_c.clone()
                } else {
                    t.clone()
                }
            };
            let dry = store.preview_rewrite_tags(chain, 10).unwrap();
            assert_eq!(
                (dry.tags_matched, dry.archives_affected, dry.tags_merged),
                (2, 2, 0),
                "insert_a_first={insert_a_first}"
            );
            let live = store.write(|w| w.rewrite_tags(chain, 10)).unwrap();
            assert_eq!(
                (live.tags_matched, live.archives_affected, live.tags_merged),
                (dry.tags_matched, dry.archives_affected, dry.tags_merged)
            );
            assert_eq!(
                store.archive(a1).unwrap().unwrap().tags,
                vec![tag_b.clone()]
            );
            assert_eq!(
                store.archive(a2).unwrap().unwrap().tags,
                vec![tag_c.clone()]
            );
            assert!(store.archive_sources(a1).unwrap().is_empty());
            assert_eq!(store.archive_sources(a2).unwrap().len(), 1);
            assert_eq!(
                store.archive_sources(a2).unwrap()[0].external_id.as_deref(),
                Some("555")
            );
        }

        // Test swap (`A <-> B`) plus fan-in (`D -> B`) simultaneously.
        let mut store = Store::open(":memory:").unwrap();
        let x = store.save_archive(None, &meta("swap_x.cbz"), &[]).unwrap();
        let y = store.save_archive(None, &meta("swap_y.cbz"), &[]).unwrap();
        let z = store.save_archive(None, &meta("swap_z.cbz"), &[]).unwrap();
        let tag_a = mk_tag("theme", "a");
        let tag_b = mk_tag("theme", "b");
        let tag_d = mk_tag("theme", "d");
        store.replace_tags(x, std::slice::from_ref(&tag_a)).unwrap();
        store.replace_tags(y, std::slice::from_ref(&tag_b)).unwrap();
        store.replace_tags(z, std::slice::from_ref(&tag_d)).unwrap();

        let swap = |t: &Tag| {
            if *t == tag_a || *t == tag_d {
                tag_b.clone()
            } else if *t == tag_b {
                tag_a.clone()
            } else {
                t.clone()
            }
        };
        let dry = store.preview_rewrite_tags(swap, 10).unwrap();
        assert_eq!(
            (dry.tags_matched, dry.archives_affected, dry.tags_merged),
            (3, 3, 1) // A and D both map to B (1 merge); B maps cleanly to A
        );
        let live = store.write(|w| w.rewrite_tags(swap, 10)).unwrap();
        assert_eq!(
            (live.tags_matched, live.archives_affected, live.tags_merged),
            (dry.tags_matched, dry.archives_affected, dry.tags_merged)
        );
        assert_eq!(store.archive(x).unwrap().unwrap().tags, vec![tag_b.clone()]);
        assert_eq!(store.archive(y).unwrap().unwrap().tags, vec![tag_a.clone()]);
        assert_eq!(store.archive(z).unwrap().unwrap().tags, vec![tag_b]);
    }
}
