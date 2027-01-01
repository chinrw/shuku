# Desktop and Android clients

English | [简体中文](zh-CN/clients.md)

The Shuku client wraps the server's web UI in a standalone app so you can manage multiple Shuku instances in one place (for example, separate servers for doujinshi and serialized manga) and keep each server's device token stored on the device instead of typing URLs and signing in through a browser. It supports Linux, Windows, macOS, and Android (`arm64`, Android 7.0+ / `minSdk 24`, `targetSdk 37`).

The launcher and Android offline shelf UI are currently Simplified Chinese only.

Before you start, you need:

- A running Shuku server with the `/api/info` endpoint.
- If the server enables "Require token for web UI" (`网页端也需要令牌`), create a device token in the console under Settings › Network & security › Device tokens (`设置 › 网络与安全 › 设备令牌`), or run `shuku token create <device-name>` on the server (see the [server guide](server.md)).

## PICO Space Pro (experimental)

`pico/` is a separate native Kotlin client for PICO OS 6, not the Android WebView app.
Install Android SDK Platform 35 and Build Tools 35.0.0, set `ANDROID_HOME` to the SDK
directory, then run from the repository root on Linux or Apple Silicon macOS:

```sh
nix develop .#pico -c pico/gradlew -p pico testDebugUnitTest lintDebug assembleDebug
nix develop .#pico -c adb devices -l
nix develop .#pico -c adb -s "$SERIAL" install -r pico/build/outputs/apk/debug/ShukuPico-debug.apk
```

Set `SERIAL` to the listed ID of your authorized headset or PICO Emulator before installing. Debug signing keys can differ between machines.
Successful connections are remembered by name and address. The app tries the last server
on startup. Select the library name or **切换** to add, select, edit or remove servers.
Device tokens stay in memory for the session unless you opt into **记住令牌** to store
them encrypted using Android Keystore. Tokens are isolated by server origin.

The home page shows recent reading above the full catalog. Searches, category or tag filters
and later pages hide the recent row. Select **加入时间** to sort by title, page count, artist,
group or parody, and **升序 / 降序** to reverse the order. Use **筛选** for grouping and page
size. Each server remembers its own sort and view. Switching back in the same session also
restores the previous search position.

Move and resize the floating window using the system controls. Look and pinch to select;
gaze alone does not turn pages. By default, select the center to hide or restore the toolbar.
At fit, either edge turns pages even with the toolbar open. In two-page mode the cover and
landscape scans appear alone. **右开 / 左开** sets the book order. **翻页随书** advances on the
left for right-to-left books and on the right for left-to-right books. Select **点左前进** or **点右前进** to fix the
forward edge independently of the book order. Choose **适屏** for a whole page or
**适宽** to fill the width and drag vertically through a tall page.

At fit, pinch and drag horizontally, then release to turn one screen (drag right to advance by
default in right-to-left mode). Drag the toolbar page number to preview a jump; release to
commit it. Tapping the number alone never jumps.

Open **调节** for zoom instructions or select fit, 2×, 3× or 4×. With one hand, look at
small text and pinch your thumb and index finger together for about half a second.
Release at **松开放大** to zoom to 2× near that spot. Repeat to reset. With both hands,
hold a pinch on each hand and move your hands apart to enlarge or together to shrink
(1×–4×). While zoomed, dragging pans and tapping toggles the controls; neither turns a page.
Turning with the toolbar resets the zoom.

For reclining, move the window higher using the system handle underneath. **调节** also lets
you rotate both the page and controls for side lying, dim the paper (**柔光**), or advance
from either edge (**两侧前进**) at fit, even with the toolbar open. A reverse drag still goes back.
Changes to layout, directions, posture, tap mode, soft light and quality save immediately
on this device, including changes from the toolbar. Zoom, pan and Full Space are temporary.

Under **调节 → 画质与超分**, **原图** (default) prioritizes detail; **自动** can load a
smaller image at fit and switches to source detail on zoom. **自动超分** is separate
and off by default. With a compatible Shuku server, eligible static pages appear
first at normal quality and are replaced when 2× enhancement succeeds. The toolbar
shows **超分 2×** only then. Unsupported libraries or failures leave the normal image
visible without resetting your preference. Choose 0, 1, 2 (default), 3 or 5 pages
of forward enhancement; the last pair is completed together. More prefetch costs
more server work.

**Minimal reading**: select **调节 → 躺读 → 极简阅读**, then **完成**. This hides the toolbar.
At fit, a short pinch advances one screen on release. There is no need to aim at an edge:
use any part of the reader window in Shared Space, or even the surrounding black background
in Full Space. Gaze alone never turns a page.

- Drag vertically on the reader to show or hide the toolbar. In **适宽**, pull down from
  the top or up from the bottom if the page scrolls. Horizontal drags still turn pages.
  A short pinch at the end shows the controls. Select **极简阅读** again to turn it off. It is
  mutually exclusive with **两侧前进**.
- Hold or scale with two hands on the page to zoom. While zoomed, dragging only pans and
  a short pinch toggles controls. When the toolbar is open, tapping the page just hides it.
  Holding or dragging outside the window does not advance.

**沉浸** opens a black Full Space stage. **退出沉浸** or the system **×** in Full Space
returns to the same page in Shared Space. In Shared Space, **×** closes the window.
If online progress sync fails, retry in the reader or explicitly discard the unsynced turn
when returning to the library. There is no offline shelf or persistent retry queue.

### Updating the PICO app

PICO uses its own version and Android package (`io.github.chinrw.shuku.pico`), separate
from the phone and desktop clients. Open **更新** on the connection screen or in the library to
choose Stable or [Nightly](https://github.com/chinrw/shuku/releases/tag/pico-nightly).
A fresh Nightly installation selects Nightly; other builds default to Stable. The selection
persists. The number after the version is the build code: a higher code can upgrade the
same version name. A channel without a release is shown as unavailable.

From 0.7.0, **书库中转** (library relay) is preferred when the connected server
advertises `pico_updates`. Both the manifest and APK come from that library. Only the
server needs access to GitHub and its release assets. The relay streams on demand;
it is not an offline mirror. Choose **GitHub 直连** for a direct connection. An older
server or no connection uses direct mode. If a relay request fails, the app does
not silently change sources.

If an older client cannot reach GitHub, first upgrade the server. When a compatible
newer APK has been published, open `/api/updates/pico-nightly/shuku-pico-arm64.apk`
on that library in the headset browser (sign into the web library first if required).
Install over the existing version, without uninstalling. Never put the token in the URL.

Choose **下载并安装**. If asked, allow Shuku to install apps and tap the button again.
The panel shows download progress. **取消下载** discards the partial file; retrying starts
from the beginning. A slow transfer can continue for up to 30 minutes, but a stalled
read times out after 30 seconds.
Shuku verifies the APK checksum, package name, version and signing certificate before
opening the system installer. Confirm installation in the headset. This is not a silent
update. Both channels require a higher PICO `versionCode` and the same signing key.
A build signed with an unrelated debug key cannot switch to release signing through
the updater. For a controlled one-time migration see [signing and updates](pico.md#signing-and-updates).
Do not uninstall to change channels.

### PICO builds and distribution

The PICO workflow runs on Ubuntu, independently of the Tauri client. CI calls it for
PICO, Cargo and flake changes. It tests the Kotlin client against a fresh Shuku process
with a synthetic eight-page CBZ, runs Lint, verifies the APK and keeps the
`pico-debug-arm64` artifact for 14 days. The disposable CI debug key is not an update key.
To run the integration test on Linux:

```sh
nix develop -c cargo build --locked -p shuku-server --bin shuku
SHUKU_TEST_BIN="$PWD/target/debug/shuku" nix develop .#pico -c pico/gradlew -p pico testDebugUnitTest
```

Without `SHUKU_TEST_BIN` the live server test is skipped. For spatial regression testing
on a Mac with PICO CLI, a dedicated PICO Emulator 6.3 AVD (default `Shuku_OS63`) and a
local Shuku executable, build the debug APK first, then run
`SHUKU_TEST_BIN=/absolute/path/to/shuku nix develop .#pico -c pico/test/replay.sh`.
Set `ANDROID_SERIAL` and `PICO_AVD` if needed. The script installs the app only on the
matching emulator and uses a temporary library. Start with the default forward camera.

For the system close test, start with a book open and toolbar visible at default geometry,
then run `nix develop .#pico -c pico/test/close-stage.sh`. See [PICO reader decisions](pico.md)
for the lifecycle, gesture and image-quality trade-offs and device test checklist.

**Publish PICO** tests, signs and publishes a Nightly for every push to `main`, even
when only documentation changes. For Stable, run that workflow manually on `main`
and select `stable`. A failed build does not publish. Both channels share a monotonically
increasing build code (10000 + the Publish PICO workflow run number); bump `versionName`
in `pico/build.gradle.kts` for a user-facing version change. A re-run does not allocate
a new number. Both `pico-nightly` and `pico-stable` are GitHub prereleases, distinct from
the desktop and server channels.

Configure the `pico-release` GitHub environment for the `main` branch only. Store
`PICO_KEYSTORE_BASE64`, `PICO_KEYSTORE_PASSWORD`, `PICO_KEY_ALIAS` and `PICO_KEY_PASSWORD`
as environment secrets and `PICO_CERT_SHA256` (lowercase, no separators) as an environment
variable. Back up the dedicated key and its password securely. The signing job verifies
the release APK; the separate publishing job uploads the APK before the update manifest.

## Installation

[Nightly builds](https://github.com/chinrw/shuku/releases/tag/nightly) update on every successful client build from `main` using fixed download URLs. For formal releases, pick a `vX.Y.Z` tag with client assets on [Releases](https://github.com/chinrw/shuku/releases); `v0.1.0` shipped the server only.

| Platform | File |
| --- | --- |
| Linux | Open the server in a browser, or build the desktop app from source below. Releases do not include Linux desktop packages. |
| Windows | [Download Windows x64 installer](https://github.com/chinrw/shuku/releases/download/nightly/shuku-windows-x86_64.setup.exe) |
| macOS | [Download universal DMG](https://github.com/chinrw/shuku/releases/download/nightly/shuku-macos-universal.dmg), for Intel and Apple Silicon |
| Android | [Download arm64 APK](https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk) |

The installers are not signed with Apple Developer or Microsoft Authenticode certificates. On macOS, right-click the app in Finder and choose Open on first launch, or run `xattr -cr /Applications/Shuku.app`. On Windows, choose "Run anyway" in the SmartScreen prompt.

Checksums for all release files are listed in `SHA256SUMS`.

## Updating the client

To use in-app updates for the first time, install a client release that includes the updater manually. Once installed, choose **Stable** or **Nightly** and click "Check for updates" (`检查更新`) in the built-in launcher (the update section appears on both the server list and the initial "Add server" screen). The channel defaults to the build's origin channel and stays saved on the device. Startup checks run silently in the background with no popups and never interrupt the reader.

The update prompt shows the three-part client version (for example, `0.1.6`). After switching channels, an update is offered only when the selected channel publishes a higher version.

When you click "Download and install update" (`下载并安装更新`), Windows and macOS verify the version-bound signature through Tauri Updater before replacing and restarting the app. On Android, the client first checks the one-time "Install unknown apps" permission (`REQUEST_INSTALL_PACKAGES`) before downloading, then downloads the selected channel's APK in-app over HTTPS with live progress, verifies its SHA-256 checksum (when provided by the manifest) along with package ID and `versionCode`, hands it to Android's `PackageInstaller` for your system confirmation dialog, and immediately deletes the temporary APK from the app's private cache (stale update cache files are also cleaned automatically on app startup). Both channels share the same Android package ID (`io.github.chinrw.shuku`), fixed release certificate, and monotonic `versionCode`, so switching channels does not require uninstalling first. Older debug-signed APKs with a different certificate cannot be upgraded in place.

Official Linux Releases still ship the server only. Self-distributed AppImages can update in-app only when the selected channel manifest includes a matching signed package for that architecture; `.deb` installs update through the package manager.

## Adding and switching servers

First launch opens the "Add server" (`添加服务器`) form:

1. Enter the address you use in a browser, such as `http://192.168.1.10:3002` or a Tailscale URL like `https://nas.example.ts.net`. Omitting the scheme defaults to `http`. Leaving the field probes `/api/info` and shows the server version, archive count, and whether a token is required.
2. On Android 17 (`targetSdk 37`) and newer, allow nearby-device / local network access when connecting to a LAN library for the first time. Granting permission retries the address automatically; if the system stops prompting, turn it on in Android app permissions for Shuku. Directly reachable public servers do not require this permission.
3. Enter the device token if the server requires one.
4. The display name defaults to the library name configured in the server's console and is stored locally on this device only.

Saving opens that server's web UI directly. Click the library name at the top left of the library page to return to the server list, where you can switch servers, add another, or tap Edit (`编辑`) to change the address, token, or name, or remove the server. Switching back to a server resumes the browse page you left open (library, series, or archive detail; reader URLs `/a/[id]/read` are never stored as the resume entry so relaunching never strands you inside a reader without a back stack).

On later launches, if the last used server is online, the client opens it automatically. If it is offline, the client stays on the server list and shows the online status of each server.

If a device token is revoked, opening that server stops at the web `/login` page (which also provides a link back to the server list). Create a new token in the console, then edit that server entry to replace it.

## Android offline shelf

Once both the Android client and server web UI are up to date, open a book's library detail drawer, detail page (`/a/[id]`), or reader detail panel, tap `保存到离线书架`, and confirm `下载到本机` in the launcher. Closing the offline download/reader activity (or tapping `取消`) automatically returns to the originating online page with its back stack intact, without overwriting that server's saved resume page; if Android destroys `MainActivity` while the offline screen is open, a short-lived token-free recovery marker in local launcher storage restores that online page on the next launcher load (still without overwriting `lastUrl`). Protected libraries use the device token saved for that server in the launcher. CBZ, ZIP, and loose-image folder archives all download over plain LAN HTTP without needing a Service Worker. Keep the download screen open until every page finishes: leaving the download screen or backgrounding the app cancels an incomplete download (`onStop`), and a book appears on the offline shelf only after all pages succeed.

After restarting the app offline, tap `打开离线书架` in the launcher. The native reader loads local pages directly and remembers your local reading position and per-book/device reading settings without syncing progress back to the server. In portrait orientation, wide spreads with aspect ratio `>= 1.2` split into half pages ordered by `书本方向`, while EXIF-rotated upright portrait pages and near-square single pages (`< 1.2`) stay whole. Tap `设置` in the top bar to configure device defaults (`书本方向`, independent `翻页方向` for taps/swipes/buttons, and `竖屏拆跨页`) as well as per-book overrides (`书本方向` and `竖屏拆跨页`), or tap `整页` / `拆开` in the bottom bar to temporarily view a single spread whole without turning off splitting for the rest of the book (automatically resetting to split view when you turn to another page). Books with the same archive ID from different servers are stored separately. Removing an offline volume deletes only the local files and local reading position, leaving the server archive untouched. Offline copies do not auto-update; remove and re-download to refresh one.

The offline reader is intentionally a minimalist single-page reader rather than a full mirror of the web reader: it supports tap/fling page turns and portrait spread splitting, but does not support pinch-to-zoom or panning, vertical scroll (webtoon) mode, landscape two-page spreads, 2x upscaling, or series/chapter navigation. It displays static first frames (downsampled to fit display memory) and does not play animations. JXL and AVIF pages are downloaded as server-generated JPEG so older Android versions can decode them, which means an offline copy is not a raw backup of the original archive.

## Limitations

- Desktop clients use the server's web library and reader and do not have Android's local offline shelf.
- Links that open in a new window (such as source URLs) are passed to the system browser on desktop (`on_new_window`, `http`/`https` only). Android does not support that callback, so those links open inside the current WebView and you return with the Back button.
- Scanning a console QR code to add a server is not implemented yet.
- Android builds are compiled and JVM unit-tested (`OfflineLibraryTest.kt`, `OfflineReadingTest.kt`, `UpdateInstallerTest.kt`) in CI, while instrumented tests (`OfflinePageTest.kt`) do not run in CI and full real-device testing is still pending.

## Development and building

Client code lives under `app/`: `app/ui` is the launcher page (plain HTML, CSS, and JavaScript with no build step), `app/src-tauri` is the Tauri 2 shell (`app/src-tauri/Cargo.toml` is a standalone Cargo workspace, excluded from root `cargo test` and `clippy`), `app/src-tauri/gen/android` is the Android project, `app/release.py` checks release versions and generates update manifests, and `app/test/` holds Node and Python tests.

On Linux, use the `app` devShell from `flake.nix` to build, run, and test locally:

```bash
cd app/src-tauri
nix develop ../..#app -c cargo tauri dev
nix develop ../..#app -c cargo clippy --all-targets -- -D warnings
nix develop ../..#app -c cargo test
nix develop ../..#app -c node --test '../test/*.test.js'
python3 -B ../test/release_manifest.py
```

When an Android SDK and JDK 17 are available (as in CI), run the Android JVM unit tests:

```bash
cd app/src-tauri/gen/android
./gradlew :app:testArm64DebugUnitTest
```

How the shell works:

- The window opens `app/ui/index.html` first. Saved servers, device tokens, and the update channel preference are stored in that local origin's `localStorage`, which remote server origins cannot read.
- Tauri 2 capabilities (`app/src-tauri/capabilities/{launcher,android-lan,android-nav,android-offline}.json` and `app/src-tauri/build.rs`) scope every native IPC command (updates, Android LAN permission, Android deferred history clearing, Android offline shelf) to the local launcher origin on window `main`. Remote library pages cannot call native commands. Android's `UpdateInstallerPlugin` is not exposed in webview capabilities at all and is invoked only internally by Rust's `install_client_update` command.
- Opening a server navigates normally (`location.assign`) and, on Android, arms a deferred WebView history clear (`plugin:nav|arm_history_clear`) for that server's origin. Prior launcher and previous-server history entries are cleared only after the target page renders Shuku UI while still on that server's initial history entry — so a 503 or network failure during open still lets Back return cleanly to the launcher, while a healthy library root exits cleanly on Back with Android predictive back animations. If the server has a token, navigation goes to `/login?next=<last-path>#token=<token>&_shuku_server=<id>` so the token stays in the URL fragment, never reaches the server, and stays out of server logs; `/login` accepts `#token=` only when `window.shukuApp` is present. Opening any server appends `_shuku_server=<id>` to the fragment to keep same-origin server profiles isolated, and Android also adds `_shuku_open=<timestamp>` to the query string to bypass stale cached entry HTML from older servers (stripped on return). Saved `lastUrl` values ignore reader routes (`/a/[id]/read`, including percent-encoded variants) and malformed paths, and are sanitized on load.
- Before every page loads, the initialization script (`app/src-tauri/src/lib.rs`) extracts `_shuku_server` (falling back to `history.state.__shukuServer` and `sessionStorage['shuku.serverId']`), wraps `history.pushState` and `history.replaceState` to preserve it across SPA navigation, appends `?server=<id>` to `home`, and defines `window.shukuApp = Object.freeze({ home, android, offline })` only on the launcher origin or pages carrying Shuku server context (normal external links opened in-place do not receive `window.shukuApp`; native IPC permissions are isolated independently by Tauri capability ACLs). `MainActivity.kt` manages an Activity-scoped `OnBackPressedCallback` synced with `WebView.canGoBack()` so Android back navigation survives same-process Activity recreation (`ActivityRequested`) and preserves predictive back animations at root pages. The web UI (`web/src/lib/nativeApp.ts`, see [web.md](web.md)) uses `window.shukuApp` to turn the top-left library name into a `home?server=<id>&from=<current-url>` link, render the server-list link and accept `#token=` on `/login`, and show Android `保存到离线书架` links (`offlineBookHref`) when `android && offline` are true.
- Both Android release builds (`AndroidManifest.xml`, `build.gradle.kts`) and macOS builds (`app/src-tauri/Info.plist` with `NSAllowsArbitraryLoads: true`) allow cleartext HTTP so LAN servers (including non-IP, non-`.local` hostnames such as `nas.lan`) connect directly.

### CI and releases

Dependabot checks client Cargo and Android Gradle dependencies weekly (`.github/workflows/dependabot.yml`). When a dependency PR touches `app/src-tauri/`, the workflow bumps the patch version once against the target branch if it has not already been bumped, then re-runs CI on the new commit to verify version progression and platform builds. Only semver patch updates enable auto-merge; minor and major updates merge manually.

`.github/workflows/clients.yml` runs whenever `app/**` or `.github/workflows/clients.yml` changes. It checks that the Linux desktop app compiles and links (`--no-bundle`) and builds installers for Windows, macOS, and Android. PR checks call the same workflow without release signing secrets. Pushes to `main` keep artifacts for 14 days, and successful `main` push builds or manual `Clients` runs trigger `nightly.yml` to publish those installers alongside that commit's Linux server archive to the `nightly` release without rebuilding. Pushing a formal `vX.Y.Z` tag runs `release.yml`, which calls `clients.yml` with the tag and attaches the installers and `SHA256SUMS` to the release.

Any PR or push that modifies `app/ui` or `app/src-tauri` (including manual PRs) must bump `version` in `app/src-tauri/tauri.conf.json` to the next three-part version (for example, `0.1.6`); `app/release.py --base` fails CI if the version was not increased. Stable and Nightly use the same build number for a given version. Android's `versionName` displays the three-part version, while Android `versionCode` and macOS `CFBundleVersion` are computed as `major * 1,000,000 + minor * 1,000 + patch + 1` (three digits each for minor and patch). The `+ 1` offset makes `0.1.3` map to `1004` so it upgrades an earlier build `1003`.

Both channels publish `client-update.json` alongside their release assets: Stable uses the latest formal release, and Nightly uses the fixed `nightly` URL. For compatibility with older updaters, the manifest `version` and desktop update signatures use the generated `X.Y.Z+build` string (for example, `0.1.6+1007`). The manifest lists the build number, channel, Android APK URL and optional `android_sha256` checksum, and per-architecture desktop updater URLs and signatures. First-time macOS installs use the `.dmg`; in-app updates use the signed `.app.tar.gz`.

Android releases must keep using the repository's existing `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, and `ANDROID_KEY_PASSWORD`. Before publishing, CI checks the signing certificate SHA-256 digest with `apksigner` and validates `application-id`, `version-code`, `version-name`, and the `android.permission.ACCESS_LOCAL_NETWORK` and `android.permission.REQUEST_INSTALL_PACKAGES` permissions with `apkanalyzer`. PRs without release secrets only validate the build and never publish debug-signed APKs.

Both desktop channels share one Tauri updater signing key (separate from the Android keystore). CI reads the Tauri `.pub` file contents from repository variable `TAURI_UPDATER_PUBLIC_KEY` and embeds it into `plugins.updater.pubkey` at build time rather than fetching a public key at install time. The private key and password live in repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` and should be backed up offline. Do not regenerate this key for a new release, or installed clients will fail signature verification. This signature does not replace Apple notarization or Windows Authenticode.

Configure the desktop updater key once from a machine that holds the existing keypair (reading from files rather than pasting secrets into the shell):

```sh
updater_key='/path/to/shuku-updater.key'
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo chinrw/shuku < "$updater_key"
gh variable set TAURI_UPDATER_PUBLIC_KEY --repo chinrw/shuku < "$updater_key.pub"
```

If the private key has a passphrase, run `gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo chinrw/shuku` and enter it at the hidden prompt. Before publishing `client-update.json`, CI verifies every desktop update payload against the embedded public key using `minisign`. Commits without signing secrets run checks only and do not publish.
