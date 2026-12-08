//! 页面查重读取 SQLite 的已提交版本，不依赖可能落后的书库列表快照。
use rusqlite::params;

use crate::reader::{ReadTx, read_archive};
use crate::{Archive, Reader, Result, Writer, exec, query_one, query_vec};

impl Reader {
    pub fn pending_page_fingerprints(&self, after: i64, limit: usize) -> Result<Vec<i64>> {
        query_vec(
            &self.connection,
            "SELECT id FROM archive WHERE missing=0 AND page_fingerprint IS NULL
             AND content_hash IS NOT NULL AND id>?1 ORDER BY id LIMIT ?2",
            params![after, limit as i64],
            |r| r.get(0),
        )
    }

    /// 命中和覆盖情况必须来自同一个读取事务，否则扫描并发入库时可能给出错误的否定结论。
    pub fn lookup_page_fingerprint(&self, signature: &[u8; 32]) -> Result<(u64, Vec<Archive>)> {
        ReadTx::run(&self.connection, |tx| {
            let pending = query_one(
                tx,
                "SELECT count(*) FROM archive WHERE missing=0 AND page_fingerprint IS NULL",
                [],
                |r| r.get(0),
            )?;
            let ids = query_vec(
                tx,
                "SELECT id FROM archive WHERE missing=0 AND page_fingerprint=?1 ORDER BY id",
                [signature],
                |r| r.get::<_, i64>(0),
            )?;
            let mut matches = Vec::with_capacity(ids.len());
            for id in ids {
                matches.push(read_archive(tx, id)?.ok_or(crate::Error::ArchiveNotFound(id))?);
            }
            Ok((pending, matches))
        })
    }
}

impl Writer<'_> {
    pub fn record_page_fingerprint(
        &mut self,
        book: &Archive,
        signature: &[u8; 32],
        primary_stamp: Option<i64>,
    ) -> Result<()> {
        exec(
            self.connection,
            "UPDATE archive SET page_fingerprint=?1, copy_stamp=coalesce(?2,copy_stamp)
             WHERE id=?3 AND path=?4 AND mtime=?5 AND content_hash=?6 AND page_count=?7
               AND missing=0 AND page_fingerprint IS NULL",
            params![
                signature,
                primary_stamp,
                book.id,
                book.metadata.path,
                book.metadata.mtime,
                book.metadata.content_hash,
                book.page_count
            ],
        )?;
        Ok(())
    }
}
