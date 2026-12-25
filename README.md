# Shuku

English | [简体中文](README.zh-CN.md)

Shuku is a self-hosted manga and doujinshi library. Point it at your collection, search by title or tag, read in a browser or client app, and keep your page in sync across devices. It is built for personal libraries with hundreds of thousands of volumes. Serialized manga and doujinshi can live in one library, or you can run separate instances with their own metadata sources and series grouping rules.

The web interface and client apps are currently in Simplified Chinese only.

![Shuku desktop and mobile library](docs/assets/desktop-mobile-hero.webp)

## Getting started

Run Shuku with **Docker** (`linux/amd64` and `linux/arm64`), a prebuilt Linux binary tarball, or **Nix / NixOS** (`x86_64-linux` and `aarch64-linux`).

Keep your comics and Shuku's own data in separate directories. The content directory holds ZIP and CBZ archives or folders of images, and can be mounted read-only (including over NFS/SMB): Shuku only deletes an original file when you explicitly choose to delete it along with its entry. The data directory holds the SQLite database (WAL) and image cache, and must reside on a local POSIX filesystem.

### Docker

Prebuilt multi-architecture images (`linux/amd64` and `linux/arm64`) are published to GitHub Container Registry:

- Stable releases: `ghcr.io/chinrw/shuku:latest` (and versioned tags such as `v0.2.0`)
- Development builds from `main`: `ghcr.io/chinrw/shuku:nightly`

Create a `docker-compose.yml` (a copy is also in the repository root) and start the container with `docker compose up -d`:

```yaml
services:
  shuku:
    image: ghcr.io/chinrw/shuku:latest
    # To track main development builds, use: ghcr.io/chinrw/shuku:nightly
    container_name: shuku
    restart: unless-stopped
    ports:
      - "3002:3002"
    environment:
      TZ: Asia/Shanghai
    volumes:
      - /path/to/comics:/comics:ro
      - /path/to/shuku-data:/data
    # Optional: match the host UID:GID owning /path/to/shuku-data
    # user: "1000:1000"
```

Or launch directly with `docker run`:

```bash
docker run -d --name shuku --restart unless-stopped \
  -p 3002:3002 \
  -v /path/to/comics:/comics:ro \
  -v /path/to/shuku-data:/data \
  ghcr.io/chinrw/shuku:latest
```

Open [http://localhost:3002](http://localhost:3002). Shuku scans `/comics` in the background automatically on startup. See [Docker deployment](docs/server.md#docker) for building the image locally, running `token` / `scan` / `shuku-migrate-lrr` commands, and passing `/dev/dri` for optional GPU 2x upscaling.

### Prebuilt binaries and clients

Stable builds are published on [GitHub Releases](https://github.com/chinrw/shuku/releases) and development builds under [nightly releases](https://github.com/chinrw/shuku/releases/tag/nightly), both with a `SHA256SUMS` file:

- Server (Linux x86_64 static binaries and web interface): [nightly tarball](https://github.com/chinrw/shuku/releases/download/nightly/shuku-nightly-x86_64-linux.tar.gz)
- Clients: [Android APK](https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk) · [Windows installer](https://github.com/chinrw/shuku/releases/download/nightly/shuku-windows-x86_64.setup.exe) · [macOS universal DMG](https://github.com/chinrw/shuku/releases/download/nightly/shuku-macos-universal.dmg)
- Releases do not include a Linux desktop installer. On Linux, open Shuku in a browser or build the desktop client from source with `nix develop .#app`.

### Nix and NixOS

With Nix, you can build the server binaries and web interface together in one step:

```bash
nix build .#default
./result/bin/shuku --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

To run directly from a source checkout, build the web interface first, then run the server. Running `scan` beforehand is optional; starting the server also runs a background scan automatically:

```bash
(cd web && nix develop -c pnpm install && nix develop -c pnpm build)

nix develop -c cargo run -p shuku-server --bin shuku -- scan \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data

nix develop -c cargo run -p shuku-server --bin shuku -- \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

Open [http://localhost:3002](http://localhost:3002) on the server machine. By default, Shuku listens on `0.0.0.0:3002` and serves the web interface from `web/build` (the Nix package bundles the web interface automatically). On NixOS, `services.shuku.instances.<name>` runs a separate systemd service for each library; see the [NixOS module guide](docs/nixos.md).

## Finding and reading books

- Combine title and tag searches with page-count, reading-status, and saved-tag filters, and browse similar books ranked by shared tags. In a library of 300,000 books, the first page of results typically returns in a few milliseconds.
- Organize books into static categories, or save any search query directly as a dynamic category (dynamic shelf). Dynamic categories imported from LANraragi work the same way.
- Group multi-volume and multi-chapter works into series from folder paths, filenames, or `ComicInfo.xml`. The library collapses each series into a single card, recent reads group by series, and the reader offers the next volume or chapter when you finish one.
- Read on a phone, tablet, or computer in page-by-page (right-to-left or left-to-right, two pages side by side in landscape) or vertical scroll mode. Shuku detects webtoons automatically, splits wide spreads in portrait view, and includes multiple light and dark themes.
- Optionally enable on-demand local 2x GPU upscaling for low-resolution scans without modifying source files. Outputs preserve color ICC profiles and lock B&W manga pages to pure grayscale, with configurable reader lookahead prefetch and an automatic LRU disk cache cap. Neither Shuku nor the upscaler downloads models at runtime; see the [server guide](docs/server.md#on-demand-local-2x-upscaling) for model setup and non-Nix deployment.
- Sync reading progress across devices in real time. Open library pages update when another device turns a page or marks a book finished, and an older position sent later from an offline device will not overwrite a newer one.
- Install the web interface as a PWA over HTTPS (for example via `tailscale serve`) to cache viewed pages, thumbnails, and library responses for offline reading.
- Save and switch between multiple servers using the Windows, macOS, Android, and source-built Linux clients. Clients check for signed in-app updates on either the Stable or Nightly channel, and the Android app downloads full volumes for offline reading even after restarting. See the [client guide](docs/clients.md).

### Interface and 2x upscaling preview

| Light & Dark Themes (Catppuccin Latte / Mocha) | Desktop Library (Catppuccin Mocha) |
| :---: | :---: |
| ![Light and dark theme comparison](docs/assets/theme-split.webp) | ![Desktop dark library view](docs/assets/library-dark.webp) |

| Reader & 2x Upscale Controls | Admin Console Overview |
| :---: | :---: |
| ![Reader with 2x upscaling settings](docs/assets/reader-upscale.webp) | ![Admin console overview](docs/assets/admin-console.webp) |

![Authentic 2x local GPU upscaling comparison](docs/assets/upscale-compare.webp)

*All showcase covers and pages above use original illustrations; the 2x comparison shows genuine `realesrgan-ncnn-vulkan` (`realesr-animevideov3` + `L8` grayscale) output on a `560×840` JPEG scan.*

## Library maintenance and API

Shuku watches the content directory for changes by default and supports scheduled scans for network mounts that do not report filesystem events. During a scan, it records each book's page list and image dimensions (JPEG, PNG, GIF, WebP, AVIF, JXL, and BMP), so reading a page takes one seek read and large images can be resized to fit the screen before sending them to the browser. Supported archive formats are ZIP, CBZ, and folders of images; 7z, RAR, tar, and PDF are not supported.

The admin console at `/admin` shows library status, scan issues, logs, and task controls. Missing files keep their entries and appear in the issues list until you remove them. You can edit titles, summaries, sources, and tags on single books or in bulk, review and merge byte-identical duplicate copies, or check for page-level duplicates before import via `POST /api/archives/check-duplicate` without uploading files.

Per-device tokens are optional for the web interface and HTTP API, allowing external tools or agents to search the library, inspect and audit sources, edit metadata, manage categories, and review fetched metadata candidates over standard HTTP endpoints.

## Metadata and LANraragi migration

Built-in metadata sources are off by default and configured in `/admin`, including filename parsing, `ComicInfo.xml`, Bangumi, and AniList. Online sources can place results in a candidate review queue so a person or an external agent can edit, translate, and approve changes before writing them to the library.

Shuku began as a replacement for LANraragi (LRR). The `shuku-migrate-lrr` tool imports titles, tags, descriptions, dates added, sources, categories, Tankoubon groupings, and reading progress from LRR's Redis database. You can repeat the import before or after scanning, and both servers can read the same content directory while you check the new library. See the [migration instructions](docs/server.md#migrating-from-lanraragi).

Shuku does not implement LRR's HTTP API, run its Perl plugins, or preserve its archive IDs.

## Documentation

| Document | Covers |
| --- | --- |
| [Server guide](docs/server.md) | CLI options, scan and series rules, device tokens, HTTPS/PWA, metadata, LRR migration, release bundles |
| [HTTP API](docs/api.md) | REST endpoints, search syntax, preflight duplicate check, source auditing, real-time reading sync |
| [NixOS module](docs/nixos.md) | Flake outputs, multi-instance service options, declarative console settings, package and VM checks |
| [Desktop and Android clients](docs/clients.md) | Installers, in-app updates, server switching, Android offline shelf, building from source |
| [Development guide](AGENTS.md) | Contributor conventions, threat model, test commands, and links to internal docs ([design](docs/design.md), [storage](docs/storage.md), [web](docs/web.md), [invariants](docs/invariants.md)) |

## License

[MIT](LICENSE)
