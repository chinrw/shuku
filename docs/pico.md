# PICO Space Pro reader: decisions and regression notes

This is the engineering record for `pico/`, not an installation guide. Start with
[Clients](clients.md#pico-space-pro-experimental) or [简体中文](zh-CN/clients.md)
for build, device, and deployment instructions. Keep this record in the repo:
local simulator images, signing keys, and a developer's home directory are not
part of the design.

## What we are building

Shuku is a private manga archive. The PICO OS 6 client is a native Kotlin /
Compose application using the PICO Spatial SDK, not the Tauri Android shell
in `app/`. The product is a large, legible, floating image. A simulated bound
book, page curls, animated 3D shelves and a mandatory controller would cost
readable area or make reclining harder. Keep pages planar and the path from
launch to reading short. Normal reading must work without a Mac or CLI.

| Decision | Reason and consequence |
| --- | --- |
| One movable, resizable Planar window | Use the system handle rather than interpreting a page drag as a request to move the entire window. A second, in-page scale is for inspecting lettering. |
| System distance compensation (`worldscaletype=1`), 1280 × 800 dp default, 1120 × 680 dp minimum | Fixed world size made the page shrink when the user lifted the window toward the ceiling. The larger 1728 × 1152 trial with distance compensation clipped controls in the default 16:9 preview. The minimum keeps actions reachable. These are window units, not source pixels. |
| Black `StageStyle.Full` without a skybox | A black rectangle in Shared Space would leave the room and other apps visible. Mixed passthrough is not immersive reading. The existing window carries the comic across the transition; the Stage supplies the surround and optional background input. |
| Native floating toolbar in the normal orientation | The toolbar overlaps the lower edge, so the reader reserves space only while it is visible. For side lying, measure in swapped axes and rotate the two-row dock with the pages. Do not rotate the system handle or require the user to rotate their neck. |
| Fixed placement after a deliberate move | For reclining, use the system handle to move the window overhead, not a head-locked surface that follows every glance. Side lying is a separate ±90° adjustment. Soft light dims the page, not the headset. |
| Web library hierarchy | Keep the library name/server picker, search, facets, horizontal recent row and the full catalog in that order. A nonempty recent response must not replace search results. Only the first unfiltered page shows recent; hiding finished books alone does not hide recent. Sort the whole library on the server. |
| Separate book and navigation directions | Right opening puts the earlier page on the right. Following the book means left edge or rightward swipe advances; an override changes navigation, not page order. Covers and wide scans stay whole. Progress is always indexed by original page, never by screen. |

## Two lifetimes, not one

[Shuku.kt](../pico/src/main/kotlin/io/github/chinrw/shuku/pico/Shuku.kt) registers
the default window and the ReadingRoom Stage as separate Compose roots.

- **Enter / exit in the toolbar:** use the navigator. The same book, page, layout
  and zoom stay visible. Returning to the shelf waits for outstanding progress;
  a failed write offers retry or explicit discard.
- **System Home:** the OS can stop a Stage without disposing its composition.
  Derive the immersive label from start/stop, not a remembered button press or
  composition disposal alone. Otherwise the room returns but the toolbar
  incorrectly offers “退出沉浸”.
- **System × in Full Space:** reproduced on 0.5.1. The log showed
  `WindowContainer-Default onContainerDestroy` without a corresponding
  `Stage-ReadingRoom onContainerDestroy`. The result was a live, entirely
  black Stage, not a process crash. Closing the Stage only from the reader
  button cannot handle this path. Signal from window disposal, and let the
  surviving Stage reopen Default and close itself. The current session retains
  the book, original page, zoom focus and pending turn during replacement.
  Do **not** reopen a window closed normally in Shared Space.
- **Process restart:** no Stage or transient transform is restored. Reconnect
  to the last library and read its own progress. Do not create progress
  just because the app, window, or next page loaded.

## Input contract

[ReadingSurface.kt](../pico/src/main/kotlin/io/github/chinrw/shuku/pico/ReadingSurface.kt)
and [Viewport.kt](../pico/src/main/kotlin/io/github/chinrw/shuku/pico/Viewport.kt)
classify the gesture on release. Gaze alone is never an action.

| Interaction | Interpretation |
| --- | --- |
| Short pinch | At fit, the edges turn immediately even with the dock visible. The center toggles the dock. Edge hit areas should extend onto narrow paper, not only into the surrounding margins. |
| Both edges advance | Either side advances so the resting hand can be used. Reverse drag is still available. |
| Minimal reading | With controls hidden, one short pinch anywhere in the reader advances one screen. In Full Space only, the Stage can accept an off-window pinch using input-only collision faces behind the book. Shared Space must not intercept another app's input. Vertical drag toggles controls; if the page scrolls vertically, pull outward from the top or bottom instead. A pinch on the last screen restores controls. |
| Hold (~550 ms) | Show a release hint, then zoom near the pinch to 2× or return to fit. No preliminary page turn. Do not bind auto-repeat to the same hold, or make every tap wait for a double tap. |
| Drag | Horizontal travel must clear slop and dominate vertical travel. A drag returning to its start is not a tap. Zoomed drags pan; at fit width, vertical drags explore the tall page. Dragging the page meter previews a jump and commits on release only. |
| Two hands | The SDK scale detector is independent of single-pointer input. A scale, second pointer or cancellation must not end as an extra tap. Clamp zoom to 1–4× and pan to paper bounds. No raw eye or hand tracking permission is required. |

A previous regression sent page 2 on every consecutive pinch while the toolbar
worked correctly. Resolve the latest page at release, not from a captured screen
index. Test two consecutive turns against the server as well as looking at pixels.

## Settings, image quality and storage

- [ReadingPreferences.kt](../pico/src/main/kotlin/io/github/chinrw/shuku/pico/ReadingPreferences.kt)
  persists device preferences **on change** including toolbar shortcuts, not just
  when closing the panel or leaving the process. Keep book direction, turn
  direction, fit mode, spread, posture, dimming, tap mode, quality, upscale and
  prefetch independent. Do not persist the current Stage, pan or magnification.
- Profiles are keyed by normalized HTTP(S) origin. Retain a token in memory by
  default. Opt-in persistence uses Android Keystore and binds ciphertext to the
  origin. Never send credentials to redirects, the update feed or a different
  library. Switch only after a protected request succeeds. Keep browsing position
  separate by server and tear down the old image loader on switch.
- Preserve server-provided `v` values. Prefer original detail over thumbnail
  enlargement. The default source decode target is bounded by 12 MP and a
  6144 px edge. Automatic quality may request 1440 or 2160 px derivatives at
  fit, not when inspecting details. Fit and zoom change the drawing geometry,
  not the aspect ratio or the archive.
- 2× is **server-side** and opt-in. The server advertises eligibility in
  `/api/info`. Keep the original visible during inference. Only
  `X-Shuku-Upscaled: 1` counts as enhanced: HTTP 200 alone can be a fallback
  or skip. Use the advertised concurrency and complete the visible pages
  before speculative work; prefetch is a forward page budget, rounded up to
  complete a paired spread. Never prefetch progress. See [invariants](invariants.md)
  and [the server API](api.md).
- Distinguish read time from send time. Retrying or coalescing a turn preserves
  its timestamp and any outstanding last-page visit. A delayed write must not
  overwrite another device's newer record.

## Regression history

These are observations from the 6.3.1 emulator, not headset acceptance tests.
Repeat relevant cases after SDK or interaction changes. Record new findings
here with the version, the rejected behavior and a reproducible check.

| Version | Evidence worth preserving |
| --- | --- |
| 0.1 | System Home only backgrounded the Stage. Test reopen and re-entry, not just explicit exit. At 1120 dp minimum and a resized 4055 × 2599 pixel surface, the controls and page order must remain intact. |
| 0.2 | Test chart: 2160 × 3060 with 20–84 px Chinese text and 1–4 px lines. Inspect the same region at fit, 2× and 4×. The 20–28 px rows were legible at 4× in the capture. Moving the window overhead at 31°, 67° and 86° exposed the distance problem. In a rotated Full Space view, guest input and rendered labels confirmed 100% → 216% → 118%; a host-only reverse gesture did not count. |
| 0.3 | With a 55° camera pitch away from the window, check one short background pinch and then one hold. Only the former may advance. A window-sized hit region alone cannot do this. |
| 0.4 | A local test feed exercised the system installer from a previous build. The production client has no local feed. Keep Stable and Nightly behind the same signature, version-code and installer checks; a separate PICO version lets a spatial fix ship without a desktop release. |
| 0.5 / 0.5.1 | Use two loopback origins and separate databases. Switch back to a search, try an invalid server, then reopen the active one. Test two consecutive edge turns with the toolbar visible. Keep the single-hand and two-hand hints in the app, not just in the manual. |
| 0.6 | Compare the 0.5.1 black-screen failure with system × on pages 2–3 at 200%. Kill the process inside the settings panel, reopen from Recent and check the left-opening pair. For enhancement use a 1200 × 1700 page, expect 2400 × 3400 and header `1`; with an 1800 px eligibility limit the 2400 px landscape page stays whole and unenhanced. Force a worker failure only on an isolated test server. |

## Signing and updates

Keep the two signing paths separate. The APK installed by the updater must have the
**same current signer** as the installed app. CI debug artifacts are not an update feed.
Only the signing job has access to the dedicated release environment; neither builds
from PRs nor the job with release write access need the signing key.

- A device with a known older development certificate can migrate **once** via a local
  [Android signing lineage](https://developer.android.com/tools/apksigner). Verify both
  certificate fingerprints first. Keep the old key off GitHub. For the API 35+ client
  use a v3-only transition APK with the new key, a higher code, the same package and the
  locally generated lineage. On PICO OS 6, the old certificate needed installed-data
  and permission capabilities: without the latter AndroidX's package-owned receiver
  permission caused `INSTALL_FAILED_DUPLICATE_PERMISSION`. Do not grant rollback,
  shared UID or authenticator privileges. This is not a generic debug-to-release path.
- Test the transition with `adb install -r` on a dedicated AVD before upgrading a
  headset. Compare the app ID and first-install time, check the new current signer
  and verify a second upgrade signed solely with the new key. On failure stop;
  uninstalling, changing application ID or clearing data is not a migration.
- The 0.6.1 migration build (8) selects Nightly. The first Nightly overrides the
  pre-0.6.1 implicit Stable default. Subsequent manual channel choices win, even on
  cold start. The user must still confirm Android installation.
- Keep the [publish workflow](../.github/workflows/pico-release.yml) counter stable:
  both channels use 10000 + its run number, not the general CI run number or a
  timestamp. If replacing that workflow, reserve an offset above both published codes.
  Serializing publication per tag and checking both code and ancestry avoids a stale
  build replacing a newer one. Keep the fixed APK and JSON asset names: the current
  client verifies the digest before invoking the installer. A check during an asset
  replacement can require a retry but cannot authorize mismatched bytes.

The first live Nightly download on the emulator received only about 8 MB of a
25 MB APK before the old three-minute deadline. In 0.6.2 the manifest check and
read-stall timeout are 30 seconds; the APK gets a separate 30-minute total budget.
Display progress, allow cancellation and restart a retry from byte zero. Test the
published GitHub URL, not only a fast loopback server.

### Library relay (0.7.0)

An internet-restricted headset still needs the manifest, not just the APK. Wait for
the active library's capability check before starting the update check. Bind both
requests to the same session and invalidate the offer on a source or library change.
Use a separate unauthenticated client for direct GitHub access. Never let a library
specify an upstream URL, and never forward its device token or cookies to GitHub.
The library relay is a transport, not a trust anchor: retain the package checks and
system confirmation even over a private LAN. Stream on demand rather than polling
all releases or writing an extra copy to disk. No local cache means that both hops
must be available during the download.

## Validation and release boundaries

The Spatial SDK is linked by Gradle and supplies the runtime UI and navigation
APIs. The CLI drives deployment, emulator input and captures from the host.
ADB installs the signed package; it does not emulate a spatial system. A
successful compile, installation and visible frame are three different checks.

1. Linux CI builds and tests the independent Gradle project, including an
   optional live server test when `SHUKU_TEST_BIN` is set. This is **not** a
   PICO runtime check. The package ID, Android version code, signing key and
   update manifests are separate from mobile/desktop. Never use a throwaway CI
   debug key to publish updates. See [PICO builds and distribution](clients.md#pico-builds-and-distribution).
2. Use a dedicated PICO OS 6 AVD, not a generic Android emulator. Run
   [replay.sh](../pico/test/replay.sh) against an isolated loopback server.
   The numbered sample must group as [1], [2,3], [4], [5,6], [7,8].
   A CLI “completed” is only host delivery: inspect the app's current controls,
   spatial screenshots, crash buffer and server progress. Plain ADB screenshots
   can omit spatial layers; use `pico-cli capture screenshot --aspect 16:9`
   or `--spatial --size 2160x2160` for the full field and handle.
3. [close-stage.sh](../pico/test/close-stage.sh) starts in a reader with the
   toolbar visible at default window geometry. Compare the same page before
   and after operating the system ×. Verify that the Stage actually stops in the lifecycle log;
   a visible library in a still-black Stage is not a pass. Also test explicit
   exit, system Home, consecutive openings and a normal Shared Space close.
4. Use real two-hand sequences (open, pinch, separate or approach, release)
   with an explicit gaze target. Test read-only gaze, long holds and failed
   gestures. For image verification use a numbered portrait/landscape fixture
   and a text chart, not personal books. Test one server with 2× and one
   without, including a backend failure.
5. Emulator observations (including an 86° upward camera pitch) cannot establish
   comfort, optical sharpness, tracking of hands resting in the lap or sustained
   performance on hardware. Do not capture a private library or headset view
   as test evidence.

Reference: [PICO window sizing](https://developer.picoxr.com/document/spatial-sdk/register-window-containers/),
[Stage navigation](https://developer.picoxr.com/document/spatial-sdk/open-or-close-stages/),
[spatial gestures](https://developer.picoxr.com/document/spatial-sdk/spatial-gestures/).
