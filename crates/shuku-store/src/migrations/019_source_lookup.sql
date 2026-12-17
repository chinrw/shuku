-- 精确来源反查索引：把规范化 URL 和已知 E-Hentai/ExHentai GID 维护在独立 B-tree 中，
-- 让批量来源查询以主键点查完成，避免全库扫描或逐书回查。
CREATE TABLE archive_source_index (
    kind TEXT NOT NULL,
    key TEXT NOT NULL,
    archive_id INTEGER NOT NULL REFERENCES archive(id) ON DELETE CASCADE,
    origin TEXT NOT NULL,
    PRIMARY KEY (kind, key, archive_id, origin)
) WITHOUT ROWID;
CREATE INDEX archive_source_index_by_archive ON archive_source_index (archive_id);
