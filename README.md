# Shuku

English | [简体中文](README.zh-CN.md)

Shuku is a self-hosted library for manga and doujinshi. Point it at your collection, search by title or tag, and read in your browser. Shuku remembers your page when you switch devices. It is designed for personal collections with hundreds of thousands of volumes.

## Getting started

Run Shuku on Linux using the [nightly x86_64 server bundle](https://github.com/chinrw/shuku/releases/download/nightly/shuku-nightly-x86_64-linux.tar.gz) (static binary and web interface), build it from source with Nix, or use the [NixOS module](docs/nixos.md). The module includes the web interface and runs a separate service for each entry in `services.shuku.instances`.

Keep your comics and Shuku's data in separate directories. The **content directory** holds ZIP and CBZ archives or folders of images. You can mount it read-only: Shuku only deletes an original file if you explicitly choose to delete it along with its library entry. The **data directory** holds the database and image cache.

To run from a source checkout, build the web interface first:

```bash
(cd web && nix develop -c pnpm install && nix develop -c pnpm build)
```

Then scan your collection and start the server:

```bash
nix develop -c cargo run -p shuku-server --bin shuku -- scan \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data

nix develop -c cargo run -p shuku-server --bin shuku -- \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

Open [localhost:3002](http://localhost:3002) on the server machine. By default, Shuku listens on `0.0.0.0:3002` and serves the web interface from `web/build`. The [server guide](docs/server.md) (in Chinese) covers release binaries, command-line options, scan rules, device tokens for the web interface and API, and HTTPS setup. See the [HTTP API reference](docs/api.md) for endpoints.

## Finding and reading books

- Combine title and tag searches with page-count and reading-status filters. In a library of 300,000 books, Shuku typically returns the first page of results in a few milliseconds.
- Organize books into categories. Dynamic categories imported from LANraragi show books that match their saved query.
- Read on a phone, tablet, or computer. Scroll vertically or read page by page, from right to left or left to right. In landscape, you can view two pages side by side.
- Pick up where you left off on another device. An older reading position synced from an offline device won't overwrite a newer one.
- The desktop (Linux, Windows, macOS) and Android clients let you save and switch between servers. On Android, download a volume to keep reading offline, even after restarting the app. See the [client guide](docs/clients.md).

[Nightly client downloads](https://github.com/chinrw/shuku/releases/tag/nightly): [Android APK](https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk) · [Windows installer](https://github.com/chinrw/shuku/releases/download/nightly/shuku-windows-x86_64.setup.exe) · [macOS universal DMG](https://github.com/chinrw/shuku/releases/download/nightly/shuku-macos-universal.dmg).

## Library maintenance

Shuku watches the content directory for changes by default. For network mounts that don't report changes, schedule a periodic scan instead. The admin console at `/admin` shows library status, scan problems, and logs, and lets you start a rescan. If a file goes missing, its entry stays in the library and appears in the console's list of problems.

During a scan, Shuku indexes each book's pages and their dimensions. The server can then read a page directly from the archive and resize it to fit the screen before sending it to the browser. ZIP and CBZ are the supported archive formats; 7z, RAR, tar, and PDF are not supported.

## Metadata and LANraragi migration

Shuku can read metadata from filenames and ComicInfo.xml, or look it up on Bangumi, AniList, and E-Hentai. These sources are off by default; enable the ones you want in the admin console.

Shuku began as a replacement for LANraragi (LRR). The `shuku-migrate-lrr` tool imports titles, tags, descriptions, dates added, sources, categories, Tankoubon groupings, and reading progress from LRR's Redis database. You can repeat the import before or after scanning. Both servers can read the same content directory, so you can check the new library before retiring LRR. See the [migration instructions](docs/server.md#从-lrr-导入元数据).

Shuku does not implement LRR's HTTP API, run its Perl plugins, or preserve its archive IDs.

## Development

[AGENTS.md](AGENTS.md) lists development conventions and links to design decisions and technical guides (in Chinese).

## License

[MIT](LICENSE)
