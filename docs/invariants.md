# Shuku invariants and regression checks

This document tracks cross-subsystem invariants and regression proofs through **migration `024`** (`001`–`024`, including multi-source provenance/review, near-version reviews, parallel edition groups with `AUTOINCREMENT`, local 2x upscaling + animated-page self-heal, remote tag-translation updates, web reader scrubber/prefetch, and Android in-app APK updates). The proofs are code-review arguments backed by targeted unit, property, and browser tests rather than machine-checked proofs; update the matching section whenever migrations, locks, or caching contracts change.

How to re-run the checks:

- Storage, archive reading, search index, and HTTP API: `nix develop -c cargo test --workspace --locked`. Property tests in `shuku-index` and `shuku-server` accept `SHUKU_PROP_SEED` to vary generated inputs.
- Frontend algorithms, response interleaving, and cache model: `nix develop -c pnpm test` inside `web/`.
- Production web bundle, Chromium, and live server: [browser regression tests](web.md#browser-regression-tests). This suite exercises real response-body consumption timing and cannot be replaced by stubs that wait for background writes first.
- Desktop and Android client checks: `nix develop .#app` (`cargo test --manifest-path app/src-tauri/Cargo.toml --locked`, `node --test 'app/test/*.test.js'`, `python3 -B app/test/release_manifest.py`, plus Android `:app:testArm64DebugUnitTest`).

## Invariant index

| Subsystem | IDs | Scope |
| --- | --- | --- |
| Core storage (`shuku-store`) | `INV-S1`–`INV-S13` | Path disjointness, savepoint rollback, orphan-tag pruning, single WAL snapshots, progress bounds, `ReaderPool` locks, fingerprints, multi-source projection/review/merge, near-version reviews (`m021`), edition groups (`m022`/`m024`) |
| Search index (`shuku-index`) | `INV-I1`–`INV-I7` | Natural sort keys, n-gram title search, sparse/dense facets, `u32::MAX` cap, series representatives, tag searchability, `limit == 0` cursor |
| Archive reading (`shuku-archive`) | `INV-A1`–`INV-A6` | `page_order`, read-only/traversal/symlink guards, `MAX_PAGE_SIZE`, broken-page dimensions, CRC32 fingerprints, pre-1970 timestamps |
| Server core (`shuku-server`) | `INV-V1`–`INV-V16` | Acyclic lock DAG, bounded write queue, `HashQueue`, `lrr_pending`, missing/series/ZIP parity, scan/hash state, `same_origin`/`Host`/tokens, image cache/`FolderProbes`, downloads, `ArcSwap` snapshots + editions, watcher reload, file deletion, 2x upscaling + animated self-heal (`m023`) |
| Metadata & queue (`shuku-metadata`, `server/metadata`) | `INV-M1`–`INV-M6`, `INV-Q1`–`INV-Q6`, `INV-P1`–`INV-P6` | Add-only tags, empty-only fill, TOCTOU settings, candidates, sanitization, legacy-source guard, queue resume/wake/versions/rate-limit/pause/pagination, parsing/SSRF, dictionary reload & remote updater |
| LANraragi migration (`shuku-migrate-lrr`) | `INV-L1`–`INV-L6` | LRR/auto-job isolation, path normalization & pending parity, progress overflow, Redis `SCAN`, tag/source rules, idempotency |
| Web, SW & clients (`web/`, `app/`) | `INV-SW-1`–`6`, `INV-OFF-1`–`4`, `INV-WEB-1`–`7`, `INV-UPD-1`–`4` | Bounded SW cache, logout/401 purge, progress interleaving, route allowlist, 404/410 & `warmUp`, Android offline shelf/routing, web redirects/tokens/progress/state/scrubber/prefetch, desktop & Android APK updaters |
| PICO native reader (`pico/`) | `INV-PICO-1` | Server-bound image variants, cancellation and progress isolation |

## Core storage (`crates/shuku-store`)

### `INV-S1` Disjoint primary and copy paths

Let $P_{\text{pri}} = \{\text{path} \mid \text{archive}\}$ and $P_{\text{copy}} = \{\text{path} \mid \text{archive\_copy}\}$. After every committed transaction, $P_{\text{pri}} \cap P_{\text{copy}} = \emptyset$.

1. `crates/shuku-store/src/migrations/014_archive_copies.sql` installs three `BEFORE` triggers (`archive_copy_path_insert`, `archive_primary_path_insert`, and `archive_primary_path_update`) that reject inserting a primary path into `archive_copy` or inserting/updating a copy path into `archive`.
2. Every path transfer between the two tables releases the old table before writing the new one. `Writer::set_primary_file` (`crates/shuku-store/src/copies.rs`) calls `remove_copy(id, path)?` before `UPDATE archive SET path = ?2`. `Writer::merge_copy` calls `delete_archive(other)?` before `record_copy(keep, &source.metadata.path, ...)`. Reassigning copies via `UPDATE archive_copy SET archive_id = ?1` leaves `path` untouched, and no query in the crate updates `archive_copy.path`. By induction over transactions, $P_{\text{pri}} \cap P_{\text{copy}} = \emptyset$ holds.

### `INV-S2` Savepoint batch atomicity under SQLite implicit rollback

Inside a `Store::write` transaction $T$ running a sequence $\text{savepoint}(w_1), \dots, \text{savepoint}(w_k)$, if SQLite implicitly rolls back $T$ (for example on an I/O error or full disk, setting `is_autocommit() == true`), every subsequent step returns `Err(Error::TransactionAborted)` immediately and no write commits outside $T$.

`Store::write` (`crates/shuku-store/src/store.rs`) opens transactions with `TransactionBehavior::Immediate`. `Writer::savepoint` calls `require_transaction()` (which checks `self.connection.is_autocommit()`) both before issuing `SAVEPOINT step` and right after `work(self)` returns. Any implicit rollback triggers `Err(Error::TransactionAborted)` before autocommit writes can occur, and propagating the error drops the outer `rusqlite::Transaction` to roll back the batch. The transaction-local `tag_cache` is cleared whenever `savepoint` rolls back, in `rename_tag`, and after deleting rows in `prune_tags`, so stale tag IDs cannot leak into later steps.

### `INV-S3` No orphaned rows in the tag table

As specified in the tag-pruning rule in [design.md](design.md#authentication-write-endpoints-and-settings), every tag row must be referenced by at least one archive or Tankoubon: $\forall t \in \text{tag}.\ (\exists a.(t,a) \in \text{archive\_tag}) \lor (\exists k.(k,t) \in \text{tankoubon\_tag})$.

1. `Writer::import_lrr_tankoubon` and `Writer::set_archive_tags` (`crates/shuku-store/src/store.rs`) both delegate to `replace_entity_tags`, which records the previous tag IDs, replaces the join rows, computes the removed difference, and passes those IDs to `prune_tags`.
2. Every other write path that drops tag references calls `prune_tags` or removes the superseded tag directly: `remove_tags`, `delete_archive` (collects tag IDs before deleting the archive), `rename_tag` (migrates both `archive_tag` and `tankoubon_tag` before deleting the old tag row), `batch_rewrite_tags_on_conn` (merges/rewrites tags in `crates/shuku-store/src/store.rs`, explicitly executes `DELETE FROM tag WHERE id = ?1` when merging into an existing target tag, and synchronizes `archive_source_index` via `sync_after_tag_change`), and `merge_copy` in `crates/shuku-store/src/copies.rs` (migrates tags before calling `delete_archive`). No query in `shuku-store` executes `DELETE FROM tankoubon` directly. `prune_tags` deletes a row from `tag` only when `NOT EXISTS` holds on both `archive_tag` and `tankoubon_tag`.
3. Those operations preserve the invariant from a valid state. Older databases could still contain orphaned tags left by earlier Tankoubon tag replacements, so migration 018 sweeps `tag` against both join tables to establish the invariant on upgrade.

### `INV-S4` Single WAL snapshot across multi-statement read methods

All SQL statements executed inside any public `Reader` method observe the same committed WAL snapshot $\sigma$, preventing cross-statement read skew.

`ReadTx::run` (`crates/shuku-store/src/reader.rs`) executes `BEGIN`, pairs it with a `Drop` guard that issues `ROLLBACK` on error or unwind, and runs `COMMIT` on normal completion. Every multi-statement public `Reader` method runs inside `ReadTx::run`: `archive`, `archive_detail` (consolidating archive metadata, categories, source snapshot, edition group, and series for `detail_json` in one snapshot), `archive_with_pages`, `archive_files_page`, `archive_preview_pair`, `library`, `library_with_series`, `archive_series`, `categories`, `missing_archives`, `broken_archives`, `duplicates`, `duplicates_page`, `preview_rewrite_tags` (all in `reader.rs`), `lookup_page_fingerprint` (`crates/shuku-store/src/page_fingerprint.rs`), `archive_sources` and `lookup_sources` (`crates/shuku-store/src/source.rs`), `archive_source_snapshot`, `archive_with_source_snapshot`, `archive_source_snapshots_batch`, `archive_source_audit_data`, `preview_source_review`, `source_review_page`, `source_review_page_filtered`, and `source_migration_preview` (`crates/shuku-store/src/source_review.rs`), `near_version_bucket_members` and `near_version_page` (`crates/shuku-store/src/near_versions.rs`), and `visible_edition_groups`, `edition_group`, and `archive_edition_group` (`crates/shuku-store/src/editions.rs`). `Reader::stats` uses a single aggregate SQL statement. All remaining `Reader` methods execute a single SQL statement each. Handlers returning a `data_version` field alongside a `ReadTx` result intentionally read `Database::monotonic_version()` (`app.db_version()`) because SQLite's `PRAGMA data_version` is per-connection and varies across `ReaderPool` slots.

### `INV-S5` Duplicate grouping excludes null hashes and matches total count

For `(total, groups) = reader.duplicates(limit)`, every grouped file has `content_hash IS NOT NULL`, and whenever `total <= limit`, `groups.len() == total`.

For any non-null `content_hash` $h$, let $m$ be the number of primary archives carrying $h$ and $c$ the number of `archive_copy` rows attached to them. Expanding every path and checking $m + c > 1$ is equivalent, when grouping by primary archive ($m \ge 1$), to checking $m > 1$ or ($m = 1$ and that single primary archive has at least one copy). Only groups with $m > 1$ need merging. Both the count query and the detail query use this same condition inside a single `ReadTx::run`. `crates/shuku-store/tests/suite/queries.rs` cross-checks both semantics and group ordering against an expanded-path reference model.

### `INV-S6` Valid progress page bounds

For every row $(a, p) \in \text{progress}$, $0 \le p.\text{page} < a.\text{page\_count}$, so computing `p.page + 1` on the read path never overflows `u32`.

1. `Writer::write_progress`, `write_lrr_progress`, and `write_progress_inner` (`crates/shuku-store/src/store.rs`) query `page_count` first. When `page_count == 0`, they return `Ok(false)` without inserting a row; otherwise they clamp `page = page.min(page_count - 1)`. Because `page_count <= u32::MAX`, $0 \le \text{page} < \text{page\_count}$ and `page + 1` cannot overflow. Both `apply_lrr_pending` and `shuku-migrate-lrr` write progress through this path.
2. `Writer::set_finished` (`store.rs`) is a no-op when `finished == true && page_count == 0`; otherwise it inserts `page_count - 1`. Setting `finished == false` updates only an existing valid row.
3. `Writer::save_archive` (`store.rs`) updates an existing archive's progress row by deleting it when `pages.is_empty()`, or clamping any `page > pages.len() - 1` to the last page and setting `finished = 1`.
4. Matching full-file hashes do not guarantee identical page manifests: a source with 3 pages stopped at 0-based page 2 would be out of bounds if copied verbatim onto a 2-page target. `Writer::merge_copy` (`crates/shuku-store/src/copies.rs`) drops incoming progress when the target has 0 pages; otherwise it clamps to `min(page, target.page_count - 1)`, marks `finished` if clamped, selects the page by timestamp, and merges the `finished` flag.
5. Earlier v17 schemas could carry invalid progress rows. Migration 018 deletes progress on zero-page archives, raises negative pages to 0, and clamps out-of-range pages to `page_count - 1`, leaving in-range rows unchanged. `crates/shuku-store/tests/suite/schema.rs` tests both v17 variants and `crates/shuku-store/tests/suite/properties.rs` exercises random page counts, pages, and timestamps.

### `INV-S7` Deadlock freedom between `ReaderPool` and `LIFECYCLE`

Slot mutexes in `ReaderPool` and the global `crate::LIFECYCLE` mutex never form a lock cycle.

`ReaderPool` (`crates/shuku-store/src/pool.rs`) uses 16 cache-line-aligned slots (`slots: [Slot; 16]`):

1. `ReaderPool::get` probes slots with non-blocking `Slot::try_lock()`, moving out `Option<Reader>` and releasing each guard at the end of the `if` block. It never nests two slot locks and never drops a `Reader` while holding a slot lock. On a full miss, it calls `Reader::open` (which acquires `LIFECYCLE` in `reader.rs`) while holding zero slot locks.
2. `PooledReader::drop` moves the connection out via `self.reader.take()` into `leftover`, probes for an empty slot with non-blocking `try_lock()` (replacing `None`, so `Reader::drop` cannot run inside the lock), and drops `leftover` only after all slot guards have been released, acquiring `LIFECYCLE` outside every slot lock.

No thread ever holds two slot locks simultaneously or holds a slot lock together with `LIFECYCLE`, so deadlock is unreachable.

### `INV-S8` Automatic page-fingerprint invalidation and conditional writes

Changing an archive's `content_hash` or `page_count` clears any stale `page_fingerprint` to `NULL`, and a background worker cannot write an outdated fingerprint onto an updated archive row.

The trigger in `crates/shuku-store/src/migrations/015_page_fingerprint.sql` resets `page_fingerprint = NULL` on `content_hash` or `page_count` updates. `Writer::record_page_fingerprint` (`crates/shuku-store/src/page_fingerprint.rs`) updates the row with a seven-condition atomic check (`id`, `path`, `mtime`, `content_hash`, `page_count`, `missing = 0`, and `page_fingerprint IS NULL`).

### `INV-S9` Single-primary source projection (`archive_source` <-> `archive.source_url`) and index parity

For every archive $a$ after any committed transaction: (1) at most one row in `archive_source` has `archive_id = a.id AND is_primary = 1`; (2) any primary row satisfies `status != 'rejected'` and `role IN ('current_version', 'repacked_same_pages')`; (3) if a primary row exists, `archive.source_url` projects from it (never a legacy placeholder), and if no primary exists, `archive.source_url` is either `NULL`, empty, a legacy placeholder, or a preserved unparseable legacy string; (4) `archive_source_index` contains keys strictly for active (`status != 'rejected'`) rows in `archive_source` (zero entries for `rejected` sources or placeholders).

1. **Schema constraints**: `crates/shuku-store/src/migrations/020_archive_sources.sql` enforces `UNIQUE (archive_id, kind, canonical_key)`, partial unique index `archive_source_one_primary ON archive_source (archive_id) WHERE is_primary = 1`, `CHECK (NOT (is_primary = 1 AND status = 'rejected'))`, and `CHECK (NOT (is_primary = 1 AND role NOT IN ('current_version', 'repacked_same_pages')))`.
2. **Synchronized write paths**: every writer that mutates `archive.source_url`, source tags, or `archive_source` (`backfill_archive_sources`, `sync_after_set_source_url`, `sync_after_tag_change`, `sync_after_save_archive`, `apply_lrr_sources`, `transfer_sources_on_copy_merge` in `crates/shuku-store/src/source.rs`, and `Writer::apply_source_review` in `crates/shuku-store/src/source_review.rs`) demotes any outgoing primary before promoting a replacement, updates `archive.source_url` and `archive.source_version` inside the same transaction, and ends by calling `sync_source_index_rows(conn, archive_id)` (which deletes and rebuilds `archive_source_index` strictly from `status != 'rejected'` `archive_source` rows). In `sync_after_set_source_url`, whenever an explicit `source_url` write changes an existing record's `role` (for example promoting a confirmed `other_translation` or `revision_or_historical` record to `current_version`) or revives a `rejected` record, it resets `status = 'unverified'`, `linked_image_revision = NULL`, and `reviewed_at = NULL` so a role change is never silently auto-confirmed. In `Writer::merge_copy` (`crates/shuku-store/src/copies.rs`), `archive.source_url` inheritance is delegated exclusively to `transfer_sources_on_copy_merge` (never using `coalesce(a.source_url, b.source_url)` in `copies.rs`), preventing an absorbed archive's primary URL from projecting onto `keep.source_url` when that URL already exists as a rejected or non-primary record on `keep`.
3. **Placeholder isolation**: `is_placeholder_source` (matching legacy "no gallery" placeholders case-insensitively) is rejected by `normalize_source_url` and `parse_source_input`, skipped by `backfill_archive_sources` and `sync_after_save_archive`, never overwrites a real URL in `apply_lrr_sources` or `shuku-migrate-lrr`, and treated as missing by `LibraryArchive::has_source` (`models.rs`) and metadata `changes_for` (`metadata/mod.rs`).

### `INV-S10` Optimistic-concurrency source review atomicity and untouched-field isolation

Every call to `POST /api/archives/{id}/sources/review` with `apply: false` is strictly read-only; every call with `apply: true` commits all `archive_source`, `archive_source_evidence`, `archive.source_url`, `archive.source_version`, and `archive_source_index` updates atomically inside one SQLite write transaction iff `archive` exists (not redirected), `rescan_required == false`, `archive.image_revision == expected_image_revision`, and `archive.source_version == expected_source_version`, and never mutates `title`, `summary`, `tags`, `progress`, `categories`, `tankoubons`, or files. Any precondition or validation failure leaves SQLite unchanged.

1. **Read-only preview vs transactional apply**: in `crates/shuku-server/src/sources.rs`, `apply: false` dispatches solely to `Reader::preview_source_review` (inside `ReadTx::run`), whereas `apply: true` runs `Writer::apply_source_review` inside `app.write(...)` (`BEGIN IMMEDIATE`).
2. **Preconditions and validation**: `check_preconditions` (`crates/shuku-store/src/source_review.rs`) rejects redirected old IDs, `rescan_required`, `image_revision` mismatches, and `source_version` mismatches with `Error::SourceConflict` (`409`). `plan_review` validates `validate_role_status_primary`, `validate_sanitized_text` (rejecting cookies, credentials, `file://`, userinfo URLs, control characters, and absolute paths), and `check_no_confirmed_token_conflict` (preventing simultaneous confirmation of conflicting URL tokens for the same external gallery ID) before emitting any SQL statement.
3. **Execution ordering and rollback**: `apply_source_review` executes `demote_existing_primary` before promotions so `archive_source_one_primary` is never momentarily violated, bumps `archive.source_version`, rebuilds `archive_source_index`, and runs no SQL against `title`, `summary`, `archive_tag`, `progress`, `category_archive`, `tankoubon_archive`, or disk files. Any error returns from `app.write(...)` and rolls back the outer `rusqlite::Transaction`.

### `INV-S11` Copy-merge and redirect source preservation without conflating distinct versions

When exact byte-identical ZIP copies are merged (`Writer::merge_copy`), all `archive_source` records and `archive_source_evidence` items on `other` are preserved on `keep` inside the same transaction with `copy_merge` traceability (`related_archive_id = other`, `ref_label = "redirect:<other>"`), without overwriting an existing primary or placeholder on `keep`; distinct versions (differing `content_hash`, even with equal legacy `lrr_id` or page multiset) are never merged as copies.

1. **In-transaction transfer**: `Writer::merge_copy` (`crates/shuku-store/src/copies.rs`) delegates `keep.source_url` inheritance strictly to `transfer_sources_on_copy_merge(self.connection, keep, other)` before deleting `other` (`ON DELETE CASCADE`), copying every source row (inheriting `is_primary` only when `keep` has neither a primary row nor any non-empty `source_url`, including placeholders; when `other`'s URL already exists as a rejected or non-primary row on `keep`, `keep.source_url` stays untouched and only evidence is attached; a non-primary placeholder or unparseable `source_url` on `other` is carried over only when `other` had no primary record and `keep` has neither `source_url` nor any `archive_source` rows), preserving all original evidence items under merge-scoped dedup keys, appending a `copy_merge` evidence row referencing `other`, bumping `keep`'s `source_version`, and re-syncing `archive_source_index`.
2. **Redirect semantics**: after merge, `GET /api/archives/{other}/sources` and `GET /api/archives/{other}/sources/audit` return `404` from the handler so `redirect_old_link` emits `307 Temporary Redirect` to `keep`, whereas `POST /api/archives/{other}/sources/review` sees `ArchiveSourceState::Redirected(keep)` and fails closed with `409 Conflict`.
3. **Distinct-version boundary**: `merge_copy` requires matching full-file `content_hash` (`409` otherwise), and `POST /api/archives/version-preview` returns `exact_copy_merge_eligible: false` for distinct versions; `lrr_id` is never used as a file-identity or merge key.

### `INV-S12` Revision-bound near-version reviews and staleness (`m021`)

A persisted decision in `near_version_reviews` (`crates/shuku-store/src/migrations/021_near_version_reviews.sql`) hides a near-version bucket under `include_reviewed=false` if and only if the live indexed bucket's sorted `(archive_id, image_revision)` member set equals the reviewed `members_json` snapshot; any file replacement or membership change immediately surfaces the group as `stale: true`.

1. **Atomic live-bucket verification**: `Writer::save_near_version_review` (`crates/shuku-store/src/near_versions.rs`) re-resolves the live indexed bucket (`content_hash`, `page_fingerprint`, or `source:<kind>`) inside the `BEGIN IMMEDIATE` write transaction, rejects missing or `< 2`-member buckets with `404`, and fails closed with `409 Conflict` (returning `live_members`) whenever the canonical sorted `(id, image_revision)` vector disagrees with `expected_members`.
2. **Automatic staleness and edition-group resolution**: `Reader::near_version_page` evaluates `stale = review.members != live_members` inside `ReadTx::run`, re-surfacing stale reviews under `include_reviewed=false`. Buckets whose live members all share one `edition_group_id` automatically hide under `include_reviewed=false` while exposing `edition_group_id` under `include_reviewed=true`.

### `INV-S13` Edition-group cardinality, `AUTOINCREMENT` non-reuse, and FK-safe deletion/merge (`m022` / `m024`)

Every committed row in `edition_groups` has at least 2 and at most `MAX_EDITION_GROUP_MEMBERS` (`100`) rows in `edition_group_member`, every archive belongs to at most one group, `primary_archive_id` is a member of that group, dissolved group IDs are never reused, and deleting or copy-merging an archive never fails with a foreign-key violation.

1. **Schema & `AUTOINCREMENT` guarantees**: `022_edition_groups.sql` enforces `archive_id PRIMARY KEY` on `edition_group_member` (`ON DELETE CASCADE`) and `FOREIGN KEY (primary_archive_id) REFERENCES archive(id) ON DELETE RESTRICT` on `edition_groups`. Migration `024` rebuilds `edition_groups` with `INTEGER PRIMARY KEY AUTOINCREMENT` so dissolved group IDs are never reused by future groups, replaces `archive_source_by_archive` with a covering `(archive_id, status, site)` index, and adds `archive_source_by_site_status_archive(site, status, archive_id)`.
2. **In-transaction reconciliation**: `Writer::create_or_merge_edition_group` and `Writer::update_edition_group` (`crates/shuku-store/src/editions.rs`) enforce `2 <= members <= MAX_EDITION_GROUP_MEMBERS`, optional atomic `expected_revisions` verification (`409` on mismatch), and automatic primary promotion (`sort_order ASC, archive_id ASC`) or `< 2`-member dissolution. `Writer::delete_archive` calls `cleanup_edition_group_on_archive_delete` and `Writer::merge_copy` calls `reconcile_edition_groups_on_copy_merge` in the same SQLite transaction *before* deleting the `archive` row, preventing `ON DELETE RESTRICT` errors.

## Search index (`crates/shuku-index`)

### `INV-I1` Numeric monotonicity of natural-order sort keys

For any two strings $s_1, s_2$ differing only in one contiguous ASCII digit run representing non-negative integers $n_1, n_2 \in \mathbb{N}$, $n_1 < n_2 \implies \text{natural\_key}(s_1) < \text{natural\_key}(s_2)$ and $n_1 = n_2 \implies \text{natural\_key}(s_1) = \text{natural\_key}(s_2)$.

In `crates/shuku-index/src/natural.rs` (`push_natural_key` and `push_digits`):

1. Non-ASCII titles are lowercased as a full string with `title.to_lowercase()`, matching `scan_text()` on context-sensitive mappings such as Greek final sigma (`Σ -> ς`).
2. Each contiguous ASCII digit run has all leading `'0'` bytes stripped to yield `sig` (all-zero runs map to `"0"`), followed by a `'0'` sentinel byte so every numeric run compares uniformly against non-digits as `'0'`.
3. When `sig.len() <= DIGIT_WIDTH` (`20`), `sig` is left-padded with `'0'` to 20 bytes (all within `'0'..='9'`). When `sig.len() > 20`, `push_digits` emits `':'` (`0x3A > 0x39 = '9'`), a 20-byte zero-padded decimal length, and then `sig`.

Numbers below $10^{20}$ therefore sort strictly before numbers $\ge 10^{20}$. Fixed-width byte order matches numeric order up to 20 digits, and longer integers compare first by digit length and then lexicographically without leading zeros, preserving strict monotonicity for any integer shorter than $10^{20}$ digits.

### `INV-I2` Equivalence of contiguous title buffer and n-gram title search

For every non-empty query `needle`, `TitleIndex::search(&scan_text(needle), ...)` returns the exact set $\{d \mid \text{scan\_text}(\text{title}_d).\text{contains}(\text{scan\_text}(\text{needle}))\}$ and never panics on index underflow.

`TitleIndex` (`crates/shuku-index/src/ngram.rs`) builds inline chunk postings (`ChunkPosting::{One, Small, Bitmap}`) whose bitmap union equals the flat posting list:

1. **Normalization and sentinel isolation**: each title is normalized identically to `scan_text()` (full-string `raw.to_lowercase()` plus `\n -> ' '`) and appended to the contiguous `titles` buffer with a trailing `b'\n'` sentinel. `title_start` is strictly increasing with `title_start[0] = 0`.
2. **1/2/3-gram lookups and `linear_scan`**: 1-char non-ASCII queries look up `gram_char1`; 2-char queries containing non-ASCII look up `gram_char2`; 3-byte ASCII queries look up `gram_ascii3` (every UTF-8 multibyte byte is $\ge \text{0x80}$, so three contiguous ASCII bytes are guaranteed to be three contiguous ASCII characters). 1–2 byte pure ASCII queries run `linear_scan`, whose exponential search maintains `title_start[doc] <= hit < title_start[hi]` so `partition_point >= 1` never underflows, while `b'\n'` prevents matches across adjacent titles.
3. **Unique-pivot verification ($\ge 3$ characters)**:
   - When `all_non_ascii_pivots` is true, every internal character $c_1, \dots, c_{m-2}$ is non-ASCII and every adjacent 2-gram $(c_k, c_{k+1})$ is present in `candidates`. For any $T \in \text{candidates} \setminus \text{suspect}$, each internal pivot $c_j$ occurs at most once in $T$ (documents with repeated pivots are recorded in `dup_non_ascii`). By induction from the match position $i$ of $(c_0, c_1)$ across $j = 1 \dots m-2$, $T[i+j] = c_j$ is unique in $T$, forcing $(c_j, c_{j+1})$ to align at $i+j$ and giving $T[i+j+1] = c_{j+1}$. Every document in `suspect` is checked with `verify_subset` (`memmem`).
   - When `needle.is_ascii()` and $m \ge 4$, the same induction applies to overlapping 3-grams whose internal 2-byte pivots (`bytes[1..m-1].windows(2)`) are absent from `dup_ascii2`. Mixed strings fall through to `verify_subset`.
4. **Mask pushdown**: every branch in `crates/shuku-index/src/lib.rs` and `TitleIndex::search` intersects with `mask`, matching a brute-force scan over all titles.

### `INV-I3` Algebraic equivalence of sparse and dense facet paths

For any valid index, `matches: &RoaringBitmap`, and `limit`, `top_tags_per_doc(matches, limit)` and `top_tags_by_size(matches, limit)` produce the same result, ordered by `(count DESC, tag_name ASC)`.

In `crates/shuku-index/src/lib.rs`, `TagIndex` numbers tags strictly in `sorted_names` ascending order, and `tags_by_size` is stably sorted in non-increasing order of `tag_docs[t].len()`. Combined with `INV-I4` (`ids.len() <= u32::MAX`), per-tag `u32` counters in `top_tags_per_doc` (both the sparse `FastHashMap` used for tiny match sets and the dense `counts: Vec<u32>`) cannot overflow. `top_tags_by_size` stops early only when `docs.len() < weakest` (strict inequality), so no tied tag with an earlier name can be pruned. `build_from_dense` filters zero-archive tags identically to `Index::build`.

### `INV-I4` `u32::MAX` index capacity ceiling against wraparound

Whenever `Index::build` or `Index::build_from_dense` returns `Ok(index)`, internal `doc` IDs, sort-table lengths, sentinels, and bitmap ranges never wrap on `usize as u32`.

`crates/shuku-index/src/lib.rs` defines `MAX_ENTRIES = u32::MAX as usize` ($2^{32} - 1$) and rejects archive sets or tag sets exceeding `MAX_ENTRIES` in `check_capacity`. Consequently: `0..n as u32` holds exactly `n` IDs with maximum ID `u32::MAX - 1`; `all_docs.insert_range(0..n as u32)` cannot wrap; per-tag counts in `Vec<u32>` stay within `u32::MAX`; and the sentinels `last_rank = u32::MAX` in `TagIndex::suggest`, `u32::MAX` in `MinRmq`, and `u32::MAX` for missing entries in `namespace_order` sit strictly above every valid ID and rank.

### `INV-I5` Series representative selection and recommendation tie-breaking

Series collapsing picks the matching volume with the lowest volume number, breaking volume ties by natural title order. Similar-work recommendations (`crates/shuku-index/src/similar.rs`) compare similarity score first and apply tie-breakers only when scores tie: same-series and same-edition-group entries are excluded; other edition groups keep their highest-scoring member (breaking ties by primary flag then natural title order), and other series keep their highest-scoring member (breaking ties by volume rank then title), folding series-affiliated edition winners into series deduplication. Counterexample: if the target archive has tags `x` and `y`, and two volumes with the same volume number are `A` (only `x`) and `Z` (both `x` and `y`), collapsing can pick `A`, whereas `similar` must pick `Z`.

`Index::evaluate` produces a subset $M \subseteq U$ of the full index $U$. When $|M| = |U|$, $M = U$, so the index caches the full-library representative set once per index. When $M \subsetneq U$, representatives must be chosen inside $M$. For small categories, scanning each member for a matching prefix or substring tag is equivalent to unioning all matching tag bitmaps and intersecting with $M$. `crates/shuku-index/tests/suite/random.rs` compares inclusion, exclusion, and pagination against a naive reference implementation.

### `INV-I6` Searchability of every valid namespaced tag

For every valid namespaced tag $t = \text{ns}:\text{val}$ accepted by `edit::parse_tag` without commas or control characters, there exists a query string $q$ such that `parse_query(q)` returns `Term::Tag(t)`.

In `crates/shuku-index/src/parser.rs`, `numeric_condition(pieces, quoted)` inspects `Piece` slices carrying per-character `escaped` flags:

1. If any character in `namespace` or `value` has `escaped == true`, `numeric_condition` returns `Numeric::No`.
2. For namespaces other than `pages` and `read`, `numeric_condition` returns `Numeric::Unsupported` only when `!quoted && operator.is_some() && integer`. Expressions such as `artist:=LOVE`, `"other:<3"`, `"artist:=LOVE"`, `other:\<3$`, `pages:\>20$`, `pages:\20$`, and `read:\0$` all yield `Numeric::No`.
3. **Constructive proof**: for any valid $t = \text{ns}:\text{val}$, set $q = \text{concat}(\{\text{'\\'} + c \mid c \in t\}) + \text{"\$"}$. `parse_query` never splits or opens quotes on escaped characters, so `decode` marks every character of $t$ with `escaped = true` and the trailing `$` with `escaped = false`. `numeric_condition` returns `Numeric::No`, all wildcard checks require `!escaped` and evaluate to false, `piece.ch == ':'` sets `namespaced = true`, and the parser produces exact `Term::Tag(t)`.

**Cross-layer constraint**: existence of a valid expression does not by itself guarantee the UI emits it. The original web client emitted `"read:0"`, which parsed as an unread filter. `tagTerm` (`web/src/lib/query.ts`) now checks numeric namespaces case-insensitively after assembling the full tag and escapes the leading character. Both sides share fixed fixtures in `crates/shuku-index/tests/tag-terms.tsv`, and the [cross-layer regression test](storage.md#routine-regression-checks) (`cargo test --locked -p shuku-index --test web_query`) feeds web-generated queries directly into the Rust parser, asserting that each yields only the original tag with no read filter or degraded match. Bare-tag links use exact filtering (`?t=`) without changing hand-typed bare-word substring semantics.

### `INV-I7` Cursor contract when `Query::limit == 0`

Per the doc comment on `Query` in `crates/shuku-index/src/lib.rs`, `Query::limit == 0` requests a count-only search: after validating `after`, it returns `ids: []`, exact `total`, and `next_after: None`.

`Index::search` (`crates/shuku-index/src/lib.rs`) validates `query.after` first (still returning `Err(UnknownCursor)` for unknown cursors), evaluates `matches` and optional `collapse_series` to compute exact `total`, and then short-circuits when `query.limit == 0 || total == 0` to return empty `ids`, exact `total`, and `next_after: None` without sorting or building namespace orders.

## Archive reading (`crates/shuku-archive`)

### `INV-A1` Strict total order in `page_order` independent of enumeration order

`page_order` is irreflexive, antisymmetric, transitive, and total; sorting any page set $S$ yields a unique order independent of filesystem `readdir` order or ZIP central directory order.

`page_order` (`crates/shuku-archive/src/lib.rs`) uses `natural_cmp(..., fold: true)` on all-ASCII pairs, where bytewise `to_ascii_lowercase()` matches `to_lowercase()` and leaves digits `'0'..='9'` unchanged, falling back to `to_lowercase()` for non-ASCII strings. Comparing tokens under $\Sigma_{<'0'} < \mathbb{N} < \Sigma_{>'9'}$ and breaking ties with raw byte order `a.cmp(b)` defines a strict total order.

### `INV-A2` Read-only archive access and folder traversal or symlink protection

`shuku-archive` never modifies files in the content directory, and `read_folder_page(dir, page)` never reads files outside `dir` or follows symlinks.

The crate contains no write or delete syscalls. In `crates/shuku-archive/src/folder.rs`, `candidate_names` checks `e.file_type()?.is_file()` without following symlinks; `open_image` opens with Unix `O_NOFOLLOW` and checks `file.metadata()?.is_file()`; and `read_folder_page` requires `page.entry_name` to parse as a single `Component::Normal(p)` equal to `name.as_str()`.

**Known boundary**: `identity_with` (called by `identity` and `FolderProbes::identity`) invokes `fs::metadata(path)` on the archive root path itself, which follows a symlink on the top-level archive folder.

### `INV-A3` Page reads bounded by `MAX_PAGE_SIZE` and $O(1)$ header probing

Regardless of crafted ZIP central-directory sizes or compression bombs, single-page decompression allocates at most `MAX_PAGE_SIZE = 256 MiB` (plus a 1-byte sentinel), and scan-time dimension probing and Deflate JPEG garbage-byte fallback use $O(1)$ bounded memory.

1. `validate_zip_entry`, `pick_named` (uses an ASCII fast path only when `wanted.is_ascii() && base.is_ascii()`, falling back to `to_lowercase()` for cases like `Key.xml`), `read_named_by_index`, and `read_zip_page` (`crates/shuku-archive/src/lib.rs`), plus `scan_folder`, `hash_folder_full`, and `read_folder_page` (`crates/shuku-archive/src/folder.rs`), all reject `size > MAX_PAGE_SIZE` or cap reads with `.take(size.saturating_add(1))`.
2. `DeflateHeaderReader` (`crates/shuku-archive/src/header.rs`) caps buffered prefix bytes at `PREFIX_CAP = 16 KiB` and advances with a fixed 4 KiB sliding window. On JPEG fallback, if `stream_pos <= prefix.len()`, it replays the prefix and continues with fixed-buffer streaming; past 16 KiB it returns `NeedJpegRescan`, causing `inspect_zip_file` (`lib.rs`) to invoke `probe_deflate_jpeg` (`header.rs`) with a fixed 4 KiB streaming scan, keeping memory $O(1)$ even on a 256 MiB corrupt JPEG.
3. `hash_stream` (`crates/shuku-archive/src/fingerprint.rs`) streams through a reused 64 KiB buffer (at most 8 worker threads per single ZIP; bulk backfill that already parallelizes across archives calls `verified_page_set_serial` to avoid nested thread fan-out).

### `INV-A4` Broken-page zero dimensions and short-read protection across buffer boundaries

Every scanned `Page` satisfies `width == 0 ⇔ height == 0 ⇔ entry ∈ broken`, and valid image headers straddling a 4 KiB decompression or buffer boundary are not misclassified as broken due to short reads.

`valid_size` (`crates/shuku-archive/src/lib.rs`) and `jpeg::size` (`crates/shuku-archive/src/jpeg.rs`) both require `w > 0 && h > 0`. Both `DeflateHeaderReader::read` and `FullBufReader::read` (`crates/shuku-archive/src/header.rs`, wired into `probe_seekable` in `lib.rs` for Stored ZIP entries and `scan_folder` in `folder.rs`) loop over `fill_buf()` until the caller's slice fills or hits EOF, eliminating short-read false negatives such as a JXL `jxlc` box header crossing offset 4095. `inspect_zip_file` and `scan_folder` write positive `(w, h)` on `Ok` and `(0, 0)` plus a `BrokenPage` entry on `Err`.

### `INV-A5` CRC32 verification for page fingerprints and duplicate-check coverage tradeoff

`verified_page_set` and `fingerprint_zip_file` verify per-page ZIP integrity (rejecting Stored bit flips and CRC32 mismatches) so corrupted bytes are never recorded in `page_fingerprint`, where they could make `check-duplicate` falsely report `no_duplicate`.

Enforcing ZIP CRC32 in `verified_page_set` is an intentional safety boundary (introduced in commit `cc43caeb`, covered by `crates/shuku-server/tests/suite/copies_preflight.rs` and `crates/shuku-archive/tests/archive.rs`): Stored entries have no Deflate checksum, leaving CRC32 as the only defense against silent bit flips. Recording a corrupted `page_fingerprint` would cause preflight duplicate checks to miss genuine duplicates.

`hash_zip_verified` (`crates/shuku-archive/src/fingerprint.rs`) reads each entry's `e.crc32()`, validates `crc.sum() != expected_crc` inline via `flate2::Crc` in a single pass (parallel `SliceAt` + `std::thread::scope`, or sequential via `verified_page_set_serial` for `crates/shuku-server/src/preflight.rs` to avoid nested Rayon dispatch), and wraps I/O in `TrackIo<R>` so real disk errors remain `Error::Io` while pure Deflate stream corruption (`!d.get_ref().io_err`) maps to `Error::CorruptEntry` (`is_format_error() == true`), letting `hash.rs` keep the full-file BLAKE3 hash without recording a broken page fingerprint.

**Design boundary**: if the library contains even one ZIP with a CRC32 or Deflate error (even when its image headers scan cleanly), its `page_fingerprint` stays `NULL` (`pending_archives >= 1`), and `POST /api/archives/check-duplicate` conservatively reports `status: "unknown"` with `coverage.reason: "pending_fingerprints"` until that archive is repaired or removed.

### `INV-A6` Cross-crate negative timestamps and concurrent truncation checks

Two requirements hold together: (1) every file timestamp returned by `shuku_archive::identity` is accepted without panicking across scanning, hashing, copy verification, and file download; (2) `folder_content_hash` never returns a digest for a file truncated or extended mid-read.

1. `unix_seconds(SystemTime) -> i64` (`crates/shuku-archive/src/folder.rs`) uses `i128::div_euclid(1_000_000_000)` to floor monotonically, supporting negative pre-1970 timestamps. `scan.rs`, `hash.rs`, `copies.rs`, and `images.rs` in `shuku-server` all call `shuku_archive::unix_seconds` (only the `#[cfg(not(unix))]` fallback in `copies.rs` uses `duration_since(UNIX_EPOCH)`). Single-FD downloads in `copies.rs` and `download.rs` format `Last-Modified` only when `mtime >= UNIX_EPOCH` (avoiding `httpdate` panics on negative timestamps) while still serving pre-1970 files with GET/HEAD/Range and strong-ETag `If-Range`.
2. `open_non_zip` and `hash_folder_full` (`crates/shuku-archive/src/folder.rs`, shared by `folder_content_hash`, `verified_page_set`, `verified_page_set_serial`, and `fingerprint_folder`) and `hash_stream` (`crates/shuku-archive/src/fingerprint.rs`) read with `.take(size.saturating_add(1))` and verify `len == size`, returning `Err(Error::CorruptEntry)` on concurrent truncation or growth.

## Server core (`crates/shuku-server`)

### `INV-V1` Acyclic server lock hierarchy

The directed graph of nested synchronous and asynchronous mutex acquisitions across `crates/shuku-server` (and leaf locks it calls into in sibling crates) has no directed cycle.

To keep `database.store` strictly below `metadata.settings`, `App::write_metadata` (`crates/shuku-server/src/metadata/mod.rs`, used by candidate approval and metadata writes) reads `Settings::committed(writer)?` directly on the SQLite write connection instead of locking `metadata.settings` inside a write transaction.

The complete lock-nesting edge set is:

- `hash_lock` -> `{scan_lock, tasks, database.store}` (`hash.rs`, `copies.rs`, `preflight.rs`)
- `scan_lock` -> `{snapshots.refresh, tasks, settings, metadata.settings, database.store, database.observer, image_cache.folders}` (`scan.rs`, `copies.rs`, `edit.rs`)
- `watcher` -> `settings` -> `database.store` (`watch.rs`, `settings.rs`)
- `auth.settings` -> `database.store` (`auth.rs`)
- `metadata.settings` -> `database.store` (`metadata/mod.rs`)
- `database.store` -> `{database.wal, ReaderPool.slots, LIFECYCLE}`
- `snapshots.refresh` -> `{database.store, database.observer, ReaderPool.slots, LIFECYCLE}`
- Async mutex `metadata.network.next` (`metadata/network.rs`) acquires only `metadata.settings` while held; `save_metadata_settings` never acquires `metadata.network.next`.
- Async mutex `metadata.network.eh_pacer.in_flight` (`tokio::sync::Mutex<()>`, `metadata/network.rs`) -> `{metadata.network.eh_pacer.state, metadata.settings, metadata.network.eh_quota.history, database.store}` (via `persist_quota`); `save_metadata_settings` drops `metadata.settings` before calling `eh_interval_updated`, and `database.store` never calls back into `metadata`.
- Async mutex `metadata.network.translation_update_lock` (`tokio::sync::Mutex<()>`, `metadata/network.rs`) -> `{metadata.settings, metadata.network.translation_state, metadata.network.translation_fetcher, metadata.network.translations, database.store}` (via `save_translation_meta`); `save_metadata_settings` drops `metadata.settings` before calling `on_translation_url_changed`.
- Async semaphores `upscaler.gpu_gate: Arc<Semaphore>` and `upscaler.cpu_gate: Arc<Semaphore>` (`crates/shuku-server/src/upscale.rs`, capacity 1 each) are never nested with each other and never held across `database.store` or `snapshots.refresh` (source verification and DB reads complete before acquiring a permit; post-permit work runs detached).

Progress writes take `snapshots.refresh` before opening the SQLite write transaction; all other writes exit the write transaction before refreshing the snapshot. Background reconciliation never holds a read connection while waiting for `snapshots.refresh`, and long-polling never holds `snapshots.refresh`, a read connection, or an old snapshot.

Leaf locks (no other lock acquired while held): `database.observer` (`db.rs`, only executes `PRAGMA data_version`), `image_cache.folders` (`FolderProbes.entries: Mutex<hashlink::LruCache<FileStamp, bool>>` in `crates/shuku-archive/src/folder.rs`, acquired under `scan_lock` via `scan::classify` -> `probes.scan_zip_magic` and with no outer lock in `images::verify_source`, and always released before reading disk headers), `image_cache.flights`, `image_cache.animated_heals` (`Mutex<AnimatedHealDedup>`, `images.rs`), `Flight.done` (never nested with `flights` in `images.rs`), `upscaler.flights` (`Mutex<HashMap<String, FlightRx>>`, `upscale.rs`), `tasks`, `cache_usage`, `stats_cache`, `auth.touched`, `logs::BUFFER`, `metadata.network.status`, `metadata.network.translations`, `metadata.network.eh_pacer.state`, `metadata.network.eh_quota.history`, `metadata.network.translation_state`, `metadata.network.translation_fetcher`, `watch.new_dirs`, the local `Arc<Mutex<RecommendedWatcher>>` handle passed into `watch_loop`/`add_watches` (`watch.rs`), `HashQueue.state`, `Index.by_namespace`, `ReaderPool.slots`, and `LIFECYCLE`.

This graph is a strict DAG, so deadlock is impossible.

### `INV-V2` Bounded write-queue memory (channel 1024 + in-flight batch 1024 = 2048)

The number of accepted but uncommitted write requests held in memory is bounded by `2 * QUEUE_CAPACITY = 2048` (at most 1024 buffered in `sync_channel(1024)` plus at most 1024 in the writer thread's active `pending`/commit batch, excluding callers blocked in `SyncSender::send`).

In `crates/shuku-server/src/db.rs` (`spawn_writer` and `run_writer`), `QUEUE_CAPACITY` is `1024`. The writer thread drains `while pending.len() < QUEUE_CAPACITY` and flushes `commit` as soon as `pending.len() >= QUEUE_CAPACITY`, emptying `pending`. Progress updates and hash backfills block senders on `SyncSender::send` once the channel fills, preventing unbounded growth. Legacy animated-page self-heal writes (`Request::MarkPageAnimated`) instead use non-blocking `writes.try_send(req)` (`crates/shuku-server/src/images.rs`) behind the 4,096-entry FIFO deduplicator `ImageCache.animated_heals`, removing the dedup key on `try_send` failure so a subsequent request can retry without ever blocking or failing HTTP image serving.

### `INV-V3` Lost-wakeup freedom in `HashQueue`

Every call to `HashQueue::request(&app)` guarantees that an invocation of `app.hash_contents()` starts after that call and scans the pending set.

`HashQueue` (`crates/shuku-server/src/watch.rs`) stores `(running, again)` under a single `Mutex<(bool, bool)>`. `request()` locks the mutex and sets `again = true`: if `running` is false, it sets `running = true` and spawns the worker; if `running` is true, the active worker must re-acquire the same mutex and observe `again == false` before exiting. Under the mutex's total order, the active worker is guaranteed to observe `again = true` and run another pass of `app.hash_contents().await` (`app.blocking` converts blocking-thread panics into `Err(Error::Join)` instead of aborting the Tokio task). This eliminates Dekker StoreLoad reordering.

### `INV-V4` Moved archives do not apply `lrr_pending`

Existing archives recognized at a new path by fingerprint keep their original ID and manual metadata; only newly added archives claim `lrr_pending`.

In `App::scan_locked` (`crates/shuku-server/src/scan.rs`), a relocated archive sets `moved = Some(A)`, yielding `previous = prior.or(moved) = Some(A)` and `id = Some(A.id)`. Claiming pending LRR rows is gated by `let from_lrr = id.is_none() && writer.apply_lrr_pending(saved, &path)?;`, restricting `lrr_pending` strictly to new archives.

### `INV-V5` Consistent missing status across scan, detail, and record deletion

When the content directory is mounted and no scan is running, any archive marked `missing = 1` by scanning reports `missing: true` in archive detail and can be removed by `delete_missing`. Non-`NotFound` I/O errors such as unreadable files, unreadable folders, or failed `WalkDir` entries never mark an on-disk archive as `missing = 1` or allow record deletion.

1. **Empty/disguised folder books and permission errors**: `files::path_missing` (`crates/shuku-server/src/files.rs`) checks each folder entry for `is_file() && !name.starts_with('.') && is_image(name)` and probes it with `shuku_archive::has_zip_magic(entry.path())`, skipping only `Ok(true)` and `Err(NotFound)`, returning `Ok(false)` (present) on `Ok(false)`, and propagating all other I/O errors (such as `chmod 000`) as `Err(e)`. `edit::delete_missing` (`crates/shuku-server/src/edit.rs`) deletes a record only when `matches!(files::path_missing(...), Ok(true))`, returning `Deletion::FilePresent` (HTTP 409) on `Err`. On the scan side, `scan::classify` (`crates/shuku-server/src/scan.rs`) calls `probes.scan_zip_magic(entry.path())` and returns `Result<Kind>`. Whenever `classify` or `WalkDir` fails on an entry (including unsearchable directories or `DT_UNKNOWN` failures), `scan_locked` records both the entry and its non-root parent directory in `unreadable` / `unreadable_folders` and skips missing-archive marking for them.
2. **Multi-copy detail status**: `detail_json` (`crates/shuku-server/src/api.rs`) computes `missing` as `(archive.missing && (archive.copies.is_empty() || resolved.is_err())) || matches!(files::path_missing(&path), Ok(true))`, accurately reporting `missing: true` when an overwritten primary causes `source_file` to return a conflict error.

### `INV-V6` Non-empty series names from automatic detection

Whenever `series::detect` returns `Some(v)`, `!v.series.trim().is_empty()` holds (for non-whitespace directory names).

`series::detect` (`crates/shuku-server/src/series.rs`) trims `name` upfront so its first character is non-whitespace. The helper handling `NAMED` matches strips trailing `[' ', '.', '_', '-']` via `trim_end_matches` and filters with `(!series.is_empty()).then_some(...)`. Because the leading non-whitespace character remains whenever the result is non-empty, `!v.series.trim().is_empty()` holds.

### `INV-V7` Unambiguous classification of zero-page ZIP archives vs folder books

A valid empty ZIP (`PK\x05\x06`, 0 pages) continues to be treated as a ZIP file rather than a folder book during copy merging and excluded-path checks.

`scan::prepare` (`crates/shuku-server/src/scan.rs`) sets `copy_stamp = Some(...)` for every ZIP file, including empty ones. `copies.rs` classifies an archive with no first page as a folder book only when `book.copy_stamp.is_none() && path.is_dir()`. `scan::record_excluded` checks `symlink_metadata().is_file()` first, `entry.copy_stamp.is_some()` second, and `pages.first().is_none_or(|p| p.data_offset > 0)` last, classifying empty ZIPs as ZIP files in all cases.

### `INV-V8` Background scan/hash exclusion and `tasks.*.running` state machine

Whenever `tasks.hash.running == false`, no hash task is running or queued on `hash_lock`; whenever `tasks.scan.running == true`, the task status payload does not expose the previous scan's results.

1. `TaskRun::claim()` and `ScanTask::claim()` (`crates/shuku-server/src/admin.rs`) clear `started_at`, `finished_at`, `report`, `error`, `total`, `processed`, and `issues` immediately upon claim, so waiting on `scan_lock` never displays stale scan output.
2. All hash entry points funnel through `App::hash_contents_blocking(claimed)` (`crates/shuku-server/src/hash.rs`), tracking active and queued runs via `HashTask.pending` (`admin.rs`). `HashTask::claim()` atomically sets `pending = 1` and `running = true`, and `start_hash` calls `hash_contents_claimed()` (`claimed = true`) without double-counting. Startup, background, and `HashQueue` callers enter via `hash_contents()` (`claimed = false`), incrementing `pending += 1` and setting `running = true` upfront. Every exit path (normal completion, error, and panic via `FailOnUnwind`) decrements `pending` in `finish`/`fail` and updates `running = self.pending > 0`, closing both the spawn window and the inter-lock gap.

### `INV-V9` CSRF `same_origin`, DNS rebinding `Host` checks, and token lock-in prevention

Three security guards hold together: (1) non-safe requests with `Sec-Fetch-Site ∉ {same-origin, none}` or an `Origin` host differing from `Host` (ignoring ASCII case and default ports) return 403 without rejecting valid same-origin requests; (2) `host_allowed` rejects public dotted domains and malformed brackets, matching `allowed_hosts` validation rules; (3) enabling `require_token` concurrently with token revocation cannot lock the server into a tokenless state.

1. `same_origin` (`crates/shuku-server/src/admin.rs`) rejects when either the `Sec-Fetch-Site` check fails or `origin_matches_host` returns false (`||`). `origin_matches_host` accepts only `http`/`https`, strips `:80`/`:443`, and compares ASCII case-insensitively.
2. `strip_port` (`crates/shuku-server/src/hosts.rs`) requires bracketed `[...]` literals to parse as a valid `Ipv6Addr` followed only by empty text or `:<digits>`, rejecting inputs such as `[notdot].evil.com`. `settings.rs` rejects control characters, whitespace, `/`, `:`, `*`, `[`, and `]` in `allowed_hosts` and deduplicates using `trim_end_matches('.').eq_ignore_ascii_case`.
3. `App::set_auth_settings` (`crates/shuku-server/src/auth.rs`) runs inside `self.write(...)` (`BEGIN IMMEDIATE`) and re-checks the caller's token via `self.reader()?.device_token_by_hash(hash)?`. Because `BEGIN IMMEDIATE` serializes even against cross-process `shuku token revoke`, concurrent revocation fails the check and rolls back without setting `require_token = true`.

**Unwrapped-route CORS/preflight assumption**: `PUT /api/archives/{id}/progress`, `PUT /api/archives/{id}/finished`, and read-only JSON `POST` routes (`check-duplicate`, `lookup`, `sources/batch`, `version-preview`) intentionally sit outside `same_origin` (`crates/shuku-server/src/api.rs`). Cross-site browser requests remain blocked under `require_token = false` because `PUT` and `Content-Type: application/json` `POST` require CORS preflight, the server emits `Access-Control-Allow-Origin` only on `GET /api/info`, and `Host` validation blocks DNS rebinding. Future changes must never add permissive CORS headers or accept non-JSON content types on those routes without moving them inside `same_origin`.

### `INV-V10` Image resize bounds, JPEG height clamp, disk cache safety, and folder probe cache

Three guarantees hold: (1) disk cache reads/writes never race with `DELETE /api/admin/cache`; (2) every valid image within `MAX_PIXELS` (`64_000_000`) resizes and encodes with HTTP 200 (never 500), while oversized images return 422; (3) broken pages and modified source files never return a premature 304.

1. **Disk cache and single-flight deduplication**: `serve_resized_with` (`crates/shuku-server/src/images.rs`) writes into a same-directory `NamedTempFile` and atomically replaces the target via `persist`, racing safely with `admin.rs` cache deletion. `ImageCache::enter_flight` and `FlightGuard` deduplicate concurrent cold transcodes without deadlock or livelock (verified by `concurrent_cold_resize_transcodes_exactly_once` in `images.rs`). `resize` constructs `Resizer::new()` on demand instead of keeping large thread-local scratch buffers alive.
2. **Long-strip JPEG height limit**: in `resize` (`images.rs`), whenever the scaled height exceeds `u16::MAX` (`65535`), height is clamped to `65535` and width is recomputed as `(sw * h / sh).max(1)` (`sw * sh <= 64_000_000` prevents `u32` overflow), ensuring `JpegEncoder` always succeeds.
3. **Verification order and `FolderProbes` safety**: `respond` (`images.rs`) verifies the source file first, then checks `page.width == 0` (422) and `MAX_PIXELS` (422), and evaluates `If-None-Match` (304) only afterward.
   - For ZIP archives (single or multi-copy), `verify_source` and `read_source` verify `file_stamp` before and after reading from the reused handle.
   - For folder books (`page.data_offset == 0`), `verify_source` calls `app.0.image_cache.folders.identity(path)`, where `ImageCache.folders` is `shuku_archive::FolderProbes` (`crates/shuku-archive/src/folder.rs`). `FolderProbes` never caches folder `Identity` digests or file handles; on Unix it caches only a 65,536-entry LRU map (`FolderProbes.entries`) keyed by `FileStamp { dev, ino, ctime: (sec, nsec), mtime: (sec, nsec), size }` recording whether an image-extension file starts with ZIP magic (non-Unix platforms probe headers every time). Inside `FolderProbes::identity` -> `identity_with`, Shuku still reads live directory metadata, enumerates current `candidate_names`, opens every candidate via `open_image` (`O_NOFOLLOW`), reads live `file.metadata()`, and recomputes `size`, `newest`, and the 64-bit BLAKE3 `modified` digest from all live entries. Adding, removing, renaming, resizing, modifying in place, or replacing an entry with a same-size same-mtime file under a new inode either changes the live digest directly or misses `FileStamp` and re-reads the 4-byte header (tested by `repeated_verification_reads_only_new_or_changed_headers` in `folder.rs`). Meanwhile `scan::classify` (`probes.scan_zip_magic`) always reads headers fresh from disk while warming the cache, and deletion (`files::unchanged`) calls `shuku_archive::identity` directly.
   - Under the private-network threat model in [AGENTS.md](../AGENTS.md#deployment-and-threat-model), protected images keep `private, max-age=31536000, immutable` (`auth.rs`).
4. **Pre-decode pixel check**: `crates/shuku-server/src/decode.rs` inspects `decoder.dimensions()` and runs `check_pixels(..., MAX_PIXELS)` before calling `from_decoder` for JXL and standard formats.
5. **Cache versioning**: verifying that the file on disk matches the database row does not prove a cached JPEG came from the current version. An equal-length edit outside the head/tail quick-hash sample could still match an old ETag and get 304. `Writer::save_archive` therefore commits a persistent `image_revision` alongside the page manifest, reusing the previous revision only when a non-empty `content_hash`, `quick_hash`, and page manifest bytes all match. Old-ID image redirects validate both the old version query parameter and the target's `image_revision` (tested across version swaps, restarts, and merge chains in `crates/shuku-server/tests/suite/images.rs`).

**Known upstream boundary**: `avif_decode::Decoder` (`crates/shuku-server/src/decode.rs`) exposes only `to_image()` with no pre-decode dimension query, so a crafted AVIF with a falsified small container header is rejected with 422 by `check_pixels` only after decode (bounded upfront by scan-time `imagesize` checks and `MAX_PAGE_SIZE`).

### `INV-V11` Single-FD downloads, strong `ETag`, and `Range`/`If-Range` streaming semantics

Copy validation opens and verifies a single file descriptor and streams directly from that FD without a second path-based open (preventing TOCTOU and avoiding whole-file buffering). Responses emit a strong `ETag`, enforce exact strong-`ETag` `If-Range` matching (rejecting weak `W/` tags), return `416` for out-of-range or multi-range requests under a matching `If-Range`, fall back to full `200` on `If-Range` mismatch, and stream pre-1970 files without panicking.

`App::open_download_file` (`crates/shuku-server/src/copies.rs`) opens with `O_NOFOLLOW`, validates file type, length, `file_stamp`, and (for multi-copy archives) `content_hash_file` on that same FD, rewinds to offset 0, and tries the next copy or returns `409` on mismatch. `crates/shuku-server/src/download.rs` derives the strong `ETag` from that FD's `metadata()` (BLAKE3 over `quick_hash`, `len`, `file_stamp`, and Unix `dev/ino/mtime/mtime_nsec`), sends it on `200`/`206`/`304`, handles `If-None-Match` and strong-`ETag` `If-Range` in `same_version` (rejecting `W/` per RFC 9110 §13.1.5), and streams via `tokio::fs::File::from_std`, `seek`, `take(len)`, and a 64 KiB `AsyncReadBody`. `Last-Modified` is emitted only when `mtime >= UNIX_EPOCH` (pre-1970 files omit the header and still support `ETag` resume). `evaluate_range` and `parse_byte_range` return `416` for out-of-bounds ranges, multiple `Range` headers, or comma-separated multi-range specs.

**Known compatibility boundary**: the HTTP-date branch of `same_version` (`download.rs`) compares `If-Range: <Last-Modified>` at 1-second resolution to preserve compatibility with existing HTTP-date range clients and `crates/shuku-server/tests/suite/images.rs`; clients resuming with the returned strong `ETag` avoid same-second splicing completely.

### `INV-V12` Linearizable `ArcSwap` snapshots, SQLite lock safety, and series/edition-grouped recent reads

Three properties hold together: (1) snapshot refreshes from SQLite commits (including scans triggered after external writes and fast edition-only refreshes) are monotonic, lose no updates, and never open/close database files raw in a way that breaks POSIX locks; (2) missing archives never appear in search, category counts, recent reads (flat, series-grouped, edition-grouped, or combined), 7-day read stats, series listings, edition groups, or recommendations; (3) `ArchiveItem` and `Archive` details agree on `categories` order, non-ASCII tag case folding, and saved-tag normalization.

1. **Snapshot publication, edition refresh, and lock safety**: `Snapshots::write_progress` (`crates/shuku-server/src/snapshot.rs`) serializes SQLite progress commits and snapshot swaps under `snapshots.refresh`. Failed transactions never swap the snapshot; successful commits retain the last committed row per archive ID, publish the immutable snapshot first, and notify waiting readers and callers afterward. `App::refresh_editions` swaps `EditionIndex` via `Index::with_editions` while sharing immutable `Arc<IndexCore>`, publishing edition-group edits immediately without rebuilding title/tag bitmaps. Background reconciliation (`refresh_pending`) recomputes progress outside `snapshots.refresh`, re-acquires the lock, and publishes only if the base `Arc<Snapshot>` pointer still matches (otherwise rescheduling). Scans detect external writes via `DbStamp`'s write generation and the persistent read-only observer's `PRAGMA data_version`. `storage_bytes()` (`crates/shuku-server/src/db.rs`) uses `stat(2)` only, never opening/closing the main database or `-shm` raw (covered by cross-connection lock tests in `db.rs`).
2. **Missing exclusion, series units, and tag/category parity**: `ProgressSets::build` and incremental `apply_progress` admit only visible archives present in `listing.archives` (`missing = 0`), and `Snapshot::read_since` iterates visible progress only. `Snapshot::load` folds `Listing.series_units` via `reader.library_with_series` and `SeriesUnitFold` in lockstep with `listing.series` so `series_with_unit` resolves units in $O(\log |S|)$. `list_item` (`crates/shuku-server/src/api.rs`) sorts `categories` ascending to match `detail_json`. `Tag::write_full_name` (`crates/shuku-store/src/models.rs`) and `crates/shuku-server/src/saved_tags.rs` lowercase the full `"ns:val"` string at once to keep Greek final sigma folding consistent; `apply_change` matches and deduplicates legacy tag formats by normalized key while preserving order, and `valid_tag` checks non-empty values via `split_tag` (allowing tags such as `"title:Re:"`).
3. **Four bounded recent-read lists and `new_count`**: let $V$ be visible archives, $N$ visible archives marked `is_new`, and $P \subseteq V$ visible archives with progress, ordered descending by key $k(a) = (p_a.\text{client\_time}, a.\text{id})$. Each visible archive decrements `new_count` at most once, so `new_count` $= |V \cap N| - |V \cap N \cap P|$. `ProgressSets` maintains four `LIST_LIMIT = 100`-bounded lists backed by 64-shard `series_latest` and `edition_latest` maps:
   - Flat `recent`: bounded min-heap (`push_top`), holding the exact top $\min(100, |P|)$ entries.
   - Series-grouped `recent_grouped` and edition-grouped `recent_editions`: collapse every series or edition member across all of $P$ into `series_latest` / `edition_latest` before truncating to `LIST_LIMIT`, so reading many chapters or editions of one work never crowds out distinct works.
   - Combined `recent_both`: collapses by both series and edition group before truncating.
4. **Incremental equivalence and resume targets**: first progress on a book decrements `new_count` once. Page turns require strictly larger `client_time` and manual `set_finished` never lowers an existing `client_time`.
   - `promote_recent`, `promote_grouped`, `promote_editions`, and `promote_both` update the four bounded lists incrementally; when a combined update displaces more than one entry in `recent_both`, `promote_both` falls back to `rebuild_recent_both` to guarantee exact parity with a fresh build.
   - Dynamic categories with `read:` conditions update counts only for archives whose read predicate flipped from false to true or true to false, intersected with the category's remaining terms.
   - `Item::series_resume_id` returns the next volume ID in `series.volumes` only when the archive belongs to a series, `progress.finished` is true, and `progress.page.saturating_add(1) >= page_count`; otherwise it returns `None` (matching `INV-WEB-6`). `Snapshot::patch_to` emits a single-book `ReadingPatch` only when `new_count`, `category_counts`, the ID orders of all four recent lists (`recent`, `recent_grouped`, `recent_editions`, `recent_both`), `series_resume_id`, and `edition_resume` for that archive are all unchanged; `refresh_pending` compares all four lists alongside `new_count`, `category_counts`, and shard maps.
   - Verified by `incremental_read_sets_match_a_fresh_snapshot_after_each_batch` (`crates/shuku-server/tests/suite/search_api.rs`) and `home_and_page_turn_do_not_walk_all_progress` (`crates/shuku-server/src/snapshot.rs`).

### `INV-V13` (Retired) Legacy `/mcp` transport boundary

The `/mcp` JSON-RPC endpoint (`crates/shuku-server/src/mcp.rs`) has been removed; external clients and agents call the standard `/api` HTTP endpoints directly with the same authentication and same-origin guardrails (`INV-V9`). This section ID is retained only to preserve historical numbering.

### `INV-V14` Immediate watcher reload on `scan_hidden` changes

Toggling `scan_hidden` in console settings immediately includes or excludes hidden subdirectories in the file watcher (see scan settings in [api.md](api.md#console)).

`ContentWatcher` (`crates/shuku-server/src/watch.rs`) records the `scan_hidden` flag active when it was constructed. `write_scan_settings` (`crates/shuku-server/src/admin.rs`) calls `sync_watcher()` after saving settings; whenever `(true, Some(hidden)) if hidden != scan.scan_hidden`, `sync_watcher` drops the old watcher and rebuilds it with `watch_tree(..., scan_hidden)` immediately without waiting for filesystem events.

**Directories created while waiting to scan**: draining newly created directories before acquiring scan permission could count a newly created directory as handled without ever registering it. The worker now claims the scan and reads the event counter before draining `new_dirs`. Because filesystem callbacks enqueue the directory before incrementing the counter, every directory accounted for in the counter is drained during that pass, and any later increment schedules another pass (assuming the OS allows watch registration and continues delivering events).

### `INV-V15` Bounded file deletion and atomic folder staging in `delete_with_file`

`remove_book` never deletes files outside the canonicalized `content_dir`; for folder books it deletes only images listed in the page manifest, restores every moved page if a mid-delete rename fails, and executes while holding `scan_lock`.

`edit.rs` acquires `scan_lock` with `try_lock` before invoking `files::remove_book` (`crates/shuku-server/src/files.rs`). `remove_book` canonicalizes `parent`, checks `parent.starts_with(content.canonicalize()?)`, validates each `page_name` as a single path component, moves pages into `.shuku-deleting`, calls `restore` on any move error, and removes the staging directory only after all pages have been moved.

**Surviving hard links**: unlinking one hard link updates the `ctime` of sibling links. Only surviving paths sharing the same `(dev, ino)` are re-verified for full content; updates qualify by archive ID, path, and prior stamp so deleted paths are never reinserted. Independent copies require no extra read.

### `INV-V16` Local 2x upscaling pool isolation, animated-page skip/self-heal, and fallback cache safety (`m023`)

Upscaling never modifies source archives, never queues animated pages behind static upscales, never caches corrupted or fallback outputs immutably, and never loses an in-progress GPU/CPU job to a mid-prefetch client disconnect.

1. **Singleflight, bounded pools, and detached post-permit execution**: `Upscaler` (`crates/shuku-server/src/upscale.rs`) deduplicates concurrent requests via `flights` keyed by `(archive_id, version, page_index, scale, model)` and guards GPU and CPU backends with separate `Semaphore(1)` gates (`gpu_gate`, `cpu_gate`). In `hybrid` mode, idle single-page requests prefer whichever backend has the lower EMA latency once both `gpu_ema_ms` and `cpu_ema_ms` are populated (defaulting to GPU initially or on ties). Waiters queued for a permit cancel immediately on client disconnect, whereas a leader that has acquired a permit runs in a detached task and persists to `cache/upscale/` on completion.
2. **Pre-permit animated skip and conditional self-heal (`m023`)**: `serve_upscaled` (`crates/shuku-server/src/images.rs`) skips upscaling before acquiring any worker permit whenever `page.animated` is set or a header probe detects GIF/APNG/animated WebP on legacy pre-`023` archives. Legacy detections enqueue `Request::MarkPageAnimated` via non-blocking `try_send` (`INV-V2`); `Writer::mark_page_animated` updates `page_list.animated` only when `(quick_hash, image_revision, content_hash)` still match, without bumping `image_revision`.
3. **Output verification, fallback headers, and LRU cleanup**: outputs must match `2×` dimensions within `±2 px` and pass non-constant/non-black pixel variance checks before atomic persistence; temporary PNGs live under `cache/upscale/.tmp/` behind an RAII `TempDir` guard, and background LRU eviction touches only `.jpg` files outside `.tmp/`. Transient failures return the normal page with `Cache-Control: no-store`, no `ETag`, `X-Shuku-Upscaled: fallback`, and `Server-Timing: shuku-upscaled;desc=fallback`; runtime-config/animated skips emit `X-Shuku-Upscaled: skipped` and `Server-Timing: shuku-upscaled;desc=skipped` (never cached by the Service Worker under `?upscale=1`).

## Metadata providers and queue (`crates/shuku-metadata` and `crates/shuku-server/src/metadata`)

### Merge rules, TOCTOU protection, candidate approval, and legacy tag boundaries (`INV-M1`–`INV-M6`)

#### `INV-M1` Metadata writes only add tags

Every metadata write path produces an `ArchiveEdit` with `tags = TagEdit::Merge { add, remove: [] }`.

All metadata application paths construct `ArchiveEdit` exclusively through `edit_from` (`crates/shuku-server/src/metadata/mod.rs`), which hard-codes `remove: Vec::new()`.

#### `INV-M2` Filling `summary` and `source_url` only when empty, with transaction-time checks

For the database archive state $A$ at commit time, the applied edit $e$ satisfies $(\text{trim}(A.\text{source\_url}) \neq \text{""} \Rightarrow e.\text{source\_url} = \text{None}) \land (\text{trim}(A.\text{summary}) \neq \text{""} \Rightarrow e.\text{summary} = \text{None})$, and `add` is deduplicated before validation.

`apply_in` and `changes_for` (`crates/shuku-server/src/metadata/mod.rs`) operate on `writer.archive(id)?` read inside the write transaction. `has_source` checks `is_some_and(|u| !u.trim().is_empty() && !shuku_store::is_placeholder_source(u))` so whitespace-only URLs and legacy placeholders count as missing. `changes_for` deduplicates `add` by `Tag::full_name()` against existing archive tags before invoking `edit.validate()?`.

#### `INV-M3` Concurrent consistency of `replace_title` and `review` settings

When `replace_title == false` at write time, neither automatic scans nor candidate approval overwrite the archive title; enabling `review == true` while a network lookup or cooldown is in flight never bypasses candidate review to write directly to the archive.

Checking only online lookups and candidate approval missed local automatic scans: turning off `replace_title` after batch 1 (64 books) committed could still rename book 65 if later batches reused startup settings. Scanning now reads `plugins.replace_title(writer)?` inside each 64-book write transaction, `write_metadata` reads `Settings::committed(writer)?` inside the write transaction on the write connection (never locking `metadata.settings` under `database.store`), and `finish_metadata_job` pops the job by version and inspects `settings.review(provider)` inside that same write transaction. A title already dropped in an earlier step is not reconstructed if `replace_title` is later turned back on.

#### `INV-M4` Single atomic candidate approval and uniqueness

At most one row exists per `(archive_id, provider)` in `metadata_candidate`; two concurrent approvals succeed at most once, and a failed `apply_in` never loses the candidate.

`crates/shuku-store/src/metadata.rs` enforces uniqueness via primary key and `ON CONFLICT DO UPDATE`, and removes candidates via `DELETE ... RETURNING` (`take_metadata_candidate`). `App::approve_candidate` (`crates/shuku-server/src/metadata/routes.rs`) pops the candidate and invokes `apply_in` within a single `write_metadata` SQLite transaction, rolling back the deletion on any error.

#### `INV-M5` `proposal` sanitization guarantees `ArchiveEdit::validate` passes

For every `(m, r)`, `edit_from(proposal(m, r), has_source, has_summary).validate()` returns `Ok(())`, preventing one bad field from discarding valid metadata or storing an unapprovable candidate.

`proposal` (`crates/shuku-server/src/metadata/mod.rs`) mirrors every constraint in `ArchiveEdit::validate` (`crates/shuku-server/src/edit.rs`): `title` is trimmed, checked for emptiness and control characters, truncated to `TITLE_LIMIT`, and re-trimmed to stay non-empty; `source_url` is trimmed and kept only if non-empty, free of whitespace and control characters, and within `SOURCE_LIMIT`; `summary` is truncated to `SUMMARY_LIMIT = 10_000` ($\le 20\_000$); and `tags` are trimmed, filtered with `edit::valid_tags`, deduplicated by `full_name()`, and capped at `BATCH_LIMIT = 1000`. In addition, `finish_metadata_job` (`crates/shuku-server/src/metadata/queue.rs`) runs `edit_from(found, false, false).validate()?` explicitly before calling `save_metadata_candidate`.

#### `INV-M6` Non-auto-confirmation of legacy source tags, placeholders, and non-current/rejected sources

Unverified legacy `source:`/`gid:` tags, legacy placeholders, explicitly `rejected` sources, and confirmed non-current (`other_translation`, `revision_or_historical`) sources can never be treated as confirmed current-version entries or trigger silent automatic online metadata application.

1. **Direct-lookup boundary**: known-entry extraction in `crates/shuku-metadata` reads exclusively from `source_url` (never from `tags`, and rejects legacy placeholders). Matches resolved through unverified legacy tags (`GidOrigin::LegacyTag`) or bracketed title IDs (`GidOrigin::TitleGid`) always emit `MatchConfidence::NeedsReview` with an explicit review reason rather than `MatchConfidence::Direct`.
2. **Pre-lookup filtering and conflict gating**: `App::run_network` (`crates/shuku-server/src/metadata/network.rs`) strips tags matching any `rejected` or confirmed non-current (`other_translation`/`revision_or_historical`) `archive_source` row before online lookup, suppresses direct `source_url` lookup when the archive carries a placeholder or unresolved conflict, and applies `apply_network_source_guard` (built on the shared `source_requires_review` predicate when `!explicit_url`) so non-explicit online lookups force `needs_review = true` on conflicted or placeholder archives as well as whenever the fetched `source_url` matches a `rejected` or confirmed non-current source or competes with existing leads on an archive lacking a real `source_url`.
3. **Queue commit gating**: `finish_metadata_job` (`crates/shuku-server/src/metadata/queue.rs`) uses the same shared `source_requires_review` predicate to route results to `metadata_candidate` instead of auto-applying whenever `needs_review` is set, the fetched `source_url` matches a `rejected` or confirmed non-current (`other_translation`/`revision_or_historical`) source, or the job would write a `source_url` onto a placeholder or competing-source archive that lacks an existing real `source_url`. Never marks an `archive_source` row `confirmed` automatically.

### Online queue, pause/resume, rate limiting, and pagination (`INV-Q1`–`INV-Q6`)

#### `INV-Q1` Resuming a paused provider or saving settings wakes its worker

Let provider $p$'s runtime state be $(\text{paused}_p, \text{generation}_p)$. If `resume_metadata(p)` or `save_metadata_settings` runs at $t_0$ and no new failing request starts after $t_0$, then while $p$'s queue is non-empty, $p$ reaches $\text{paused}_p = \text{None}$ and resumes draining.

In `crates/shuku-server/src/metadata/queue.rs`, `resume_metadata` increments `s.generation` and clears `s.paused = None` under the `status` mutex, then calls `wake.notify_one()`. `process_queued` captures `generation` before starting `run_network` and writes `s.paused` on fatal failure only if `s.generation == generation`, so an older in-flight error cannot overwrite a newer resume. `tokio::sync::Notify` retains one permit, guaranteeing `metadata_worker` wakes and observes `paused == None`.

#### `INV-Q2` Enqueue commits never lose worker wakeups

After `add_to_queue` or scanning commits an `INSERT INTO metadata_queue` for a non-paused provider, the provider's worker cannot block indefinitely on `wake.notified().await`.

Both `metadata/routes.rs` (`add_to_queue`) and `scan.rs` (`scan_locked`) call `metadata_queued()` -> `wake.notify_one()` strictly after the SQLite write transaction commits.

#### `INV-Q3` Atomic write or candidate storage with version-checked dequeue

`(archive_id, provider)` is unique in `metadata_queue`; storing results or candidates commits atomically with dequeue; and clearing the queue via `DELETE /api/metadata/queue` (even if immediately re-queued or reassigned via copy merge) prevents an older in-flight job from consuming the new entry or committing stale results.

The composite primary key allows at most one queued job per archive and provider. New enqueues assign a fresh monotonic `version`, whereas repeating a manual request marks the existing job manual. `finish_metadata_job` (`queue.rs`) calls `writer.take_metadata_job(id, name, version)?` (`DELETE ... RETURNING` matched by ID, provider, and version); if no row matches, nothing is written. Dequeueing and writing either the candidate or the archive edit happen in the same write transaction. Migration 018 backfills the sequence table on older v17 databases without resetting existing sequences.

#### `INV-Q4` Minimum cooldown between upstream requests and rolling provider quota

Consecutive HTTP requests to strict-quota gallery providers across the entire server (including multi-step cover, title, and batch-metadata requests inside a single book, background queue jobs, and manual calls) are serialized and separated by at least `request_interval_secs` (or escalating throttle backoff `120` s / `300` s / `600` s immediately after any throttled HTTP response), and canceling an in-flight request never bypasses the cooldown. Consecutive Bangumi/AniList lookups remain separated by at least `cooldown(p, throttled)`.

1. Strict-quota gallery providers wrap every `Http::get` / `Http::post_json` call with a shared per-request pacer in `crates/shuku-server/src/metadata/network.rs`. An RAII request guard created after `sleep_until` finishes and before the HTTP call starts always writes `next_at` in `Drop` (with immediate throttle/ban detection) even on cancellation or subsequent errors, eliminating mid-book bursts and lost-throttle early-return boundaries.
2. The rolling book quota (persisted in SQLite settings) atomically reserves at most one book slot right before the first HTTP request of a lookup; exhausted windows sleep cleanly in `metadata_worker` and fail fast with HTTP `429` on manual requests without sending HTTP traffic or modifying cooldown state.
3. For Bangumi and AniList, `CooldownGuard<'a>` holds the per-provider `MutexGuard` across the lookup and writes `*self.next` in `Drop`.

#### `INV-Q5` Fatal upstream errors pause the provider instead of draining the queue

IP bans, expired cookies/tokens, upstream 5xx/empty pages, network failures, and unreadable translation databases satisfy `stops_queue == true`, pausing the provider while leaving the current archive in the queue.

1. Batch metadata parsing returns `Error::EmptyPage` on empty responses, runs ban/throttle detection on non-JSON bodies, and checks only top-level `value["error"]` and per-entry `entry["error"]` via `check_api_error` on valid JSON, avoiding false positives from titles containing ban/throttle text.
2. `translations` (`crates/shuku-server/src/metadata/network.rs`) maps all filesystem and parse errors (including `modified()` and `file_stamp()`) via `unavailable` to `Error::Config`, which `stops_queue` (`queue.rs`) treats as queue-pausing.

**Known upstream heuristic boundary**: raw-HTML search parsing scans HTML text for upstream ban/throttle strings (matching existing unit tests). An archive whose title literally echoes `"Your IP address has been..."` or `"You are opening..."` into the search page can still trigger a pause or 40 s retry. In addition, an HTTP 200 empty body from AniList or Bangumi yields `Error::Api` and does not pause the queue.

#### `INV-Q6` Keyset pagination order and exact `more` flag for queues and candidates

Under a fixed table state, iterating by `(after, after_provider)` visits rows in strictly increasing `(archive_id, provider)` order with no duplicates or gaps, and `more` is true if and only if additional rows remain.

`PageParams::after` (`crates/shuku-server/src/metadata/routes.rs`) normalizes an empty `after_provider=""` via `.filter(|p| !p.is_empty()).unwrap_or("\u{10ffff}")`, preventing infinite loops on `?after=42&after_provider=` and keeping single-page keyset ordering and `more` exact.

**Known cross-query boundary**: because `shuku_store::ReadTx` is crate-private, `list_queue` and `list_candidates` execute `counts`, the page query, and per-item `reader.archive` as adjacent reads, so `counts` and `items` can momentarily skew under concurrent writes.

### Parsing safety, SSRF isolation, credentials, and translation updates (`INV-P1`–`INV-P6`)

#### `INV-P1` Panic-free UTF-8 slicing, XXE prevention, and SSRF isolation

All byte slices fall on valid UTF-8 boundaries; XML parsing rejects DTDs and enforces a 1 MiB cap; user-supplied URLs cannot hit arbitrary hosts or leak credentials; and HTTP bodies and credential headers are bounded.

1. All five string-slicing sites in `crates/shuku-metadata` slice only at ASCII delimiters or monotonic character boundaries: `unescape_html` (`src/lib.rs`, bounded to an 11-byte lookahead window for ASCII `b';'`, avoiding both UTF-8 panics and $O(N^2)$ scans on `&` without semicolons), `anilist.rs`, `filename.rs`, and `series.rs`.
2. `parse_host_url` (`crates/shuku-metadata/src/lib.rs`) enforces an explicit host and `http`/`https` allowlist using exact host comparison rather than substring matching; credential helpers trim whitespace; `save_metadata_settings` (`crates/shuku-server/src/metadata/mod.rs`) rejects control characters in cookies and tokens; `http.rs` caps streaming response bodies at `MAX_BODY_BYTES = 8 MiB`; `comicinfo.rs` rejects DTDs by default; and `read_comicinfo` (`metadata/mod.rs`) enforces `COMICINFO_LIMIT = 1 MiB` without following symlinks.

#### `INV-P2` Valid fields from ComicInfo `<Web>` and filename parsing

Multi-URL ComicInfo v2.0 `<Web>` fields and common doujinshi filenames parse into valid fields without mistaking numeric helper groups for tags.

`comicinfo.rs` splits `<Web>` on commas and whitespace while rejecting control characters and URLs longer than 2000 characters, merges comma-separated `LanguageISO` values, and validates tags against control characters, commas, colons, the 500-character limit, and the 1000-tag limit. `filename.rs` splits `event`/`group` on commas, strips trailing numbers cleanly for `title2`/`tail2`, supports standalone `{...}` under `trailing_tags = true`, and sorts/deduplicates tags. On the server side, every metadata path runs through `proposal()` (`INV-M5`), guaranteeing `ArchiveEdit::validate` succeeds.

**Known standalone-crate boundary**: calling `FilenameParser::parse` directly outside `proposal()` does not strip `\n`/`\t` control characters or enforce field length limits on unusual filenames, and the default regex returns `Some(Metadata::default())` on whitespace-only input.

#### `INV-P3` HTML unescaping and empty-string or `null` tolerance in online metadata parsers

Valid upstream responses containing whitespace HTML entities, blank fallback strings, or `null` optional JSON fields never trigger 400 validation errors, drop authors, or abort parsing.

Online parsers run single-pass `unescape_html` (`crates/shuku-metadata/src/lib.rs`, mapping `&nbsp;` to `' '`) before `.trim()`, falling back cleanly from blank secondary titles. All online providers parse through `serde_json::Value` helpers in `lib.rs`, tolerating JSON `null` in any optional field. `anilist.rs` and `bangumi.rs` use `non_empty` to skip blank fallback strings (and reject whitespace in `siteUrl`, falling back to the default URL). `translate.rs` trims keys consistently at load and lookup time.

#### `INV-P4` Linear-time bracket and trailing-volume stripping in `series_query`

For titles with nested/mismatched brackets or brackets placed after a trailing volume number, `series_query` strips brackets and volume suffixes in $O(N)$ time.

In `crates/shuku-metadata/src/series.rs`, `series_query` skips blank `series:` tags via `.filter(...).map(trim).find(|s| !s.is_empty())`. `strip_brackets` keeps per-delimiter index stacks (`by_kind: [Vec<usize>; 4]`) to locate the nearest matching opener in $O(1)$ and pops synchronously with `stack.drain(pos..)`. Each bracket is pushed and popped at most once (strict $O(N)$, eliminating $O(N^2)$ behavior on unmatched openers and handling nested or mismatched forms such as `[Circle (Artist)]` and `【组（译）】`). Running `clean_separators` both before and after stripping trailing numbers cleanly extracts titles such as `"Frieren 01 (Digital)"`.

#### `INV-P5` Automatic reload of local tag translation dictionary after replacement

Replacing the local tag translation JSON file in `data_dir` (including NixOS symlink generation switches and same-second overwrites) causes the next lookup to load the new file.

`translations` (`crates/shuku-server/src/metadata/network.rs`) resolves symlinks first with `std::fs::canonicalize(&path)` and keys the cached `Arc<Translations>` by `TranslationKey { canonical, len, modified, stamp, dev, ino }` (where `stamp` captures `ctime` nanoseconds). NixOS generation switches change `canonical` and `ino`, while in-place overwrites or `cp -p` change `stamp`, `len`, or `ino`, forcing a cache miss and immediate reload.

#### `INV-P6` Remote tag-translation SSRF validation, atomic replacement, and idempotent batch tag rewrite

Updating `db.text.json` over the network never accesses non-HTTPS or private/loopback endpoints, never corrupts an existing working dictionary on network or parse failure, and applying translations to SQLite tags is idempotent without creating orphan tags or stale `archive_source_index` rows.

1. **SSRF & redirect validation**: `validate_remote_url` (`crates/shuku-metadata/src/translate.rs`) allows only public `https://` hosts and is re-checked on both the initial request URL and every HTTP redirect hop.
2. **Parse-before-persist atomicity**: `MetadataNetwork::update_translations` (`crates/shuku-server/src/metadata/network.rs`, serialized by `translation_update_lock`) parses and validates the downloaded JSON completely before writing to a same-directory `NamedTempFile`, calling `sync_all()`, and atomically replacing `db.text.json` via `persist()`, leaving the prior working dictionary untouched on any error.
3. **Idempotent transactional tag rewrite**: `batch_rewrite_tags_on_conn` (`crates/shuku-store/src/store.rs`) runs inside a single SQLite write transaction (or read-only `ReadTx::run` for `dry_run: true`), merges colliding target tags while deleting superseded source tag rows (`INV-S3`), and updates `archive_source_index` via `sync_after_tag_change`.

## LANraragi migration (`crates/shuku-migrate-lrr`)

### `INV-L1` Isolation between imported LRR records and automatic metadata jobs

Blocking automatic copy-merging on LRR-imported archives is not enough on its own: when an imported primary archive absorbs a new copy, the copy's metadata queue could bring automatic jobs onto the LRR archive. Importing LRR data therefore cancels automatic jobs on that archive, and merging copies whenever either side carries an `lrr_id` cancels automatic jobs on the target and migrates only explicit manual requests. Migrated jobs receive a fresh version so stale in-flight completions cannot commit. User-triggered runs and candidate approvals remain unaffected.

Earlier v17 queues did not record whether a job was manual. Any queued job already sitting on an LRR archive without a known manual flag is routed to `metadata_candidate` instead of writing directly (`finish_metadata_job` in `crates/shuku-server/src/metadata/queue.rs`). Paths already merged before the first import continue pointing to the same primary archive; migration neither splits prior merges nor deletes existing candidates.

### `INV-L2` Path normalization, traversal rejection, and `lrr_pending` vs direct-import equivalence

Under a valid root prefix, paths normalize to clean relative paths (no leading `/`, `.`, `..`, or `//`), out-of-root paths fall into `unmatched`, and migrate-before-scan produces the same category/Tankoubon membership, ordering, and progress (including `finished = true` when the historical maximum reached the last page) as scan-before-migrate.

1. **Normalization and coalescing**: blank roots are rejected. After stripping the root prefix, empty and `.` segments are ignored and `..` pops the previous segment without escaping the root. Records sorted by LRR ID are grouped by normalized path: metadata comes from the last entry while preserving any earlier real (non-placeholder) `source_url` and retaining distinct competing sources as `source:` tags, progress takes the maximum `(time, page)`, and the highest historical page is preserved separately (`LrrPending.max_page`). Each category or Tankoubon iterates members in source order, inserting each path at most once at its first position.
2. **Transaction boundary**: only database-independent grouping happens outside the write transaction. Path matching, category/Tankoubon writes, and clearing/rebuilding `lrr_pending` all execute inside one SQLite write transaction. Already-matched archives receive membership directly, while unmatched paths claim the same membership and progress rules when scanned. Differential tests live in `crates/shuku-migrate-lrr/tests/migrate.rs`.

### `INV-L3` Overflow-free progress and timestamp parsing

For arbitrary Redis `progress` and `lastreadtime` byte strings, `progress()` returns only `Ok` or `Err(Error::InvalidField)` and never panics or wraps.

In `crates/shuku-migrate-lrr/src/lib.rs`, `page == 0` returns `Ok(None)`; non-zero pages compute `page.checked_sub(1).and_then(|z| u32::try_from(z).ok())` (handling `i64::MIN`, negatives, and values $> 2^{32}$); and timestamps use `seconds.checked_mul(1000)`. All out-of-range values map to `Err(Error::InvalidField)`.

### `INV-L4` Redis `SCAN` deduplication, type safety, and Tankoubon order preservation

Migration tolerates duplicate keys from Redis rehashes, keys of unrelated Redis types, and concurrent key deletions while preserving Tankoubon member ordering.

`crates/shuku-migrate-lrr/src/redis_source.rs` sorts and deduplicates `SCAN` output and wraps reads in `ignore_wrongtype`, returning an empty set on `WRONGTYPE`. `crates/shuku-migrate-lrr/src/lib.rs` skips empty results (so keys deleted after `SCAN` do not pollute `unmatched`), matches arbitrary `SET_*` and `TANK_*` suffixes, treats empty or missing static `archives` lists as empty arrays, and orders Tankoubon members strictly by `f64::total_cmp` with 1-based global positions.

**Known compatibility boundaries**: `decode()` (`crates/shuku-migrate-lrr/src/lib.rs`) intentionally mirrors LRR's `redis_decode`, which is not injective on Latin-1 strings whose bytes happen to be valid UTF-8 (for example `"Ã©"` decodes as `"é"`). In addition, an external hash key in the same Redis database with non-UTF-8 field names still returns `RedisError` when deserialized into `HashMap<String, Vec<u8>>`.

### `INV-L5` Tag, `date_added`, and `source` parsing alignment with Shuku rules

Matching the tag and metadata contracts in [api.md](api.md#editing-and-deleting), tags trim both sides of `:`, reject empty values and control characters, stay within 500 characters, keep `source_url` non-empty without whitespace and within 2000 characters, and parse padded `date_added` values without spurious errors.

In `crates/shuku-migrate-lrr/src/lib.rs`, `parse_tag` trims both namespace and value and filters empty values or `char::is_control`; `within_tag_limit` enforces the 500-character limit on archive and Tankoubon tags; `date_added` trims before parsing; and `source:` tags populate `source_url` only when `!tag.value.chars().any(char::is_whitespace) && tag.value.chars().count() <= 2000`, so invalid or blank `source:` tags neither write invalid URLs nor mask a later valid `source:` tag.

### `INV-L6` Idempotent re-runs and data-retention boundaries

Re-running `migrate` against an LRR snapshot converges idempotently for unchanged archive paths without discarding newer Shuku progress.

Re-runs on unchanged paths are idempotent, single-transaction failures roll back cleanly, newer Shuku progress and `finished` flags are retained, multi-copy archives resolve the matched path's mtime via `import_lrr_archive_from(id, archive, Some(item.path))` (`crates/shuku-migrate-lrr/src/lib.rs`), and `apply_lrr_sources` (`crates/shuku-store/src/source.rs`) preserves existing real `source_url` values and reviewed (`confirmed`/`rejected`) source decisions while deduplicating `lrr_import` evidence across repeated imports and restarts.

**Known public-API boundaries** (also noted in `crates/shuku-migrate-lrr/src/lib.rs`): because `shuku-store`'s public `Category` does not expose `lrr_id`, `Reader`/`Writer` expose no Tankoubon lookup/delete API, and `ScanEntry`/`LibraryArchive` do not expose `lrr_id`, (1) deleting a category or Tankoubon in LRR and re-running migration does not delete the old item in Shuku, and (2) moving an archive's path in Shuku causes re-migration to match only by `find_by_path` rather than by `lrr_id`.

## Web frontend, service worker, and clients (`web/` and `app/`)

### Service worker cache and offline consistency (`INV-SW-1`–`INV-SW-6`)

#### `INV-SW-1` Bounded cache entry ceiling ($0.25B$), total budget ($B$), and new-entry preservation

Let $B = \min(\text{max}, \text{quota} \cdot f) \ge 0$. After every successful `#write`, the steady-state cache $C$ satisfies $\forall e \in C.\ \text{size}(e) \le 0.25B$ and $\sum_{e \in C} \text{size}(e) \le B$, recorded sizes match decoded response body lengths, the in-memory index matches Cache Storage, and quota-retry eviction never deletes more than `maxEvictBytes`.

**Counterexample that drove the design**: when browser quota shrinks, older entries can exceed the new ceiling; if quota-retry accounting counted only retry deletions, a budget of 100 holding ten 10-byte entries writing an 8-byte entry could evict 40 bytes, exceeding the 25-byte eviction cap.

**Enforcement**: rebuilding the index or observing a lower budget first trims existing entries violating the new budget. Pre-write eviction and quota-retry eviction share one budget of `max(2s, B/4)`, where $s$ is the new response's decoded byte size, and FIFO trimming finishes only after the write succeeds. If adding the next victim to the pre-eviction prefix would exceed the cap, the bytes already freed are strictly less than $s$ while that single victim alone exceeds $s$, so deferring the prefix until after write success is safe. Replacing an existing key never counts as an evicted victim.

**Cold start**: Cache Storage request keys can carry decoded byte sizes (never sent over the network). Legacy keys without size metadata, replacements, and `Vary` collisions still measure the response body, accounting for decoded bytes when `Content-Encoding` is present. Tested in `web/src/service-worker/bounded.test.ts`.

#### `INV-SW-2` Complete offline cache purge on logout or 401 across worker restarts

After `DELETE /api/auth/session` returns 2xx or any API call returns 401, local cleanup failures never swallow the server's `204`/`401` response, and even if cleanup fails and the service worker restarts from idle, no subsequent request serves stale data from offline Cache Storage (`pages-v1`, `thumbnails-v1`, `api-v1`) or page-memory `libraryCache`.

In `web/src/service-worker/index.ts`, `web/src/service-worker/bounded.ts`, `web/src/lib/auth.ts`, and `web/src/lib/libraryCache.ts`:

1. Logout and 401 advance `generation`, clear in-flight tracking sets and queued manual writes, and serialize clearing all three `OFFLINE_CACHES`. Stale generations cannot write into a new session, and cleanup errors cannot replace the returned server response.
2. **Persistent pending-purge marker across idle restarts**: `runPurge` writes a marker cache (`PURGE_PENDING = 'shuku-purge-pending'`, included in `KEPT` so `activate` never deletes it) before clearing `OFFLINE_CACHES`, deleting the marker and advancing `cleanedGeneration` only when all three caches clear and `target === generation`. Both cold start and `ensureClean()` run `checkBootPurge()` first (failing closed to `false` on read errors): seeing the marker advances `generation`, blocks stale cache reads, and retries clearing until the marker is removed across `cacheFirst`, `networkFirst`, `store`, `saveApiRead`, and `sendProgress`.
3. **Exclusive active-worker purge and `hadController` race guard**: `logout` (`web/src/lib/auth.ts`) captures `hadController = Boolean(navigator.serviceWorker?.controller)` before sending `DELETE /api/auth/session`. If uncontrolled at send time (even if `clients.claim()` attaches mid-flight), it runs `await forgetOfflineData()` upon return. `forgetOfflineData` clears `libraryCache` synchronously and, whenever an active worker exists (`controller` or `reg.active`), delegates exclusively via `notifyWorker(worker, 1500)` so page code never calls `caches.delete` behind `BoundedCache`'s `#sizes` index; it deletes caches directly (returning `'direct'`) only when no active worker exists.

**Private-network HTTP cache boundary**: per [AGENTS.md](../AGENTS.md#deployment-and-threat-model), Shuku targets personal devices on trusted private networks and intentionally keeps `Cache-Control: private, max-age=31536000, immutable` on `?v=`-versioned images and thumbnails (`images.rs`, `auth.rs`), and `cacheFirst` (`web/src/service-worker/index.ts`) keeps `fetch(event.request)` without forcing `no-cache` revalidation. This purge guarantee applies strictly to service worker offline Cache Storage and page-memory caches, not to the browser's own HTTP disk cache.

#### `INV-SW-3` Monotonic interleaving of `sendProgress` and `saveApiRead` (single client)

1. **Response consumption timing**: page code may consume a response body before background caching completes. Every cacheable response must be cloned synchronously before returning it to the page, never after awaiting a cleanup promise. Tests consume the body first and await background tasks afterward, backed by offline replay in headless Chromium.
2. **Progress merging**: manual writes for the same archive are serialized. Normal page turns advance only on strictly larger `client_time`, while manual confirmation may overwrite the same timestamp. Fresh detail responses carrying empty progress, 0 pages, deletion, or a changed image version never restore old page numbers from cached detail. When both entries share the same version and carry valid progress, an earlier-sent GET that arrives late can contribute only newer progress and never overwrites newer metadata. Cached writes also pass page-count and generation checks.

**Protocol boundary**: client dispatch order does not prove server commit order. Manual changes made on two different devices at the exact same millisecond share no server revision counter and cannot be totally ordered by client clocks alone.

#### `INV-SW-4` Service worker cache route allowlist

Cross-origin requests, write endpoints (apart from logout/progress interception), `/api/admin/*`, `/api/auth*`, `/api/info`, and `/api/archives/*/file` are never cached, and image requests with distinct `v` or `w` query parameters never collide.

`web/src/service-worker/routes.ts` maintains an explicit positive allowlist, and `web/src/service-worker/index.ts` keys cached images by full URL.

#### `INV-SW-5` No cache resurrection after 404/410 and generation isolation for `manualWrites`

Once a `GET` returns 404 or 410 for a URL, an earlier in-flight `GET` cannot write that URL back into cache; after `forget()`, manual writes queued in the previous session cannot be dispatched to a new session.

Receiving 404 or 410 marks all in-flight reads and writes for that URL as discarded and queues a deletion on the cache write queue. Only a fresh `GET` started after observing the deletion can repopulate the cache. Even if an older request's 404 arrives late, deletion wins; that may cause one extra refetch, but it never resurrects a deleted archive. Queued manual writes re-check session `generation` before sending.

#### `INV-SW-6` Route filtering and observer lifetime in `warmUp`

`warmUp` prefetches only pre-control requests belonging to the `'api'` route and never leaks its `PerformanceObserver` or URL tracking set.

`web/src/lib/warmup.ts` (wired in `web/src/routes/+layout.svelte`) filters entries by `initiatorType === 'fetch'`, `startTime < before`, and `route === 'api'`. Both the default `windowMs = 30_000` timer and the returned `stop()` cleanup idempotently call `clearTimeout`, `observer?.disconnect()`, and `fetched.clear()`.

### Android offline shelf and client routing (`INV-OFF-1`–`INV-OFF-4`)

#### `INV-OFF-1` Atomic staged publishing and invisibility of partial downloads

Every directory returned by `OfflineLibrary.books()` contains all byte-verified pages `0..pageCount - 1` and a complete `book.json`; concurrent downloads, cancellations, or process kills never expose partial books.

`OfflineLibrary.kt` downloads into hidden `.download-<UUID>` staging directories, verifies MIME types and exact byte counts, publishes via atomic `renameTo` under `synchronized(publication)`, and sweeps abandoned staging directories on startup.

#### `INV-OFF-2` Cross-server archive ID isolation, path traversal guards, and token isolation

Same-numbered archives on distinct `(serverId, origin)` servers never collide; neither user input nor server responses can trigger path traversal or token leakage; and downloading through an old-ID redirect or concurrently for the same canonical ID converges to a single canonical directory.

In `OfflineLibrary.kt` (run in CI via `./gradlew :app:testArm64DebugUnitTest` in `.github/workflows/clients.yml`) and `app/src-tauri/src/lib.rs`:

1. Only `GET /api/archives/{id}` detail requests follow redirects, capped at 2 hops of 307/308. `isSafeArchiveRedirect` enforces same origin (scheme/host/port), empty `userInfo`/`query`/`fragment`, and path matching `^/api/archives/[1-9][0-9]*$`. Page manifests and page image downloads forbid redirects (`archiveBase = null`).
2. `download()` resolves `canonicalId > 0` from the server first instead of returning an old local directory early, then checks `target = directory(key, canonicalId)` inside `synchronized(publication)`. When reusing an existing `target`, it runs `checkCancelled()`, verifies `readBook(target)` succeeds, and only then calls `trashAlias(destination)` if `canonicalId != archiveId` (preventing loss of the old copy if the canonical copy is corrupt or download is canceled); newly published books apply the same order.
3. `serverKey`, `directory`, `pageUrl`, and the Tauri ACL in `app/src-tauri/src/lib.rs` isolate per-server paths and tokens.

**Known boundaries**: (1) alias cleanup covers downloads initiated via an old ID redirect and concurrent downloads of the same canonical ID; if a user previously downloaded old ID `5`, merged it into `99` on the server, and later downloads `99` directly from its detail page, `GET /api/archives/99` does not list historical alias IDs, so both `5` and `99` can remain on disk; (2) `trashAlias` removes the old directory without migrating or clearing local `SharedPreferences` reading progress stored under `"$key:$archiveId:*"` (`OfflineActivity.kt`).

#### `INV-OFF-3` Offline reader page bounds, subsampling termination, zero-division guard, and removal cleanup

The offline reader enforces $0 \le \text{pageIndex} < \text{book.pageCount}$, terminates `sample(w, h)` without overflow, never divides by zero in `onDraw`, and clears local reading progress when an offline volume is removed while the process stays alive.

`OfflineLibrary.remove(book, onRemoved)` (`OfflineLibrary.kt`) renames the book directory to a trash name inside `synchronized(publication)` (or confirms it is already absent) and invokes `onRemoved()` immediately before `deleteRecursively()`. `OfflineActivity.kt` resets `atShelf = true` and `currentBook = null` synchronously and calls `clearPosition(book)` inside `onRemoved`, updating the in-memory `SharedPreferences` view immediately and committing asynchronously regardless of UI `generation` cancellation or recursive delete errors. Page bounds, subsampling termination, and zero-division checks hold in `OfflinePageView.kt`.

**Known crash boundary**: `dir.renameTo(trash)` and asynchronous `SharedPreferences.Editor.apply()` do not share a crash-atomic transaction; a `SIGKILL` between them leaves `.remove-*` cleaned up on next startup while stale `SharedPreferences` keys can remain on disk.

#### `INV-OFF-4` Page-level binding for multiple saved servers sharing an origin

When multiple saved server entries share an origin, returning to the launcher or starting an offline download from server $S$ (including after browser history navigation) binds back to $S$ (`S.id` and `S.token`); if the explicitly bound server was deleted or changed origin, binding fails instead of falling back to a sibling entry with the same origin.

In `app/ui/servers.js`, `app/ui/app.js`, `app/src-tauri/src/lib.rs`, and `web/src/lib/nativeApp.ts`: `open(server)` attaches `_shuku_server=<id>` in `#fragment` via `bindServerContext` (keeping tokens out of query strings). The Tauri init script extracts `sid`, records it in `history.state.__shukuServer` (wrapping `pushState`/`replaceState` across SPA navigation) with `sessionStorage` fallback, strips `#_shuku_server`, and freezes `window.shukuApp.home` to `HOME?server=<id>`. `nativeApp.ts` appends `?from=` via `new URL(home)`. Both `start()` and `setupOffline()` in `app/ui/app.js` pass `strict = true` to `rememberPage` and `findServerByOrigin` whenever an explicit `serverHint` exists, returning `null` if that `serverId` is missing or its origin no longer matches.

**Known same-origin boundary**: hard reloads without `history.state` fall back to origin-scoped `sessionStorage['shuku.serverId']` (normally used right after `/login` redirects), and multiple token entries sharing one origin still share origin-scoped session cookies within a single WebView.

### Web routing, authentication, progress, client state, and reader scrubbing/prefetch (`INV-WEB-1`–`INV-WEB-7`)

#### `INV-WEB-1` Same-origin safety for login `next` redirects

For every input $u$, `new URL(target(u), u.origin).origin === u.origin`.

`safeNext` (`web/src/lib/url.ts`, called by `web/src/routes/login/+page.svelte`, with no `<base>` tag in `web/src/app.html`) rejects empty inputs, paths not starting with `/`, C0/DEL control characters (`\t`, `\n`, `\r`, `\x00-\x1f`, `\x7f`), and `//` or `/\`. It checks that `base` has a non-null `http:`/`https:` origin, parses `new URL(next, base)` for same-origin equality, rebuilds `clean = pathname + search + hash`, re-checks prefixes (catching forms like `/..//evil.com`), and verifies `new URL(clean, base).origin === base.origin` a second time, falling back to `'/'` on any failure.

#### `INV-WEB-2` Fragment-only token handoff and external URL scheme allowlist

Tokens are passed only in `#token=...` fragments (never sent to the server or in `Referer`), stripped from history immediately on login mount, ignored in regular browsers, and external links allow only `http:` and `https:`.

Enforced across `app/ui/servers.js`, `web/src/lib/nativeApp.ts`, `web/src/routes/login/+page.svelte`, `web/src/lib/url.ts`, and `web/src/lib/tags.ts` (within the single-WebView boundary noted in `INV-OFF-4`).

#### `INV-WEB-3` Strictly monotonic timestamps, last-page confirmation, and retry safety in `ProgressReporter`

Every dispatched progress report satisfies `last_page_time === undefined || last_page_time <= client_time`, rapid same-millisecond page turns satisfy the server's strict `client_time > existing` check, pending last-page confirmation clears only when the server returns `accepted`, and one failed report never poisons later turns.

`ProgressReporter` (`web/src/lib/progress.ts`) initializes `#lastTime = -Infinity`. `turn()` advances timestamps via `Math.max(now, this.#lastTime + 1)`, maintaining `#lastPageTime <= #lastTime === #pending.client_time` even across multiple turns within the same millisecond so `write_progress_inner` (`crates/shuku-store/src/store.rs`) never drops them. `flush()` clears `#lastPageTime` only when `result?.accepted && this.#lastPageTime === visit`, retaining unconfirmed last-page visits across rejections or network failures.

**Reporting trigger**: initial scroll positioning can place a different page across the viewport center (for example, a 400×350 cover followed by a 400×1600 page inside a 390×844 viewport); merely opening a book must not report the final page. The scroll reader tracks an explicit layout anchor, accounts for direct page jumps separately, and uses the viewport centerline only after actual user scrolling. Verified in `web/src/lib/scroll.test.ts` and `nix/reading.mjs`.

#### `INV-WEB-4` Pure frontend algorithm and parameter-validation invariants

`spreads`, `pages`, `zoom`, `wheelTurn`, `libraryUrl`, `logBuffer`, `parseId`, and `settings` persistence each uphold their mathematical and boundary checks.

`parseId` (`web/src/lib/load.ts`) enforces `/^\d+$/` plus `Number.isSafeInteger(id) && id > 0`. `settings.save()` (`web/src/lib/settings.svelte.ts`) wraps storage writes in `try/catch` to survive `QuotaExceededError` and sanitizes every stored field through `parseSettings`.

#### `INV-WEB-5` Quote detection in search completion and strict weak ordering for tag display

`lastWord` splits on spaces only when the active term contains no unescaped quote, and the `tagLine` sort comparator defines a strict weak order (returning `0` on equal keys).

`web/src/lib/query.ts` replaces regex quote detection with character-by-character `hasUnescapedQuote` tracking backslash parity (handling inputs such as `'\\\\"foo bar'`), and `completeWord` doubles a dangling trailing backslash to `\\` so it cannot escape the inserted comma. `tagLine` (`web/src/lib/tags.ts`) compares keys with `ka < kb ? -1 : ka > kb ? 1 : 0`, establishing strict weak order and preserving stable order between un-namespaced and `"other"` tags.

#### `INV-WEB-6` Consistency of optimistic finished toggles, category membership, saved tags, shell cache, and series resume

Five client-state properties hold: (1) repeated finished toggles converge to server state; (2) fresh details are not masked by stale local membership overrides, and stale offline cache or pre-write in-flight details cannot undo confirmed edits; (3) a concurrent write failure never wedges `savedTags.ensure()` on an empty list; (4) the home shell cache never caches degraded payloads and invalidates across route changes, TTL expiry, and logout via generation increments; (5) `nextVolume` balances finished status with staying on the current volume when re-reading earlier pages.

- **Acknowledgment ordering**: single-archive finished toggles and real page turns share one confirmed-progress path; if a newer page turn arrives while a toggle is in flight, the older toggle cannot backfill over it. Batch endpoints return no per-archive progress, so existing page positions stay untouched and unread items display the last page only provisionally. Because manually marking finished at page 50/100 is indistinguishable in the wire payload from re-reading an earlier page, `nextVolume` (`web/src/lib/series.ts`) advances to the next volume only when the book is both marked finished and positioned on its last page.
- **Cross-device progress**: the client reads `reading_revision` alongside each snapshot, refetches if revisions diverge across queries, subscribes before comparing when long-polling, and aborts waits on page close or navigation. A `ReadingPatch` applies in place only for an adjacent single-archive change that leaves recent lists and counts unchanged; queries whose filters could alter membership still refetch. Reopening the same book uses a newer in-flight page only for initial positioning without treating it as confirmed or triggering a write.
- **Categories and saved tags**: edits to a single archive or category serialize against each other, global category counts keep at most one refresh in flight (re-running if a write occurred mid-refresh), and membership flags distinguish pre-commit from post-commit GETs via version counters. Only the active navigation generation can populate `libraryCache` and `savedTags`, and partial failures never cache degraded state. Verified in `web/src/lib/libraryState.test.ts`, `web/src/lib/finished.test.ts`, and `web/src/lib/invariants.test.ts`.

#### `INV-WEB-7` Reader scrubber coordinate projection, cross-chapter prefetch survival, and skipped-upscale isolation

Scrubber pointer/keyboard navigation maps accurately across RTL/LTR and 90° rotated layouts without blocking toolbar buttons; cross-chapter upscale prefetches survive `{#key data.archive.id}` reader remounts without duplicate work; and skipped `?upscale=1` responses never poison Service Worker `pages-v1`.

1. **Coordinate projection**: `scrubPageFromPoint`, `scrubVisualPercent`, and `scrubKeyTarget` (`web/src/lib/readerScrub.ts`) project screen X (or screen Y when `rotated === true`) onto `[0, pageCount - 1]` honoring `rtl` (`翻页方向`), clamped cleanly on single-page or zero-span bounds, while `.top-scrubber`'s pointer hit-zone extends downward over `.stage` rather than upward over `.top` buttons.
2. **Cross-chapter prefetch survival**: `ReaderPrefetchStore` (`web/src/lib/readerPrefetch.svelte.ts`) is module-scoped so in-flight and completed next-chapter `?upscale=1` prefetches survive `{#key data.archive.id}` component remounts on chapter switches; the newly mounted reader prunes irrelevant URLs and disconnects `#resourceObserver` once no reader instance remains active.
3. **Plain-HTTP `Server-Timing` and SW cache safety**: when `PerformanceResourceTiming.serverTiming` is unavailable on plain-HTTP LAN origins, `ReaderPrefetchStore` falls back conservatively without permanently misclassifying transient static fallbacks as skipped, while the Service Worker `storable()` check rejects `X-Shuku-Upscaled: skipped` responses so skipped `?upscale=1` requests never poison `pages-v1`.

### Client update verification and release pipeline (`INV-UPD-1`–`INV-UPD-4`)

#### `INV-UPD-1` Overflow-free order-preserving map from SemVer to Android `versionCode`

For any three-part version $(M, m, p)$, $\text{build}(M, m, p) = 10^6 M + 10^3 m + p + 1 \in [1, 2.1 \times 10^9]$ and $v_1 <_{\text{semver}} v_2 \iff \text{build}(v_1) < \text{build}(v_2)$.

`app/release.py` validates versions against strict ASCII zero-leading-free `SEMVER_CORE`, enforcing `minor < 1000`, `patch < 1000`, and `build <= 2_100_000_000` in `build_number` and verifying monotonic increments across client changes in `check_version`.

#### `INV-UPD-2` Anti-downgrade channel switches and TOCTOU-free desktop signature verification

Switching release channels never offers or installs a version that is not strictly newer (`is_newer`), and desktop installation verifies the embedded public-key signature on the exact validated manifest.

Enforced in `app/src-tauri/src/updates.rs` and `app/ui/updates.js`.

#### `INV-UPD-3` Manifest and URL validation alignment between `release.py` and `updates.rs`

Every valid Stable manifest produced by `app/release.py` is accepted by `app/src-tauri/src/updates.rs`, signature version-comment parsing has no prefix mismatch and rejects duplicate fields, and `Channel::asset` rejects unexpected URL components.

1. `app/release.py` enforces `SEMVER_CORE` on Stable tags (rejecting leading zeros and non-ASCII digits), strips `'trusted comment: '` before splitting tab-delimited fields, collects all `version:` fields, and requires `versions == [f'version:{version}']` (rejecting missing, mismatched, or duplicate `version:` entries).
2. `Channel::asset` (`app/src-tauri/src/updates.rs`) rejects `username`, `password`, `query`, and `fragment`. `expected_build` rejects pre-release tags, enforces `minor < 1000` and `patch < 1000`, and checks `actual == M * 10^6 + m * 10^3 + p + 1`.

**Known theoretical edge cases**: `release.py` does not explicitly cap Stable tag segments at $2^{64} - 1$ (a manually passed tag above `u64::MAX` would be rejected by `semver::Version::parse`), and `updates.rs`'s `number()` uses `.parse::<u32>()`, which accepts leading-zero build metadata such as `+001004` (which `release.py` never emits).

#### `INV-UPD-4` Android in-app APK updater isolation, integrity checks, and cleanup

Remote web pages cannot trigger APK installs; every downloaded APK is verified over HTTPS before handing off to Android's `PackageInstaller`; temporary APKs are cleaned up on terminal outcomes or next startup; and backgrounded downloads cannot permanently wedge the installer lock.

1. **Capability isolation**: `UpdateInstallerPlugin` (`app/src-tauri/gen/android/app/src/main/java/io/github/chinrw/shuku/UpdateInstallerPlugin.kt`) is intentionally omitted from all Tauri webview capability ACLs (`app/src-tauri/capabilities/*.json`, verified by `app/src-tauri/src/lib.rs`) and can be invoked only internally from Rust's `install_client_update` command over JNI.
2. **Download & package verification**: `app/src-tauri/src/updates.rs` enforces HTTPS-only URLs across up to 10 redirects (`MAX_REDIRECTS`), a 256 MiB cap (`MAX_APK_BYTES`), ZIP magic header (`PK\x03\x04`), SHA-256 verification against the manifest's `android_sha256`, Android `packageName` equality (`io.github.chinrw.shuku`), and monotonic `versionCode` checks before committing to `PackageInstaller`.
3. **Temp cleanup & lifecycle safety**: `TempFileGuard` removes incomplete `.apk.part` files on any failure; SHA-256-verified temp APKs may be retained across retryable `Aborted`/`PermissionRequired` outcomes so immediate retries reuse the verified cache, and are always deleted on `Installed`, `Failed`, or next app startup. `UpdateInstallerPlugin` (`UpdateInstallCoordinator`) defers confirmation intents while backgrounded (avoiding Android 10–17 BAL drops) and bounds timeouts with deterministic cleanup so `UPDATE_LOCK` is always released.

## Native PICO reader

### `INV-PICO-1` Image variants and speculative work

The image loader belongs to a single server session; switching servers shuts it down.
Normal, resized and enhanced requests preserve the page version and use distinct URLs.
A 200 fallback is **not** a 2× cache hit: the interceptor closes unconfirmed responses
before Coil can store them. An enhancement failure leaves the normal image visible.
Visible scans precede speculative enhancement; both use the same per-connection
semaphore (at most two jobs, respecting a smaller advertised limit). Changing the
spread cancels the previous effect and releases its permits. Cancellation does not
guarantee that the remote engine stops. Neither loading nor prefetch writes progress.

PICO relay requests use ordinary library authentication. Each incoming request maps to
one fixed channel and asset, not an arbitrary URL. A fresh upstream request has no
library credentials. Only approved HTTPS release hosts can receive redirects.
The response body is bounded and streamed directly, with no shared cache, temporary
APK or background transfer on the server. The headset verifies the resulting bytes
against the offered digest and its installed signer regardless of transport. See
`pico_updates::tests`, the server auth suite and `UpdateFeedTest`.

The separate PICO update client owns one active call per update panel. Cancelling
a download cancels its coroutine and closes the HTTP call, including a blocked read.
A partial response must be discarded and cannot reach the system installer. The
archive digest, package, build and current certificate checks still apply on retry.
`UpdateFeedTest` covers cancellation mid-transfer, cleanup and subsequent retry.

Proofs: `UpscaleTest` exercises variant identity, fallback headers, eligibility,
spread boundaries, ordering and permit release. See [PICO reader decisions](pico.md)
for isolated server and spatial runtime checks.
