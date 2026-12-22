-- Revision-bound human/agent review decisions for near-version candidate groups.
CREATE TABLE near_version_reviews (
    signal TEXT NOT NULL,
    group_key TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('keep_both', 'distinct_edition', 'ignored')),
    members_json TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (signal, group_key)
);
