-- 为后台补算、控制台问题页、自动副本归并和标签清理补齐索引。
CREATE INDEX archive_missing_content_hash ON archive(id) WHERE content_hash IS NULL;
CREATE INDEX archive_broken ON archive(path, id) WHERE broken_pages > 0;
CREATE INDEX archive_auto_copy ON archive(id, content_hash)
    WHERE auto_copy = 1 AND lrr_id IS NULL AND content_hash IS NOT NULL;
CREATE INDEX tankoubon_tag_by_tag ON tankoubon_tag(tag_id);

-- 修复旧库可能残留的越界进度（0 页归档删进度，超页数进度钳制到末页并标读完）。
DELETE FROM progress
WHERE archive_id IN (SELECT id FROM archive WHERE page_count = 0);
UPDATE progress
SET page = (SELECT page_count - 1 FROM archive WHERE archive.id = progress.archive_id),
    finished = 1
WHERE EXISTS (
    SELECT 1 FROM archive
    WHERE archive.id = progress.archive_id
      AND archive.page_count > 0
      AND progress.page >= archive.page_count
);

-- 为在线元数据队列引入单调版本号，防止清空再入队时旧在途任务误消费新条目。
ALTER TABLE metadata_queue ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
CREATE TABLE metadata_queue_seq (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    next INTEGER NOT NULL
);
INSERT INTO metadata_queue_seq (id, next) VALUES (1, 1);
