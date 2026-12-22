-- Parallel edition groups (distinct from sequential series): link >= 2 parallel editions of the same work.
CREATE TABLE edition_groups (
    id INTEGER PRIMARY KEY,
    primary_archive_id INTEGER NOT NULL REFERENCES archive(id) ON DELETE RESTRICT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_edition_groups_primary
    ON edition_groups(primary_archive_id);

CREATE TABLE edition_group_member (
    archive_id INTEGER PRIMARY KEY REFERENCES archive(id) ON DELETE CASCADE,
    group_id INTEGER NOT NULL REFERENCES edition_groups(id) ON DELETE CASCADE,
    label TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_edition_group_member_group
    ON edition_group_member(group_id, sort_order, archive_id);
