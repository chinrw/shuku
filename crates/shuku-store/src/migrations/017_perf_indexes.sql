-- 为后台补算、控制台问题页、自动副本归并、分类反查和标签清理补齐索引。
CREATE INDEX archive_missing_content_hash ON archive(id) WHERE content_hash IS NULL;
CREATE INDEX archive_broken ON archive(path, id) WHERE broken_pages > 0;
CREATE INDEX archive_auto_copy ON archive(id, content_hash)
    WHERE auto_copy = 1 AND lrr_id IS NULL AND content_hash IS NOT NULL;
CREATE INDEX category_archive_by_archive ON category_archive(archive_id, category_id);
CREATE INDEX tankoubon_tag_by_tag ON tankoubon_tag(tag_id);
