# 桌面和 Android 客户端

[English](../clients.md) | 简体中文

客户端把 Shuku 的网页端装成一个独立的应用，在一个地方管理几台 Shuku 服务器（例如同人志和普通漫画各一个实例），各自的设备令牌存在这台设备上，不用每次在浏览器里输地址和登录。支持 Linux、Windows、macOS 和 Android（`arm64`，Android 7.0+ / `minSdk 24`，`targetSdk 37`）。

启动器与 Android 离线书架界面目前仅提供简体中文。

使用前需要：

- 一台已经在运行的 Shuku 服务器，版本要有 `/api/info` 接口。
- 如果服务器在控制台打开了“网页端也需要令牌”，在控制台“设置 › 网络与安全 › 设备令牌”里给这台设备新建一个令牌，或者在服务器上运行 `shuku token create 设备名`（见[服务端手册](server.md)）。

## PICO Space Pro（实验版）

`pico/` 是面向 PICO OS 6 的独立 Kotlin 原生客户端，不使用现有 Android 版的 WebView。
安装 Android SDK Platform 35 和 Build Tools 35.0.0，将 `ANDROID_HOME` 指向 SDK 目录，
在 Linux 或 Apple 芯片的 Mac 上从仓库根目录执行：

```sh
nix develop .#pico -c pico/gradlew -p pico testDebugUnitTest lintDebug assembleDebug
nix develop .#pico -c adb devices -l
nix develop .#pico -c adb -s "$SERIAL" install -r pico/build/outputs/apk/debug/ShukuPico-debug.apk
```

安装前将 `SERIAL` 设为列表中目标头显或 PICO 模拟器的序列号。不同机器的调试签名可能不同。
连接成功后会记住书库名称和地址，启动时尝试上次连接。点左上角的书库名或「切换」即可添加、选择、编辑或移除服务器。设备令牌默认只保留在本次会话，勾选「记住令牌」才用 Android Keystore 加密保存。不同地址不会沿用彼此的令牌。

首页上方是最近阅读，下方是全部书目。搜索、按分类或标签筛选、翻到第二页后会隐藏最近阅读。点「加入时间」可换成按标题、页数、作者、社团或原作排序，点旁边的「升序 / 降序」切换方向。筛选面板可设置系列和版本合并、每页本数。各服务器单独记住排序与视图；在同一次会话中来回切换也保留搜索位置。

用系统控件移动悬浮窗口或调整大小。注视目标并捏合确认，单独注视不会翻页。
默认点画面中央收起或恢复工具栏。整页时直接点纸面两侧即可翻页，不必先收起工具栏。双页模式下封面和横跨页单独显示。
「右开 / 左开」调整双页顺序。「翻页随书」默认右开点左侧前进、左开点右侧前进，也可单独选「点左前进」或「点右前进」。选「适屏」查看整页，选「适宽」铺满窗口宽度，上下拖动查看长页。

整页时捏住横拖，松开翻一屏（右开默认向右拖前进）。在工具栏的页码上横拖可预览目标页，松手后跳页，单点页码不会跳页。

点「调节」可查看缩放手势，也可以直接选择整页、2×、3×、4×。单手操作时，看向小字，用拇指和食指捏住约半秒，看到「松开放大」后松开，在落点附近放大到 2 倍；再次长捏还原。双手操作时，两手同时用拇指和食指捏住，保持捏合，向外拉开放大、向内合拢缩小（1–4 倍）。放大后单手拖动只平移，点按只收放工具栏，不会误翻页；用工具栏换页会恢复整页。

躺读时，用窗口下方的系统把手把画面拖到视线上方。「调节」里可以旋转画面和工具栏来适应侧卧，开启「柔光」压低纸面亮度，或开启「两侧前进」：整页时左右任一侧都能前进，反向横拖仍能返回。版式、方向、姿势、躺读模式、柔光和画质改动会立即保存在这台设备上，工具栏快捷切换也会保存。缩放、平移和沉浸状态不跨启动恢复。

在「调节 → 画质与超分」中，「原图」（默认）优先保留细节；「自动」可在适屏时加载较小图片，放大时切回原图。「自动超分」是独立开关，默认关闭。服务器支持时，符合条件的静态页先显示普通图片，2 倍超分成功后才替换并在工具栏可见时标出「超分 2×」。不支持或处理失败时仍可阅读普通图片，不会清除偏好。可选不预读或向前预读 1、2（默认）、3、5 页，双页会补齐最后一对。预读越多，服务器计算负担越大。

**极简阅读**：在「调节 → 躺读」选「极简阅读」并点「完成」，工具栏会自动收起。整页时短捏一下、松开就前进一屏，不必看向页边。共享空间内可看向阅读窗口任意位置，沉浸空间里看向窗口外的黑色背景也可以。仅注视不翻页。

- 在阅读窗口内上下拖动收放工具栏；「适宽」时如页面可滚动，先到页顶再向下拉，或到页底再向上拉。横拖仍按翻页方向前进或返回。末屏再短捏会显示工具栏。再次选择「极简阅读」可关闭，与「两侧前进」互斥。
- 长捏和双手缩放仍在漫画上操作。放大后单手拖动只平移，短捏只收放工具栏。工具栏展开时，短捏画面只收起工具栏；窗口外的长捏和拖动不翻页。

点「沉浸」进入纯黑的独占空间。点「退出沉浸」或沉浸空间里的系统「×」会回到共享空间的同一页。在共享空间点「×」仍会关闭窗口。
翻页时在线同步进度；失败时可在当前阅读器重试，或放弃未同步的进度返回书库。不支持离线书架或持久化补传。

### 更新 PICO 客户端

PICO 版使用独立包名（`io.github.chinrw.shuku.pico`）和版本号，不跟随手机和桌面端。在连接页或书库点「更新」可切换 Stable 和 [Nightly](https://github.com/chinrw/shuku/releases/tag/pico-nightly)。新装 Nightly 默认检查 Nightly，其他构建默认检查 Stable，选择后会记住。版本号后的数字是构建号，同一版本号也能升级到更高的构建号。尚未发布的渠道会提示「此渠道暂无发布版本」。

从 0.7.0 开始，连接支持 `pico_updates` 的书库时，默认使用「书库中转」。头显从当前书库取得更新清单和 APK，只有服务器需要能访问 GitHub 及其附件下载地址。中转是按需流式传输，不是离线镜像。也可选「GitHub 直连」。旧服务端或未连接时使用直连；中转失败时不会偷偷切换来源。

旧版头显无法访问 GitHub 时，先升级书库服务端。支持中转的新版 APK 发布后，用头显浏览器打开书库地址下的 `/api/updates/pico-nightly/shuku-pico-arm64.apk`（如需认证先登录网页版），直接覆盖安装，不要卸载，不要把令牌放入链接。

点「下载并安装」，如系统询问，允许 Shuku 安装应用后返回再点一次。可查看进度或点「取消下载」丢弃未完成的文件，重试会从头下载。慢速下载最多可持续 30 分钟，连续 30 秒读不到数据则超时。应用先校验 APK 摘要、包名、版本和签名证书，再打开头显的系统安装界面。需要手动确认，不是静默安装。两个渠道都只接受更高的 PICO `versionCode` 和相同签名，使用无关调试密钥签名的旧包不能直接通过更新器换签。受控的一次性迁移见[签名与更新](../pico.md#signing-and-updates)。切换渠道不需要卸载。

### PICO 构建与分发

PICO 工作流在 Ubuntu 上独立运行，不依赖 Tauri 客户端。PICO、Cargo 或 flake 改动会触发 CI，使用合成的八页 CBZ 和独立 Shuku 进程验证 Kotlin 客户端，运行 Lint、构建并校验 APK。`pico-debug-arm64` 产物保留 14 天，临时调试签名不能用作长期更新签名。Linux 上可按以下方式跑集成测试：

```sh
nix develop -c cargo build --locked -p shuku-server --bin shuku
SHUKU_TEST_BIN="$PWD/target/debug/shuku" nix develop .#pico -c pico/gradlew -p pico testDebugUnitTest
```

未设置 `SHUKU_TEST_BIN` 时跳过真实服务端测试。在装有 PICO CLI、专用 PICO Emulator 6.3 虚拟设备（默认 `Shuku_OS63`）和本地 Shuku 可执行文件的 Mac 上，先构建调试 APK，再运行 `SHUKU_TEST_BIN=/绝对路径/shuku nix develop .#pico -c pico/test/replay.sh`。按需设置 `ANDROID_SERIAL` 和 `PICO_AVD`。脚本仅安装到匹配的模拟器，使用临时书库。开始时请保持默认正前方视角。

验证系统关闭行为时，在模拟器默认视角和默认窗口大小下打开漫画，保持工具栏可见，运行 `nix develop .#pico -c pico/test/close-stage.sh`。空间布局、窗口生命周期、手势和画质的取舍及真机验证清单见 [PICO 阅读器设计记录](../pico.md)。

每次向 `main` 推送（包括仅修改文档），**Publish PICO** 都会测试、签名并发布 Nightly；构建失败不会发布。Stable 需在 `main` 手动运行该工作流并选择 `stable`。两个渠道共用递增构建号（10000 + Publish PICO 工作流运行序号），重跑同一任务不增加构建号。需要变更展示版本时再调整 `pico/build.gradle.kts` 的 `versionName`。`pico-nightly` 和 `pico-stable` 都标为 GitHub 预发布，与桌面端和服务端的渠道独立。

在 GitHub 配置仅允许 `main` 分支使用的 `pico-release` 环境。环境 Secrets 为 `PICO_KEYSTORE_BASE64`、`PICO_KEYSTORE_PASSWORD`、`PICO_KEY_ALIAS`、`PICO_KEY_PASSWORD`，环境变量 `PICO_CERT_SHA256` 为专用签名证书的 SHA-256（小写、无分隔符）。妥善备份专用密钥和密码。签名任务校验正式 APK，独立的发布任务先上传 APK，再上传更新清单。

## 安装

[Nightly 开发版](https://github.com/chinrw/shuku/releases/tag/nightly)随 `main` 上的客户端成功构建更新，下载链接固定。需要正式版时，到 [Releases](https://github.com/chinrw/shuku/releases) 选择带客户端附件的 `vX.Y.Z`；`v0.1.0` 只有服务器。

| 平台 | 文件 |
| --- | --- |
| Linux | 用浏览器访问服务器，或按下文从源码构建桌面端。Release 不提供 Linux 桌面安装包。 |
| Windows | [下载 Windows x64 安装包](https://github.com/chinrw/shuku/releases/download/nightly/shuku-windows-x86_64.setup.exe) |
| macOS | [下载通用 DMG](https://github.com/chinrw/shuku/releases/download/nightly/shuku-macos-universal.dmg)，Intel 和 Apple Silicon 通用 |
| Android | [下载 arm64 APK](https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk) |

安装包没有经过 Apple 和微软的代码签名。macOS 第一次打开时在 Finder 里右键选“打开”，或者运行 `xattr -cr /Applications/Shuku.app`；Windows 的 SmartScreen 提示里选“仍要运行”。

`SHA256SUMS` 里是这些文件的校验值。

## 更新客户端

第一次使用应用内更新，需要手动安装一次带更新入口的客户端。安装后可在自带的启动页选择 **Stable（稳定版）** 或 **Nightly（开发版）**，也可以点“检查更新”（更新区同时显示在服务器列表页和首次打开的“添加服务器”表单页）。默认使用安装包的来源；改选后记在这台设备。启动时只在后台检查，不弹窗，不从阅读器跳走。

更新提示显示三段客户端版本，例如 `0.1.6`。切换渠道后，只有该渠道提供更高的版本才会提示更新。

点“下载并安装更新”后，Windows 和 macOS 通过 Tauri Updater 校验版本绑定的签名，成功后替换并重启客户端。Android 端会先检查一次性的“安装未知应用”权限（`REQUEST_INSTALL_PACKAGES`），通过后再在应用内经 HTTPS 下载所选渠道的 APK 并实时显示进度，校验 SHA-256 摘要（清单提供时）以及包名与 `versionCode`，交给系统 `PackageInstaller` 弹出确认安装界面，并在提交后立即删除应用私有缓存中的临时 APK（应用启动时也会自动清理残留的更新缓存）。两个渠道使用同一个 Android 包名（`io.github.chinrw.shuku`）、固定证书和递增的 `versionCode`，不必为了切换渠道先卸载。与固定证书不同的旧调试包不支持直接覆盖。

Linux 官方 Release 仍然只提供服务端。自行分发的 AppImage 只有在所选渠道清单提供匹配架构的签名包时才能应用内更新；`.deb` 由包管理器更新。

## 添加和切换服务器

第一次打开时是“添加服务器”页：

1. 填浏览器里打开 Shuku 用的那个地址，例如 `http://192.168.1.10:3002` 或 Tailscale 的 `https://nas.example.ts.net`。不写协议时按 `http`。离开输入框后客户端会读 `/api/info`，显示版本、本数和要不要令牌。
2. Android 17（`targetSdk 37`）及以上首次连接局域网书库时，请允许 Shuku 访问附近设备。授权后会重试刚才的地址；如果系统不再弹框，可在系统设置的 Shuku 应用权限里开启。能直接连通的公网服务器不需要这个授权。
3. 服务器要求令牌时填上设备令牌。
4. 名字默认取服务器在控制台设置的书库名，只在这台设备上用。

保存后直接打开那个服务器的网页端。在书库页点左上角的书库名回到服务器列表，可以切换到别的服务器、添加新的，或者点“编辑”修改地址、令牌、名字和删除。切回一个服务器时回到上次离开时的浏览页（书库、系列目录或详情页；不会把阅读器地址 `/a/[id]/read` 记作恢复页，避免冷启动落入没有返回栈的孤立阅读器）。

下次启动时，如果上次用的服务器在线，客户端直接打开它；不在线时停在服务器列表上，列表里显示每台服务器在不在线。

令牌被吊销后，打开服务器时会停在网页端的登录页（页内也提供“返回服务器列表”链接）。在控制台新建一个令牌，回到列表里“编辑”这台服务器换上新令牌。

## Android 离线书架

Android 客户端和服务器网页都更新后，打开一本书的书库详情抽屉、详情页（`/a/[id]`）或阅读器详情面板，点“保存到离线书架”，在客户端确认“下载到本机”。关闭离线下载/阅读界面（或点“取消”）会自动返回原来的在线页面并保留其下方的返回栈，不会覆写该服务器记下的恢复页；如果离线界面打开期间 Android 销毁了 `MainActivity`，启动页本地存储中短时有效、不含令牌的待返回标记会在下次启动页加载时自动恢复到该在线页面（同样不覆写 `lastUrl`）。书库要求认证时，用的是这台服务器在客户端保存的设备令牌。CBZ、ZIP 和散图书都能下载；局域网 HTTP 不需要 Service Worker。下载期间保持页面打开：离开下载页或退到后台会触发 `onStop` 取消未完成的下载，全部页面下载成功才会出现在本地书架。

断网重启 App 后，在启动页点“打开离线书架”。原生阅读器直接打开本机的页面，记住本机最后读到的位置以及设备默认与单本阅读设置，不向服务器补传进度。手机竖屏时，宽高比达到 `1.2` 及以上的跨页图按“书本方向”拆成左右两半显示，转正后的竖页和略宽/近方形单页（`< 1.2`）保持整张。点顶栏“设置”可分别配置设备默认（“书本方向”、独立控制点按/滑动/按钮的“翻页方向”以及“竖屏拆跨页”）与“这本书”的单本覆盖；遇到单张不想拆的完整跨页图时，也可点底栏“整页”/“拆开”临时整张查看当前页，翻走后自动恢复拆分。不同服务器的同号书分开保存；移除离线卷只清理本机副本和本机阅读记录，不动服务器归档。离线书架不自动更新卷内容，需要重下时先移除再下载。

离线阅读器定位为精简的单页原生阅读器，并非网页端阅读器的完整镜像：支持点按/滑动翻页与竖屏拆跨页，不支持双指缩放或拖动平移、条漫/纵向滚动模式、横屏双页并排、2x 超分及系列上下话切换。它按静态首帧画页显示（并按显存上限自动降采样），动图不播放动画。JXL 和 AVIF 下载为服务器生成的 JPEG，以便旧版 Android 也能读；这份离线副本不等于原归档备份。

## 限制

- 桌面客户端仍使用服务器提供的书库和阅读器，没有 Android 的本地离线书架。
- 在网页端用新窗口打开的链接（来源网址等）仅桌面端通过 `on_new_window` 交给系统浏览器（仅放行 `http`/`https`）；Android 不支持该回调，这类链接会在当前 WebView 内打开，按返回键回到书库。
- 还没有扫描控制台二维码添加服务器的功能。
- Android 版在 CI 上构建并运行 JVM 单元测试（`OfflineLibraryTest.kt`、`OfflineReadingTest.kt`、`UpdateInstallerTest.kt`），但仪器测试（`OfflinePageTest.kt`）未接入 CI，也尚未在真机上完整测过。

## 开发和构建

客户端的代码在 `app/`：`app/ui` 是启动页（不需要构建的 HTML、CSS 和 JavaScript），`app/src-tauri` 是 Tauri 2 的外壳（`app/src-tauri/Cargo.toml` 是独立的 Cargo workspace，服务端的 `cargo test` 和 clippy 不编译它），`app/src-tauri/gen/android` 是 Android 工程，`app/release.py` 负责版本校验和清单生成，`app/test/` 包含 Node 和 Python 测试。

在 Linux 上用 `flake.nix` 里的 `app` 开发环境编译、运行和测试桌面版：

```bash
cd app/src-tauri
nix develop ../..#app -c cargo tauri dev
nix develop ../..#app -c cargo clippy --all-targets -- -D warnings
nix develop ../..#app -c cargo test
nix develop ../..#app -c node --test '../test/*.test.js'
python3 -B ../test/release_manifest.py
```

在安装了 Android SDK 和 JDK 17 的环境（与 CI 相同）下，可以运行 Android JVM 单元测试：

```bash
cd app/src-tauri/gen/android
./gradlew :app:testArm64DebugUnitTest
```

外壳的工作方式：

- 窗口先打开 `app/ui/index.html`。服务器、令牌和更新渠道偏好存在这个本地源的 `localStorage` 里，服务器的页面是别的源，读不到它们。
- Tauri 2 权限能力配置（`app/src-tauri/capabilities/{launcher,android-lan,android-nav,android-offline}.json` 与 `app/src-tauri/build.rs`）把更新、Android 局域网授权、Android 延迟清理历史和 Android 离线书架等全部原生 IPC 命令严格限定在主窗口 `main` 的本地启动页，远端书库网页无法调用。Android 端的 `UpdateInstallerPlugin` 更是不暴露在 WebView 权限能力中，仅由 Rust 的 `install_client_update` 命令在内部调用。
- 打开服务器时按常规方式导航（`location.assign`），Android 端同时为该服务器源登记延迟清栈（`plugin:nav|arm_history_clear`）：只有当目标页确实渲染出 Shuku 界面且仍停留在该服务器的首条历史记录时，才清理身后的启动页与旧服历史。因此打开途中遇到 503 或断网时按返回仍可回到启动页，正常进入书库根页后按返回可直接退出并保留 Android 预测性返回动画。有令牌时先到 `/login?next=<上次的路径>#token=<令牌>&_shuku_server=<服务器 ID>`，网页端的登录页只在存在 `window.shukuApp` 时从片段里取出令牌登录，片段不会发给服务器，也不进服务器日志。打开任意服务器都会把 `_shuku_server=<服务器 ID>` 附进片段以隔离同源多服务器配置；Android 还会给查询串加上 `_shuku_open=<时间戳>` 绕过旧版服务器缓存的入口 HTML（返回启动页时剥离）。保存与读取 `lastUrl` 时都会过滤阅读器路径（`/a/[id]/read`，含百分号编码形式）及畸形编码路径。
- 外壳在每个页面加载前运行初始化脚本（`app/src-tauri/src/lib.rs`）：提取 `_shuku_server`（回退读取 `history.state.__shukuServer` 与 `sessionStorage['shuku.serverId']`），包装 `history.pushState`/`replaceState` 在单页导航中保留绑定，把 `?server=<服务器 ID>` 拼进 `home`，并仅在启动页或带有 Shuku 服务器上下文的页面挂载冻结对象 `window.shukuApp = Object.freeze({ home, android, offline })`（普通页内外部链接不挂载；原生 IPC 权限由 Tauri capability ACL 独立隔离）。`MainActivity.kt` 为每个 Activity 生命周期维护与 `WebView.canGoBack()` 同步的 `OnBackPressedCallback`，确保同进程重建 Activity（`ActivityRequested`）后返回键不失效，且在根页保留 Android 预测性返回动画。网页端（`web/src/lib/nativeApp.ts`，交互约定见[网页端文档（英文）](../web.md)）据此把书库页左上角的书库名改成 `home?server=<服务器 ID>&from=<当前地址>` 链接、在 `/login` 启用 `#token=` 登录并显示返回服务器列表链接，并在 `android && offline` 为真时通过 `offlineBookHref` 显示“保存到离线书架”入口。
- Android 发布版（`AndroidManifest.xml`、`build.gradle.kts`）与 macOS 版（`app/src-tauri/Info.plist` 中设置 `NSAllowsArbitraryLoads: true`）均允许明文 HTTP，局域网里的服务器（含 `nas.lan` 等非 IP、非 `.local` 域名）可直接用 `http` 连接。

### CI 和发布

Dependabot 每周分别检查客户端 Cargo 和 Android Gradle 依赖（`.github/workflows/dependabot.yml`）。依赖 PR 改到 `app/src-tauri/` 时，工作流会根据目标分支的版本号补升一次补丁版本，已经升过就不再改；补交后在新提交上重新运行 CI，继续校验版本递增和各平台构建。只有补丁更新会申请自动合并，其他更新需要人工合并。

`.github/workflows/clients.yml` 在 `app/**` 或客户端工作流有变化时检查 Linux 桌面端能编译和链接（`--no-bundle`），并为 Windows、macOS 和 Android 构建安装包。PR 检查调用同一工作流，不传发布签名密钥。推到 `main` 后产物在运行 Artifacts 里保留 14 天；`main` 上成功的推送构建和手动运行的 Clients 还会触发 `nightly.yml`，把同一批安装包与该提交的 Linux 服务端一起发布到 Nightly，不需要等到晚上或重新编译。推送正式版 `vX.Y.Z` 标签时 `release.yml` 带着下载标签调用它，把安装包和 `SHA256SUMS` 附加到 Release 上。

任何修改 `app/ui` 或 `app/src-tauri` 的提交（**包括人工 PR**）都必须把 `app/src-tauri/tauri.conf.json` 的 `version` 升为下一个三段版本（例如 `0.1.6`），否则 CI 中的 `app/release.py --base` 会直接失败。Stable 和 Nightly 发布同一版本时使用相同的构建号。Android 的 `versionName` 显示三段版本，`versionCode` 和 macOS 发布包的 `CFBundleVersion` 按 `主版本 × 1,000,000 + 次版本 × 1,000 + 补丁版本 + 1` 生成（次版本与补丁版本各占三位）。偏移量 1 让 `0.1.3` 对应 `1004`，可以覆盖原先构建号为 `1003` 的版本。

两个渠道各随 Release 附带 `client-update.json`。Stable 使用最新正式 Release 的附件，Nightly 使用 `nightly` 的固定下载地址。为兼容旧版更新器，清单及桌面更新签名使用自动生成的完整版本（例如 `0.1.6+1007`）。清单还列出构建号、渠道、APK 地址与可选的 `android_sha256` 校验值，以及各桌面架构的签名和更新包地址。macOS 用户首次手动安装用 `.dmg`，应用内更新用签名的 `.app.tar.gz`。

发布 Android 客户端时必须沿用仓库已有的 `ANDROID_KEYSTORE_BASE64`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS` 和 `ANDROID_KEY_PASSWORD`。CI 先用 `apksigner` 校验发布证书的 SHA-256 摘要，再用 `apkanalyzer` 校验 `application-id`、`version-code`、`version-name` 以及 `android.permission.ACCESS_LOCAL_NETWORK` 和 `android.permission.REQUEST_INSTALL_PACKAGES` 权限后才发布。无发布凭据的 PR 只验证构建，不发布调试签名 APK。

桌面两个渠道共用一把 **Tauri updater 签名密钥**，不使用 Android keystore。CI 从仓库变量 `TAURI_UPDATER_PUBLIC_KEY` 读取 Tauri 生成的 `.pub` 文件内容，构建时内置到 `plugins.updater.pubkey`，不是安装时从远端取公钥；私钥和密码分别存在仓库 Secrets `TAURI_SIGNING_PRIVATE_KEY` 和 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，另行离线备份。不要为新版本重新生成密钥，否则已安装的客户端无法验签。这个签名不代替 Apple 公证或 Windows Authenticode。

在持有现有桌面密钥的机器上配置一次即可。以下两条命令从文件读取，不需要把密钥粘贴到命令行或聊天中：

```sh
updater_key='/path/to/shuku-updater.key'
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo chinrw/shuku < "$updater_key"
gh variable set TAURI_UPDATER_PUBLIC_KEY --repo chinrw/shuku < "$updater_key.pub"
```

如果私钥有密码，用 `gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo chinrw/shuku` 在隐藏提示中输入密码。CI 发布清单前会用同一公钥和 `minisign` 校验每个桌面更新包。没有密钥的提交检查不发布。
