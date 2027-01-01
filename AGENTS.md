# Shuku development conventions

Shuku is a personal manga archive server. Its interface and documentation cover both volume-based manga and doujinshi without assuming a specific metadata site or tag namespace.

Communicate with the user in Chinese, or match the user's language. Write internal engineering docs, primary English docs, code comments, identifiers, and commit messages in English. Keep user-facing docs in sync across English and Simplified Chinese: `README.md` with `README.zh-CN.md`, and `docs/{server,api,nixos,clients}.md` with `docs/zh-CN/{server,api,nixos,clients}.md`.

SQLite (WAL) is the single source of truth, and writes commit as full transactions. Search reads an in-memory snapshot that may lag behind catalog edits. Scanning and reading never modify source files, and derived data goes into a separate data directory that must reside on a local POSIX filesystem (never NFS/SMB for SQLite WAL). Source files are deleted only when the user explicitly chooses to delete a book with its files.

## Deployment and threat model

Shuku is built for personal libraries on controlled private networks (localhost, LAN, or private VPNs such as Tailscale) and personal devices, not public internet deployment or multi-tenant shared terminals. `require_token` provides lightweight private-network access control, not strong isolation for public or shared browsers.

Do not add security changes that heavily degrade reading or browsing performance to defend against public or shared-browser threats. Keep `private, max-age=31536000, immutable` on `?v=` versioned protected images and thumbnails, and do not force origin revalidation on every page turn or cache miss; LAN HTTP and mobile cache reuse take priority. Low-overhead guardrails still apply strictly: prevent data corruption and accidental deletion (SQLite POSIX file-lock safety, keeping present records on permission errors, read-only scanning), path traversal, open redirects, and plaintext token leaks.

## Development and verification

Run local builds, tests, and tooling inside the repository's Nix flake environment. Add system dependencies to `flake.nix` instead of using a host rustup or rustc. Before committing, run from the repository root:

```sh
nix develop -c cargo fmt --all --check
nix develop -c cargo clippy --workspace --all-targets --locked -- -D warnings
nix develop -c cargo test --workspace --locked
```

For the web client, run `nix develop -c pnpm` in `web/` for `check`, `test`, and `build`. When `web/pnpm-lock.yaml` changes, update the `fetchPnpmDeps` hash in `nix/package.nix` and verify the package build. Run `nix build .#checks.x86_64-linux.reading --no-link -L` for the packaged server and Chromium browser regression suite, or `nix build .#default` for the server package alone. When `web/src/lib/query.ts` changes, also run `nix develop -c cargo test --locked -p shuku-index --test web_query`.

When changing startup flags or console settings, check the NixOS module options in `nix/module.nix`. When adding migrations or concurrency, locking, or caching invariants, update `docs/invariants.md` in the same PR. After editing documentation, run `python3 -B .github/scripts/check-docs-links.py`.

The desktop and Android client (`app/src-tauri/Cargo.toml`) is a separate Cargo workspace outside the root workspace tests. For Linux desktop builds and local checks, use `nix develop .#app`: `cargo test` in `app/src-tauri`, `node --test 'app/test/*.test.js'`, and `python3 -B app/test/release_manifest.py` (CI also runs Android `:app:testArm64DebugUnitTest`). Any change under `app/ui/` or `app/src-tauri/` must bump `version` in `app/src-tauri/tauri.conf.json`; CI enforces this through `app/release.py`.

## Reference by task

| Area | Reference |
| --- | --- |
| Scanning, archive reading, fingerprints, copy deduplication, series grouping, LRR migration, metadata sources, or future scope | [Server design](docs/design.md); runtime options and directory examples in [Server guide](docs/server.md) ([简体中文](docs/zh-CN/server.md)). |
| Database migrations, write queue, snapshots, search ranking, or performance | [Storage and search](docs/storage.md), including benchmarks and regression checks. |
| HTTP endpoints, authentication, or image caching | [HTTP API](docs/api.md) ([简体中文](docs/zh-CN/api.md)). |
| Library layout, reader, themes, or offline caching | [Web client conventions](docs/web.md). |
| PICO Space Pro, spatial UI, Stage lifetime, gestures, image quality and emulator regression | [PICO reader decisions](docs/pico.md) and [client guide](docs/clients.md#pico-space-pro-experimental). |
| Desktop and Android shells, offline downloads, updater channels, packaging, or release rules | [Desktop and Android clients](docs/clients.md) ([简体中文](docs/zh-CN/clients.md)). |
| NixOS deployment, multi-instance setup, or module and browser checks | [NixOS module](docs/nixos.md) ([简体中文](docs/zh-CN/nixos.md)). |
| Cross-subsystem invariants, lock ordering, transaction safety, and regression proofs | [Invariants and regression verification](docs/invariants.md). |

Record new design decisions in the matching topic document. Keep this file limited to cross-cutting conventions and entry points, not feature progress.
