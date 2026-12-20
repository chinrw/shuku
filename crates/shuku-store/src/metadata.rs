//! 在线元数据的后台队列和待确认的候选结果。来源用服务端定的名字（`ehentai`、`bangumi`、
//! `anilist`），存储层不解释它们。

use rusqlite::{Connection, params};

use crate::{MetadataCandidate, Reader, Result, Writer, exec, query_one, query_opt, query_vec};

/// 列表接口一次最多给这么多条。
const PAGE_LIMIT: usize = 1000;

// 按来源翻页时直接走 (provider, archive_id) 索引；可空参数的 OR 条件会退回主键扫描。
fn metadata_page<T>(
    connection: &Connection,
    select: &str,
    provider: Option<&str>,
    after: Option<(i64, &str)>,
    limit: usize,
    row: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let (id, source) = after.unwrap_or((i64::MIN, ""));
    let limit = limit.min(PAGE_LIMIT);
    let (filter, args) = if provider.is_some() {
        ("provider = ? AND ", params![provider, id, source, limit])
    } else {
        ("", params![id, source, limit])
    };
    let sql = format!(
        "{select} WHERE {filter}(archive_id, provider) > (?, ?) ORDER BY archive_id, provider LIMIT ?"
    );
    query_vec(connection, &sql, args, row)
}

impl Reader {
    /// 某个来源队列里的下一本，按 ID 从小到大。
    pub fn next_queued_metadata(&self, provider: &str) -> Result<Option<i64>> {
        Ok(self.next_queued_metadata_entry(provider)?.map(|(id, _)| id))
    }

    /// 某个来源队列里的下一本及其单调入队版本号，按 ID 从小到大。
    pub fn next_queued_metadata_entry(&self, provider: &str) -> Result<Option<(i64, i64)>> {
        query_opt(
            &self.connection,
            "SELECT archive_id, version FROM metadata_queue WHERE provider = ?1 ORDER BY archive_id LIMIT 1",
            [provider],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    /// 每个来源排着的本数，按来源名排序。
    pub fn metadata_queue_counts(&self) -> Result<Vec<(String, u64)>> {
        counts(&self.connection, "metadata_queue")
    }

    /// 队列里排在 `after`（归档 ID 和来源）之后的最多 `limit` 条，按归档 ID、来源排序。
    pub fn metadata_queue(
        &self,
        provider: Option<&str>,
        after: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<(i64, String)>> {
        metadata_page(
            &self.connection,
            "SELECT archive_id, provider FROM metadata_queue",
            provider,
            after,
            limit,
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub fn metadata_candidate(
        &self,
        archive_id: i64,
        provider: &str,
    ) -> Result<Option<MetadataCandidate>> {
        query_opt(
            &self.connection,
            "SELECT archive_id, provider, found, fetched_at FROM metadata_candidate
             WHERE archive_id = ?1 AND provider = ?2",
            params![archive_id, provider],
            candidate,
        )
    }

    /// 排在 `after` 之后的最多 `limit` 条候选，按归档 ID、来源排序。
    pub fn metadata_candidates(
        &self,
        provider: Option<&str>,
        after: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<MetadataCandidate>> {
        metadata_page(
            &self.connection,
            "SELECT archive_id, provider, found, fetched_at FROM metadata_candidate",
            provider,
            after,
            limit,
            candidate,
        )
    }

    /// 每个来源待确认的候选数，按来源名排序。
    pub fn metadata_candidate_counts(&self) -> Result<Vec<(String, u64)>> {
        counts(&self.connection, "metadata_candidate")
    }
}

impl Writer<'_> {
    /// 扫描新书时自动入队。归档不存在时返回外键错误。
    pub fn queue_metadata(&mut self, archive_id: i64, provider: &str) -> Result<()> {
        self.enqueue_metadata(archive_id, provider, false)
    }

    /// 用户明确请求查找，即使在导入 LRR 或归并副本后也应保留。归档不存在时返回 false。
    pub fn request_metadata(&mut self, archive_id: i64, provider: &str) -> Result<bool> {
        if !query_one(
            self.connection,
            "SELECT EXISTS(SELECT 1 FROM archive WHERE id = ?1)",
            [archive_id],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(false);
        }
        self.enqueue_metadata(archive_id, provider, true)?;
        Ok(true)
    }

    pub(crate) fn cancel_auto_metadata(&mut self, archive_id: i64) -> Result<()> {
        exec(
            self.connection,
            "DELETE FROM metadata_queue WHERE archive_id = ?1 AND manual = 0",
            [archive_id],
        )?;
        Ok(())
    }

    pub(crate) fn enqueue_metadata(
        &mut self,
        archive_id: i64,
        provider: &str,
        manual: bool,
    ) -> Result<()> {
        // 手动重复入队只改变来源标记，不使当前请求失效。仅新条目分配新版本号。
        if let Some(requested) = query_opt(
            self.connection,
            "SELECT manual FROM metadata_queue WHERE archive_id = ?1 AND provider = ?2",
            params![archive_id, provider],
            |r| r.get::<_, bool>(0),
        )? {
            if manual && !requested {
                exec(
                    self.connection,
                    "UPDATE metadata_queue SET manual = 1 WHERE archive_id = ?1 AND provider = ?2",
                    params![archive_id, provider],
                )?;
            }
            return Ok(());
        }
        let version: i64 = query_one(
            self.connection,
            "UPDATE metadata_queue_seq SET next = next + 1 WHERE id = 1 RETURNING next",
            [],
            |r| r.get(0),
        )?;
        exec(
            self.connection,
            "INSERT INTO metadata_queue (archive_id, provider, version, manual) VALUES (?1, ?2, ?3, ?4)",
            params![archive_id, provider, version, manual],
        )?;
        Ok(())
    }

    /// 从队列里去掉一条，返回它是否在队列里。
    pub fn dequeue_metadata(&mut self, archive_id: i64, provider: &str) -> Result<bool> {
        Ok(exec(
            self.connection,
            "DELETE FROM metadata_queue WHERE archive_id = ?1 AND provider = ?2",
            params![archive_id, provider],
        )? > 0)
    }

    /// 按入队版本号条件出队，防止清空再入队后旧在途任务误删或覆写新条目。
    pub fn dequeue_metadata_version(
        &mut self,
        archive_id: i64,
        provider: &str,
        version: i64,
    ) -> Result<bool> {
        Ok(self
            .take_metadata_job(archive_id, provider, version)?
            .is_some())
    }

    /// 版本未变时出队并返回是否有明确的手动请求。旧库没有记录请求来源。
    pub fn take_metadata_job(
        &mut self,
        archive_id: i64,
        provider: &str,
        version: i64,
    ) -> Result<Option<bool>> {
        query_opt(
            self.connection,
            "DELETE FROM metadata_queue WHERE archive_id = ?1 AND provider = ?2 AND version = ?3
             RETURNING manual",
            params![archive_id, provider, version],
            |row| row.get(0),
        )
    }

    /// 清空一个来源的队列，`None` 清空全部，返回去掉了几条。
    pub fn clear_metadata_queue(&mut self, provider: Option<&str>) -> Result<u64> {
        Ok(exec(
            self.connection,
            "DELETE FROM metadata_queue WHERE ?1 IS NULL OR provider = ?1",
            [provider],
        )? as u64)
    }

    /// 存下或替换一条候选。
    pub fn save_metadata_candidate(
        &mut self,
        archive_id: i64,
        provider: &str,
        found: &str,
        fetched_at: i64,
    ) -> Result<()> {
        exec(
            self.connection,
            "INSERT INTO metadata_candidate (archive_id, provider, found, fetched_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(archive_id, provider) DO UPDATE SET found = excluded.found, fetched_at = excluded.fetched_at",
            params![archive_id, provider, found, fetched_at],
        )?;
        Ok(())
    }

    /// 读取单条已有候选，供写事务内原子读改写使用。
    pub fn metadata_candidate(
        &self,
        archive_id: i64,
        provider: &str,
    ) -> Result<Option<MetadataCandidate>> {
        query_opt(
            self.connection,
            "SELECT archive_id, provider, found, fetched_at FROM metadata_candidate
             WHERE archive_id = ?1 AND provider = ?2",
            params![archive_id, provider],
            candidate,
        )
    }

    /// 改一条已有候选的内容（例如 agent 译好的），不改查到的时间，返回它是否存在。
    pub fn update_metadata_candidate(
        &mut self,
        archive_id: i64,
        provider: &str,
        found: &str,
    ) -> Result<bool> {
        Ok(exec(
            self.connection,
            "UPDATE metadata_candidate SET found = ?3 WHERE archive_id = ?1 AND provider = ?2",
            params![archive_id, provider, found],
        )? > 0)
    }

    /// 删掉一条候选并返回它，批准和拒绝都用它。
    pub fn take_metadata_candidate(
        &mut self,
        archive_id: i64,
        provider: &str,
    ) -> Result<Option<MetadataCandidate>> {
        query_opt(
            self.connection,
            "DELETE FROM metadata_candidate WHERE archive_id = ?1 AND provider = ?2
             RETURNING archive_id, provider, found, fetched_at",
            params![archive_id, provider],
            candidate,
        )
    }
}

fn candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<MetadataCandidate> {
    Ok(MetadataCandidate {
        archive_id: row.get(0)?,
        provider: row.get(1)?,
        found: row.get(2)?,
        fetched_at: row.get(3)?,
    })
}

fn counts(connection: &Connection, table: &str) -> Result<Vec<(String, u64)>> {
    query_vec(
        connection,
        &format!("SELECT provider, count(*) FROM {table} GROUP BY provider ORDER BY provider"),
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
}
