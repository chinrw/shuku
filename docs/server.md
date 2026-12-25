# Server guide

English | [简体中文](zh-CN/server.md)

Shuku scans local ZIP comic archives and loose-image folders, and serves search, image, and reading-progress APIs. Running from source requires Nix, an existing content directory, and a separate data directory. Built web assets are read from `web/build` by default; the API works even if the web client has not been built.

## First scan

From the repository root:

```bash
nix develop -c cargo run -p shuku-server --bin shuku -- scan \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

Shuku does not modify or repack files in the content directory. It deletes source files only when you explicitly delete a book with its file from the detail page. Mounting the content directory read-only (including over NFS/SMB) works safely, and the web client hides file deletion in that case. The data directory is created automatically if it does not exist, must not equal or overlap the content directory, and **must reside on a local POSIX filesystem** (local disk/SSD/NVMe): SQLite WAL (`shuku.sqlite-wal` / `shuku.sqlite-shm`) and 2 GiB `mmap_size` rely on local POSIX locking and shared memory and risk `SQLITE_IOERR` or silent database corruption on NFS/SMB. The database lives at `shuku.sqlite`, resized image variants live under `cache/images/`, and optional 2x upscaled pages live under `cache/upscale/` (alongside `cache/mesa/` for Vulkan shader caching when GPU upscaling is enabled).

Scanning walks regular files recursively without following symlinks and recognizes three kinds of books: `.zip` and `.cbz` archives, files with an image extension whose leading bytes match ZIP magic, and subdirectories that directly contain image files (7z, RAR, and PDF are planned for later). Other files are not read; they are counted as skipped files and do not appear on the issues page.

A subdirectory that directly contains images counts as one book (LANraragi skips loose images). Its pages are sorted by filename in natural order, subdirectories are scanned separately, and its title is the folder name. Images whose filenames start with `.` are always skipped inside folder books. Folder size is the sum of its image sizes, and change detection hashes the folder's own modification time together with every page's filename, size, and nanosecond modification time, so renaming, swapping, adding, or removing pages is detected. A ZIP renamed to an image extension is scanned as its own archive rather than as a folder page. The folder quick hash combines each page's filename, size, and first/last 64 KiB, so moving or renaming a folder keeps the original record. Images placed directly at the root of the content directory do not form a book.

Existing entries inside hidden directories skipped by settings are left untouched rather than marked missing. Files with a ZIP extension that are not valid ZIPs, corrupt archives, and unreadable directories or files are recorded as failures or unreadable items without stopping the rest of the scan. A valid ZIP with unreadable dimensions on individual pages is still imported; broken pages are logged and listed on the admin issues page. Existing entries inside unreadable subdirectories stay intact and are not marked missing. If any file fails to scan, `scan` exits with a non-zero status.

## Starting the server

```bash
nix develop -c cargo run -p shuku-server --bin shuku -- \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

The server listens on `0.0.0.0:3002` by default. At startup it builds the in-memory index from SQLite, starts listening, and runs a background scan. The startup log reports `count` (indexed archives), `read_ms` (SQLite read time), and `elapsed_ms` (total read and index build time). When the background scan finishes, it swaps in a new snapshot while in-flight requests finish on the previous one.

All CLI flags have environment variable equivalents, with CLI flags taking precedence. All flags are global and can be placed before or after `scan` or `token`:

| Flag | Environment variable | Default |
| --- | --- | --- |
| `--content-dir` | `SHUKU_CONTENT_DIR` | Required for serving and `scan`; unused by `token` |
| `--data-dir` | `SHUKU_DATA_DIR` | Required |
| `--web-dir` | `SHUKU_WEB_DIR` | `web/build` |
| `--listen` | `SHUKU_LISTEN` | `0.0.0.0:3002` |
| `--settings` | `SHUKU_SETTINGS` | None |
| `--upscale-bin` | `SHUKU_UPSCALE_BIN` | None (GPU 2x upscaler executable, e.g. `realesrgan-ncnn-vulkan`; setting this or `--upscale-cpu-bin` enables on-demand 2x upscaling) |
| `--upscale-cpu-bin` | `SHUKU_UPSCALE_CPU_BIN` | None (native CPU 2x upscaler executable, e.g. `shuku-upscale-cpu`; works standalone or in a hybrid GPU+CPU pool) |
| `--upscale-mode` | `SHUKU_UPSCALE_MODE` | None (`gpu`, `cpu`, or `hybrid`; applied after `--settings`, overrides `server.upscale_mode` in `--settings`, and persists into SQLite; omitted preserves the saved/file mode) |
| `--upscale-gpu` | `SHUKU_UPSCALE_GPU` | `0` (non-negative Vulkan GPU index) |
| `--upscale-tile` | `SHUKU_UPSCALE_TILE` | `512` (GPU tile size, range `64`–`512`; capped at `512` to prevent iGPU compute timeouts) |
| `--upscale-cpu-tile` | `SHUKU_UPSCALE_CPU_TILE` | `96` (CPU tile size, range `64`–`512`; default `96` fits in L3 cache and avoids starving iGPU memory bandwidth) |
| `--upscale-cpu-threads` | `SHUKU_UPSCALE_CPU_THREADS` | `4` (CPU inference threads, range `1`–`64`) |
| `--upscale-max-edge` | `SHUKU_UPSCALE_MAX_EDGE` | `1600` (range `256`–`8192`; pages exceeding this edge skip upscaling) |
| `--upscale-model` | `SHUKU_UPSCALE_MODEL` | `realesr-animevideov3` (ASCII letters, digits, `-`, `_`, `.`; no leading `-` or `..`) |
| `--upscale-models-dir` | `SHUKU_UPSCALE_MODELS_DIR` | None (optional directory containing custom NCNN `.param`/`.bin` model weights) |

`--settings` points to a JSON file whose fields are applied and persisted into SQLite on startup. Omitted fields keep their existing values from the admin console. The format matches the admin settings API:

```json
{
  "scan": { "series_from_top_dir": true, "extra_skip": ["@eaDir"] },
  "server": { "name": "Manga", "allowed_hosts": ["nas.example.ts.net"] }
}
```

`scan` accepts `watch`, `scan_hidden`, `scan_interval_hours`, `extra_skip`, and `series_from_top_dir`. `server` accepts `name`, `detect_webtoons`, `allowed_hosts`, `upscale_cache_max_mb`, and `upscale_mode` (`"gpu"`, `"cpu"`, or `"hybrid"`). Unknown keys, out-of-range values, or an `upscale_mode` whose backend is not configured on an upscale-enabled server stop the server from starting (matching admin console validation). `--settings` runs before explicit CLI `--upscale-mode` / `SHUKU_UPSCALE_MODE`, so a CLI flag overrides the file and persists into SQLite. You can still change these settings in the admin console at runtime, and the next restart reapplies the values written in the file. The NixOS module uses `--settings` for declarative configuration; see [nixos.md](nixos.md).

By default, the web client and `/api` do not require a token. To require tokens, create a device token in the admin settings page, sign in on that device, and turn on "Require token for web". If no device can sign in, create one on the server and paste it into `/login`:

```bash
shuku --data-dir /path/to/shuku-data token create "Living room iPad"
shuku --data-dir /path/to/shuku-data token list
shuku --data-dir /path/to/shuku-data token revoke 1
```

Token commands read and write SQLite directly without loading the library snapshot; they do not need `--content-dir` and only need `--data-dir` (or `SHUKU_DATA_DIR`). They work while the server is running and take effect immediately.

External scripts and agents access the library over the HTTP API under `http://<host>:3002/api`; see [api.md](api.md) for the endpoints. When token authentication is enabled, create a device token in the admin console and pass it in the `Authorization` header:

```bash
curl -H "Authorization: Bearer shuku_…" http://nas:3002/api/admin/sources/review
```

### Deployment model and guardrails

- **Private-network assumption**: Shuku is built for a single user or personal library on trusted private networks (`localhost`, LAN, or private VPNs such as Tailscale), not multi-tenant public hosting.
- **Host & same-origin checks**: The server accepts requests only when the `Host` header is an IP address, `localhost`, `*.localhost`, or a single-label hostname with no dots (such as `nas:3002`). Other hostnames return `421` to prevent DNS rebinding when authentication is off. To access Shuku via a dotted hostname (Tailscale MagicDNS, `.local`, or a custom domain), open the admin console via IP first and add the hostname under "Allowed hosts". Mutating API, admin, and auth routes also enforce a `same_origin` check (`Sec-Fetch-Site` + `Origin` vs `Host`); progress updates (`PUT /progress`, `PUT /finished`) and read-only JSON `POST` lookups remain outside `same_origin` and rely on `Host` validation, CORS preflight, and emitting `Access-Control-Allow-Origin` only on `GET /api/info`.
- **Chinese-only diagnostic strings**: Server CLI `--help`, tracing logs, and human-readable JSON `error`, metadata `paused`, and source-review `diff.changes` strings are intentionally hardcoded in Simplified Chinese. Scripts and agents should branch on HTTP status codes and structured JSON enum fields rather than parsing prose messages.
- **Memory planning**: Full snapshot rebuilds temporarily keep both old and new `ArcSwap` snapshots alive (~2× steady-state RSS; e.g., ~420+ MiB peak at 300,000 books). See [storage.md](storage.md#memory-envelope-and-single-node-sqlite-boundaries) for RAM and SQLite sizing guidance.

Relative paths are resolved against the process working directory. Press Ctrl-C to stop the HTTP server.

## Home screen and offline reading

The web client can be installed as a PWA and caches pages you have read so you can open the library and read offline. Browsers enable offline caching only over HTTPS; plain `http://` on a LAN supports adding a shortcut to the home screen without offline caching. The simplest way to add HTTPS is to listen on localhost and forward through `tailscale serve`:

```bash
shuku --content-dir … --data-dir … --web-dir web/build --listen 127.0.0.1:3002
tailscale serve --bg 3002
```

Add the machine's `*.ts.net` hostname to "Allowed hosts" in the admin settings page. On iOS and iPadOS, open the URL in Safari and choose "Add to Home Screen" from the share menu. On Android, open it in Chrome and choose "Install app".

Offline storage uses four bounded caches, evicting oldest entries first when full:

- Web client assets, replaced as a new version on upgrade.
- Page variants viewed in the reader (including upscaled images), capped at one quarter of the browser's site quota and at most 1 GiB. Single images larger than one quarter of the budget are not stored.
- Covers and page thumbnails, capped at 200 MiB.
- Library, series, detail, and page-list API responses, capped at 30 MiB. Online requests always fetch fresh data and fall back to cached responses only when unreachable.

Image URLs carry an opaque version parameter, and rescanning a changed archive issues a new URL. When token authentication is enabled, signing out or receiving a `401` clears cached API responses and images on that device. Reading progress reports fail offline and show an error in the reader without automatic replay on reconnect; admin pages, tag edits, and other write operations require connectivity.

## Content changes and caching

Scanning detects file changes by path, modification time, and size. New files take their initial title from the filename without extension, set `date_added` from the file modification time (clamped to scan time if in the future), and start marked as new. Existing archives keep manual metadata and reading progress.

Normal scanning computes only the quick hash (file size plus first and last 64 KiB) for new books; full-file reads happen only when verifying a move or copy change. After startup and after each scan finishes, a background task processes archives missing `content_hash` and computes both the full-file BLAKE3 hash and the pre-import page fingerprint in a single pass. On Unix, ZIP files with at least 4 pages and 256 KiB of compressed page data hash pages across up to 8 threads alongside the full-file BLAKE3 calculation. If a ZIP entry is corrupt, the task falls back to recording only the full-file BLAKE3 so duplicate detection still works. Results commit through the write queue, so stopping with Ctrl-C keeps finished work and resumes on the next startup. Standalone `shuku scan` does not run background hashing.

Once hashing finishes, the task automatically groups exact duplicate ZIP copies and then backfills page fingerprints for older archives that already have `content_hash` but still lack a page signature (used by the pre-import duplicate check in [api.md](api.md)). Backfill runs in 32-archive parallel batches via `rayon` without blocking HTTP requests, and skips archives whose pages cannot be read cleanly so the next hash run can retry them. Any content change clears both `content_hash` and the old page signature.

Directories and files starting with `.` are skipped by default because download tools often leave restricted temporary directories around. You can enable scanning hidden entries in admin settings, and configure "Extra skip" patterns (comma-separated, `*` wildcard, such as `@eaDir, *.part`). Already-imported books inside skipped locations stay untouched and are not marked missing.

Only the startup CLI options (`--content-dir`, `--data-dir`, `--web-dir`, `--listen`, `--settings`, and optional `--upscale-*` flags) are configured on the command line or via environment variables. All other settings live in the database `setting` table, take effect immediately across devices, and can also be overridden at startup through `--settings`: file watcher (`watch`), hidden-entry scanning (`scan_hidden`), extra skip patterns (`extra_skip`), scheduled scan interval (`scan_interval_hours`, measured from the end of the previous scan, 0 by default as a fallback to file watching; startup always scans once), top-level directory series mode (`series_from_top_dir`, see [Series and volumes](#series-and-volumes)), library display name (`name`), automatic webtoon detection (`detect_webtoons`), allowed hosts (`allowed_hosts`), upscale cache disk cap (`upscale_cache_max_mb`, default 2048 MiB, `0` = unlimited), and upscale compute mode (`upscale_mode`: `gpu`, `cpu`, or `hybrid`).

When a scan confirms a file is gone, the book is hidden from search, recent reads, series, and recommendations. Existing URLs still show its detail page, progress, and categories, and you can delete the record from "Issues -> Missing files" in the admin console. Putting the file back or moving it elsewhere inside the content directory restores the original ID on the next scan via quick hash (and full BLAKE3 when already hashed). If the content root becomes empty on an existing library, scanning aborts with an error and preserves prior state so an unmounted network share does not hide the library.

When a newly scanned ZIP finishes background hashing and matches an earlier ZIP byte-for-byte, it shares the earlier archive ID. Detail views, the reader, and file downloads immediately use whichever copy is present without waiting for another scan. Books that already had separate IDs before upgrade are not merged automatically; inspect them under "Issues -> Duplicate files" and choose which ID to keep. Merging takes the union of tags and categories, keeps the latest progress, preserves `finished` if either entry was finished, and keeps the chosen record's title. All source files stay on disk, and deleting with files from the detail page asks which path to remove. Matching titles, page counts, or repacked archives never trigger automatic merging.

While running, the server watches the content directory (using `inotify` on Linux). After files are added, modified, removed, or moved, it waits for 10 seconds of quiet before running a full scan and hash pass; under continuous events (such as copying a large batch), it scans at most 2 minutes after the first event. Unchanged files only compare size and mtime during the scan. Read/open events do not trigger scans, and when hidden entries are skipped, hidden directories are neither watched nor scanned. Directories are watched individually, and newly created or moved directories are added before the next scan; directories that cannot be watched (such as unreadable ones) log a warning while the rest continue normally. If a scan is already running, the watcher waits for it to finish before starting another. If the watcher cannot initialize (for example `inotify` watch exhaustion or a network filesystem without `inotify`), the server logs a warning and keeps running, relying on manual scans, scheduled scans, or restarts. Watching can be toggled live via "Auto-scan new files" in admin scan settings.

Running standalone `shuku scan` while the HTTP server is running updates SQLite only and does not notify the running server process; restart the server or call `POST /api/admin/refresh` afterward.

Clients should use image URLs returned by [api.md](api.md) as-is. Image requests require `v` (`400` if missing, `404` on version mismatch). If a file changed on disk before being rescanned, the server returns `409` instead of caching new bytes under an old URL. `w` accepts only `720`, `1080`, `1440`, or `2160`; images no wider than `w` and animated images (GIF, APNG, animated WebP) are returned as original bytes. Images above 64 megapixels are not resized and return `422`. Thumbnails are always JPEG at quality 85, and small covers are not upscaled.

Same-second equal-length overwrites of a ZIP also return `409` on image requests. Legacy ZIP records without a high-resolution file stamp verify their quick hash on image read and schedule a rescan on mismatch so upgrades do not have to re-read the entire library.

JPEG, PNG, GIF, WebP, AVIF, JXL, and BMP can all be served as originals and transcoded to JPEG variants. AVIF and JXL use Rust decoders; NASM in the Nix dev shell compiles x86 assembly for the AVIF decoder without needing system image libraries.

### On-demand local 2x upscaling

Local 2x upscaling is enabled whenever `--upscale-bin` (GPU) and/or `--upscale-cpu-bin` (CPU) is configured, without ever modifying source archives. For pipeline architecture, color/grayscale encoding, and EMA worker selection details, see [design.md](design.md#on-demand-local-2x-upscaling); for `?upscale=1` parameters and `X-Shuku-Upscaled` / `Server-Timing` headers, see [api.md](api.md#images).

- **Worker modes & runtime switching**: `upscale_mode` (`gpu`, `cpu`, or `hybrid` — GPU + CPU pulling pages in parallel) switches live in the admin console or via `--settings` / `--upscale-mode`. GPU jobs invoke `<upscale-bin> -n <model> -s 2 -t <tile> -j 1:1:2 -g <gpu> -f png` (adding `-z 2` for `upscayl*` binaries, retrying once with `-t 256` on timeout/Vulkan errors when `tile > 256`); CPU jobs invoke `<upscale-cpu-bin> -n <model> -m <models_dir> -s 2 -t <cpu_tile> -j <cpu_threads> -f png` with `GOMP_SPINCOUNT=5000`.
- **Disk cache & cleanup**: Verified outputs are stored as quality-92 JPEG under `<data_dir>/cache/upscale/` (temporary files under `.tmp/` are cleaned automatically via RAII). A debounced background LRU task evicts oldest-accessed `.jpg` files down to 90% whenever size exceeds `upscale_cache_max_mb` (default `2048` MiB; `0` disables). `DELETE /api/admin/cache` clears both `cache/images/` and `cache/upscale/`.

Neither Shuku nor external NCNN upscalers (`realesrgan-ncnn-vulkan`, `upscayl-bin`) download model weights at runtime:

- **Built-in default model (zero extra download)**: Both the Nixpkgs `realesrgan-ncnn-vulkan` package and official GitHub release archives already bundle `models/realesr-animevideov3-x2.{param,bin}`. Passing `--upscale-bin /path/to/realesrgan-ncnn-vulkan` works immediately with the default `--upscale-model realesr-animevideov3`.
- **CPU only**: The Nix `shuku-upscale-cpu` package includes the default 2x model. Pass `--upscale-cpu-bin /path/to/bin/shuku-upscale-cpu` to Shuku. For other installations, specify `--upscale-models-dir` if the models are not in `models/` beside the executable or `../share/models/`. In a hybrid setup, Shuku checks the GPU package before the CPU package. An explicit directory takes precedence.
- **Custom 2x models**: The CPU companion checks each tile before cropping. A 3x or 4x model triggers a fallback to the ordinary page instead of caching a cropped image. To use a community NCNN model (such as `2x_AniScale2S_Compact` or `2x_Ani4Kv2_G6i2_Compact`), place the `.param` and `.bin` files in a local directory and pass `--upscale-models-dir /path/to/models --upscale-model <model-name>`.

To deploy upscaling outside NixOS (using the static Linux release tarball on Debian, Ubuntu, Arch, or containers):

1. Install Vulkan userspace drivers (for example `mesa-vulkan-drivers` for AMD/Intel GPUs, or the NVIDIA driver) and ensure the user running `shuku` can read and write `/dev/dri/renderD128` (typically via membership in the `render` or `video` group).
2. Download and unpack `realesrgan-ncnn-vulkan` (keep its bundled `models/` directory next to the binary) or install it from your distribution's package manager.
3. Start `shuku` with `--upscale-bin` (or `SHUKU_UPSCALE_BIN`); set `MESA_SHADER_CACHE_DIR` inside `<data_dir>` if running under a hardened systemd unit:

```bash
MESA_SHADER_CACHE_DIR=/path/to/shuku-data/cache/mesa \
./shuku \
  --content-dir /path/to/comics \
  --data-dir /path/to/shuku-data \
  --upscale-bin /opt/realesrgan/realesrgan-ncnn-vulkan \
  --upscale-tile 512 \
  --upscale-max-edge 1600
```

In Docker or Podman, forward the DRM render node with `--device /dev/dri/renderD128:/dev/dri/renderD128` and mount the upscaler binary and models directory. Without `--upscale-bin`, the static Linux `shuku` binary has no Vulkan or model requirements at all.

Search `limit` is 1 to 200 (`400` outside that range). Unknown `/api` paths return JSON `404`; only paths outside `/api` fall back to `index.html`.

## Series and volumes

Multi-volume or multi-chapter works store each entry as its own book, and scanning groups them into a series by path. The library collapses each series to one card by default; opening it shows the series page listing all members, and finishing an entry in the reader prompts to open the next one.

Scanning recognizes these layouts:

- One folder per work, where each entry name is only a volume label, such as `Boarding School Juliet/VOL_1/` (loose-image folder), `Work/第01卷.zip`, or `Work/v03.cbz`. The series name comes from the parent folder, and the title becomes `<series> 第1卷` so searching the work name matches every volume. Names with only numbers or no unit (`Work/01.zip`, `Work/第01.zip`, chapter folders like `Freezing/032/`, or ranges like `001-005/`) are ambiguous between volumes and chapters; their title becomes `<series> <name>` and ranges sort by their starting number.
- Chapter names such as `第01話`, `第10.2话`, `第3回`, `12話`, and `Ch.5` also join the parent folder's series with title `<series> <original name>`. Fractional chapter numbers sort in order (`第10話`, `第10.2話`, `第11話`). `第N話` allows any trailing text (`第26話_試看`, `第5話 Title`), while `12話` and `Ch.5` require a space, underscore, or bracket before trailing text.
- Extras such as `番外`, `番外1`, `番外篇 2`, `特典`, `附录`, `外传`, `特别篇`, `Extra`, and `Omake` join the parent folder's series after main entries, ordered by their own number (unnumbered first). Extras are grouped only when the folder already has at least one main entry, so an author folder containing only `番外.zip` and `外传.zip` is not turned into a series until a main entry arrives.
- Filenames containing both work name and volume label, such as `Work 第1卷.zip`, `Berserk v01.cbz`, or `Work Vol.2.zip`. Entries in the same folder sharing the prefix before the volume number form one series with their original titles kept.

When building the in-memory snapshot, Shuku reuses the same numbering parser across all visible members of a series (checking the path leaf first, then the title with the series prefix stripped) to determine the display unit: "volume" when all non-extra members are explicit volumes, "chapter" when all non-extra members are explicit chapters, and neutral (`null`) whenever bare numbers, unnumbered items, or mixed volumes and chapters appear. Existing libraries pick this up automatically on upgrade without rescanning.

Volume labels must appear at the end of the name. Mid-name markers like `(コミックグレープ Vol.67) [無修正]` do not match, nor does a single-digit `v` attached directly to preceding text like `[Group]v2` (usually version 2). Files directly in the content root are not grouped. A series with only one book is not shown as a series until a second entry is scanned.

Regular manga libraries often use one top-level folder per work with irregular inner names (`VOL_01`, `044-044`, `第29.5話`, `番外1`, `EPUB`). Enable "Top-level directory as series" (`series_from_top_dir`) under scan settings in the admin console: every top-level folder becomes one series and includes all books nested inside it. Entries matching volume, chapter, or extra rules sort and retitle as above; unnumbered entries sort last in import order and prepend the work name if not already present. A top-level folder that directly contains images stays a single book, and files at the content root are not grouped. Grouping keys off the top-level folder path, so existing flat work folders keep the same series ID before and after toggling the setting. Do not enable this on doujinshi libraries whose top-level folders are grouped by month or artist. Changes apply from the next scan onward without regrouping existing series.

Before every scan completes, ungrouped existing books are evaluated with the same rules so pre-series libraries group on their first scan after upgrade. Titles are updated only if they still equal the filename; manually edited or LANraragi-imported titles are left alone.

When ComicInfo parsing is enabled, new books whose `ComicInfo.xml` defines `Series` and `Number` (falling back to `Volume`) group by series name regardless of folder, sort by that number, and keep their own titles. If the folder was already grouped by path before ComicInfo was enabled, new volumes follow the existing series. Books imported from LANraragi ignore ComicInfo for grouping and use path rules only. Moving an entire series folder keeps its original series via fingerprint matching, and new entries added to the new location join that series once every member has moved (partial moves or scattered folders keep the old key, and moving into a folder that already belongs to another series does not auto-merge them).

## Migrating from LANraragi

The migration tool imports LANraragi titles, tags, summaries, `date_added`, sources, categories, Tankoubon collections, and reading progress into Shuku. It is idempotent and can be re-run at any time, overwriting Shuku metadata with LANraragi's current state. It works before or after scanning: files already scanned are updated directly, and unscanned paths are staged and applied automatically when `shuku` scans them. You can also run it while the server is up; to make changes on already-scanned archives appear in search right away, call `POST /api/admin/refresh` (or wait for the next scan rebuild, or restart the server).

```bash
nix develop -c cargo run -p shuku-migrate-lrr -- \
  --redis redis://127.0.0.1:6379/0 \
  --lrr-content-dir /path/seen/by/lrr \
  --data-dir /path/to/shuku-data
```

`--redis` is the LANraragi Redis URL with the database number in the path (defaults to `redis://127.0.0.1:6379/0`). `--lrr-content-dir` is the content root recorded inside LANraragi so absolute paths can be stripped to relative paths; it does not have to match Shuku's `--content-dir`. `--data-dir` also reads `SHUKU_DATA_DIR`. Records outside `--lrr-content-dir` are skipped and listed in the output. Archives without a `date_added` tag in LANraragi fall back to the modification time of the matched file (even when matched via a copy path), and the summary reports how many fell back. Standalone records with imported LANraragi metadata are never auto-merged into another archive so manual titles and metadata are not lost.

## Metadata

The "Metadata" card in admin settings replaces LANraragi's metadata plugins with built-in filename parsing, `ComicInfo.xml`, Bangumi, and AniList providers (plus additional optional sources). All sources are off by default. Enabling "Auto-run on new books" applies only to newly scanned books and leaves LANraragi-imported books untouched; any single book can be run manually from "Fetch metadata" on its detail page. See the metadata section of [api.md](api.md) for routes and fields.

Provider credentials configured in the settings card are stored in SQLite inside the data directory and are never returned by the API. Outbound metadata requests honor `HTTPS_PROXY` and standard proxy environment variables.

Running separate instances for doujinshi and regular manga works well: start the same `shuku` binary with distinct content directories, data directories, and ports. Settings live in each instance's SQLite database, so each library can configure its own metadata sources and series grouping rules. Search, categories, and reading progress stay separate per instance.

Importing LANraragi data or merging copies does not attach automatic metadata jobs to an archive with LANraragi identity; jobs explicitly queued through the API are preserved. Legacy queues upgraded from schema 17 did not track job origin, so if a LANraragi archive already has such a queued job, its fetched result is saved as a candidate rather than overwriting the archive directly.

Online sources can be configured to save results for review instead of writing directly. Users or agents then read, edit (for example translating AniList English tags into Chinese), and approve candidates via `/api/metadata/candidates`. Existing books can be queued in bulk with `POST /api/metadata/queue`.

## Docker

Multi-architecture images (`linux/amd64` and `linux/arm64`) are published to `ghcr.io/chinrw/shuku`:

- `ghcr.io/chinrw/shuku:latest`, `:vX.Y.Z`, and `:vX.Y` on formal `vX.Y.Z` tag releases.
- `ghcr.io/chinrw/shuku:nightly` on server, web, or Dockerfile pushes to `main`.

The image bundles `/usr/local/bin/shuku`, `/usr/local/bin/shuku-migrate-lrr`, and the built web client at `/usr/local/share/shuku/web`, with default environment variables `SHUKU_CONTENT_DIR=/comics`, `SHUKU_DATA_DIR=/data`, `SHUKU_WEB_DIR=/usr/local/share/shuku/web`, and `SHUKU_LISTEN=0.0.0.0:3002`.

```yaml
services:
  shuku:
    image: ghcr.io/chinrw/shuku:latest
    container_name: shuku
    restart: unless-stopped
    ports:
      - "3002:3002"
    environment:
      TZ: Asia/Shanghai
    volumes:
      - /path/to/comics:/comics:ro
      - /path/to/shuku-data:/data
    # user: "1000:1000"
```

- **Local builds**: run `docker build -t shuku .` from a checkout (or replace `image:` with `build: .` in `docker-compose.yml`).
- **Non-root execution**: set `user: "<uid>:<gid>"` (or `--user`) matching the host directory owner of `/path/to/shuku-data`; `/comics` only needs read permissions.
- **CLI subcommands**: because `ENTRYPOINT` is `shuku`, run commands against the container directly, for example `docker exec shuku shuku token create phone` or `docker exec shuku shuku scan`. To run the LANraragi importer against a container volume, override the entrypoint:

```bash
docker run --rm --network host \
  -v /path/to/shuku-data:/data \
  --entrypoint shuku-migrate-lrr \
  ghcr.io/chinrw/shuku:latest \
  --redis redis://127.0.0.1:6379/0 \
  --lrr-content-dir /content \
  --data-dir /data
```

- **Declarative settings**: for a declarative settings JSON file, mount it read-only (e.g., `/path/to/settings.json:/settings.json:ro`) and set `SHUKU_SETTINGS=/settings.json`.
- **Optional 2x GPU upscaling**: the base image stays minimal without Vulkan drivers or upscaler binaries. To enable GPU upscaling in Docker, derive a small image installing `mesa-vulkan-drivers` (or your GPU's Vulkan userspace) and `realesrgan-ncnn-vulkan` (with its `models/` directory), pass `devices: ["/dev/dri:/dev/dri"]` (and `group_add` for the host `render`/`video` group if running non-root), and set `SHUKU_UPSCALE_BIN` and `MESA_SHADER_CACHE_DIR=/data/cache/mesa`.

## Release archives

The [Linux x86_64 Nightly server archive](https://github.com/chinrw/shuku/releases/download/nightly/shuku-nightly-x86_64-linux.tar.gz) uses the same packaging as stable releases. Nightly updates after a successful `Clients` workflow run on `main`, and can also be triggered manually via `Clients` for server-only changes. Checksums are published in `SHA256SUMS` on the same release.

Pushing a `vX.Y.Z` tag (for example `git tag v0.1.0 && git push origin v0.1.0`) triggers GitHub Actions to publish `shuku-<tag>-x86_64-linux.tar.gz`, `SHA256SUMS`, the multi-arch `ghcr.io/chinrw/shuku` Docker image, and the desktop and Android client installers (see [clients.md](clients.md)) on the repository Releases page. Each server tarball contains statically linked (musl) `shuku` and `shuku-migrate-lrr` binaries with no system library dependencies (they also run directly on NixOS) and the built web client in `web/build`.

Run `./shuku` from the unpacked directory so the default `--web-dir web/build` resolves, or pass `--web-dir` explicitly when starting from another working directory. All other flags match the sections above.
