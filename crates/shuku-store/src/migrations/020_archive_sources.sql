-- Multi-source provenance, roles, confirmation status, and traceable evidence per archive.
-- Keeps archive.source_url strictly projected from the single is_primary = 1 record
-- (or legacy placeholder marker when no primary source is designated).
ALTER TABLE archive ADD COLUMN source_version INTEGER NOT NULL DEFAULT 0;

CREATE TABLE archive_source (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    archive_id INTEGER NOT NULL REFERENCES archive(id) ON DELETE CASCADE,
    site TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('url', 'eh_gid')),
    canonical_key TEXT NOT NULL,
    url TEXT,
    external_id TEXT,
    raw_value TEXT,
    role TEXT NOT NULL CHECK (role IN (
        'current_version',
        'repacked_same_pages',
        'other_translation',
        'revision_or_historical',
        'unverified_lead'
    )),
    status TEXT NOT NULL CHECK (status IN ('unverified', 'confirmed', 'rejected')),
    is_primary INTEGER NOT NULL DEFAULT 0 CHECK (is_primary IN (0, 1)),
    linked_image_revision INTEGER,
    note TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    reviewed_at INTEGER,
    UNIQUE (archive_id, kind, canonical_key),
    CHECK (NOT (is_primary = 1 AND status = 'rejected')),
    CHECK (NOT (is_primary = 1 AND role NOT IN ('current_version', 'repacked_same_pages')))
);

CREATE INDEX archive_source_by_archive ON archive_source (archive_id);
CREATE INDEX archive_source_reviewed_by_status ON archive_source (status, archive_id)
    WHERE status != 'unverified';
CREATE UNIQUE INDEX archive_source_one_primary ON archive_source (archive_id) WHERE is_primary = 1;
CREATE INDEX archive_source_needs_review ON archive_source (archive_id)
    WHERE status = 'unverified' AND is_primary = 0;
CREATE INDEX archive_source_confirmed_rev ON archive_source (archive_id)
    WHERE status = 'confirmed' AND linked_image_revision IS NOT NULL;
CREATE INDEX archive_placeholder_source ON archive (id)
    WHERE lower(trim(source_url)) = 'nogalleryinehentai';

CREATE TABLE archive_source_evidence (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL REFERENCES archive_source(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN (
        'legacy_source_url',
        'tag_source',
        'tag_gid',
        'tag_eh_gid',
        'lrr_import',
        'metadata_fetch',
        'copy_merge',
        'human_review',
        'external_report'
    )),
    created_at INTEGER NOT NULL,
    image_revision INTEGER,
    related_archive_id INTEGER,
    ref_label TEXT,
    summary TEXT,
    dedup_key TEXT NOT NULL,
    UNIQUE (source_id, dedup_key)
);

CREATE INDEX archive_source_evidence_by_source ON archive_source_evidence (source_id);
