-- 旧 ZIP 没有高精度文件标识时，读图发现指纹变化后让下次扫描重建这一本的页面清单。
ALTER TABLE archive ADD COLUMN rescan_required INTEGER NOT NULL DEFAULT 0;
