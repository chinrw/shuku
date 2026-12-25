-- Prevent edition group ID reuse after dissolution (matching 005_category_ids.sql)
-- and add covering indexes on archive_source for review counts and site-filtered queues.
CREATE TABLE edition_groups_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    primary_archive_id INTEGER NOT NULL REFERENCES archive(id) ON DELETE RESTRICT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
INSERT INTO edition_groups_new (id, primary_archive_id, created_at, updated_at)
    SELECT id, primary_archive_id, created_at, updated_at FROM edition_groups;

CREATE TABLE edition_group_member_new (
    archive_id INTEGER PRIMARY KEY REFERENCES archive(id) ON DELETE CASCADE,
    group_id INTEGER NOT NULL REFERENCES edition_groups_new(id) ON DELETE CASCADE,
    label TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0
);
INSERT INTO edition_group_member_new (archive_id, group_id, label, sort_order)
    SELECT archive_id, group_id, label, sort_order FROM edition_group_member;

DROP TABLE edition_group_member;
DROP TABLE edition_groups;
ALTER TABLE edition_groups_new RENAME TO edition_groups;
ALTER TABLE edition_group_member_new RENAME TO edition_group_member;

CREATE INDEX idx_edition_groups_primary
    ON edition_groups(primary_archive_id);
CREATE INDEX idx_edition_group_member_group
    ON edition_group_member(group_id, sort_order, archive_id);

-- Replace single-column archive_source_by_archive with a covering (archive_id, status, site)
-- index and add a (site, status, archive_id) index for site-filtered review queues.
DROP INDEX archive_source_by_archive;
CREATE INDEX archive_source_by_archive
    ON archive_source (archive_id, status, site);
CREATE INDEX archive_source_by_site_status_archive
    ON archive_source (site, status, archive_id);
