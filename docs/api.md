# HTTP API

English | [简体中文](zh-CN/api.md)

The server, web client, apps, and external tools share this interface. Every endpoint lives under `/api` and uses JSON for requests and responses, apart from image and file download endpoints. Errors return an HTTP status code and `{"error": "message"}`. Human-readable `error`, metadata `paused`, and source-review `diff.changes` strings are currently Simplified Chinese-only; programmatic callers should branch on HTTP status codes and structured enum fields (`status`, `conflict_reasons`, `classification`, etc.). Authentication is off by default; see [Authentication](#authentication). Any request whose `Host` header is not an IP address, `localhost`, `*.localhost`, a dotless hostname, or an entry in `allowed_hosts` returns `421` to block DNS rebinding.

All IDs are SQLite archive primary keys encoded as JSON numbers. Timestamps are Unix milliseconds, except `date_added`, which is Unix seconds (kept from LRR). Most JSON write and lookup endpoints enforce strict schema parsing (`deny_unknown_fields`, returning `400` on unknown keys: `PATCH /api/archives/{id}`, `PUT /api/archives/{id}/finished`, `POST /api/batch`, `POST`/`PATCH /api/editions`, `POST /api/archives/{id}/sources/review`, `POST /api/archives/sources/batch`, `POST /api/archives/lookup`, `POST /api/archives/check-duplicate`, `POST /api/archives/version-preview`, `POST`/`DELETE /api/admin/near-versions/review`, `PUT /api/admin/settings/*`, auth/token writes, and metadata writes); older legacy endpoints (`POST`/`PATCH /api/categories`, `PUT /api/archives/{id}/progress`, `PUT`/`DELETE /api/saved-tags`, `POST /api/admin/missing/delete`, `POST /api/admin/tags/rename`, and `POST /api/admin/duplicates/merge`) ignore unknown fields.

## Contents

- **Core & Auth**: [Authentication](#authentication) · [Common objects](#common-objects) · [Static files](#static-files)
- **Library & Search**: [Search](#search) ([query syntax](#search-query-syntax)) · [Categories](#categories) · [Saved tags](#saved-tags) · [Tag facets and autocomplete](#tag-facets-and-autocomplete) · [Archive detail](#archive-detail) · [Series](#series) · [Edition groups](#edition-groups) · [Similar archives](#similar-archives)
- **Reader & Sync**: [Page list](#page-list) · [Images](#images) · [Downloading the original file](#downloading-the-original-file) · [Reading progress](#reading-progress) ([live subscription](#subscribing-to-reading-progress))
- **Editing, Metadata & Admin**: [Editing and deleting](#editing-and-deleting) · [Batch editing](#batch-editing) · [Metadata](#metadata) · [Console](#console)
- **Provenance & Read-Only Maintenance**: [Pre-ingest duplicate check](#pre-ingest-duplicate-check) · [Multi-source provenance and review](#multi-source-provenance-and-review) · [Read-only maintenance and lookup](#read-only-maintenance-and-lookup)

## Authentication

Each device (browser, reader app, or agent) gets its own token and can be revoked independently. A token starts with `shuku_` followed by 64 hex characters. It is shown once on creation; the server stores only its BLAKE3 digest.

- `/api` requires no token by default for LAN use. Once `require_token` is enabled in the console, every `/api` endpoint requires a token except `GET /api/auth`, `GET /api/info`, and `/api/auth/session` (`POST` and `DELETE`).
- The web UI and its static assets do not require a token; the web UI redirects to `/login` on `401`.

Clients send the token in `Authorization: Bearer <token>` (`Bearer` is case-insensitive). Browser logins store it in an `HttpOnly`, `SameSite=Strict`, `Path=/` cookie named `shuku_token_<listen_port>` with a 400-day `Max-Age` (`34560000` seconds), so multiple instances on the same host do not overwrite each other. If a request to `/api` includes an `Authorization` header with an invalid token, revoked token, or malformed scheme, the server returns `401` even on open endpoints so clients can detect token revocation. All `401` responses include `WWW-Authenticate: Bearer`. When a request requires a token, any `Cache-Control` header containing `public` is rewritten to `private` (such as on image responses) so shared caches do not serve one device's images to another.

Non-safe requests (`PUT`, `POST`, `DELETE`) on authentication endpoints undergo the same-origin check described under [Console](#console), returning `403` for cross-site browser requests.

`GET /api/info` returns server information. It never requires a token and includes `Access-Control-Allow-Origin: *` so desktop and Android clients can verify a server address and check whether a token is needed.

```json
{
  "name": "Books",
  "version": "0.2.1",
  "archives": 12804,
  "require_token": true,
  "pico_updates": true,
  "upscale": { "enabled": false, "scale": 2, "max_edge": 1600, "mode": "gpu", "concurrency": 0, "gpu_available": false, "cpu_available": false }
}
```

`name` is the library name configured in the console (defaults to `"书库"` when unset); `archives` is the number of archives in the library. `upscale` always reports local 2x page upscaling capability: `enabled` is `true` when `--upscale-bin` and/or `--upscale-cpu-bin` are configured on the server, `scale` is `2`, `max_edge` is the maximum source edge length eligible for upscaling (default `1600`), `mode` is the active compute mode (`"gpu"`, `"cpu"`, or `"hybrid"`), `concurrency` is the active worker pool size (`2` for `hybrid`, `1` for `gpu`/`cpu`, `0` when disabled), and `gpu_available` / `cpu_available` report which backends are configured.

`pico_updates: true` advertises an optional update relay. `GET /api/updates/{channel}/{asset}` uses normal library authentication. The only channels are `pico-stable` and `pico-nightly`; the only assets are `pico-update.json` (16 KiB limit) and `shuku-pico-arm64.apk` (256 MiB limit). The server requests these from the fixed Shuku GitHub release locations and streams them with `private, no-store`. No client credentials, cookies or URL parameters are forwarded. An unpublished asset or unknown route returns 404; an upstream connection or status failure returns 502. An interrupted stream must be discarded. Verify the manifest digest, application ID, build and signer before installing.

`GET /api/auth` returns `{"require_token": false, "device": {"id": 3, "name": "Living room iPad"}}`. `device` is `null` when unauthenticated.

`PUT /api/auth` toggles token auth with `{"require_token": true}` and returns `{"require_token": true}` (or `false`). Turning `require_token` on requires a valid token on the same request (`Authorization` header or cookie), or the server returns `409` so you cannot lock yourself out.

`POST /api/auth/session` logs in the web UI with `{"token": "shuku_..."}`. A valid token returns `{"device": {"id": 3, "name": "Living room iPad"}}` and sets the 400-day cookie; an invalid token returns `401`. `DELETE /api/auth/session` clears the cookie and returns `204`.

`GET /api/admin/tokens` returns `{"tokens": [{"id": 3, "name": "Living room iPad", "created_at": 1761800000000, "last_used_at": 1761900000000}]}`. `last_used_at` updates at most once every 10 minutes and is `null` until the token is used.

`POST /api/admin/tokens` takes `{"name": "Living room iPad"}`. After trimming whitespace, `name` cannot be empty, exceed 100 characters, or contain control characters. Returns `201` with the token record plus the one-time `token` string.

`DELETE /api/admin/tokens/{id}` revokes a token and returns `204`, or `404` if it does not exist.

You can also manage tokens from the server CLI while the server is running; changes take effect immediately: `shuku token create <device-name>`, `shuku token list`, `shuku token revoke <id>`.

## Common objects

`Progress`:

```json
{ "page": 12, "client_time": 1761800000000, "finished": false }
```

`page` is 0-based. `finished` records whether the archive has ever reached its last page and stays `true` when re-reading earlier pages. When there is no progress, the field is `null`.

`ArchiveItem` (list item):

```json
{
  "id": 42,
  "title": "Series Name Vol. 1",
  "page_count": 180,
  "is_new": false,
  "progress": { "page": 12, "client_time": 1761800000000, "finished": false },
  "cover_url": "/api/archives/42/thumbnail?v=<image-version>",
  "date_added": 1700000000,
  "source_url": null,
  "tags": [
    { "namespace": "", "values": ["standalone tag"] },
    { "namespace": "artist", "values": ["someone"] }
  ],
  "categories": [2],
  "series": { "id": 3, "name": "Series Name", "volume": 1, "volumes": 12, "unit": "volume" }
}
```

`categories` lists the IDs of static categories containing this archive, matching archive detail; the library list view uses it for each row's bookmark toggle.

`series` holds the archive's series, sort number, total member count, and display `unit` (`"volume"`, `"chapter"`, or `null` for bare numbers, unnumbered entries, or mixed volume/chapter series); it is `null` if the archive is not in a series. `volume` is the series sort number: a volume or chapter number (fractional for entries like `第10.2話`), `10000 + n` for extras (`番外` is `10000`, `番外2` is `10002`), or `20000` for unrecognized names under a top-level-directory series. A single-item series is not treated as a series and reports `null`. Scanning detects series from paths; see [server.md](server.md#series-and-volumes).

When an archive belongs to a visible parallel [edition group](#edition-groups) (`>= 2` non-missing members), `ArchiveItem` includes an `"editions"` badge (`{ "group_id": 1, "count": 3, "primary_id": 42, "resume": { "id": 45, "title": "...", "page_count": 180, "progress": Progress | null, "cover_url": "..." } }`), omitted for standalone books. `editions.resume` points to the visible edition with the highest `progress.client_time` (`> 0`, tie-breaking by `id` descending), falling back to `primary_id` when no member has positive `client_time`.

List items carry all tags, `date_added`, and the projected primary `source_url` so the web UI can render list rows and tag popovers without fetching archive detail per item. Default `GET /api/search` (along with `/api/recent`, `/api/series/{id}`, and `/api/archives/{id}/similar`) stays lean and never embeds `source_records` or provenance evidence; inspect multi-source provenance via `GET /api/archives/{id}`, `GET /api/archives/{id}/sources`, `GET /api/archives/{id}/sources/audit`, `POST /api/archives/sources/batch`, `GET /api/admin/sources/review`, or `POST /api/archives/lookup`. LRR stored `date_added` and `source` as tags; Shuku stores them in columns on the archive table and the web UI displays them alongside tags. `tags` uses the same grouped format as archive detail.

Clients must use `cover_url` and page URLs verbatim instead of constructing them. The `v` query parameter is an opaque image version that cannot be derived from `quick_hash`. When a rescan bumps the version, old URLs return `404` on origin fetch and the client should reload the page list.

## Search

`GET /api/search?q=&category=&tag=&filter=&sort=&order=&after=&offset=&limit=&group=&group_editions=&include_files=`

- `q`: LRR-style search query (see [Search query syntax](#search-query-syntax)). Empty returns all archives.
- `category`: category ID, intersected with `q`. Static categories filter by membership; dynamic categories apply their saved query (an unparseable dynamic query yields empty results). Returns `400` if the category does not exist.
- `tag`: repeatable exact tag filter (`artist:someone`, or just the value when unnamespaced; trimmed around the first `:` and matched case-insensitively). Multiple `tag` parameters are ANDed. Used by saved-tag chips on the library filter bar because unnamespaced terms in `q` always perform substring matching. `GET /api/random` also accepts `tag=`, and `POST /api/batch` accepts `"tags": [...]` inside `search`.
- `filter`: comma-separated quick filters, all ANDed: `new` (`is_new` is `true` and no progress), `unread` (no progress), `reading` (currently before the last page, including re-reads of finished archives), `finished` (ever reached the last page), `unfinished` (never finished, including unread; used by the "hide finished" toggle), `untagged` (no tags), and `missing_source` (`source_url` is null, empty, whitespace-only, or a legacy "no gallery" placeholder, regardless of tags). Other values return `400`.
- `sort`: `title` (default, natural order), `date` (date added), `pages` (page count), or `ns:<namespace>` (natural order by tag value in that namespace, such as `ns:artist`). When sorting by namespace, an archive with multiple values uses its natural-order minimum; archives without that namespace sort last in ascending order, with ties broken by title. Reversing `order` reverses the entire ordering, placing archives without that namespace first and reversing title tie-breaks. The first sort by a given namespace computes and caches the order (~60 ms on 300,000 synthetic archives) until the next snapshot rebuild. Other values return `400`.
- `order`: `asc` or `desc`. Defaults to newest-first for `date` and ascending for all other sorts.
- `after`: `next_after` from the previous page; omit on the first page.
- `offset`: number of items to skip after `after` (default `0`), used for page-number jumps.
- `limit`: default `50`, range `1` to `200`.
- `group`: `series` keeps only the member with the lowest sequence number per series (`total` counts the kept entries, so the library shows one card per series; if only a subset of members match, the matching member with the lowest sequence number is kept). Each grouped series item also computes the whole-series resume target across all visible members of that series (the first member when unread; otherwise the member with the highest `(progress.client_time, id)`, advancing to the next member only when it is finished on its last page and a next member exists); whenever that target differs from the item's `id`, the item includes `"resume": { "id", "title", "page_count", "progress", "cover_url" }` (otherwise `resume` is omitted, matching `GET /api/recent?group=series`). Omit or pass empty to list every member individually. Other values return `400`.
- `group_editions`: default `true`. Collapses multiple matching members of the same parallel [edition group](#edition-groups) into one representative card (`total` counts the collapsed results): prefers the group's `primary_id` whenever it is in the matched set, otherwise picks the best-ranked matched member under the active `sort` and `order` (so filtered searches accurately show matched editions). Pass `group_editions=false` to list every edition individually. When both `group=series` and `group_editions=true` are active, edition folding runs before series folding.
- `include_files`: default `false`. For example, `GET /api/search?filter=missing_source&sort=date&include_files=true` adds three fields to each item: `path` (primary path relative to the content directory), `file_size` (bytes), and `copy_count` (registered copies excluding the primary). For a loose-image folder, the path names the directory and the size is the sum of its images. The server reads these fields for this page in one SQLite snapshot without checking the filesystem. If an archive was deleted, marked missing, flagged for rescan, or replaced since the search snapshot, all three fields are omitted for that item. The item, `total`, and cursor are unchanged.

To list archives without a source, use `GET /api/search?filter=missing_source&sort=date&limit=50`. Pass `next_after` as `after` until it is null. For a date window, stop at the first `date_added` older than the cutoff (Unix seconds). `total` counts all matches, not just the window. Source edits affect the filter on the next snapshot refresh.

### Search query syntax

- Terms and whitespace: terms are separated by commas (`,`). Commas inside double quotes or escaped with `\` stay inside the term. Empty terms (consecutive commas or blank terms) are ignored. Unescaped leading and trailing whitespace around each term (and after `-`, before `$`, or inside quotes) is trimmed; escaped whitespace such as `foo\ ` is preserved.
- Exclusion: a leading `-` excludes matching archives.
- Exact match: wrapping an entire term in double quotes `"..."` or ending it with `$` marks it as exact. Quotes must wrap the whole term; an unescaped `"` inside a term or an empty quoted term returns `400`.
- Backslash escaping: `\` removes the special meaning of the next character (`\"`, `\,`, `\-`, `\$`, `\*`, `\%`, `\?`, `\_`, `\ `, `\<`, `\>`, `\=`, etc.); `\\` is a literal backslash, and a lone trailing `\` is kept literally. `:` remains the namespace separator whether escaped or not. Using any backslash escape in a namespace or value suppresses numeric-condition parsing so any literal tag can be matched exactly (for example `pages:\>20$`, `other:\<3$`, or `"\read:0"`).
- Namespaced vs unnamespaced terms:
  - A term containing `:` searches tags: if marked exact and not ending in a wildcard, it matches the full tag name; otherwise it matches tags by prefix (`artist:foo` matches any tag starting with `artist:foo`, case-insensitively).
  - A term without `:` always matches either a tag name substring or a title substring, even when quoted or ending in `$`. Use the `tag=` query parameter for exact matching on unnamespaced tags.
- Wildcards: `*` and `%` match zero or more characters; `?` and `_` match a single character. Wildcards take precedence over exact markers.
  - A single trailing `*` or `%` (with no other wildcards in the term) turns a namespaced term into a prefix match.
  - Wildcards in any other position (leading or middle `*`/`%`, or any `?`/`_`) split the term into non-empty fragments and require every fragment to appear as a substring (tag substring when namespaced; tag or title substring otherwise), setting `degraded: true` in the response. Because this produces a superset of exact wildcard matches, it is allowed only in positive terms; using such wildcards in an excluded (`-`) term returns `400`.
- Numeric conditions (`pages:` and `read:`):
  - `pages:` and `read:` (ASCII case-insensitive) followed by an optional operator (`>`, `<`, `>=`, `<=`, `=`, or omitted for equality) and a non-negative 32-bit integer parse as numeric conditions, such as `pages:>20`, `pages:>=10`, or `read:0`. Prefix with `-` to exclude. `read:` compares the 1-based page reached (`0` if unread), so `read:0` matches unread archives.
  - Quoting `pages:` or `read:` alone (such as `"read:0"`) still parses as a numeric condition. To query a literal tag with that name, escape a character in the namespace or value with a backslash (such as `"\read:0"` or `pages:\>20$`).
  - `pages:` or `read:` with a non-integer value and no operator (such as `pages:color`) matches as an ordinary tag.
  - Unsupported numeric syntax returns `400`: `!=`, signed integers (`+10`, `-5`), integers outside `u32`, `pages:`/`read:` with an operator followed by a non-integer, and an unquoted comparison operator followed by an integer on any other namespace (such as `rating:>3`).
  - Non-`pages`/`read` tags containing comparison characters match as ordinary tags when quoted (`"other:<3"`, `"artist:=LOVE"`), escaped with a backslash (`other:\<3$`), or when the text after the operator is not an integer (such as unquoted `artist:=LOVE`).

Response:

```json
{
  "reading_revision": 1797000000000,
  "total": 1234,
  "next_after": 99,
  "degraded": false,
  "items": [ArchiveItem]
}
```

`next_after` is `null` on the last page. `degraded` is `true` when `q` contains a wildcard position that degraded to segmented substring matching, which can return more results than an exact wildcard match. Syntax errors and unsupported forms return `400`. If `after` refers to an archive that no longer exists, the server returns `400` and the client should restart from the first page.

Archives confirmed missing by a scan are excluded from search, counts, series grouping, recent reads, and similar recommendations, though archive detail remains accessible by ID. Except for the optional file fields, search results and list items come from the server's in-memory snapshot. When reading progress is submitted, the server updates list items, `read:`, and reading-status filters incrementally before acknowledging the write. Requests already in flight may still see the previous snapshot; use `reading_revision` below to catch up.

## Categories

`GET /api/categories`

Returns user categories (imported from LRR or created in Shuku) for the library filter bar, pinned first and then sorted by name. `count` comes from the in-memory snapshot. `new_count` is the library-wide new archive count from the same snapshot, equal to `total` of `GET /api/search?filter=new` without `group=series`.

```json
{
  "reading_revision": 1797000000000,
  "new_count": 17,
  "categories": [
    {
      "id": 2, "name": "Favorites", "pinned": true, "dynamic": false, "count": 812,
      "bookmark": true, "duplicates": false
    }
  ]
}
```

`bookmark` is `true` on the category wired to the bookmark button. Because LRR migration does not read LRR's settings, the server detects it by name: after stripping leading and trailing non-alphanumeric characters, the static category whose name matches `Favorites` (case-insensitively) or `收藏` with the lowest ID wins (at most one category is `true`). `duplicates` is `true` on the lowest-ID static category named `DuplicateArchives` (left by LRR's duplicate plugin); the library hides it as a shelf and the console shows its members under duplicates.

The write endpoints below require no token when `require_token` is off and enforce the same-origin check on all non-safe methods (`POST`, `PUT`, `PATCH`, `DELETE`), returning `403` when `Sec-Fetch-Site` is neither `same-origin` nor `none` or when `Origin` does not match `Host`. After commit, the server immediately refreshes categories in the snapshot so subsequent category lists and category searches see the change. Pure category edits do not advance `reading_revision`.

`POST /api/categories` creates a category with `{"name": "Favorites", "search": "", "pinned": false}` (`search` and `pinned` are optional). Trimmed `name` cannot be empty and has a 100-character limit. A non-empty `search` creates a dynamic category and must parse under the search syntax (`400` otherwise). Returns `201` and `{"id": 7}`. Duplicate names are allowed.

`PATCH /api/categories/{id}` updates any supplied subset of `name`, `search`, and `pinned` with the same validation and returns `204`. Static and dynamic categories cannot be converted into each other: setting non-empty `search` on a static category or empty `search` on a dynamic category returns `400`.

`DELETE /api/categories/{id}` deletes the category and its memberships without touching archives, returning `204`.

`PUT /api/categories/{id}/archives/{archive}` and `DELETE /api/categories/{id}/archives/{archive}` add or remove an archive in a static category and return `204` (idempotent when already present or absent). Returns `400` for dynamic categories.

All category write endpoints return `404` when the category or archive does not exist. Re-running LRR migration replaces memberships of categories imported from LRR with LRR's current state; categories created in Shuku are untouched.

## Saved tags

`GET /api/saved-tags` returns `{"tags": ["artist:someone", "long hair"]}` in saved order. The library places them after categories on the filter bar and queries selected ones with the `tag` search parameter. The list is stored on the server and shared across devices.

`PUT /api/saved-tags` saves a tag and `DELETE /api/saved-tags` removes it. Both accept `{"tag": "artist:someone"}` and return the updated full list. Tags are trimmed around the whole string and on both sides of the first `:` and lowercased (an empty namespace like `:foo` normalizes to `foo`). Empty values (`""`, `":"`, `"artist:"`, etc.) return `400`. Limits: 200 characters per tag, 100 saved tags total. Saving an existing tag or removing an absent tag succeeds without error. Write requests enforce the same-origin check.

## Tag facets and autocomplete

`GET /api/facets?q=&category=&filter=&limit=`

Returns the most frequent tags among archives matching `q`, `category`, and `filter` (same syntax and errors as search). `limit` defaults to `20`, range `1` to `100`. The web library now displays categories and no longer calls this endpoint.

`GET /api/tags?prefix=&limit=`

Autocomplete for the search box. Returns tags whose full name or value after `:` starts with `prefix` (matched in lowercase), ordered by archive count; if fewer than `limit` match, fills remaining slots with tags whose value contains `prefix` in the middle (`hair` still suggests `long hair`). `prefix` is required (empty returns an empty list). `limit` defaults to `10`, range `1` to `100`.

Both endpoints return the same format. Facets sort by count descending then tag name; autocomplete lists prefix matches first and substring matches second, each group sorted the same way. `tag` is the lowercase full tag name without a colon when unnamespaced:

```json
{ "tags": [{ "tag": "artist:someone", "count": 12 }] }
```

## Pre-ingest duplicate check

`POST /api/archives/check-duplicate` is a read-only lookup that uses the instance's API auth and is not wrapped by the same-origin CSRF check. Callers do not upload archives or pass staging paths. It searches every non-missing archive in the instance, including all members of multi-volume series, without pagination, category, or search limits.

`page_sha256` is the list of SHA-256 digests (64 hex characters, case-insensitive) of the raw decompressed image bytes for every page. Include each page once even if two pages have identical bytes. Include only Shuku-supported image formats (`jpg`, `jpeg`, `jfif`, `png`, `gif`, `webp`, `avif`, `jxl`, `bmp`); skip directories, `__MACOSX`, `._*` entries, `ComicInfo.xml`, and other non-image files. At least one page is required; an empty list, invalid digest, or invalid JSON returns `400`.

```json
{"page_sha256":["6c63cc5063ac82d8bbc925f9a31adf3a87f1510c021e0fde51854d60484b5019","4495c163ec0c65f1326b768135003cc49f436e67d59c98ac8011e6d59c9f19b9"]}
```

The server ignores page filenames, page order, archive filenames, compression settings, and book metadata. Two books match only when their multiset of page digests (every digest and its occurrence count) is identical. Re-encoding images or rewriting EXIF changes image bytes and will not match.

Match example:

```json
{"status":"duplicate","matches":[{"id":42,"path":"Manga/Book.cbz"}],"pending_archives":0}
```

When `status` is `"unknown"`, the response includes a `coverage` object:

```json
{"status":"unknown","matches":[],"pending_archives":0,"coverage":{"reason":"archive_format_failures","failed_archives":2}}
```

| `status` | Meaning |
| --- | --- |
| `duplicate` | Index coverage is complete. Returns all matching archive IDs and one relative path per ID (multi-file archives appear once). |
| `no_duplicate` | Every archive from the last completed scan is indexed and none matched. |
| `unknown` | Inconclusive: a scan may be running or failed, archives may still lack page fingerprints, or a matched path changed on disk. An empty `matches` array does not mean no duplicate exists; a non-empty array contains only verified partial hits. |

When `status` is `unknown`, `coverage.reason` explains the gap. `archive_format_failures` means the last stable scan failed only on individual archive format/parse errors and every registered archive has a page fingerprint, with `coverage.failed_archives` giving the failure count; if `matches` is empty in that case, the client can report that no match was found in the indexed set. Other reasons are `scan_not_started`, `scan_in_progress`, `scan_changed`, `scan_failed`, `pending_fingerprints`, and `indexed_match_changed` (in those cases `coverage` contains only `reason`).

All three statuses return HTTP `200`. `pending_archives` counts registered non-missing archives that do not yet have a page fingerprint; it excludes files that failed to scan and cannot substitute for `status`. This endpoint never triggers scans, backfills fingerprints, merges records, or deletes files. Unscanned new files are outside the lookup scope.

## Archive detail

`GET /api/archives/{id}`

```json
{
  "id": 42,
  "title": "Series Name Vol. 1",
  "summary": "",
  "page_count": 180,
  "is_new": false,
  "date_added": 1700000000,
  "source_url": "https://bgm.tv/subject/305429",
  "image_revision": 0,
  "source_version": 2,
  "source_placeholder": null,
  "primary_source_id": 7,
  "source_conflict": false,
  "conflict_reasons": [],
  "source_records": [
    {
      "id": 7,
      "archive_id": 42,
      "site": "bangumi",
      "kind": "url",
      "key": "https://bgm.tv/subject/305429",
      "url": "https://bgm.tv/subject/305429",
      "external_id": "305429",
      "role": "current_version",
      "status": "confirmed",
      "is_primary": true,
      "linked_image_revision": 0,
      "stale_revision": false,
      "note": "",
      "created_at": 1761800000000,
      "updated_at": 1761800100000,
      "reviewed_at": 1761800100000,
      "evidence": [
        {
          "id": 11,
          "kind": "legacy_source_url",
          "created_at": 1761800000000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "source_url",
          "summary": null
        }
      ]
    }
  ],
  "file_size": 123456789,
  "path": "Series Name/Series Name Vol. 1.cbz",
  "files": [
    { "path": "Series Name/Series Name Vol. 1.cbz", "missing": false, "deletable": true }
  ],
  "missing": false,
  "rescan_required": false,
  "deletable": true,
  "progress": null,
  "tags": [
    { "namespace": "", "values": ["standalone tag"] },
    { "namespace": "artist", "values": ["someone"] }
  ],
  "categories": [2],
  "cover_url": "/api/archives/42/thumbnail?v=<image-version>",
  "series": { "id": 3, "name": "Series Name", "previous": 41, "next": 43, "unit": "volume" },
  "editions": null
}
```

`GET /api/archives/{id}` adds seven multi-source fields while keeping `source_url` backward-compatible with legacy clients: `image_revision` (current archive file/page revision), `source_version` (monotonic revision bumped on every source change), `source_placeholder` (non-null string when `source_url` holds a legacy "no gallery" placeholder, otherwise `null`), `primary_source_id` (ID of the single `is_primary: true` record, or `null`), `source_conflict` (boolean), `conflict_reasons` (array of machine-readable codes), and `source_records` (full `ArchiveSourceRecord` array including sanitized `evidence`). Unlike archive detail, default `GET /api/search` omits all seven fields and keeps only `source_url`. See [Multi-source provenance and review](#multi-source-provenance-and-review) for record fields, conflict codes, and review workflows.

`tags` is grouped by namespace and sorted by namespace name; unnamespaced tags sit in the group with `namespace: ""`.

`path` is relative to the content directory. `missing` is `true` if a scan marked the archive missing or the path no longer exists when reading detail; `rescan_required` is `true` when an image read detected a disk mismatch awaiting rescan. When an archive has multiple copies, `path` prefers a readable copy, and `files` lists every registered relative path with its own `missing` and `deletable` flags. Record deletion re-verifies all paths. `deletable` is `true` when the server can write to the file's parent directory (or the folder itself for a loose-image folder), allowing `DELETE ?file=true`; it is `false` on a read-only mount.

`categories` lists static category IDs in ascending order; dynamic categories are omitted.

For an archive in a series, `series` contains `id`, `name`, `previous` and `next` (adjacent member IDs in sequence order, or `null` at the ends), and `unit` (read from the current snapshot's series-unit cache, so `null` until the snapshot refreshes after ingest). Standalone archives have `series: null`. Detail reads SQLite directly, so newly scanned series and next/previous links appear immediately while `ArchiveItem.series` waits for the snapshot refresh.

For an archive in a parallel edition group, `editions` holds the full `EditionGroupDetail` object (see [Edition groups](#edition-groups)), read directly from SQLite; standalone archives have `editions: null`.

## Series

`GET /api/series/{id}`

```json
{ "id": 3, "name": "Series Name", "unit": "volume", "items": [ArchiveItem] }
```

`items` contains every archive in the series ordered by sequence number, then archive ID. `unit` is `"volume"`, `"chapter"`, or `null`. Returns `404` if the series does not exist or has only one member.

## Edition groups

Edition groups link `>= 2` parallel editions of the same work (such as different translations, uncensored vs censored releases, or anthology + single) — distinct from sequential [series](#series). Each archive belongs to at most one edition group, with one designated `primary_id` (representative cover/title on folded shelf cards) and optional per-member short `label` strings. Write endpoints (`POST`, `PATCH`, `DELETE`) enforce the same-origin CSRF check (`403` on cross-site browser requests) and refresh the in-memory edition snapshot immediately on commit so `/api/search` and `/api/recent` reflect changes without waiting for a full index rebuild.

`EditionGroupDetail`:

```json
{
  "group_id": 1,
  "primary_id": 42,
  "created_at": 1761800000000,
  "updated_at": 1761800100000,
  "members": [
    {
      "id": 42,
      "title": "Work Title [Chinese]",
      "label": "中文 · 完整版",
      "sort_order": 0,
      "is_primary": true,
      "page_count": 32,
      "file_size": 45678901,
      "cover_url": "/api/archives/42/thumbnail?v=<image-version>",
      "image_revision": 0,
      "missing": false,
      "deletable": true,
      "progress": { "page": 12, "client_time": 1761800005000, "finished": false },
      "languages": ["chinese"],
      "categories": [2],
      "source_url": "https://e-hentai.org/g/8001/aaaaaaaaaa/"
    }
  ]
}
```

Members are ordered by `(sort_order ASC, id ASC)`. Labels are trimmed and sanitized (max 100 characters, rejecting control characters, credentials, cookies, and absolute paths).

`GET /api/editions/{group_id}` returns `200 OK` with `EditionGroupDetail`, or `404` if not found.

`POST /api/editions` creates an edition group or merges existing group(s) touched by `archive_ids` into one group without dropping existing members or labels:

```json
{
  "archive_ids": [42, 43],
  "primary_id": 42,
  "labels": { "42": "中文 · 完整版", "43": "日文原版" },
  "expected_revisions": [
    { "id": 42, "image_revision": 0 },
    { "id": 43, "image_revision": 0 }
  ]
}
```

- `archive_ids` must contain at least 2 distinct existing archive IDs (capped at 100 members per group; `400` if `< 2`, invalid labels, unknown fields, or `primary_id` not in the merged set; `404` if any archive does not exist).
- `primary_id` is optional: defaults to `archive_ids[0]` for a brand-new group, or preserves the target group's existing primary when merging.
- `expected_revisions` is optional: when provided, verified atomically inside the write transaction against the live sorted `(id, image_revision)` set of `archive_ids`; any mismatch fails closed with `409 Conflict` returning `{"error", "live_members", "data_version"}`.
- Returns `200 OK` with `{"group": EditionGroupDetail, "data_version": 42}`.

`PATCH /api/editions/{group_id}` updates any non-empty subset of `primary_id`, `add_archive_ids`, `remove_archive_ids`, and `labels` (`400` on empty patch, overlapping add/remove IDs, non-member removal, invalid labels/primary, or unknown fields; `404` if group or added archive does not exist). Adding an archive already in another group detaches it cleanly from that group (promoting or auto-dissolving it if `< 2` remain). Removing the current primary promotes the first remaining member (`sort_order ASC, id ASC`); if removals leave `< 2` members, the group automatically dissolves (`"dissolved": true, "group": null`). Returns `200 OK` with `{"dissolved": false, "group": EditionGroupDetail | null, "data_version": 43}`.

`DELETE /api/editions/{group_id}` dissolves the edition group and its memberships while leaving all archives intact. Returns `200 OK` with `{"deleted": true | false, "data_version": 44}` idempotently.

Deleting an archive (`DELETE /api/archives/{id}`, `POST /api/admin/missing/delete`) or merging exact copies (`POST /api/admin/duplicates/merge`) automatically reconciles edition groups inside the same SQLite transaction: exact-copy merges rebind or merge memberships onto the kept archive, primary removal promotes the first remaining member, and any group dropping below 2 members dissolves automatically.

## Similar archives

`GET /api/archives/{id}/similar?limit=`

Returns the most tag-similar archives, highest score first, used on the detail page and detail drawer. `limit` defaults to `12`, range `1` to `100`.

```json
{ "items": [ArchiveItem] }
```

Each shared tag contributes `ln(total_archives / tag_archive_count)`, weighting rarer tags higher; ties break by natural title order. Tags on more than 1/10 of the library and more than 100 archives (such as language tags) are ignored. Excludes the archive itself and other members of its series, and keeps only the top-scoring member from any other series. Reads the in-memory snapshot; IDs not yet in the snapshot return an empty list.

## Editing and deleting

Like the category write endpoints, these routes require no token when `require_token` is off and return `403` on cross-site browser requests for non-safe methods.

`PATCH /api/archives/{id}`

Updates any supplied subset of title, summary, source URL, and tags, returning the updated archive detail.

```json
{ "title": "New Title", "summary": "Summary", "source_url": "bgm.tv/subject/305429",
  "tags": ["artist:someone", "language:english", "standalone tag"] }
```

- `title`: non-empty after trimming, max 1,000 characters. `summary`: max 20,000 characters, stored verbatim.
- `source_url`: empty after trimming clears the field; no URL scheme is required (LRR sources often omit `https://`). Cannot contain whitespace; max 2,000 characters. Editing `source_url` atomically reconciles `archive_source`, `archive.source_version`, and `archive_source_index`: setting a valid URL promotes or creates the single `is_primary: true` record (never auto-confirming: new rows start as `current_version` + `unverified`, existing `confirmed` rows keep `confirmed` only when their role does not change, and promoting a confirmed non-current `other_translation`/`revision_or_historical` row or reviving a `rejected` row resets `status` to `unverified` and clears `linked_image_revision` and `reviewed_at`), while changing or clearing `source_url` demotes the old primary without deleting reviewed (`confirmed`/`rejected`) or tag/import-evidenced secondary sources. Editing `source:` or `gid:` tags updates tag-derived `unverified_lead` evidence without altering reviewed decisions or the designated primary.
- Tags are formatted `namespace:value`, split on the first colon (no colon means no namespace), with whitespace trimmed around the tag and colon. Values cannot be empty; tags cannot contain ASCII commas (used as separators by LRR and the web editor) or control characters; max 500 characters each. Deduplicated case-insensitively while preserving the casing of the first stored tag; use the rename endpoint to change display casing.
- `tags` replaces all tags. `add_tags` and `remove_tags` add or remove specific tags without touching others and cannot be combined with `tags`. Max 1,000 items per array.
- Unknown fields or validation errors return `400`; missing archive returns `404`.

Detail reflects changes immediately; search results and list items update on the next snapshot refresh (about 10 seconds). Tags no longer used by any archive are pruned from the tag table and disappear from autocomplete.

`DELETE /api/archives/{id}`

Deletes the record for an archive whose registered files are all absent from the content directory, along with its progress, category memberships, and Tankoubon memberships. Original files are untouched and the archive ID is never reused. Passing `path` without `file=true` returns `400`. Returns `204` after refreshing the snapshot, or `404` if not found. Returns `409` without deleting anything when:

- Any registered file still exists (deleting the record would cause the next scan to re-import it as a new archive without metadata).
- A scan is running (a missing record read at scan start may be about to match a renamed file).
- The content directory is empty (guarding against an unmounted network share).

`POST /api/admin/missing/delete`

Deletes up to 1,000 missing records in one transaction with `{"ids": [42, 43]}`. Same conditions apply: present and nonexistent IDs are skipped and reported in separate arrays. All three arrays preserve request order; duplicate IDs are deleted once and still listed:

```json
{ "deleted": [42], "present": [43], "not_found": [] }
```

Deleted records are removed from the console's missing list. Returns `409` for the whole batch if a scan is running or the content directory is empty.

`DELETE /api/archives/{id}?file=true` (with `&path=<url-encoded relative path>` for multi-path archives)

- Multi-path archives must pass `path` (from `files` in archive detail); omitting `path` or naming a path that does not belong to the archive returns `409`. Only the selected file is deleted while the remaining paths and archive record stay. Before deleting a file on a multi-path archive, the server verifies it is still a regular file whose full `content_hash` matches the record (`409` otherwise).
- Single-path archives reject `path` with `409` so clients refresh detail before confirming whole-archive deletion. The server deletes the original file from disk first, then deletes the database record. For a loose-image folder, only images in the page list are removed (other files and subdirectories stay); if the folder becomes empty it is removed too. Pages are first moved into `.shuku-deleting` inside the folder before removal and restored if any move fails. If all page images are already gone while unrelated files keep the folder present, only the record is deleted.
- If the file is already absent on disk, only the record is deleted, unless the content directory is empty (`409`).
- Passing `path` without `file=true` returns `400`. Returns `204` on success, `404` if not found. Also returns `409` without deleting anything when a scan is running, the server cannot write to the file's directory (such as a read-only mount), a single-path file's size/mtime/quick hash differs from the last scan, or a parent directory was replaced with a symlink escaping the content directory. Rebuilds the in-memory snapshot immediately.

`POST /api/admin/tags/rename`

Takes `{"from": "artist:alfa", "to": "artist:alpha"}` using the same tag syntax as `PATCH`. If `to` already exists, the two tags merge across archives and Tankoubons; if only casing differs, only the display casing changes. Returns `{"archives": 12}` (the count of archives that had `from`). Returns `404` if `from` does not exist. Rebuilds the in-memory snapshot immediately.

## Batch editing

`POST /api/batch`

Adds or removes tags, modifies static category membership, or toggles `finished` across many archives in one transaction. Select archives with either `ids` or `search` (`q`, `category`, `filter`, and exact-match `tags` array), never both:

```json
{ "ids": [1, 2, 3], "add_tags": ["artist:someone"], "remove_tags": ["todo"],
  "add_to_category": 2, "remove_from_category": 5 }
{ "ids": [1, 2, 3], "finished": true }
{ "search": { "q": "artist:someone", "category": 2, "filter": "new", "tags": ["long hair"] }, "add_tags": ["sorted"] }
```

Provide at least one of the five operations (`add_tags`, `remove_tags`, `add_to_category`, `remove_from_category`, `finished`). `finished` follows the same rules as `PUT /api/archives/{id}/finished`. Tag syntax and validation match archive edit, capped at 100 tags per list. A batch covers at most 10,000 archives (`400` if exceeded) and commits atomically. Missing explicit `ids` or categories return `404` without modifying anything; archives selected by `search` that were deleted since the snapshot are skipped. Dynamic categories cannot have members added or removed (`400`). Returns `{"archives": 3}` with the number of modified archives.

Category and `finished` updates take effect immediately; tag changes refresh the search snapshot in about 10 seconds. Enforces the same-origin check.

## Page list

`GET /api/archives/{id}/pages`

```json
{
  "pages": [
    {
      "width": 1200,
      "height": 1700,
      "broken": false,
      "animated": false,
      "size": 482133,
      "url": "/api/archives/42/pages/0?v=<image-version>",
      "thumbnail_url": "/api/archives/42/pages/0/thumbnail?v=<image-version>"
    }
  ],
  "webtoon": false
}
```

`size` is the image byte length, shown in the reader toolbar. `thumbnail_url` is the page thumbnail used on the detail page and reader detail panel.

`webtoon` is `true` when the median page height-to-width ratio is at least 2, telling the web reader to use vertical continuous scrolling. It is always `false` when `detect_webtoons` is turned off in console settings; the reader's per-browser manual toggle overrides it.

`broken` is `true` for pages whose dimensions could not be decoded (zero-filled images, 0-byte files, non-image files with image extensions). Their `width` and `height` fall back to `1000` x `1414`, and requesting their image usually returns `422`. Archives with broken pages are still indexed.

`animated` is `true` for detected animated pages so clients can skip `?upscale=1` requests and upscaling indicators upfront. Detection uses header-only probing: all `GIF8*` files (including single-frame GIFs as a conservative heuristic), APNGs with an `acTL` chunk before `IDAT`, and animated WebPs with the `VP8X` animation flag (`0x02`). A `true` value is authoritative; on legacy archives indexed before migration `023`, `false` can mean "not yet checked" until either a rescan runs or a `?upscale=1` request hits that page, in which case the server probes headers before acquiring any worker permit, serves the original bytes with `X-Shuku-Upscaled: skipped`, and asynchronously self-heals `page_list.animated` in SQLite without bumping `image_revision`.

## Images

`GET /api/archives/{id}/pages/{n}?v=<image-version>[&w=<width>][&upscale=1]`

Returns page `n` (0-based). Without `w` or `upscale`, returns the original bytes with the image's `Content-Type`. With `w`, returns a JPEG scaled down to that width and cached in the data directory, or the original bytes if the image is no wider than `w` or is animated (GIF, APNG, animated WebP). `w` must be `720`, `1080`, `1440`, or `2160` (`400` otherwise) to bound cache variants. Images over 64,000,000 pixels are not resized; requesting `w` or a thumbnail returns `422`. Unreadable broken pages also return `422`.

Optional `upscale` accepts `1`/`true` or `0`/`false` (case-insensitive, default `false`; other values return `400`). See [design.md](design.md#on-demand-local-2x-upscaling) for encoder, color/grayscale, and worker-pool internals and [server.md](server.md#on-demand-local-2x-upscaling) for CLI setup. When `upscale` is enabled:

- If server upscaling is disabled (neither `--upscale-bin` nor `--upscale-cpu-bin` is set), the page is animated (read from `page_list.animated` or header-probed pre-permit on legacy pre-`023` archives, which asynchronously self-heals `page_list.animated` without bumping `image_revision`), or `max(width, height) > max_edge` (or 2x output would exceed 64,000,000 pixels), the server skips upscaling without waiting on active workers and serves the normal page with `X-Shuku-Upscaled: skipped` and `Server-Timing: shuku-upscaled;desc=skipped`. Unreadable `0x0` broken pages still return `422`.
- Otherwise, the server runs the local 2x upscaler (with singleflight deduplication and optional `w` downscaling), caches the verified JPEG under `<data_dir>/cache/upscale/`, and responds with `X-Shuku-Upscaled: 1`, `Server-Timing: shuku-upscaled;desc=1`, `ETag`, and `Cache-Control: private, max-age=31536000, immutable`.
- On transient upscaler failure (timeout, process/Vulkan error, wrong dimensions, or constant/all-black output), the server logs a warning without caching and falls back to the normal page with `Cache-Control: no-store`, no `ETag`, `X-Shuku-Upscaled: fallback`, and `Server-Timing: shuku-upscaled;desc=fallback`.

`GET /api/archives/{id}/thumbnail?v=<image-version>`

Returns the cover resized to 500 px wide as JPEG. The cover is the first non-broken page, usually page 0.

`GET /api/archives/{id}/pages/{n}/thumbnail?v=<image-version>`

Returns page `n` resized to 500 px wide as JPEG under the same rules. Page 0 shares its cache entry with the cover thumbnail.

All three image endpoints require `v` (missing `v` returns `400`, mismatched `v` returns `404`, and a file modified since the last scan returns `409`). Responses include `ETag` and `Cache-Control: public, max-age=31536000, immutable` (`public` becomes `private` when `require_token` is enabled). After verifying the source file, a matching `If-None-Match` returns `304`.

When preparing a standard, resized, or thumbnail image response takes at least 1 second (excluding `?upscale=1`, which runs through the separate async upscaler path), the server logs the archive ID, request type (0-based page), `queue_ms`, `lookup_verify_ms`, and `image_ms`. These timings exclude network transfer and client decoding.

## Downloading the original file

`GET /api/archives/{id}/file` (also supports `HEAD`)

Streams the original archive file with `Content-Disposition: attachment` (ASCII fallback `filename` and UTF-8 `filename*`), `Content-Type: application/octet-stream` (so browsers keep extensions like `.cbz`), and `Accept-Ranges: bytes`. Because the URL carries no content version, it does not send immutable cache headers.

- Strong `ETag` and `Last-Modified`: `200`, `206`, and `304` responses include a strong `ETag` (BLAKE3 over `quick_hash`, file length, file stamp, and on Unix `dev`, `ino`, `mtime`, and `mtime_nsec`). When modification time is on or after `1970-01-01T00:00:00Z`, the response also sends second-precision `Last-Modified`. Files with pre-1970 mtimes omit `Last-Modified` while still supporting `ETag` and `If-Range` with a strong `ETag`.
- Conditional headers: supports `If-Unmodified-Since` (`412` if modified after the given date), `If-None-Match` (`304` on `GET`/`HEAD`, taking precedence over `If-Modified-Since`), and `If-Modified-Since` (`304` on `GET`/`HEAD` when `If-None-Match` is absent).
- Byte ranges (`Range` and `If-Range`): supports single byte-range requests (`206` with `Content-Range`). `If-Range` accepts either an exact strong `ETag` match (rejecting weak `W/` ETags per RFC 9110) or an exact `Last-Modified` match; a mismatch falls back to `200` with the full file. Unsatisfiable ranges, invalid syntax, multi-range requests (containing `,`), or multiple `Range` headers return `416` with `Content-Range: bytes */<length>`.
- Errors: `404` when the archive does not exist or the file is absent from the content directory; `422` for loose-image folders (no single source file); `409` when the file or registered copies changed on disk, could not be verified, or turned into a symlink or other non-regular file.

## Reading progress

`PUT /api/archives/{id}/progress` and `PUT /api/archives/{id}/finished` are not wrapped by the same-origin CSRF middleware (they still require a token when `require_token` is enabled). Both resolve merged old archive IDs transparently inside the write transaction instead of redirecting.

`PUT /api/archives/{id}/progress`

Request:

```json
{ "page": 13, "client_time": 1761800005000 }
```

`client_time` is when the client turned to that page. The server accepts only reports newer than the stored `client_time` and returns its current stored progress so the client can see if another device is ahead:

```json
{ "accepted": true, "progress": { "page": 13, "client_time": 1761800005000, "finished": false } }
```

Out-of-range `page` returns `400`; missing archive returns `404`.

When an accepted report reaches the last page, the server marks the archive as finished. Subsequent reports on earlier pages do not clear `finished`, and both `progress.finished` and the `finished` filter reflect that latch. Migration 012 backfilled `finished` for existing progress rows parked on the last page.

Clients coalescing rapid page turns may include `last_page_time`: the Unix millisecond timestamp when the last page was reached during that burst, which cannot be later than `client_time` (`400` otherwise). It marks the archive finished only if newer than the previously accepted progress, so retrying an old report does not undo a later manual unmark.

The server batches progress writes arriving within 1 second into one transaction. The first write after idle commits immediately; subsequent writes may wait up to about 1 second to batch. Failed commits are not published. Once a request gets a `200` response, the accepted progress is committed to SQLite and visible in the in-memory snapshot.

`PUT /api/archives/{id}/finished`

Manually sets or clears `finished` with `{"finished": true}` or `{"finished": false}`, returning `{"progress": Progress}`. Marking an unread archive finished records it at the last page; for a 0-page archive, `{"finished": true}` is a silent no-op returning `{"progress": null}`. When progress already exists, only `finished` changes while `page` and `client_time` stay intact so cross-device timestamp comparisons continue normally. Setting `false` clears the flag (returning `{"progress": null}` if no progress exists). Missing archive returns `404`. Search results and filters update on commit.

`GET /api/random?q=&category=&tag=&filter=`

Picks one random archive matching the search parameters and returns `{"id": 42}`, or `404` if none match. Query syntax and validation match `GET /api/search`.

`GET /api/recent?limit=&group=&group_editions=`

Returns recently read archives ordered by `progress.client_time` descending, breaking ties by archive ID descending. `limit` defaults to `20`, range `1` to `100`. With `group=series`, archives are collapsed per series across the full set before truncating to `limit` (never truncated first), leaving standalone archives as-is; if a series's most recently read member is finished and parked on its last page and a next member exists, that item includes `"resume": { "id", "title", "page_count", "progress", "cover_url" }` pointing to the next member. Omit `group` or pass empty to list every archive separately; other values return `400`. `group_editions` defaults to `true`, deduplicating parallel edition groups across the full set before truncating to `limit` (keeping the most recently read edition per group, with its `editions` badge attached); pass `group_editions=false` to list each edition separately. LRR imports use `lastreadtime` as `client_time`. Reads the in-memory snapshot and updates with progress commits.

```json
{ "reading_revision": 1797000000000, "items": [ArchiveItem] }
```

### Subscribing to reading progress

`GET /api/reading/changes?since=1797000000000`

`since` is required and comes from `reading_revision` in the currently displayed search, categories, or recent response. It is an opaque revision compared only for equality, not a timestamp; pass `0` to force resync if parallel responses report different revisions. Returns immediately if the revision has changed; otherwise waits up to 25 seconds and returns `204` on timeout so the client can poll again with the same revision. In-flight long-poll requests also return `204` early on server shutdown. Responses send `Cache-Control: no-store`.

```json
{ "reading_revision": 1797000000001, "patch": { "id": 42, "progress": { "page": 7, "client_time": 1797000000210, "finished": false } } }
```

- A single-archive `patch` is returned only when one commit updated one archive without changing recent-read order (including series-grouped and edition-grouped recent reads), any series or edition resume target/progress, or any category/new counts. If reading-status filter membership changed, `patch` also includes `filters_changed: true`. Apply the patch and continue waiting with the new revision.
- `patch: null` tells the client to reload its lists (for skipped revisions, snapshot rebuilds, or reordered recent lists). Clients should also reload when their active query contains `read:` or a filter that `filters_changed` may affect, then adopt the reloaded response's `reading_revision`.
- Pure category edits (without `finished` in `POST /api/batch`) refresh snapshot categories without advancing `reading_revision` or waking long-poll waiters.

## Metadata

Built-in providers include local `filename` and `comicinfo`, plus online providers such as `bangumi` and `anilist` (along with optional gallery providers and local tag translation). Providers add tags without removing existing ones; title replacement obeys `replace_title` (Bangumi and AniList look up series and do not set archive titles); `source_url` and `summary` are written only when currently empty (legacy placeholders count as empty for `source_url`). Changes to title, source URL, or tags schedule a delayed snapshot refresh. Non-safe methods enforce the same-origin check.

When a scan adds a new archive (neither imported from LRR nor moved from an existing path), auto-enabled local providers write inside the scan transaction and auto-enabled online providers enqueue the archive in their SQLite-backed background queues. Queues resume after restart. Each online provider enforces its own rate limit and backoff (for example, 1 second for Bangumi with 30-second throttle backoff, and 2 seconds for AniList with 60-second throttle backoff, plus configurable per-request pacing and rolling-window quotas for strict-quota providers). Queued items are processed regardless of whether `auto` is still enabled; `auto` only controls automatic enqueueing on scan. Only the HTTP server drains queues; `shuku scan` never uses the network.

Importing LRR metadata or merging a copy that carries an LRR identity cancels automatic queue tasks for that archive while preserving manually queued tasks (`POST /api/metadata/queue`). If a non-manual task left over from an older queue (before manual provenance was recorded) finishes for an LRR archive, the server always stores its result as a candidate instead of writing directly, even when `review` is off.

When an online provider has `review` enabled, background queue results are stored as candidates rather than applied directly so a user or agent can inspect, edit (for example translate tags), and approve or reject them. Inferred matches whose confidence requires manual review are also stored as candidates even when `review` is off. At most one candidate exists per `(archive, provider)`; fetching again replaces it.

Bangumi and AniList query by series name: first the archive's `series:` tag (from ComicInfo `Series` or filename parsing), then the path-detected series name, and finally the title stripped of bracketed segments and trailing volume markers (`第3卷`, `Vol.3`, `v03`, `#3`, or trailing numbers). If the archive already has a `source_url` for that site, the provider fetches that entry directly. Bangumi adds `series:`, `artist:` (author, art, original work, script, illustration), `publisher:`, `magazine:`, and popular user tags; AniList adds `series:`, `artist:` (story, art, etc.), `genre:`, and relevance-filtered tags. AniList is primarily English and romaji, so Chinese titles rarely match.

`POST /api/archives/{id}/metadata`

Manually runs one provider against an archive. Body: `{"provider": "filename"}` (`filename`, `comicinfo`, `bangumi`, `anilist`, or another enabled provider). Online providers also accept `"url"` to fetch a specific entry without searching (`https://bgm.tv/subject/305429`, `https://anilist.co/manga/118586`); passing `"url"` to a local provider returns `400`. `"apply": false` previews what would be written without modifying the archive; passing `"save_candidate": true` alongside `"apply": false` for an online provider also validates and persists the previewed payload (including `needs_review` and `match_info`) as a pending `metadata_candidate` and adds `"saved_candidate": true` to the response (combining `save_candidate: true` with `apply: true` or a local provider returns `400`). The default `"apply": true` ignores `review` and applies directly, except that low-confidence inferred matches flagged for review return `422` (with the candidate URL) instead of writing silently, while `"apply": false` returns the preview with `"needs_review": true` and optional `"match_info"` (`confidence`, `candidate_url`, `candidate_title`, `candidate_title_jpn`, `candidate_pages`, optional `reason`, per-dimension `signals`, and ranked `candidates` up to 12 evaluated search entries with `url`, `title`, `title_jpn`, `pages`, `qualified`, optional `rejection_reason`, `tags`, and `signals`). Returns the fields applied (or to be applied), with `title: null` when titles are not replaced and `summary`/`source_url: null` when already populated:

```json
{ "title": null, "summary": "Summary text", "tags": [{ "namespace": "artist", "value": "Someone" }],
  "source_url": "https://bgm.tv/subject/305429" }
```

If the `Web` field in ComicInfo.xml matches a rejected source or a confirmed non-current version, both preview and apply omit that URL (`source_url: null`). Other metadata fields still apply.

Authoritative direct paths (`url`, a confirmed `current_version`/`repacked_same_pages` source record, or a non-conflicting non-placeholder `source_url`) are preferred over unverified legacy `source:`/`gid:` tags and inferred multi-candidate searches. Non-explicit online lookups force `needs_review: true` (routing queue finishes to `metadata_candidate` and rejecting silent `apply: true` writes with `422`) when the archive carries a legacy placeholder or unresolved source conflict, when the fetched `source_url` matches a `rejected` or confirmed non-current (`other_translation`/`revision_or_historical`) source, or when inferred candidate evidence is ambiguous. When an inferred multi-candidate lookup fails as uncertain (tie, volume/page/language conflict, or insufficient corroboration), the `422` JSON body includes both `"error"` and `"candidates"` (the ranked evaluated candidate list) so callers can inspect options and retry with an explicit `"url"`. Errors: `422` when filename regex does not match, `ComicInfo.xml` is missing or fails XML parsing, an online provider finds no match, or inferred candidates conflict, tie, lack corroboration, or require review under `apply: true`; `400` for an invalid URL, `url` on a local provider, or invalid `save_candidate` combination; `429` when a provider's rolling-window book quota is full; `503` when IP-banned or throttled; `502` on an empty/unauthorized upstream response, upstream error, or network error; `500` on online `ehentai` lookups when tag translation is enabled and the local dictionary cannot be loaded or parsed (local `filename`/`comicinfo` providers log a warning and degrade to untranslated tags with `200`, while `bangumi` and `anilist` do not use local tag translation).

`GET /api/metadata/queue?provider=&after=&after_provider=&limit=`

Lists queued archives ordered by `(archive_id, provider)`. Pass `provider` to filter to one online provider, and pass the last item's `id` and `provider` as `after` and `after_provider` to paginate. `limit` defaults to `50`, range `1` to `500`. `counts` holds per-provider queue lengths; `title` comes from the snapshot and is `null` if not yet refreshed:

```json
{ "counts": { "bangumi": 120 }, "more": true,
  "items": [{ "id": 42, "provider": "bangumi", "title": "Frieren Vol. 01" }] }
```

`POST /api/metadata/queue` enqueues 1 to 1,000 archives for an online provider with `{"provider": "bangumi", "ids": [42, 43]}`. Re-enqueueing an already-queued archive marks the job as manual without duplicating it or invalidating an in-flight fetch. Returns `{"queued": [42], "not_found": [43]}`. `DELETE /api/metadata/queue?provider=` (also mounted at alias `DELETE /api/admin/metadata/queue?provider=`) clears one provider's queue, or all queues when `provider` is omitted, returning `{"removed": 12}`.

`GET /api/metadata/candidates?provider=&after=&after_provider=&limit=`

Lists pending candidates with the same ordering and pagination as the queue. Each entry includes `needs_review` (distinguishing low-confidence inferred matches from normal `review: true` queue entries), optional `match_info` (candidate URL, titles, page count, review reason, per-dimension match signals, and ranked `candidates`), the archive's current metadata and source state (`archive`, or `null` if deleted — including `title`, `summary`, `source_url`, `tags`, `path`, `page_count`, `file_size`, `image_revision`, `source_version`, `source_placeholder`, `source_conflict`, and `conflict_reasons`), and the editable fetched payload (`found`, same shape as the run response):

```json
{ "more": false,
  "items": [{ "id": 42, "provider": "anilist", "fetched_at": 1761800000000,
              "needs_review": false,
              "archive": { "title": "Frieren Vol. 01", "summary": "", "source_url": null,
                           "tags": [{ "namespace": "artist", "value": "Kanehito Yamada" }],
                           "path": "Frieren/Frieren Vol. 01.cbz", "page_count": 180,
                           "file_size": 123456789, "image_revision": 0, "source_version": 0,
                           "source_placeholder": null, "source_conflict": false,
                           "conflict_reasons": [] },
              "found": { "title": null, "summary": "The adventure is over.",
                         "tags": [{ "namespace": "series", "value": "Sousou no Frieren" }],
                         "source_url": "https://anilist.co/manga/118586" } }] }
```

`GET /api/metadata/candidates/{id}/{provider}` fetches a single candidate in the same format.

`PUT /api/metadata/candidates/{id}/{provider}` replaces the candidate's `found` payload (all fields optional; unknown fields return `400`; tags validated like archive edits) while preserving stored `needs_review` and `match_info` metadata, and returns `204`.

`POST /api/metadata/candidates/{id}/{provider}/approve` applies and deletes the candidate in one transaction. The request body may be omitted or supply a replacement `found` object to apply instead of the stored one; returns the applied metadata. `DELETE /api/metadata/candidates/{id}/{provider}` deletes the candidate without applying and returns `204`. Both return `404` if the candidate does not exist.

`GET /api/admin/settings/metadata` and `PUT /api/admin/settings/metadata`

Reads or updates metadata settings. `PUT` takes a partial patch merged recursively into nested objects; unknown keys, invalid regexes, out-of-range numeric limits (`anilist.min_tag_rank` or `bangumi.tag_limit` outside `0..=100`, `ehentai.request_interval_secs` outside `2..=300`, `ehentai.quota_window_minutes` outside `1..=10080`, `ehentai.quota_max_books` outside `0..=10000`), and invalid header characters (control characters, non-ASCII characters, or `;` inside individual cookie values) return `400`. Both return the full merged settings:

```json
{
  "replace_title": true,
  "filename": { "auto": false, "trailing_tags": false, "keep_all_captures": false, "regex": "" },
  "comicinfo": { "auto": false },
  "ehentai": {
    "auto": false, "review": false, "exhentai": false, "language": "",
    "use_thumbnail": true, "search_gid": false, "japanese_title": false,
    "extra_tags": false, "expunged": false,
    "request_interval_secs": 10, "quota_window_minutes": 60, "quota_max_books": 30,
    "cookies_set": { "ipb_member_id": false, "ipb_pass_hash": false, "star": false, "igneous": false }
  },
  "translation": {
    "enabled": false,
    "url": "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
    "auto_update": true
  },
  "bangumi": { "auto": false, "review": false, "prefer_chinese": true, "tag_limit": 10, "token_set": false },
  "anilist": { "auto": false, "review": false, "title": "native", "native_names": true,
               "min_tag_rank": 60, "spoilers": false }
}
```

Provider credentials and the Bangumi token are write-only: `GET` omits `bangumi.token` and `ehentai.cookies`, reporting boolean `bangumi.token_set` and the 4-key boolean object `ehentai.cookies_set` (`ipb_member_id`, `ipb_pass_hash`, `star`, `igneous`). `PUT` accepts writes such as `{"bangumi": {"token": "..."}}` or `{"ehentai": {"cookies": {"ipb_member_id": "...", "ipb_pass_hash": "..."}}}` (empty string clears a key). Bangumi works without a token for general catalog entries; an API token enables access to restricted entries. An empty `filename.regex` uses the default doujinshi pattern `(event) [artist] title (parody) [language]` in Rust regex syntax (escape `[` inside character classes); named capture groups map to tag namespaces, `title` sets the title, `tag` adds unnamespaced tags, and numeric suffixes such as `artist2` fold into `artist`. `anilist.title` picks the title variant for `series:` (`native`, `romaji`, or `english`). Saving settings resumes any paused providers (without clearing an active throttle backoff if a provider was not paused).

`GET /api/admin/metadata`

Returns per-provider queue and worker state (`ehentai`, `bangumi`, `anilist`) plus local tag translation status and top-level boolean `cookies` (true when both required `ehentai` login cookies `ipb_member_id` and `ipb_pass_hash` are set). `queued` and `candidates` are current database counts; `done`, `failed`, and `last_error` count since server startup; non-null `paused` gives the reason a provider paused (IP ban, consecutive throttle warnings, invalid credentials/token, upstream or network error, or unreadable translation database), leaving the failed archive in the queue while other providers continue. `providers.ehentai` also reports `cooldown_until` (Unix ms when the next HTTP request is allowed, or `null`) and `quota` (`used`, `limit`, `window_minutes`, and `reset_at` in Unix ms). `translation.entries` is the count of loaded translations.

```json
{
  "providers": {
    "ehentai": { "auto": false, "review": false, "queued": 0, "candidates": 0, "current": null,
                 "done": 0, "failed": 0, "last_error": null, "paused": null,
                 "cooldown_until": null,
                 "quota": { "used": 0, "limit": 30, "window_minutes": 60, "reset_at": null } },
    "bangumi": { "auto": false, "review": true, "queued": 0, "candidates": 5, "current": null,
                 "done": 5, "failed": 0, "last_error": null, "paused": null },
    "anilist": { "auto": false, "review": false, "queued": 0, "candidates": 0, "current": null,
                 "done": 0, "failed": 0, "last_error": null, "paused": null }
  },
  "translation": {
    "enabled": false,
    "url": "https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json",
    "auto_update": true,
    "path": "/var/lib/shuku/db.text.json",
    "entries": null,
    "updated_at": null,
    "error": null,
    "last_update_error": null
  },
  "cookies": false
}
```

`POST /api/admin/metadata/resume?provider=` resumes paused providers (all providers if `provider` is omitted) and returns `204`.

`POST /api/admin/metadata/translation/update` downloads the configured `translation.url` (must be a public `https://` URL, validated on both the initial request and every redirect), parses and validates `db.text.json` before atomically replacing the local file, refreshes the in-memory translation cache, and returns `{"updated": true, "entries": 45272, "size_bytes": 4298183, "updated_at": 1761800000000, "source_url": "..."}`. Returns `400` if `translation.url` is empty/invalid or `502` on upstream/parse errors while leaving any existing working `db.text.json` untouched.

`POST /api/admin/metadata/translation/apply` batch-translates existing tags in SQLite (both English namespaces and already-Chinese namespaces with untranslated English values, merging into existing target tags without duplicates). Accepts `{"dry_run": true}` to preview without writing (defaults to `false`) and returns `{"dry_run": false, "tags_matched": 120, "archives_affected": 450, "tags_merged": 80, "sample": [{"from": "female:big breasts", "to": "女性:巨乳", "count": 210}]}`. Strictly idempotent; refreshes the search snapshot immediately on live apply. Returns `400` when translation is disabled or `503` when `db.text.json` is unavailable.

## Console

The `/admin` page uses the endpoints below. Like other routes, they require no token unless `require_token` is on; missing-record deletion and tag renaming are under [Editing and deleting](#editing-and-deleting). To stop other websites from triggering writes through a browser, the server enforces a same-origin check on all non-safe HTTP methods (`POST`, `PUT`, `PATCH`, `DELETE`) across protected routers (console, auth, categories, saved tags, archive edit/delete, edition groups, source review, batch, and metadata): requests return `403` if `Sec-Fetch-Site` is present and neither `same-origin` nor `none`, or if `Origin` is present and does not match `Host` (case-insensitive, ignoring default `:80`/`:443` ports). Requests carrying neither header (such as `curl`) pass through. `PUT /api/archives/{id}/progress`, `PUT /api/archives/{id}/finished`, and the read-only lookup/preview endpoints (`POST /api/archives/check-duplicate`, `POST /api/archives/lookup`, `POST /api/archives/sources/batch`, `POST /api/archives/version-preview`) are not wrapped by this check.

`GET /api/admin/status`

Polled by the console every 5 seconds. Reads SQLite counts and the in-memory snapshot once rather than scanning per archive.

```json
{
  "server": { "version": "0.2.1", "started_at": 1761800000000, "content_dir": "/srv/comics",
              "data_dir": "/var/lib/shuku", "web_dir": "web/build", "listen": "0.0.0.0:3002" },
  "library": { "archives": 58756, "pages": 1912340, "bytes": 2001000000000, "hashed": 31020,
               "lrr_imported": 58548, "lrr_pending": 76403, "with_progress": 767,
               "read_last_week": 12, "categories": 3, "tankoubons": 0,
               "tags": 41207, "namespaces": 23 },
  "storage": { "database_bytes": 432013312, "wal_bytes": 3250000,
               "cache_bytes": 2576980378, "cache_files": 18302,
               "upscale_cache_bytes": 536870912, "upscale_cache_files": 410 },
  "upscale": { "enabled": true, "mode": "hybrid", "configured_mode": "hybrid",
               "concurrency": 2, "gpu_available": true, "cpu_available": true,
               "cpu_threads": 4, "model": "realesr-animevideov3", "max_edge": 1600 },
  "snapshot": { "built_at": 1761800000000, "archives": 58756, "read_ms": 31, "build_ms": 58 },
  "scan": { "running": true, "started_at": 1761790000000, "finished_at": null,
            "total": 137012, "processed": 61880,
            "report": { "added": 3124, "updated": 0, "moved": 0, "unchanged": 58704, "skipped": 12, "failed": 40 },
            "error": null,
            "issues": { "failed": 37, "unreadable": 3, "missing": 0, "broken": 2 } },
  "hash": { "running": false, "started_at": null, "finished_at": null, "total": 0,
            "report": { "hashed": 0, "skipped": 0, "failed": 0 }, "error": null }
}
```

- `library.tags` and `namespaces` count only tags used by at least one archive; `read_last_week` counts archives with `client_time` in the last 7 days.
- `storage.cache_*` measures total cached image variants across `<data_dir>/cache/images` and `<data_dir>/cache/upscale`, while `storage.upscale_cache_*` breaks out `<data_dir>/cache/upscale` alone; refreshed at most once per minute.
- `scan` reports the running scan or the last scan since startup; `report.skipped` counts unrecognized files. `total` is set once directory traversal finishes; `issues` summarizes issue counts detailed by `GET /api/admin/issues`. `hash` works the same way, with `total` equal to archives missing a full hash when the run started. Both reset on server restart.

`GET /api/admin/issues`

Issues from the current or last scan, capped at 1,000 items per category with the true count in `total`:

```json
{
  "scanning": false, "finished_at": 1761800000000,
  "failed": { "total": 1, "items": [{ "path": "a/broken.zip", "error": "corrupt zip archive" }] },
  "unreadable": { "total": 0, "items": [] },
  "missing": { "total": 1, "items": [{ "id": 42, "path": "c/gone.zip", "title": "Removed Book" }] },
  "broken": { "total": 1, "items": [{ "id": 7, "path": "d/book.zip", "title": "Title", "pages": ["01.jpg"] }] }
}
```

All paths are relative to the content directory. `unreadable` lists subdirectories and individual files that lacked read permission. `missing` lists archives confirmed missing along with their current titles, persisting across restarts and failed scans. `broken` lists archives with broken pages and their entry names, stored in SQLite (`archive.broken_pages`) and retained across scans; `scan.issues.broken` in `/api/admin/status` reports its archive count.

`GET /api/admin/duplicates?limit=&cursor=`

Groups archives sharing the same full `content_hash`, ordered by `(pending DESC, hash ASC)` across pages and by `(path ASC, id ASC)` within each group, placing groups that still have multiple distinct archive IDs (`pending: true`) ahead of already-merged single-ID multi-path groups (`pending: false`). `limit` caps the number of groups per page (default `100`, range `1` to `500`). Archives without a full hash are excluded. Pass `next_cursor` from the previous page as `cursor` until `more` is `false`. Each cursor binds a deterministic `version` digest of all duplicate group headers: if a scan, hash backfill, merge, or copy change modifies duplicate groups between pages, the server returns `409` so callers restart from page 1 instead of silently skipping or duplicating groups. Malformed cursors return `400`.

```json
{
  "total": 650,
  "version": "0123456789abcdef0123456789abcdef",
  "next_cursor": "0123456789abcdef0123456789abcdef:1:<full BLAKE3>",
  "more": true,
  "groups": [{ "hash": "<full BLAKE3>", "pending": true,
               "files": [{ "id": 7, "path": "a.zip", "title": "Title", "file_size": 43200000 }] }]
}
```

Multiple paths in a group may already share one ID. To merge ZIP archives that still have separate IDs, send `POST /api/admin/duplicates/merge` with `{"keep": 7, "others": [9], "hash": "<group full BLAKE3>"}`. The server re-verifies hashes and merges in one transaction, returning `{"id": 7}` (or `409` if hashes or files changed). Merging also transfers all `archive_source` records and evidence from each merged archive onto `keep` in the same transaction, attaching `copy_merge` evidence (`related_archive_id: <old_id>`, `ref_label: "redirect:<old_id>"`) and inheriting a primary source only when `keep` had neither a primary nor any existing `source_url` (including placeholders). After merging, requests referencing an old ID behave as follows:

- Any `GET /api/archives/{old_id}*` that would otherwise return `404` (including detail, `/sources`, `/sources/audit`, `/pages`, `/file`, and `/similar`) returns `307 Temporary Redirect` to the kept ID, preserving the path suffix and query string.
- Image endpoints (`GET /api/archives/{old_id}/thumbnail` and `/pages/*`) redirect conditionally: only when the kept archive's current `image_revision` still matches the `target_image_revision` stored at merge time (redirects created before migration 018 have `NULL` and do not match) and the request's `?v=` matches the old archive's pre-merge image version. When both match, the server rewrites `?v=` to the kept archive's current image version and returns `307 Temporary Redirect`; otherwise it returns `404` so clients reload the page list.
- `PUT /api/archives/{old_id}/progress` and `PUT /api/archives/{old_id}/finished` resolve the old ID to the kept archive transparently inside the write transaction without redirecting.
- Delete requests and `POST /api/archives/{old_id}/sources/review` against an old ID are never redirected to the kept archive (`POST .../sources/review` returns `409 Conflict`).

`GET /api/admin/namespaces`

Returns tag count and total uses per namespace, sorted by uses descending. Namespaces are case-insensitive; `""` represents unnamespaced tags. Use `GET /api/tags?prefix=<namespace>:` to list the most common tags in a namespace.

```json
{ "namespaces": [{ "namespace": "artist", "tags": 18240, "uses": 61377 }] }
```

`GET /api/admin/logs?level=&after=&limit=`

Returns up to the last 1,000 in-memory log entries in chronological order. `level` is `info` (default, all levels), `warn` (warnings and errors), or `error`. `after` is the last seen `seq` to fetch newer entries only. `limit` defaults to `200`, range `1` to `1000` (returning the most recent entries when capped).

```json
{ "entries": [{ "seq": 812, "time": 1761800000000, "level": "warn", "message": "scan failed path=... error=..." }],
  "started_at": 1761790000000 }
```

`seq` restarts at 1 on each process start; if `started_at` changes, the server restarted and the client should drop its old `after` cursor.

`GET` and `PUT` `/api/admin/settings/scan` and `/api/admin/settings/server`

Reads or updates console settings stored in SQLite's `setting` table (`scan` and `server` keys), shared across devices and effective immediately:

```json
{ "watch": true, "scan_hidden": false, "scan_interval_hours": 0, "extra_skip": ["@eaDir", "*.part"], "series_from_top_dir": false }
{ "name": "Books", "detect_webtoons": true, "allowed_hosts": ["nas.example.ts.net"], "upscale_cache_max_mb": 2048, "upscale_mode": "hybrid" }
```

- `watch`: when `true` (default), watches the content directory for filesystem changes and triggers scans automatically; changing it updates the watcher immediately. `scan_hidden`: when `true`, includes dot-prefixed directories and files. `scan_interval_hours`: periodic scan interval measured from the end of the previous scan (`0` disables, default; max `720`). `extra_skip`: additional directory or filenames to skip (`*` wildcard, case-insensitive, no path separators; applies to whole folder names, not individual images inside a loose-image folder). `series_from_top_dir`: when `true`, treats each top-level directory under the content directory as one series; see [server.md](server.md#series-and-volumes).
- `name`: library name (max 100 characters, no newlines or control characters; empty string falls back to `"书库"`), shown in the top-left of the library and in `/api/info`. `detect_webtoons`: controls `webtoon` in `GET /api/archives/{id}/pages`. `allowed_hosts`: extra permitted `Host` names beyond IP addresses, `localhost`, `*.localhost`, and dotless hostnames (no ports or wildcards). `upscale_cache_max_mb`: disk budget in MiB for `<data_dir>/cache/upscale` (default `2048`, max `1048576`, `0` = unlimited); when exceeded, an async background LRU pass evicts oldest-accessed `.jpg` files down to 90% of the cap, and lowering it via `PUT` schedules an immediate eviction pass. `upscale_mode`: active local 2x upscaling backend mode (`"gpu"`, `"cpu"`, or `"hybrid"`, default `"gpu"`); takes effect immediately without restart and returns `400` if the requested backend is not configured on an upscale-enabled server.
- `PUT` accepts only the fields to change, replacing list fields wholesale (trimmed and deduplicated, max 100 entries). Unknown fields or invalid values return `400`; responses return the updated settings group.

`POST /api/admin/scan` and `POST /api/admin/hash`

Starts a background scan (followed by hash backfill, same as startup) or a hash backfill run, returning `202` and `{"started": true}`. Returns `409` if that task is already running. Poll `GET /api/admin/status` for progress.

`POST /api/admin/refresh`

Rebuilds the in-memory snapshot from SQLite immediately and returns `{"snapshot": {...}}` in the same format as `GET /api/admin/status`. Useful after running LRR migration against a live server.

`DELETE /api/admin/cache`

Removes cached image files under `<data_dir>/cache/images` and `<data_dir>/cache/upscale` while keeping the cache directories (and temporary files or `cache/mesa`), returning `{"removed_files": 18302, "removed_bytes": 2576980378}`. Images regenerate on demand.

## Multi-source provenance and review

Each archive may track zero, one, or multiple external source records across sites (`bangumi`, `anilist`, `url`, and other catalog site keys), separating source identity (`site`, `kind`, `key`, `url`, `external_id`), relationship `role` (`current_version`, `repacked_same_pages`, `other_translation`, `revision_or_historical`, `unverified_lead`), confirmation `status` (`unverified`, `confirmed`, `rejected`), single primary projection (`is_primary`), linked file revision (`linked_image_revision`, `stale_revision`), and sanitized provenance `evidence` (`legacy_source_url`, `tag_source`, `tag_gid`, `lrr_import`, `metadata_fetch`, `copy_merge`, `human_review`, `external_report`, etc.). At most one record per archive may have `is_primary: true` (requiring `status != "rejected"` and `role` in `current_version` or `repacked_same_pages`), and `archive.source_url` is strictly projected from that record (or kept as a legacy placeholder / `null` when no primary is designated). All endpoints in this section share the server's token auth and same-origin CSRF middleware (`POST` returns `403` on cross-site browser requests).

Conflict detection (`source_conflict` and `conflict_reasons`) is role- and status-aware: once all active (`status != "rejected"`) records on an archive are `confirmed` with coherent roles (for example a confirmed `current_version` primary alongside a confirmed `other_translation` or `revision_or_historical` record, or confirmed multi-site links), `source_conflict` becomes `false` and `conflict_reasons` is empty. The nine exact machine-readable `conflict_reasons` codes are:

- `multiple_eh_gids`: multiple distinct active gallery IDs (while at least one is `unverified`, or with multiple confirmed `current_version` records);
- `conflicting_eh_tokens`: conflicting gallery URL tokens for the same external gallery ID;
- `multiple_urls`: multiple distinct URLs while at least one active source is `unverified`;
- `mixed_url_and_eh_gid`: mixed gallery URL and bare gallery ID while at least one active source is `unverified`;
- `multiple_current_same_site`: multiple confirmed `current_version` records on the same site;
- `placeholder_source_url`: `archive.source_url` holds a legacy placeholder while active source leads exist;
- `unparseable_source_url`: `archive.source_url` is non-empty, not a placeholder, and cannot parse as a valid HTTP(S) URL while active source records exist;
- `primary_revision_stale`: a confirmed `current_version` or `repacked_same_pages` record has `linked_image_revision != archive.image_revision` after file replacement or rescan;
- `unverified_sources_pending`: multiple active sources remain with unverified status (for example an unverified primary alongside another active record).

### Single-archive sources

`GET /api/archives/{id}/sources`

Returns the archive's `ArchiveSourceSnapshot` in a single WAL snapshot, ordered with `is_primary` first, then `confirmed` / `unverified` / `rejected`, then `site`, `key`, and `id`. Merged old archive IDs return `307 Temporary Redirect` to the kept archive; unknown IDs return `404`.

```json
{
  "archive_id": 11,
  "title": "Synthetic Book",
  "path": "Doujin/Synthetic Book.cbz",
  "page_count": 36,
  "file_size": 32000000,
  "missing": false,
  "rescan_required": false,
  "image_revision": 0,
  "source_version": 3,
  "source_url": "https://bgm.tv/subject/305429",
  "source_placeholder": null,
  "primary_source_id": 1,
  "source_conflict": false,
  "conflict_reasons": [],
  "sources": [
    {
      "id": 1,
      "archive_id": 11,
      "site": "bangumi",
      "kind": "url",
      "key": "https://bgm.tv/subject/305429",
      "url": "https://bgm.tv/subject/305429",
      "external_id": "305429",
      "role": "current_version",
      "status": "confirmed",
      "is_primary": true,
      "linked_image_revision": 0,
      "stale_revision": false,
      "note": "36 pages / 32000000 bytes match",
      "created_at": 1761800000000,
      "updated_at": 1761800100000,
      "reviewed_at": 1761800100000,
      "evidence": [
        {
          "id": 1,
          "kind": "legacy_source_url",
          "created_at": 1761800000000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "source_url",
          "summary": null
        },
        {
          "id": 3,
          "kind": "human_review",
          "created_at": 1761800100000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "review:manual",
          "summary": "status unverified -> confirmed"
        }
      ]
    },
    {
      "id": 2,
      "archive_id": 11,
      "site": "anilist",
      "kind": "url",
      "key": "https://anilist.co/manga/118586",
      "url": "https://anilist.co/manga/118586",
      "external_id": "118586",
      "role": "other_translation",
      "status": "confirmed",
      "is_primary": false,
      "linked_image_revision": 0,
      "stale_revision": false,
      "note": "",
      "created_at": 1761800000000,
      "updated_at": 1761800100000,
      "reviewed_at": 1761800100000,
      "evidence": [
        {
          "id": 2,
          "kind": "tag_source",
          "created_at": 1761800000000,
          "image_revision": 0,
          "related_archive_id": null,
          "ref_label": "tag:source",
          "summary": null
        }
      ]
    }
  ]
}
```

### Single-archive source audit context

`GET /api/archives/{id}/sources/audit?include_embedded=`

Read-only single-request context bundle for auditing an archive's sources. Loads all SQLite state inside one WAL snapshot (`read_only: true`, `data_version`, full `snapshot` as in `GET /api/archives/{id}/sources`, `archive` context with `summary`, `date_added`, `is_new`, `broken_pages`, `copies`, `quick_hash`, `content_hash`, `has_page_fingerprint`, `image_version`, `cover_url`, `languages`, grouped `tags`, `categories`, and `series` (`id`, `name`, `volume`, `previous`, `next`, `unit`), pending `metadata_candidates`, and up to 24 index-backed `related_archives` linked by `same_content_hash`, `same_page_fingerprint`, `shared_source`, or `evidence_related`).

When `include_embedded` is `true` (default; pass `false` to skip filesystem reads), the response also includes `embedded`, reading local clues read-only without mutating disk or database and without stripping fields already set on the archive:

- `filename`: library-relative `stem`, `matched`, parsed `title`, and `tags`.
- `comicinfo`: `status` (`"found"`, `"not_found"`, `"invalid"`, or `"file_unavailable"`), parsed `title`, `summary`, `tags`, sanitized `web_urls` (all valid `<Web>` URLs in order with credentials/query/fragments stripped, plus `source_url` as the first entry), `has_placeholder_web`, `has_unparseable_web`, and static sanitized `error` when invalid. Never leaks absolute filesystem paths or credentials.
- `comic18`: embedded `18comic_metadata.json` read-only preview (same structure as `GET /api/archives/{id}/metadata/18comic-preview`).

Merged old archive IDs return `307 Temporary Redirect` preserving `?include_embedded=...`; unknown IDs return `404`. If the archive file is absent or changed on disk, the endpoint still returns `200` with `embedded.comicinfo.status: "file_unavailable"`.

### Batch archive source snapshots

`POST /api/archives/sources/batch`

Read-only batch fetch of `ArchiveSourceSnapshot` records inside one SQLite WAL snapshot (uses API token auth; not wrapped by same-origin CSRF middleware). Body: `{"ids": [11, 12, 99]}` with 1 to 200 archive IDs (empty, `> 200`, or unknown fields return `400`). Deduplicates IDs while preserving request order and partitions results into `items` (`ArchiveSourceSnapshot[]`), `redirected` (`[{"id": 12, "target_id": 11}]`), and `not_found` (`[99]`):

```json
{
  "read_only": true,
  "data_version": 42,
  "items": [ "...ArchiveSourceSnapshot..." ],
  "redirected": [{ "id": 12, "target_id": 11 }],
  "not_found": [99]
}
```

### Transactional source review (preview and apply)

`POST /api/archives/{id}/sources/review`

Performs a read-only diff preview (`"apply": false`, the default) or commits an explicit human review decision (`"apply": true`) with optimistic concurrency checks on both `expected_image_revision` and `expected_source_version`. Unknown fields in the request body or `action` object return `400`.

```json
// Preview request (mandatory step in the web UI before apply)
{
  "expected_image_revision": 0,
  "expected_source_version": 2,
  "apply": false,
  "action": {
    "type": "update_source",
    "source_id": 2,
    "role": "current_version",
    "status": "confirmed",
    "set_primary": true,
    "demote_existing_primary_role": "revision_or_historical",
    "demote_existing_primary_status": "confirmed",
    "note": "35 pages / 50000000 bytes match"
  }
}

// Response (applied: false on preview; applied: true on commit)
{
  "applied": false,
  "archive_id": 12,
  "image_revision": 0,
  "before": { "...ArchiveSourceSnapshot (source_version: 2)..." },
  "after": { "...ArchiveSourceSnapshot (source_version: 3)..." },
  "diff": {
    "source_url_changed": true,
    "old_source_url": "https://example.org/works/800",
    "new_source_url": "https://example.org/works/801",
    "primary_source_changed": true,
    "old_primary_source_id": 1,
    "new_primary_source_id": 2,
    "changes": [
      "原主来源 #1 (https://example.org/works/800): primary true -> false, role current_version -> revision_or_historical, status unverified -> confirmed",
      "来源 #2 (https://example.org/works/801): role unverified_lead -> current_version, status unverified -> confirmed, primary false -> true"
    ],
    "untouched": ["title", "tags", "progress", "categories", "tankoubons", "files"]
  }
}
```

Human-readable `diff.changes` strings are emitted in Simplified Chinese; programmatic callers should inspect the structured `before`, `after`, and `diff` fields.

Supported `action.type` values:

- `add_source`: `url_or_gid` (required HTTP(S) URL or positive gallery ID such as `"12345"` or `"gid:12345"`; rejects legacy placeholders), optional `role` (default `"unverified_lead"`), `status` (default `"unverified"`), `set_primary` (default `false`), `demote_existing_primary_role`, `demote_existing_primary_status`, `note`, `evidence_kind` (`"human_review"` default or `"external_report"` only), `evidence_summary`, `evidence_ref` (default `"review:manual"`), and `related_archive_id`. In preview (`apply: false`), the planned new record uses temporary ID `-1`; on `apply: true`, the response carries the committed SQLite ID.
- `update_source`: `source_id` (required), optional `role`, `status`, `set_primary`, `demote_existing_primary_role`, `demote_existing_primary_status`, `note`, and `evidence_summary`. Setting `status: "rejected"` clears `is_primary` (combining with `set_primary: true` returns `400`). Revoking a record back to `"unverified"` clears `reviewed_at` and `linked_image_revision`; only an explicit `status: "confirmed"` binds a stale record to the current `image_revision`. Editing notes or evidence alone preserves the previous review time and revision.
- `clear_primary`: optional `demote_role` and `note`. Demotes the current primary record (if any) and clears `archive.source_url` to `null`.
- `clear_placeholder`: optional `note`. Clears `archive.source_url` when it currently holds a legacy placeholder without auto-promoting any unverified lead.

When `"apply": true`, all updates (demoting any existing primary before promoting the new primary, updating `archive.source_url`, appending sanitized `human_review`/`external_report` evidence, bumping `archive.source_version`, and rebuilding `archive_source_index`) run inside one SQLite write transaction and roll back completely on any error; `title`, `tags`, `progress`, `categories`, `tankoubons`, and files are never modified. If `source_url` changed, the server schedules a search snapshot refresh.

Error semantics:

- `400 Bad Request`: invalid or placeholder `url_or_gid`, unknown fields, disallowed `evidence_kind`, setting `is_primary: true` on a `rejected` record or a role outside `current_version`/`repacked_same_pages`, confirming a record with `role: "unverified_lead"`, confirming two conflicting tokens for the same external ID, no-op update, nonexistent `source_id` on this archive, clearing primary when none exists, calling `clear_placeholder` when `source_url` is not a legacy placeholder, or unsanitized `note`/`evidence_summary`/`evidence_ref` (exceeding 500/500/256 characters or containing newlines/control characters, cookies/tokens/auth headers, `file://`, userinfo URLs, or absolute filesystem paths).
- `403 Forbidden`: cross-site browser request rejected by same-origin CSRF middleware.
- `404 Not Found`: archive ID does not exist (and has no redirect).
- `409 Conflict`: `expected_image_revision` mismatch (archive replaced or rescanned during review), `expected_source_version` mismatch (concurrent source edit), `rescan_required` is `true`, archive ID was merged and redirected to another ID, or `add_source` duplicates an existing `(kind, canonical_key)` on that archive.

### Paginated source review queue

`GET /api/admin/sources/review?filter=&site=&conflict_reason=&after=&limit=`

Keyset-paginates archives matching a review filter in a single WAL snapshot.

- `filter`: `needs_review` (default — conflicts, placeholders, or unverified non-primary/lead records), `conflicts`, `placeholders`, `multi_source`, `unverified` (any archive with at least one `unverified` source record, including single-source unverified primaries), `stale` (confirmed `current_version`/`repacked_same_pages` record whose `linked_image_revision != archive.image_revision`), `confirmed`, or `rejected` (`400` otherwise).
- `site`: optional site filter (`ehentai`, `18comic`, `bangumi`, `anilist`, `nhentai`, or `url`; echoed in the response when set; invalid values return `400`).
- `conflict_reason`: optional exact conflict code filter — one of `multiple_eh_gids`, `conflicting_eh_tokens`, `multiple_urls`, `mixed_url_and_eh_gid`, `multiple_current_same_site`, `placeholder_source_url`, `unparseable_source_url`, `primary_revision_stale`, or `unverified_sources_pending` (echoed in the response when set; any other value returns `400`).
- `after`: archive ID cursor (default `0`; negative values return `400`).
- `limit`: default `50`, range `1` to `200` (`400` otherwise).

```json
{
  "data_version": 42,
  "filter": "needs_review",
  "next_after": 19,
  "more": true,
  "counts": {
    "with_sources": 412,
    "multi_source": 38,
    "unverified_leads": 24,
    "confirmed": 19,
    "rejected": 4,
    "placeholders": 8
  },
  "items": [ "...ArchiveSourceSnapshot..." ]
}
```

### Read-only source migration and audit preview

`GET /api/admin/sources/migration-preview?limit=`

Reports library-wide multi-source coverage, conflict counts, skipped reasons, and bounded conflict samples in a single WAL snapshot without modifying SQLite. `limit` caps `conflict_samples` (default `50`, range `0` to `200`; `> 200` returns `400`).

```json
{
  "read_only": true,
  "data_version": 42,
  "total_archives": 500,
  "with_primary_source": 410,
  "with_multiple_sources": 38,
  "with_placeholder_source": 8,
  "with_unverified_leads": 24,
  "with_confirmed_sources": 19,
  "with_rejected_sources": 4,
  "with_conflicts": 12,
  "missing_primary_with_leads": 10,
  "would_create_sources": 0,
  "skipped_reasons": {
    "already_tracked": 456,
    "placeholder_source": 8,
    "preserved_reviewed_decision": 23
  },
  "conflict_samples": [
    {
      "archive_id": 12,
      "title": "Crossed Evidence Book",
      "source_placeholder": null,
      "source_count": 2,
      "conflict_reasons": ["multiple_urls"]
    }
  ]
}
```

## Read-only maintenance and lookup

All endpoints in this section are strictly read-only: they never modify SQLite rows, reading progress, source files, ZIP archives, or copy redirects, never call external sites, and never return raw image bytes, absolute server paths, or credentials.

### Exact batch source and path lookup

`POST /api/archives/lookup`

Looks up local archives in a single SQLite WAL snapshot using B-tree indexes (`archive_source_index`, `archive.path`, `archive_copy.path`) without full-library scans or per-book queries. Accepts any non-empty combination of `gids` (exact positive integers or digit strings), `source_urls`, and library-relative `paths`, capped at `1,000` total entries (`400` on empty/oversized input, malformed IDs, invalid/non-HTTP(S) URLs, or path traversal). Matches active (`status != "rejected"`) records synced from `archive_source` (covering `archive.source_url`, `source:`/`gid:` tags, and manually added/reviewed sources); rejected sources never match. Exact IDs never prefix-match (`123` never matches `1234`); spoofed hostnames (such as `example.org.evil.com` or `example.org@evil.com`) are rejected; embedded URL credentials, query strings, and fragments are stripped from both the index and responses.

Response schema v2 (`schema_version: 2`) adds multi-source `ownership`, `related_matches`, per-match matched-record metadata (`matched_source_id`, `matched_role`, `matched_status`, `matched_is_primary`, `matched_site`, `matched_linked_image_revision`, `matched_stale_revision`), `source_version`, `source_placeholder`, and compact `source_records` while preserving backward compatibility for v1 `status` callers:

```json
// Request
{
  "gids": ["123", "1234", "999999"],
  "source_urls": ["https://bgm.tv/subject/305429?tab=info"],
  "paths": ["copies/book-copy.cbz"]
}

// Response
{
  "schema_version": 2,
  "data_version": 42,
  "gids": [
    {
      "query": "123",
      "status": "matched",
      "ownership": "current_confirmed",
      "matches": [
        {
          "id": 11, "title": "Synthetic Book", "path": "dir/book.cbz",
          "copies": ["copies/book-copy.cbz"], "missing": false, "rescan_required": false,
          "page_count": 36, "file_size": 32000000, "image_revision": 0, "source_version": 3,
          "source_url": "https://bgm.tv/subject/305429",
          "source_placeholder": null,
          "match_kind": "source",
          "matched_source_id": 1, "matched_role": "current_version",
          "matched_status": "confirmed", "matched_is_primary": true,
          "matched_site": "bangumi", "matched_linked_image_revision": 0,
          "matched_stale_revision": false,
          "origins": ["source_url"],
          "source_conflict": false, "conflict_reasons": [],
          "sources": [
            { "kind": "url", "key": "https://bgm.tv/subject/305429", "origin": "source_url" },
            { "kind": "url", "key": "https://anilist.co/manga/118586", "origin": "tag:source" }
          ],
          "source_records": [
            {
              "id": 1, "site": "bangumi", "kind": "url",
              "key": "https://bgm.tv/subject/305429",
              "url": "https://bgm.tv/subject/305429", "external_id": "305429",
              "role": "current_version", "status": "confirmed", "is_primary": true,
              "linked_image_revision": 0, "stale_revision": false,
              "evidence_kinds": ["legacy_source_url", "human_review"]
            },
            {
              "id": 2, "site": "anilist", "kind": "url",
              "key": "https://anilist.co/manga/118586",
              "url": "https://anilist.co/manga/118586", "external_id": "118586",
              "role": "other_translation", "status": "confirmed", "is_primary": false,
              "linked_image_revision": 0, "stale_revision": false,
              "evidence_kinds": ["tag_source", "human_review"]
            }
          ]
        }
      ],
      "related_matches": []
    },
    {
      "query": "1234",
      "status": "not_found",
      "ownership": "non_current_only",
      "matches": [],
      "related_matches": [
        {
          "id": 11, "title": "Synthetic Book", "path": "dir/book.cbz",
          "matched_source_id": 2, "matched_role": "other_translation",
          "matched_status": "confirmed", "matched_is_primary": false,
          "matched_site": "anilist", "matched_linked_image_revision": 0,
          "matched_stale_revision": false,
          "source_conflict": false, "conflict_reasons": [],
          "...": "..."
        }
      ]
    },
    {
      "query": "999999",
      "status": "not_found",
      "ownership": "not_found",
      "matches": [],
      "related_matches": []
    }
  ],
  "source_urls": [ "..." ],
  "paths": [
    {
      "query": "copies/book-copy.cbz",
      "status": "matched",
      "ownership": "path_matched",
      "matches": [{ "id": 11, "match_kind": "copy", "matched_path": "copies/book-copy.cbz", "...": "..." }],
      "related_matches": []
    }
  ]
}
```

How `matches` vs `related_matches` preserves backward compatibility:

- If every active matching source record for the queried key on an archive is explicitly `confirmed` with a non-current role (`other_translation` or `revision_or_historical`), that archive is placed in `related_matches` rather than `matches`.
- Legacy `status` is computed strictly from `matches` and `coverage`, so querying a confirmed historical or other-translation GID returns `status: "not_found"` (or `"unknown"` when `coverage` is non-null) and `matches: []` — legacy callers never mistakenly skip downloading a new version just because an existing archive records a historical or alternate-translation source.
- V2 callers inspect `ownership`, `related_matches`, `matched_*`, and `source_records` to distinguish confirmed ownership from unverified leads, stale revisions, unresolved conflicts, and historical/other-translation links. On path lookups (`paths`), `matched_*` source fields are omitted (`None`) and `matched_path` is set instead. `source_records` carries `evidence_kinds` rather than full evidence rows to keep batch responses compact; fetch `GET /api/archives/{id}/sources` when full provenance evidence is needed.

| Condition | `status` (v1 compat) | `ownership` (v2) | `matches` / `related_matches` |
| --- | --- | --- | --- |
| `matches` empty, `coverage != null` (`scan_not_started`, `scan_in_progress`, `scan_changed`, `scan_failed`, `archive_format_failures`) | `unknown` | `unknown` | `matches: []`; `related_matches` may hold partial non-current hits |
| `matches` empty, `coverage == null`, `related_matches` non-empty | `not_found` | `non_current_only` | `matches: []`; `related_matches`: confirmed `other_translation` / `revision_or_historical` hits |
| `matches` empty, `coverage == null`, `related_matches` empty | `not_found` | `not_found` | both empty |
| All items in `matches` have `missing: true` | `missing` | `missing` | all matched archives are missing |
| `matches.len() > 1` (at least one non-missing) | `multiple` | `multiple` | multiple distinct archives match (e.g. same GID on two books) |
| Single non-missing path hit (`paths`) | `matched` | `path_matched` | single match (`match_kind`: `"primary"` or `"copy"`) |
| Single non-missing source hit with `source_conflict == true` or `matched_stale_revision == true` | `matched` | `conflict` | single match requiring review |
| Single non-missing source hit, `confirmed` + `current_version` (no conflict/stale) | `matched` | `current_confirmed` | single confirmed current-version match |
| Single non-missing source hit, `confirmed` + `repacked_same_pages` (no conflict/stale) | `matched` | `repacked_confirmed` | single confirmed same-page-set repack match |
| Single non-missing source hit, `unverified` + `current_version` (no conflict) | `matched` | `current_unverified` | single unverified primary `source_url` match |
| Single non-missing source hit, other `unverified` role (e.g. `unverified_lead`) or no matched record | `matched` | `unverified` | single unverified lead match |

### Paginated primary and copy file list

`GET /api/archives/files?after=&limit=&include_missing=`

Keyset-paginates archives by primary key (`after` defaults to `0`, `limit` defaults to `100`, range `1` to `500`, `include_missing` defaults to `false`), returning `data_version`, optional `coverage`, `total`, `next_after`, `more`, and `items` with library-relative primary `path`, `copies`, `file_size`, `mtime`, `page_count`, `quick_hash`, `content_hash`, `image_revision`, `missing`, and `rescan_required`.

### Single-page raw-byte digests (`SHA-256` and `SHA-1`)

`GET /api/archives/{id}/pages/{n}/sha256[?v=<image-version>]`

Streams the uncompressed bytes of 0-based page `n` once (with ZIP CRC32 verification and pre/post disk-identity checks, never returning raw image bytes or absolute paths) and returns both `sha256` (64 lowercase hex chars) and `sha1` (40 lowercase hex chars, useful for external cover/page hash lookups). Query parameter `v` is optional on active archives (`200` when omitted); passing `?v=` enables stale-version `409` detection on active archives and `307` redirects on merged old IDs:

```json
{ "id": 42, "page": 0, "page_count": 76, "version": "<image-version>",
  "entry_name": "001.jpg", "size": 123456, "width": 1200, "height": 1700,
  "sha256": "<64-hex>", "sha1": "<40-hex>" }
```

Errors: `404` on unknown archive ID, out-of-bounds page, or merged old ID with missing/stale `?v=` (valid `?v=` on a merged old ID with an unchanged target `image_revision` returns `307 Temporary Redirect`); `409` on stale `?v=` for an active archive or modified file on disk; `422` on a broken or CRC32-corrupt page.

### Embedded `18comic_metadata.json` preview

`GET /api/archives/{id}/metadata/18comic-preview`

Strictly read-only preview of an embedded `18comic_metadata.json` member inside a ZIP archive (capped at 1 MiB, never modifying the ZIP or SQLite). Reports `read_only: true`, `trusted_download_receipt: false`, `user_title_preserved: true`, `archive_id`, `status` (`"preview_ready"`, `"conflict"`, `"invalid"`, `"not_found"`, `"not_zip"`, or `"file_unavailable"`), `members`, `declared_size`, `oversized`, parsed `album_id`, `embedded_title`, `embedded_url`, `existing`, `to_add` (preserving user titles and existing differing `source_url`), `invalid_tags`, `conflicts`, and `missing_evidence`. Merged old archive IDs return `307 Temporary Redirect`; unknown IDs return `404`.

### Safe version-link and reading-progress preview

`POST /api/archives/version-preview`

Body: `{"source_id": 137167, "target_id": 137210, "source_image_revision": 0, "target_image_revision": 0}` (revisions optional; `400` if IDs match, `404` if missing, `409` if either ID was already merged/redirected). Compares both versions read-only across ordered per-page SHA-256 digests (LCS alignment for insertions, deletions, and reordered pages), landscape spread counts, language/translation markers, reading progress, categories, Tankoubon memberships/positions, series, tags, sources, copies, and bookmarks (`bookmarks.supported: false`). Equal page counts never imply identical page order; when both versions carry reading progress, `progress_plan.status` is `"conflict_both_have_progress"` with `proposed_target_page: null` and `requires_manual_decision: true` (never taking `max(page)` or overwriting either side). Returns `exact_copy_merge_eligible: false` for distinct versions; callers still own any approval or manual edits.

### Bounded local near-version report and review persistence

`GET /api/admin/near-versions?archive_id=&offset=&limit=&verify_pages=&include_reviewed=&classification=`

Read-only local comparison grouped strictly by existing SQLite indexes (`content_hash`, `page_fingerprint`, and `archive_source_index`), avoiding library-wide all-pairs scans. `limit` defaults to `20` (range `1` to `100`); `verify_pages=true` computes bounded on-disk page SHA-256 overlap for up to 20 returned groups. Optional `classification` (`identical_file`, `repacked_same_pages`, `different_translation`, `suspected_revision`, or `uncertain_same_source`; `400` on invalid value) filters by SQLite/index classification without disk I/O before pagination (`total`, `offset`, `limit`, `next_offset`, `more`). `include_reviewed` defaults to `false`, hiding matching groups that either have an active (non-stale) review or whose live members all belong to the same [edition group](#edition-groups), and reporting their count in `reviewed_hidden`; passing `include_reviewed=true` includes them (`reviewed_hidden: 0`). Each group reports `classification`, `signal`, `key`, `members` (including `image_revision`), `page_evidence`, `uncertainty_reasons`, `review` (`null` or `{"decision", "note", "updated_at", "stale"}`), and `edition_group_id` (`null` or the shared edition group ID when all live members are grouped together), with `read_only: true` and `auto_action: "none"`. Archives that share only title, file size, or cover are never flagged as duplicates, and no merges or deletions are performed.

`POST /api/admin/near-versions/review`

Persists a revision-bound review decision for a live near-version group (same-origin write). Body: `{"signal": "source:eh_gid", "key": "8001", "decision": "keep_both", "expected_members": [{"id": 1, "image_revision": 0}, {"id": 2, "image_revision": 0}], "note": "..."}`. `decision` must be `"keep_both"`, `"distinct_edition"`, or `"ignored"`; `note` is optional (max 500 characters, sanitized against control characters, credentials, and absolute paths). Inside one write transaction, the server re-resolves the live indexed bucket (`content_hash`, `page_fingerprint`, or `source:<kind>`): returns `404` if the bucket does not exist or has fewer than 2 members, and fails closed with `409 Conflict` (returning `live_members` and `data_version`) when the live sorted `(id, image_revision)` member set does not match `expected_members` exactly. On success returns `200 OK` with `signal`, `key`, `decision`, `note`, `updated_at`, canonical sorted `members`, and `data_version`. If any member's `image_revision` later changes (file replaced) or bucket membership changes, the stored review automatically becomes `stale: true` and no longer hides the group under `include_reviewed=false`.

`DELETE /api/admin/near-versions/review`

Clears a stored near-version review by `(signal, key)` (same-origin write). Accepts JSON body `{"signal": "...", "key": "..."}` (or query parameters `?signal=&key=` when the body is empty) and returns `200 OK` with `{"signal", "key", "deleted": true|false, "data_version"}` idempotently even if the live bucket no longer exists.

## Static files

Paths outside `/api` are served from `web_dir` (`web/build`). `/`, `/index.html`, and the SPA fallback to `index.html` for unknown non-API paths always return `Cache-Control: no-store` (ignoring `If-Modified-Since`) so upgrades do not serve stale HTML. `/_app/immutable` serves hashed static assets directly without falling back to `index.html`.
