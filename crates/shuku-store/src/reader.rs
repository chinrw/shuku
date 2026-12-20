use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, Row, params};

use crate::{
    Archive, ArchiveFileEntry, ArchiveMetadata, ArchivePreviewRecord, ArchiveTankoubonRef,
    BrokenArchive, Category, DeviceToken, DuplicateFile, DuplicateGroup, DuplicatesCursor,
    DuplicatesPage, Error, FileSummary, Library, LibraryArchive, LibraryStats, LibraryTag,
    MIGRATIONS, MissingArchive, Page, PreviewTargetState, Progress, Result, ScanEntry, Series, Tag,
    configure, exec, query_one, query_opt, query_vec,
};

/// 只读连接。WAL 模式下读不挡写，写也不挡读；[`crate::Store`] 的写连接也包在这里面。
pub struct Reader {
    /// 关闭要和打开串行，见 [`crate::lifecycle`]，所以由 `Drop` 自己关。
    pub(crate) connection: ManuallyDrop<Connection>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _lifecycle = crate::lifecycle();
        // SAFETY: 只在这里取走一次，之后 `self` 不再被使用。
        unsafe { ManuallyDrop::drop(&mut self.connection) };
    }
}

/// 预编译 `BEGIN`/`COMMIT`/`ROLLBACK` 的只读快照守卫，保证多语句方法共享单一 WAL 快照（INV-S4）。
pub(crate) struct ReadTx<'a>(&'a Connection, bool);

impl<'a> ReadTx<'a> {
    pub(crate) fn run<T>(
        conn: &'a Connection,
        work: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        exec(conn, "BEGIN", [])?;
        let mut guard = Self(conn, false);
        let value = work(conn)?;
        guard.1 = true;
        exec(conn, "COMMIT", [])?;
        Ok(value)
    }
}

impl Drop for ReadTx<'_> {
    fn drop(&mut self) {
        if !self.1 {
            let _ = exec(self.0, "ROLLBACK", []);
        }
    }
}

enum TagPositions {
    Dense(Vec<u32>),
    Sparse(HashMap<i64, u32>),
}

impl TagPositions {
    fn get(&self, id: i64) -> Option<u32> {
        match self {
            Self::Dense(t) => usize::try_from(id)
                .ok()
                .and_then(|i| t.get(i).copied())
                .filter(|&p| p != u32::MAX),
            Self::Sparse(m) => m.get(&id).copied(),
        }
    }
}

impl Reader {
    pub(crate) fn wrap(connection: Connection) -> Self {
        Self {
            connection: ManuallyDrop::new(connection),
        }
    }

    /// 打开只读连接。数据库必须已经由 [`crate::Store::open`] 迁移到当前版本。
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let _lifecycle = crate::lifecycle();
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(path, flags)?;
        configure(&conn)?;
        let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let supported = MIGRATIONS.len() as i64;
        if found != supported {
            return Err(Error::VersionMismatch { found, supported });
        }
        Ok(Self::wrap(conn))
    }

    pub fn has_archives(&self) -> Result<bool> {
        query_one(
            &self.connection,
            "SELECT EXISTS(SELECT 1 FROM archive)",
            [],
            |r| r.get(0),
        )
    }

    /// 返回当前连接的 `PRAGMA data_version`：任一其他连接提交事务后该值必变化，不触发额外文件打开。
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .connection
            .pragma_query_value(None, "data_version", |r| r.get(0))?)
    }

    /// 尚未计算完整指纹的归档数，走部分索引 `archive_missing_content_hash`。
    pub fn unhashed_count(&self) -> Result<u64> {
        let sql = "SELECT count(*) FROM archive WHERE content_hash IS NULL";
        query_one(&self.connection, sql, [], |r| r.get(0))
    }

    pub fn scan_entries(&self) -> Result<Vec<ScanEntry>> {
        let sql = "SELECT id, path, file_size, mtime, quick_hash, missing, content_hash,
                          copy_stamp, series_id, rescan_required
                   FROM archive ORDER BY id";
        query_vec(&self.connection, sql, [], scan_entry)
    }

    pub fn missing_content_hashes(&self, after: i64, limit: usize) -> Result<Vec<ScanEntry>> {
        let sql = "SELECT id, path, file_size, mtime, quick_hash, missing, content_hash,
                          copy_stamp, series_id, rescan_required
                   FROM archive WHERE content_hash IS NULL AND id > ?1 ORDER BY id LIMIT ?2";
        query_vec(
            &self.connection,
            sql,
            params![after, limit as i64],
            scan_entry,
        )
    }

    pub fn archive(&self, id: i64) -> Result<Option<Archive>> {
        ReadTx::run(&self.connection, |tx| read_archive(tx, id))
    }

    /// Read one page in a single SQLite snapshot. Key by (ID, image revision)
    /// so a rescan cannot attach a replacement file to a stale search hit.
    pub fn file_summaries(&self, ids: &[i64]) -> Result<HashMap<(i64, i64), FileSummary>> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let params = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "SELECT a.id, a.image_revision, a.path, a.file_size, count(c.archive_id)
             FROM archive a LEFT JOIN archive_copy c ON c.archive_id = a.id
             WHERE a.id IN ({params}) AND a.missing = 0 AND a.rescan_required = 0
             GROUP BY a.id"
        );
        let mut stmt = self.connection.prepare_cached(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(ids), |r| {
            Ok((
                (r.get(0)?, r.get(1)?),
                FileSummary {
                    path: r.get(2)?,
                    file_size: r.get(3)?,
                    copy_count: r.get(4)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keyset-paginated listing of primary files and copies inside a single WAL snapshot (INV-S4).
    /// Returns `(data_version, total, items, next_after)` using only library-relative paths.
    pub fn archive_files_page(
        &self,
        after: i64,
        limit: usize,
        include_missing: bool,
    ) -> Result<(i64, u64, Vec<ArchiveFileEntry>, Option<i64>)> {
        ReadTx::run(&self.connection, |tx| {
            let total: u64 = if include_missing {
                query_one(tx, "SELECT count(*) FROM archive", [], |r| r.get(0))?
            } else {
                query_one(
                    tx,
                    "SELECT count(*) FROM archive WHERE missing = 0",
                    [],
                    |r| r.get(0),
                )?
            };
            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;
            let sql = if include_missing {
                "SELECT id, title, path, file_size, mtime, page_count, quick_hash, content_hash,
                        image_revision, missing, rescan_required
                 FROM archive WHERE id > ?1 ORDER BY id LIMIT ?2"
            } else {
                "SELECT id, title, path, file_size, mtime, page_count, quick_hash, content_hash,
                        image_revision, missing, rescan_required
                 FROM archive WHERE missing = 0 AND id > ?1 ORDER BY id LIMIT ?2"
            };
            let fetch = limit.saturating_add(1) as i64;
            let mut items = query_vec(tx, sql, params![after, fetch], |r| {
                Ok(ArchiveFileEntry {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    path: r.get(2)?,
                    copies: Vec::new(),
                    file_size: r.get(3)?,
                    mtime: r.get(4)?,
                    page_count: r.get(5)?,
                    quick_hash: r.get(6)?,
                    content_hash: r.get(7)?,
                    image_revision: r.get(8)?,
                    missing: r.get(9)?,
                    rescan_required: r.get(10)?,
                })
            })?;
            let more = items.len() > limit;
            if more {
                items.truncate(limit);
            }
            let next_after = if more {
                items.last().map(|i| i.id)
            } else {
                None
            };
            if !items.is_empty() {
                let ids: Vec<i64> = items.iter().map(|i| i.id).collect();
                let pos: HashMap<i64, usize> =
                    ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
                let placeholders = vec!["?"; ids.len()].join(",");
                let copy_sql = format!(
                    "SELECT archive_id, path FROM archive_copy
                     WHERE archive_id IN ({placeholders}) ORDER BY archive_id, path"
                );
                let mut stmt = tx.prepare_cached(&copy_sql)?;
                let mut rows = stmt.query(rusqlite::params_from_iter(ids.iter()))?;
                while let Some(r) = rows.next()? {
                    let id: i64 = r.get(0)?;
                    let path: String = r.get(1)?;
                    if let Some(&idx) = pos.get(&id) {
                        items[idx].copies.push(path);
                    }
                }
            }
            Ok((data_version, total, items, next_after))
        })
    }

    /// Load both sides of a version-link preview inside one consistent WAL snapshot (INV-S4).
    pub fn archive_preview_pair(
        &self,
        source_id: i64,
        target_id: i64,
    ) -> Result<(i64, PreviewTargetState, PreviewTargetState)> {
        ReadTx::run(&self.connection, |tx| {
            let src = read_preview_state(tx, source_id)?;
            let dst = read_preview_state(tx, target_id)?;
            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;
            Ok((data_version, src, dst))
        })
    }

    pub fn pages(&self, id: i64) -> Result<Vec<Page>> {
        read_pages(&self.connection, id)
    }

    pub fn archive_with_pages(&self, id: i64) -> Result<Option<(Archive, Vec<Page>)>> {
        ReadTx::run(&self.connection, |tx| match read_archive(tx, id)? {
            Some(archive) => Ok(Some((archive, read_pages(tx, id)?))),
            None => Ok(None),
        })
    }

    pub fn find_by_path(&self, path: &str) -> Result<Option<i64>> {
        find_by_path(&self.connection, path)
    }

    pub fn device_tokens(&self) -> Result<Vec<DeviceToken>> {
        let sql = "SELECT id, name, created_at, last_used_at FROM device_token ORDER BY id";
        query_vec(&self.connection, sql, [], device_token)
    }

    pub fn device_token_by_hash(&self, hash: &str) -> Result<Option<DeviceToken>> {
        let sql = "SELECT id, name, created_at, last_used_at FROM device_token WHERE hash = ?1";
        query_opt(&self.connection, sql, [hash], device_token)
    }

    pub fn setting<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        read_setting(&self.connection, key)
    }

    pub fn lrr_pending_count(&self) -> Result<u64> {
        query_one(
            &self.connection,
            "SELECT count(*) FROM lrr_pending",
            [],
            |r| r.get(0),
        )
    }

    /// 一次读出搜索快照需要的全部数据，全部来自同一个只读快照。
    pub fn library(&self) -> Result<Library> {
        self.library_with_series(|_, _, _, _| {})
    }

    /// 读出搜索快照并在同一只读事务里遍历属于有效系列的成员 `(series_id, series_name, path, title)`，
    /// 不在 [`LibraryArchive`] 中常驻路径字符串。
    pub fn library_with_series(
        &self,
        mut on_series_member: impl FnMut(i64, &str, &str, &str),
    ) -> Result<Library> {
        ReadTx::run(&self.connection, |tx| {
            let mut tag_ids = Vec::new();
            let mut max_tag_id = -1i64;
            let mut stmt =
                tx.prepare_cached("SELECT id, namespace, value, full FROM tag ORDER BY full")?;
            let tags = stmt
                .query_map([], |r| {
                    let tag = Tag {
                        namespace: r.get(1)?,
                        value: r.get(2)?,
                    };
                    Ok((
                        r.get::<_, i64>(0)?,
                        LibraryTag {
                            tag,
                            full: r.get(3)?,
                        },
                    ))
                })?
                .map(|row| {
                    let (id, tag) = row?;
                    max_tag_id = max_tag_id.max(id);
                    tag_ids.push(id);
                    Ok(tag)
                })
                .collect::<Result<Vec<_>>>()?;
            drop(stmt);
            let positions = build_tag_positions(&tag_ids, max_tag_id);
            let names = read_series_names(tx)?;
            let sql = "SELECT id, title, page_count, quick_hash, is_new, date_added, source_url,
                              series_id, volume, image_revision,
                              CASE WHEN series_id IS NOT NULL THEN path END
                       FROM archive WHERE missing = 0 ORDER BY id";
            let mut archives = query_vec(tx, sql, [], |r| {
                let title: String = r.get(1)?;
                let series = r.get::<_, Option<i64>>(7)?;
                let volume = r.get::<_, Option<f64>>(8)?.unwrap_or(0.0);
                let active = series.and_then(|id| names.get(&id).map(|name| (id, name.as_str())));
                if let Some((sid, name)) = active
                    && let Some(path) = r.get::<_, Option<String>>(10)?
                {
                    on_series_member(sid, name, &path, &title);
                }
                Ok(LibraryArchive {
                    id: r.get(0)?,
                    title,
                    page_count: r.get(2)?,
                    quick_hash: r.get(3)?,
                    image_revision: r.get(9)?,
                    is_new: r.get(4)?,
                    date_added: r.get(5)?,
                    source_url: r.get(6)?,
                    tags: Vec::new(),
                    series: active.map(|(id, _)| (id, volume)),
                })
            })?;
            let series = group_series(names, &archives);
            let mut stmt = tx
                .prepare_cached("SELECT archive_id, tag_id FROM archive_tag ORDER BY archive_id")?;
            let mut rows = stmt.query([])?;
            let (mut idx, mut buf) = (0usize, Vec::<u32>::with_capacity(64));
            while let Some(r) = rows.next()? {
                let aid: i64 = r.get(0)?;
                if idx < archives.len() && archives[idx].id < aid {
                    if !buf.is_empty() {
                        buf.sort_unstable();
                        archives[idx].tags = buf.as_slice().to_vec();
                        buf.clear();
                    }
                    idx += 1;
                    while idx < archives.len() && archives[idx].id < aid {
                        idx += 1;
                    }
                }
                if idx < archives.len()
                    && archives[idx].id == aid
                    && let Some(pos) = positions.get(r.get::<_, i64>(1)?)
                {
                    buf.push(pos);
                }
            }
            if idx < archives.len() && !buf.is_empty() {
                buf.sort_unstable();
                archives[idx].tags = buf.as_slice().to_vec();
            }
            drop(rows);
            drop(stmt);
            let progress = read_all_progress(tx)?;
            let categories = read_categories(tx)?;
            Ok(Library {
                tags,
                archives,
                progress,
                categories,
                series,
            })
        })
    }

    pub fn archives_without_series(&self) -> Result<Vec<(i64, String)>> {
        let sql = "SELECT id, path FROM archive WHERE series_id IS NULL ORDER BY id";
        query_vec(&self.connection, sql, [], |r| Ok((r.get(0)?, r.get(1)?)))
    }

    pub fn archive_series(&self, id: i64) -> Result<Option<Series>> {
        ReadTx::run(&self.connection, |tx| {
            let sql = "SELECT series_id FROM archive WHERE id = ?1 AND missing = 0";
            let Some(series) = query_opt(tx, sql, [id], |r| r.get::<_, Option<i64>>(0))?.flatten()
            else {
                return Ok(None);
            };
            let name = query_one(tx, "SELECT name FROM series WHERE id = ?1", [series], |r| {
                r.get(0)
            })?;
            let vsql =
                "SELECT id FROM archive WHERE series_id = ?1 AND missing = 0 ORDER BY volume, id";
            let volumes = query_vec(tx, vsql, [series], |r| r.get(0))?;
            Ok((volumes.len() >= 2).then_some(Series {
                id: series,
                name,
                volumes,
            }))
        })
    }

    pub fn categories(&self) -> Result<Vec<Category>> {
        ReadTx::run(&self.connection, read_categories)
    }

    pub fn archive_categories(&self, id: i64) -> Result<Vec<i64>> {
        let sql =
            "SELECT category_id FROM category_archive WHERE archive_id = ?1 ORDER BY category_id";
        query_vec(&self.connection, sql, [id], |r| r.get(0))
    }

    pub fn progress(&self) -> Result<HashMap<i64, Progress>> {
        read_all_progress(&self.connection)
    }

    /// 控制台概览用的计数，单次扫描 `archive` 聚合全部列。
    pub fn stats(&self) -> Result<LibraryStats> {
        let sql = "SELECT count(*), coalesce(sum(page_count), 0), coalesce(sum(file_size), 0),
                          count(content_hash), count(lrr_id),
                          (SELECT count(*) FROM progress), (SELECT count(*) FROM lrr_pending),
                          (SELECT count(*) FROM category), (SELECT count(*) FROM tankoubon),
                          coalesce(sum(broken_pages > 0), 0), coalesce(sum(missing = 1), 0)
                   FROM archive";
        query_one(&self.connection, sql, [], |r| {
            Ok(LibraryStats {
                archives: r.get(0)?,
                pages: r.get(1)?,
                bytes: r.get(2)?,
                hashed: r.get(3)?,
                lrr_imported: r.get(4)?,
                with_progress: r.get(5)?,
                lrr_pending: r.get(6)?,
                categories: r.get(7)?,
                tankoubons: r.get(8)?,
                with_broken_pages: r.get(9)?,
                missing: r.get(10)?,
            })
        })
    }

    pub fn missing_archives(&self, limit: usize) -> Result<(u64, Vec<MissingArchive>)> {
        ReadTx::run(&self.connection, |tx| {
            let total = query_one(
                tx,
                "SELECT count(*) FROM archive WHERE missing = 1",
                [],
                |r| r.get(0),
            )?;
            let sql = "SELECT id, path, title FROM archive WHERE missing = 1 ORDER BY id LIMIT ?1";
            let items = query_vec(tx, sql, [limit as i64], |r| {
                Ok(MissingArchive {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    title: r.get(2)?,
                })
            })?;
            Ok((total, items))
        })
    }

    pub fn broken_archives(&self, limit: usize) -> Result<(u64, Vec<BrokenArchive>)> {
        ReadTx::run(&self.connection, |tx| {
            let total = query_one(
                tx,
                "SELECT count(*) FROM archive WHERE broken_pages > 0",
                [],
                |r| r.get(0),
            )?;
            let sql =
                "SELECT id, path, title FROM archive WHERE broken_pages > 0 ORDER BY path LIMIT ?1";
            let rows = query_vec(tx, sql, [limit as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut archives = Vec::with_capacity(rows.len());
            for (id, path, title) in rows {
                let pages = read_pages(tx, id)?
                    .into_iter()
                    .filter(|p| p.width == 0)
                    .map(|p| p.entry_name)
                    .collect();
                archives.push(BrokenArchive {
                    id,
                    path,
                    title,
                    pages,
                });
            }
            Ok((total, archives))
        })
    }

    /// 控制台优先列出仍有多个归档 ID 的组；排除 `content_hash IS NULL`（INV-S5）。
    pub fn duplicates(&self, limit: usize) -> Result<(u64, Vec<Vec<DuplicateFile>>)> {
        // 先沿完整指纹索引分组；只有单 ID 的组才需判断是否另有副本。
        const CTE: &str = "WITH groups AS (
            SELECT content_hash, count(*) > 1 AS pending
            FROM archive WHERE content_hash IS NOT NULL GROUP BY content_hash
            HAVING count(*) > 1 OR min(id) IN (SELECT archive_id FROM archive_copy)
        )";
        ReadTx::run(&self.connection, |tx| {
            let total: u64 =
                query_one(tx, &format!("{CTE} SELECT count(*) FROM groups"), [], |r| {
                    r.get(0)
                })?;
            if total == 0 || limit == 0 {
                return Ok((total, Vec::new()));
            }
            let sql = format!(
                "{CTE}, top AS (SELECT content_hash FROM groups ORDER BY pending DESC, content_hash LIMIT ?1)
                 SELECT content_hash, id, path, title, file_size FROM archive
                 WHERE content_hash IN (SELECT content_hash FROM top)
                 UNION ALL
                 SELECT a.content_hash, a.id, c.path, a.title, a.file_size
                 FROM archive a JOIN archive_copy c ON c.archive_id = a.id
                 WHERE a.content_hash IN (SELECT content_hash FROM top)
                 ORDER BY 1, 3"
            );
            let mut stmt = tx.prepare_cached(&sql)?;
            let mut rows = stmt.query([limit as i64])?;
            let mut groups: Vec<Vec<DuplicateFile>> = Vec::new();
            while let Some(r) = rows.next()? {
                let hash: String = r.get(0)?;
                let file = DuplicateFile {
                    content_hash: hash.clone(),
                    id: r.get(1)?,
                    path: r.get(2)?,
                    title: r.get(3)?,
                    file_size: r.get(4)?,
                };
                match groups.last_mut() {
                    Some(g) if g[0].content_hash == hash => g.push(file),
                    _ => groups.push(vec![file]),
                }
            }
            Ok((total, groups))
        })
    }

    /// Stable keyset-paginated duplicate groups ordered by `(pending DESC, content_hash ASC)`,
    /// with snapshot invalidation whenever duplicate groups change between pages (INV-S4, INV-S5).
    /// Uses covering index `archive_by_content` and `archive_copy` first so non-duplicate rows
    /// never touch the main `archive` table.
    pub fn duplicates_page(
        &self,
        limit: usize,
        cursor: Option<&DuplicatesCursor>,
    ) -> Result<DuplicatesPage> {
        const DUP_HASHES_SQL: &str = "
            SELECT content_hash FROM archive
            WHERE content_hash IS NOT NULL
            GROUP BY content_hash HAVING count(*) > 1
            UNION
            SELECT a.content_hash FROM archive_copy c
            JOIN archive a ON a.id = c.archive_id
            WHERE a.content_hash IS NOT NULL";

        ReadTx::run(&self.connection, |tx| {
            let cand_hashes: Vec<String> =
                query_vec(tx, DUP_HASHES_SQL, [], |r| r.get::<_, String>(0))?;
            let mut by_hash_meta: HashMap<String, DupHeader> =
                HashMap::with_capacity(cand_hashes.len());
            for chunk in cand_hashes.chunks(400) {
                let placeholders = vec!["?"; chunk.len()].join(",");
                let sql = format!(
                    "SELECT content_hash, 0 AS is_copy, id, path, mtime FROM archive
                     WHERE content_hash IN ({placeholders})
                     UNION ALL
                     SELECT a.content_hash, 1 AS is_copy, a.id, c.path, c.mtime
                     FROM archive a JOIN archive_copy c ON c.archive_id = a.id
                     WHERE a.content_hash IN ({placeholders})
                     ORDER BY 1, 2, 4, 3"
                );
                let mut stmt = tx.prepare_cached(&sql)?;
                let params = chunk.iter().chain(chunk.iter());
                let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
                while let Some(r) = rows.next()? {
                    let hash: String = r.get(0)?;
                    let is_copy: bool = r.get::<_, i64>(1)? != 0;
                    let id: i64 = r.get(2)?;
                    let path: String = r.get(3)?;
                    let mtime: i64 = r.get(4)?;
                    let entry = by_hash_meta
                        .entry(hash.clone())
                        .or_insert_with(|| DupHeader {
                            hash,
                            pending: false,
                            primary_count: 0,
                            rows: Vec::new(),
                        });
                    if !is_copy {
                        entry.primary_count += 1;
                    }
                    entry.rows.push((is_copy, id, path, mtime));
                }
            }
            let mut headers: Vec<DupHeader> = by_hash_meta
                .into_values()
                .filter(|h| h.rows.len() > 1)
                .map(|mut h| {
                    h.pending = h.primary_count > 1;
                    h
                })
                .collect();
            headers.sort_by(|a, b| b.pending.cmp(&a.pending).then_with(|| a.hash.cmp(&b.hash)));
            let version = duplicates_snapshot_version(&headers);
            let total = headers.len() as u64;

            if let Some(cur) = cursor
                && cur.version != version
            {
                return Err(Error::StaleCursor);
            }

            let start = match cursor {
                None => 0,
                Some(cur) => headers.partition_point(|h| {
                    (h.pending && !cur.pending)
                        || (h.pending == cur.pending
                            && h.hash.as_str() <= cur.content_hash.as_str())
                }),
            };

            let end = start.saturating_add(limit).min(headers.len());
            let more = end < headers.len();
            let slice = &headers[start..end];
            if slice.is_empty() {
                return Ok(DuplicatesPage {
                    total,
                    version,
                    groups: Vec::new(),
                    next_cursor: None,
                    more: false,
                });
            }

            let hashes: Vec<&str> = slice.iter().map(|h| h.hash.as_str()).collect();
            let placeholders = vec!["?"; hashes.len()].join(",");
            let detail_sql = format!(
                "SELECT content_hash, id, path, title, file_size FROM archive
                 WHERE content_hash IN ({placeholders})
                 UNION ALL
                 SELECT a.content_hash, a.id, c.path, a.title, a.file_size
                 FROM archive a JOIN archive_copy c ON c.archive_id = a.id
                 WHERE a.content_hash IN ({placeholders})
                 ORDER BY 1, 3, 2"
            );
            let mut by_hash: HashMap<String, Vec<DuplicateFile>> =
                HashMap::with_capacity(slice.len());
            {
                let mut stmt = tx.prepare_cached(&detail_sql)?;
                let params = hashes.iter().chain(hashes.iter());
                let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
                while let Some(r) = rows.next()? {
                    let hash: String = r.get(0)?;
                    let file = DuplicateFile {
                        content_hash: hash.clone(),
                        id: r.get(1)?,
                        path: r.get(2)?,
                        title: r.get(3)?,
                        file_size: r.get(4)?,
                    };
                    by_hash.entry(hash).or_default().push(file);
                }
            }

            let mut groups = Vec::with_capacity(slice.len());
            for h in slice {
                if let Some(files) = by_hash.remove(h.hash.as_str()) {
                    groups.push(DuplicateGroup {
                        content_hash: h.hash.clone(),
                        pending: h.pending,
                        files,
                    });
                }
            }
            let next_cursor = if more {
                slice.last().map(|h| {
                    DuplicatesCursor {
                        version: version.clone(),
                        pending: h.pending,
                        content_hash: h.hash.clone(),
                    }
                    .encode()
                })
            } else {
                None
            };
            Ok(DuplicatesPage {
                total,
                version,
                groups,
                next_cursor,
                more,
            })
        })
    }

    /// Bounded, indexed candidate buckets for near-version detection (no all-pairs library scan).
    /// Returns `(data_version, total_buckets, buckets, next_offset)` where each bucket carries its
    /// indexed grouping key (`content_hash`, `page_fingerprint`, `source:eh_gid`, or `source:url`)
    /// and up to `max_members` archives loaded inside one WAL snapshot (INV-S4).
    pub fn near_version_buckets(
        &self,
        archive_id: Option<i64>,
        offset: usize,
        limit: usize,
        max_members: usize,
    ) -> Result<(i64, u64, Vec<NearVersionBucket>)> {
        ReadTx::run(&self.connection, |tx| {
            let mut raw_keys: Vec<(String, String, Vec<i64>)> = Vec::new();
            if let Some(target_id) = archive_id {
                let Some((ch, pf)) = query_opt(
                    tx,
                    "SELECT content_hash, page_fingerprint FROM archive WHERE id = ?1",
                    [target_id],
                    |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?,
                            r.get::<_, Option<Vec<u8>>>(1)?,
                        ))
                    },
                )?
                else {
                    return Err(Error::ArchiveNotFound(target_id));
                };
                if let Some(hash) = ch {
                    let mut ids = query_vec(
                        tx,
                        "SELECT id FROM archive WHERE content_hash = ?1
                         ORDER BY (id != ?2), id LIMIT ?3",
                        params![hash, target_id, max_members as i64],
                        |r| r.get::<_, i64>(0),
                    )?;
                    ids.sort_unstable();
                    if ids.len() > 1 {
                        raw_keys.push(("content_hash".into(), hash, ids));
                    }
                }
                if let Some(fp) = pf {
                    let distinct_ch: i64 = query_one(
                        tx,
                        "SELECT count(DISTINCT coalesce(content_hash, '')) FROM archive
                         WHERE (missing = 0 OR id = ?2) AND page_fingerprint = ?1",
                        params![fp, target_id],
                        |r| r.get(0),
                    )?;
                    if distinct_ch > 1 {
                        let mut ids = query_vec(
                            tx,
                            "SELECT id FROM archive
                             WHERE (missing = 0 OR id = ?2) AND page_fingerprint = ?1
                             ORDER BY (id != ?2), id LIMIT ?3",
                            params![fp, target_id, max_members as i64],
                            |r| r.get::<_, i64>(0),
                        )?;
                        ids.sort_unstable();
                        if ids.len() > 1 {
                            let key = bytes_hex(&fp);
                            raw_keys.push(("page_fingerprint".into(), key, ids));
                        }
                    }
                }
                let src_keys = query_vec(
                    tx,
                    "SELECT DISTINCT kind, key FROM archive_source_index WHERE archive_id = ?1 ORDER BY kind, key",
                    [target_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )?;
                for (kind, key) in src_keys {
                    let mut ids = query_vec(
                        tx,
                        "SELECT DISTINCT archive_id FROM archive_source_index
                         WHERE kind = ?1 AND key = ?2
                         ORDER BY (archive_id != ?3), archive_id LIMIT ?4",
                        params![kind, key, target_id, max_members as i64],
                        |r| r.get::<_, i64>(0),
                    )?;
                    ids.sort_unstable();
                    if ids.len() > 1 {
                        raw_keys.push((format!("source:{kind}"), key, ids));
                    }
                }
            } else {
                // Covering-index GROUP BY queries only (uses archive_by_content, archive_by_pages,
                // and archive_source_index PK without touching main archive rows for unique books).
                let ch_keys = query_vec(
                    tx,
                    "SELECT content_hash FROM archive WHERE content_hash IS NOT NULL
                     GROUP BY content_hash HAVING count(*) > 1 ORDER BY content_hash",
                    [],
                    |r| r.get::<_, String>(0),
                )?;
                for hash in ch_keys {
                    raw_keys.push(("content_hash".into(), hash, Vec::new()));
                }
                let pf_candidates = query_vec(
                    tx,
                    "SELECT page_fingerprint FROM archive
                     WHERE missing = 0 AND page_fingerprint IS NOT NULL
                     GROUP BY page_fingerprint HAVING count(*) > 1
                     ORDER BY page_fingerprint",
                    [],
                    |r| r.get::<_, Vec<u8>>(0),
                )?;
                for fp in pf_candidates {
                    let distinct_ch: i64 = query_one(
                        tx,
                        "SELECT count(DISTINCT coalesce(content_hash, '')) FROM archive
                         WHERE missing = 0 AND page_fingerprint = ?1",
                        [&fp],
                        |r| r.get(0),
                    )?;
                    if distinct_ch > 1 {
                        raw_keys.push(("page_fingerprint".into(), bytes_hex(&fp), Vec::new()));
                    }
                }
                let src_keys = query_vec(
                    tx,
                    "SELECT kind, key FROM archive_source_index
                     GROUP BY kind, key HAVING count(DISTINCT archive_id) > 1
                     ORDER BY kind, key",
                    [],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )?;
                for (kind, key) in src_keys {
                    raw_keys.push((format!("source:{kind}"), key, Vec::new()));
                }
            }
            let data_version: i64 = tx.pragma_query_value(None, "data_version", |r| r.get(0))?;

            let total = raw_keys.len() as u64;
            let page_slice: Vec<_> = raw_keys.into_iter().skip(offset).take(limit).collect();
            let mut buckets = Vec::with_capacity(page_slice.len());
            for (signal, key, mut ids) in page_slice {
                if ids.is_empty() {
                    ids = match signal.as_str() {
                        "content_hash" => query_vec(
                            tx,
                            "SELECT id FROM archive WHERE content_hash = ?1 ORDER BY id LIMIT ?2",
                            params![key, max_members as i64],
                            |r| r.get::<_, i64>(0),
                        )?,
                        "page_fingerprint" => {
                            let bytes = hex_bytes(&key).unwrap_or_default();
                            query_vec(
                                tx,
                                "SELECT id FROM archive WHERE missing = 0 AND page_fingerprint = ?1 ORDER BY id LIMIT ?2",
                                params![bytes, max_members as i64],
                                |r| r.get::<_, i64>(0),
                            )?
                        }
                        other => {
                            let kind = other.strip_prefix("source:").unwrap_or(other);
                            query_vec(
                                tx,
                                "SELECT DISTINCT archive_id FROM archive_source_index
                                 WHERE kind = ?1 AND key = ?2 ORDER BY archive_id LIMIT ?3",
                                params![kind, key, max_members as i64],
                                |r| r.get::<_, i64>(0),
                            )?
                        }
                    };
                }
                let mut members = Vec::with_capacity(ids.len());
                for id in ids {
                    if let Some(archive) = read_archive(tx, id)? {
                        let page_fp: Option<Vec<u8>> = query_opt(
                            tx,
                            "SELECT page_fingerprint FROM archive WHERE id = ?1",
                            [id],
                            |r| r.get(0),
                        )?
                        .flatten();
                        members.push((archive, page_fp));
                    }
                }
                if members.len() > 1 {
                    buckets.push(NearVersionBucket {
                        signal,
                        key,
                        members,
                    });
                }
            }
            Ok((data_version, total, buckets))
        })
    }
}

#[derive(Debug, Clone)]
pub struct NearVersionBucket {
    pub signal: String,
    pub key: String,
    pub members: Vec<(Archive, Option<Vec<u8>>)>,
}

struct DupHeader {
    hash: String,
    pending: bool,
    primary_count: usize,
    /// Sorted `(is_copy, archive_id, path, mtime)` entries for overflow-free snapshot digesting.
    rows: Vec<(bool, i64, String, i64)>,
}

fn bytes_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn hex_bytes(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for i in (0..hex.len()).step_by(2) {
        out.push(u8::from_str_radix(&hex[i..i + 2], 16).ok()?);
    }
    Some(out)
}

fn duplicates_snapshot_version(headers: &[DupHeader]) -> String {
    // Two independent 64-bit FNV-1a lanes over every duplicate group header and sorted file entry.
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mix = |h1: &mut u64, h2: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h1 ^= u64::from(b);
            *h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
            *h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(b);
            *h2 = h2.rotate_left(13);
        }
    };
    mix(&mut h1, &mut h2, &(headers.len() as u64).to_le_bytes());
    for h in headers {
        mix(&mut h1, &mut h2, &(h.hash.len() as u64).to_le_bytes());
        mix(&mut h1, &mut h2, h.hash.as_bytes());
        mix(&mut h1, &mut h2, &[u8::from(h.pending)]);
        mix(&mut h1, &mut h2, &(h.rows.len() as u64).to_le_bytes());
        for (is_copy, id, path, mtime) in &h.rows {
            mix(&mut h1, &mut h2, &[u8::from(*is_copy)]);
            mix(&mut h1, &mut h2, &id.to_le_bytes());
            mix(&mut h1, &mut h2, &(path.len() as u64).to_le_bytes());
            mix(&mut h1, &mut h2, path.as_bytes());
            mix(&mut h1, &mut h2, &mtime.to_le_bytes());
        }
    }
    format!("{h1:016x}{h2:016x}")
}

fn build_tag_positions(tag_ids: &[i64], max_id: i64) -> TagPositions {
    if max_id >= 0 && (max_id as usize) < tag_ids.len().saturating_mul(4).saturating_add(1024) {
        let mut table = vec![u32::MAX; max_id as usize + 1];
        for (pos, &id) in tag_ids.iter().enumerate() {
            if let Ok(index) = usize::try_from(id) {
                table[index] = pos as u32;
            }
        }
        TagPositions::Dense(table)
    } else {
        let map = tag_ids
            .iter()
            .enumerate()
            .map(|(p, &id)| (id, p as u32))
            .collect();
        TagPositions::Sparse(map)
    }
}

fn scan_entry(r: &Row<'_>) -> rusqlite::Result<ScanEntry> {
    Ok(ScanEntry {
        id: r.get(0)?,
        path: r.get(1)?,
        file_size: r.get(2)?,
        mtime: r.get(3)?,
        quick_hash: r.get(4)?,
        missing: r.get(5)?,
        content_hash: r.get(6)?,
        copy_stamp: r.get(7)?,
        series_id: r.get(8)?,
        rescan_required: r.get(9)?,
    })
}

fn read_series_names(conn: &Connection) -> Result<HashMap<i64, String>> {
    let sql = "SELECT series.id, series.name FROM series
               JOIN archive ON archive.series_id = series.id AND archive.missing = 0
               GROUP BY series.id HAVING count(*) >= 2";
    Ok(query_vec(conn, sql, [], |r| Ok((r.get(0)?, r.get(1)?)))?
        .into_iter()
        .collect())
}

fn group_series(names: HashMap<i64, String>, archives: &[LibraryArchive]) -> Vec<Series> {
    if names.is_empty() {
        return Vec::new();
    }
    let mut members: Vec<_> = archives
        .iter()
        .filter_map(|a| a.series.map(|(s, v)| (s, v, a.id)))
        .collect();
    members.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut series: Vec<_> = names
        .into_iter()
        .map(|(id, name)| Series {
            id,
            name,
            volumes: Vec::new(),
        })
        .collect();
    series.sort_unstable_by_key(|s| s.id);
    for (id, _, archive) in members {
        if let Ok(pos) = series.binary_search_by_key(&id, |s| s.id) {
            series[pos].volumes.push(archive);
        }
    }
    series
}

pub(crate) fn read_pages(conn: &Connection, id: i64) -> Result<Vec<Page>> {
    let sql = "SELECT pages FROM page_list WHERE archive_id = ?1";
    match query_opt(conn, sql, [id], |r| r.get::<_, Vec<u8>>(0))? {
        Some(bytes) => Ok(postcard::from_bytes(&bytes)?),
        None => Ok(Vec::new()),
    }
}

fn read_all_progress(conn: &Connection) -> Result<HashMap<i64, Progress>> {
    let sql = "SELECT archive_id, page, client_time, updated_at, finished FROM progress";
    let rows = query_vec(conn, sql, [], |r| {
        let p = Progress {
            page: r.get(1)?,
            client_time: r.get(2)?,
            updated_at: r.get(3)?,
            finished: r.get(4)?,
        };
        Ok((r.get(0)?, p))
    })?;
    Ok(rows.into_iter().collect())
}

/// 不自己开事务，调用方须在事务内调用以保证同一快照。
pub(crate) fn read_archive(conn: &Connection, id: i64) -> Result<Option<Archive>> {
    let sql = "SELECT a.id, a.path, a.title, a.summary, a.file_size, a.mtime, a.quick_hash,
                      a.content_hash, a.page_count, a.date_added, a.source_url, a.is_new,
                      a.lrr_id, a.missing, a.copy_stamp,
                      p.page, p.client_time, p.updated_at, p.finished,
                      EXISTS(SELECT 1 FROM archive_copy WHERE archive_id = a.id), a.image_revision
               FROM archive a LEFT JOIN progress p ON p.archive_id = a.id WHERE a.id = ?1";
    let found = query_opt(conn, sql, [id], |r| {
        let progress = match r.get::<_, Option<u32>>(15)? {
            Some(page) => Some(Progress {
                page,
                client_time: r.get(16)?,
                updated_at: r.get(17)?,
                finished: r.get(18)?,
            }),
            None => None,
        };
        let metadata = ArchiveMetadata {
            path: r.get(1)?,
            title: r.get(2)?,
            summary: r.get(3)?,
            file_size: r.get(4)?,
            mtime: r.get(5)?,
            quick_hash: r.get(6)?,
            content_hash: r.get(7)?,
            date_added: r.get(9)?,
            source_url: r.get(10)?,
            is_new: r.get(11)?,
            lrr_id: r.get(12)?,
        };
        let archive = Archive {
            copies: Vec::new(),
            copy_stamp: r.get(14)?,
            id: r.get(0)?,
            image_revision: r.get(20)?,
            missing: r.get(13)?,
            metadata,
            page_count: r.get(8)?,
            tags: Vec::new(),
            progress,
        };
        Ok((archive, r.get::<_, bool>(19)?))
    })?;
    let Some((mut archive, has_copies)) = found else {
        return Ok(None);
    };
    if has_copies {
        let csql =
            "SELECT path, mtime, stamp FROM archive_copy WHERE archive_id = ?1 ORDER BY path";
        archive.copies = query_vec(conn, csql, [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    }
    let tsql =
        "SELECT tag.namespace, tag.value FROM tag JOIN archive_tag ON tag.id = archive_tag.tag_id
                WHERE archive_tag.archive_id = ?1 ORDER BY tag.full";
    archive.tags = query_vec(conn, tsql, [id], |r| {
        Ok(Tag {
            namespace: r.get(0)?,
            value: r.get(1)?,
        })
    })?;
    Ok(Some(archive))
}

pub(crate) fn find_by_path(conn: &Connection, path: &str) -> Result<Option<i64>> {
    let sql = "SELECT id FROM archive WHERE path = ?1 UNION ALL SELECT archive_id FROM archive_copy WHERE path = ?1";
    query_opt(conn, sql, [path], |r| r.get(0))
}

fn read_preview_state(tx: &Connection, id: i64) -> Result<PreviewTargetState> {
    let Some(archive) = read_archive(tx, id)? else {
        let redirected: Option<i64> = query_opt(
            tx,
            "SELECT archive_id FROM archive_redirect WHERE old_id = ?1",
            [id],
            |r| r.get(0),
        )?;
        return Ok(match redirected {
            Some(target) => PreviewTargetState::Redirected(target),
            None => PreviewTargetState::NotFound,
        });
    };
    let pages = read_pages(tx, id)?;
    let categories = query_vec(
        tx,
        "SELECT c.id, c.name FROM category_archive ca JOIN category c ON c.id = ca.category_id
         WHERE ca.archive_id = ?1 ORDER BY c.id",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let tankoubons = query_vec(
        tx,
        "SELECT t.id, t.name, ta.position
         FROM tankoubon_archive ta JOIN tankoubon t ON t.id = ta.tankoubon_id
         WHERE ta.archive_id = ?1 ORDER BY t.id",
        [id],
        |r| {
            Ok(ArchiveTankoubonRef {
                id: r.get(0)?,
                name: r.get(1)?,
                position: r.get(2)?,
            })
        },
    )?;
    let (series, rescan_required) = query_one(
        tx,
        "SELECT a.series_id, s.name, a.volume, a.rescan_required
         FROM archive a LEFT JOIN series s ON s.id = a.series_id
         WHERE a.id = ?1",
        [id],
        |r| {
            let sid: Option<i64> = r.get(0)?;
            let name: Option<String> = r.get(1)?;
            let vol: Option<f64> = r.get(2)?;
            let rescan: bool = r.get(3)?;
            Ok((sid.zip(name).map(|(id, n)| (id, n, vol)), rescan))
        },
    )?;
    Ok(PreviewTargetState::Found(Box::new(ArchivePreviewRecord {
        archive,
        pages,
        categories,
        tankoubons,
        series,
        rescan_required,
    })))
}

pub(crate) fn read_categories(conn: &Connection) -> Result<Vec<Category>> {
    let sql = "SELECT id, name, search, pinned FROM category ORDER BY pinned DESC, name, id";
    let mut cats = query_vec(conn, sql, [], |r| {
        Ok(Category {
            id: r.get(0)?,
            name: r.get(1)?,
            search: r.get(2)?,
            pinned: r.get(3)?,
            archives: Vec::new(),
        })
    })?;
    let pos: HashMap<i64, usize> = cats.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    let msql = "SELECT category_id, archive_id FROM category_archive ORDER BY archive_id";
    let mut stmt = conn.prepare_cached(msql)?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some(&i) = pos.get(&r.get::<_, i64>(0)?) {
            cats[i].archives.push(r.get(1)?);
        }
    }
    Ok(cats)
}

fn device_token(r: &Row<'_>) -> rusqlite::Result<DeviceToken> {
    Ok(DeviceToken {
        id: r.get(0)?,
        name: r.get(1)?,
        created_at: r.get(2)?,
        last_used_at: r.get(3)?,
    })
}

pub(crate) fn read_setting<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    key: &str,
) -> Result<Option<T>> {
    let sql = "SELECT value FROM setting WHERE key = ?1";
    let val = query_opt(conn, sql, [key], |r| r.get::<_, String>(0))?;
    val.map(|v| {
        serde_json::from_str(&v).map_err(|source| Error::Setting {
            key: key.into(),
            source,
        })
    })
    .transpose()
}
