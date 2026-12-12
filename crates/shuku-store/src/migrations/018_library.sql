-- 删除归档或转移副本时，外键级联和成员反查都按 archive_id 定位。
CREATE INDEX archive_redirect_by_archive ON archive_redirect(archive_id);
CREATE INDEX tankoubon_archive_by_archive ON tankoubon_archive(archive_id);
CREATE INDEX metadata_candidate_by_provider ON metadata_candidate(provider, archive_id);
-- 早期 v17 曾重复建立迁移 005 已有的 category_archive_archive。
DROP INDEX IF EXISTS category_archive_by_archive;

-- 早期 v17 未修正旧进度，后续副本合并也可能带入超过目标页数的进度。
DELETE FROM progress
WHERE EXISTS (SELECT 1 FROM archive WHERE id = progress.archive_id AND page_count = 0);
UPDATE progress
SET page = max(0, min(page, a.page_count - 1)), finished = finished OR page >= a.page_count
FROM archive a
WHERE a.id = progress.archive_id AND (page < 0 OR page >= a.page_count);

-- 旧版重新导入合辑时可能只删了标签关联。
DELETE FROM tag
WHERE NOT EXISTS (SELECT 1 FROM archive_tag WHERE tag_id = tag.id)
  AND NOT EXISTS (SELECT 1 FROM tankoubon_tag WHERE tag_id = tag.id);

-- 旧重定向没有合并时的目标图片版本，保留 NULL 表示无法核实。
ALTER TABLE archive ADD COLUMN image_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE archive_redirect ADD COLUMN old_image_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE archive_redirect ADD COLUMN target_image_revision INTEGER;

-- 两种 v17 的队列表结构不同，在本次迁移的 Rust 步骤中补齐 version 和 manual。
