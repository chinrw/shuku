# 服务端手册

[English](../server.md) | 简体中文

Shuku 扫描本地 ZIP 漫画归档和散图文件夹，提供搜索、图片和阅读进度 API。从源码运行需要 Nix、一个已有的内容目录，以及一个独立的数据目录。网页端构建产物默认从 `web/build` 读取；未构建网页端时仍可使用 API。

## 首次扫描

在仓库根目录运行：

```bash
nix develop -c cargo run -p shuku-server --bin shuku -- scan \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

Shuku 不修改也不重新打包内容目录里的文件，只在网页端明确连文件删除一本书时删掉它的原文件；内容目录可以只读挂载（包括放在 NFS/SMB 网络盘上），这时网页端不提供删除文件。数据目录不存在时会自动创建，不能与内容目录相同或互相包含，且**必须放在本地 POSIX 文件系统**（本机硬盘/SSD/NVMe）：SQLite WAL（`shuku.sqlite-wal`、`shuku.sqlite-shm`）与 2 GiB `mmap_size` 依赖本地 POSIX 文件锁和共享内存，放在 NFS/SMB 上可能导致 `SQLITE_IOERR` 或静默数据库损坏。数据库保存在 `shuku.sqlite`，缩放图片变体保存在 `cache/images/`，可选的 2x 超分缓存保存在 `cache/upscale/`（启用 GPU 超分时另建 `cache/mesa/` 存放 Vulkan 着色器缓存）。

扫描递归遍历普通文件，不跟随符号链接，只认三种书：扩展名是 `.zip` 或 `.cbz` 的 ZIP、改成图片扩展名但按魔数是 ZIP 的文件，以及散放图片的文件夹（7z、RAR、PDF 以后再加）。其他文件不读，只在扫描结果里计为“其他文件”，不列进问题页。

直接包含图片文件的子目录算一本书（LANraragi 不读这种散放的图片），页面按文件名自然序排列，子目录另算，标题取文件夹名。文件夹书里以 `.` 开头的图片文件无论设置如何都会跳过。文件夹大小按其中图片总大小计算，判断变化时看文件夹本身的修改时间和每张图的文件名、大小、纳秒级修改时间，页面改名、互换、增删都能发现；改成图片扩展名的 ZIP 按魔数当单独的归档扫描，不算文件夹的页面；快速指纹由每张图的文件名、大小和首尾各 64 KiB 算出，整个文件夹移动或改名后仍对应原来的记录。内容目录根目录直接放着的图片不成书。

按设置跳过的隐藏目录里已入库的书保持原样，不当作失踪。扩展名是 ZIP 但内容不是、损坏的文件和读不了的目录或文件会分别记入失败或不可读列表，不妨碍其他文件入库。ZIP 完好、只是个别页读不出尺寸的书照样入库，坏页记日志并列在控制台的问题页。读不了的子目录里已入库的记录保持原样，不当作失踪。只要有扫描失败的文件，`scan` 就以非零状态退出。

## 启动服务

```bash
nix develop -c cargo run -p shuku-server --bin shuku -- \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

默认监听 `0.0.0.0:3002`。启动先从 SQLite 构建索引，再开始监听并在后台扫描。启动日志中的 `count`、`read_ms` 和 `elapsed_ms` 分别是索引本数、从 SQLite 读取耗时，以及读取加建索引的总耗时。后台扫描结束后换入新索引，正在使用旧快照的请求可以继续完成。

所有参数都支持环境变量，命令行参数优先。所有参数都是全局参数，可以放在 `scan` 或 `token` 子命令前后：

| 参数 | 环境变量 | 默认值 |
| --- | --- | --- |
| `--content-dir` | `SHUKU_CONTENT_DIR` | 启动服务和 `scan` 必填；`token` 不需要 |
| `--data-dir` | `SHUKU_DATA_DIR` | 必填 |
| `--web-dir` | `SHUKU_WEB_DIR` | `web/build` |
| `--listen` | `SHUKU_LISTEN` | `0.0.0.0:3002` |
| `--settings` | `SHUKU_SETTINGS` | 不用 |
| `--upscale-bin` | `SHUKU_UPSCALE_BIN` | 不用（GPU 2x 超分可执行文件，例如 `realesrgan-ncnn-vulkan`；与 `--upscale-cpu-bin` 任设其一即启用按需超分） |
| `--upscale-cpu-bin` | `SHUKU_UPSCALE_CPU_BIN` | 不用（原生 CPU 2x 超分可执行文件，例如 `shuku-upscale-cpu`；可单独运行或与 GPU 组成混合池） |
| `--upscale-mode` | `SHUKU_UPSCALE_MODE` | 不用（`gpu`、`cpu` 或 `hybrid`；在 `--settings` 之后生效，覆盖 `--settings` 中的 `server.upscale_mode` 并持久化到 SQLite；省略时保留控制台或文件保存的模式） |
| `--upscale-gpu` | `SHUKU_UPSCALE_GPU` | `0`（非负 Vulkan GPU 编号） |
| `--upscale-tile` | `SHUKU_UPSCALE_TILE` | `512`（GPU 分块边长，范围 `64`–`512`，上限 512 以免核显计算超时） |
| `--upscale-cpu-tile` | `SHUKU_UPSCALE_CPU_TILE` | `96`（CPU 分块边长，范围 `64`–`512`，默认 `96` 以完整驻留 L3 缓存、避免与核显抢内存带宽） |
| `--upscale-cpu-threads` | `SHUKU_UPSCALE_CPU_THREADS` | `4`（CPU 推理线程数，范围 `1`–`64`） |
| `--upscale-max-edge` | `SHUKU_UPSCALE_MAX_EDGE` | `1600`（范围 `256`–`8192`，超过该边长的页面跳过超分） |
| `--upscale-model` | `SHUKU_UPSCALE_MODEL` | `realesr-animevideov3`（仅允许 ASCII 字母、数字、`-`、`_`、`.`，不能以 `-` 开头或含 `..`） |
| `--upscale-models-dir` | `SHUKU_UPSCALE_MODELS_DIR` | 不用（可选，包含自定义 NCNN `.param`/`.bin` 权重的模型目录） |

`--settings` 指向一个 JSON 文件，启动时把其中写到的控制台设置套用并存进数据库，没写的项保持控制台里的值。格式和控制台设置接口的请求相同，例如：

```json
{
  "scan": { "series_from_top_dir": true, "extra_skip": ["@eaDir"] },
  "server": { "name": "漫画", "allowed_hosts": ["nas.example.ts.net"] }
}
```

`scan` 可以有 `watch`、`scan_hidden`、`scan_interval_hours`、`extra_skip`、`series_from_top_dir`，`server` 可以有 `name`、`detect_webtoons`、`allowed_hosts`、`upscale_cache_max_mb`、`upscale_mode`（`"gpu"`、`"cpu"` 或 `"hybrid"`）。文件里有不认识的字段、超出范围的值，或在启用超分的实例上指定了未配置后端的 `upscale_mode` 时，服务会直接拒绝启动（与控制台校验一致）。启动时先套用 `--settings`，再套用显式传入的命令行 `--upscale-mode` / `SHUKU_UPSCALE_MODE`，因此命令行参数优先于配置文件并同样写入 SQLite。服务运行时仍可以在控制台改，下次启动会被文件里的值盖回去。NixOS 模块用它把这些设置写进配置，见 [nixos.md](nixos.md)。

默认网页端和 `/api` 不需要令牌。要开启令牌认证，先在控制台设置页的“设备令牌”里新建一个、在这台设备上登录，再打开“网页端也需要令牌”。没有设备能登录时，在服务器上运行令牌命令新建后再到 `/login` 输入：

```bash
shuku --data-dir /path/to/shuku-data token create "客厅 iPad"
shuku --data-dir /path/to/shuku-data token list
shuku --data-dir /path/to/shuku-data token revoke 1
```

令牌命令直接读写 SQLite，不加载书库内存快照，不需要 `--content-dir`，只需 `--data-dir`（或 `SHUKU_DATA_DIR`）；服务运行时也能用，马上生效。

外部脚本和 agent 可直接通过 `http://<服务器>:3002/api` 下的 HTTP API 访问书库，接口说明见 [API 文档](api.md)。开启令牌认证后，在控制台新建设备令牌并通过 `Authorization` 头传入：

```bash
curl -H "Authorization: Bearer shuku_…" http://nas:3002/api/admin/sources/review
```

### 部署模型与防护边界

- **私有网络单人定位**：Shuku 面向个人设备与受控私有网络（`localhost`、局域网或 Tailscale 等私网 VPN），并非公网多租户部署。
- **Host 与同源检查**：服务端只接受 Host 是 IP 地址、`localhost`、`*.localhost` 或不带点的主机名（例如 `nas:3002`）的请求，其他域名返回 421（防 DNS rebinding）。用带点的名字访问（Tailscale 完整域名、`.local` 或自定义域名）时，先用 IP 打开控制台，在设置页的“允许的域名”里加上它。控制台、认证及各类写接口还强制同源检查（`Sec-Fetch-Site` 与 `Origin` 对齐 `Host`）；阅读进度（`PUT /progress`、`PUT /finished`）与只读 JSON `POST` 查询接口不套用 `same_origin`，依赖 `Host` 校验、CORS 预检以及仅在 `GET /api/info` 输出 `Access-Control-Allow-Origin`。
- **中文诊断文案**：命令行 `--help`、日志以及 API 返回的人类可读 `error`、元数据 `paused` 原因和来源审核 `diff.changes` 文本均固定为简体中文；脚本和 agent 应依据 HTTP 状态码与结构化枚举字段分支判断。
- **内存规划**：全量快照重建期间，旧快照会保留在 `ArcSwap` 中供在途请求完成，因此峰值内存约为稳态的 2 倍（例如 30 万本书稳态约 209 MiB、重建峰值约 420+ MiB）。内存与 SQLite 边界见[存储与搜索（英文）](../storage.md#memory-envelope-and-single-node-sqlite-boundaries)。

相对路径以进程的工作目录为准。按 Ctrl-C 停止 HTTP 服务。

## 装到主屏幕和离线阅读

网页端可以装成应用（PWA），并缓存读过的页面，没网时也能打开书库和读过的书。浏览器只在 HTTPS 下提供这些功能，局域网的 `http://` 地址只能“添加到主屏幕”，没有离线缓存。最简单的 HTTPS 是 Tailscale：服务只监听本机，由 `tailscale serve` 转发：

```bash
shuku --content-dir … --data-dir … --web-dir web/build --listen 127.0.0.1:3002
tailscale serve --bg 3002
```

然后在控制台设置页的“允许的域名”里加上这台机器的 `*.ts.net` 名字。iPhone 和 iPad 上用 Safari 打开这个地址，点分享按钮里的“添加到主屏幕”；Android 上用 Chrome 打开，菜单里选“安装应用”。

缓存分四份，各有上限，超出时先删最早存进去的：

- 网页端自己的文件，每次升级换一份。
- 阅读器加载过的页面图片（包括超分图），最多占浏览器给这个网站的空间的四分之一，并且不超过 1 GiB。一张图超过上限的四分之一时不存。
- 封面和页面缩略图，最多 200 MiB。
- 书库、系列页、详情和页面清单的接口结果，最多 30 MiB。有网时总是向服务端要最新的，只在连不上时用上次的结果。

图片地址带版本号，重扫换版后会使用新地址。打开了“网页端也需要令牌”时，退出登录或令牌被吊销（接口返回 401）后，这台设备上缓存的接口结果和图片会被清掉。离线时阅读进度上报会失败，阅读器显示错误，回到网上后不会自动补传；控制台、标签编辑和其他写操作离线时都不能用。

## 内容变化与缓存

扫描按路径、修改时间和大小识别变化。新文件的初始标题取文件名（去掉扩展名），加入时间取文件的修改时间（在未来时取扫描时间），并标记为新书；已有归档的人工元数据和进度会保留。

正常扫描对新书只计算快速指纹（文件大小加首尾各 64 KiB）；核实移动或副本内容变化时才读完整文件。服务启动和扫描结束后，后台任务对缺少 `content_hash` 的归档单遍同时计算整文件 BLAKE3 和入库前查重用的页面指纹（Unix 上至少 4 页且压缩页数据达到 256 KiB 的 ZIP 会把页面校验并行拆到最多 8 个线程，与整文件 BLAKE3 同时进行）；若 ZIP 个别条目损坏，则退回仅记录整文件 BLAKE3，保证副本去重仍可用。结果经写队列分批提交，中途按 Ctrl-C 不会丢已算好的记录，下次启动从剩余归档继续。单独运行 `shuku scan` 不跑后台指纹任务。

指纹计算结束后，同一后台任务先归并逐字节相同的 ZIP 副本，再为旧库中已有完整指纹但缺页面签名的归档补建页面指纹（供 [API 文档](api.md) 中的入库前查重使用）。旧库补算以 32 本为一批经 `rayon` 并行处理，不阻塞 HTTP 服务；页面无法完整读取的归档不登记签名，留待下次指纹任务重试。扫描发现内容变化后，完整指纹和旧页面签名都会失效。

以 `.` 开头的目录和文件默认不扫描，它们通常是下载工具的临时目录，常常只有那个程序自己能读；需要时在控制台设置页打开。设置页的“额外跳过”可以再列一些目录或文件名（逗号分隔，可用 `*`，例如 `@eaDir, *.part`）；按设置跳过的地方已入库的书保持原样，不当作失踪。

只有命令行启动参数（`--content-dir`、`--data-dir`、`--web-dir`、`--listen`、`--settings` 以及可选的 `--upscale-*` 参数）通过命令行或环境变量配置。其余设置在控制台设置页里改（其中扫描和服务项也可以用 `--settings` 文件在启动时设定），存在数据库的 `setting` 表里，所有设备共用、立即生效：文件监视开关（`watch`）、扫描隐藏条目（`scan_hidden`）、额外跳过的名字（`extra_skip`）、定时扫描间隔（`scan_interval_hours`，从上一次扫描结束算起，默认 0 表示不定时，作为文件监视的后备；服务启动总会扫描一次）、第一级目录是否为一部作品（`series_from_top_dir`，见[系列和卷](#系列和卷)）、书库名（`name`）、条漫自动判断（`detect_webtoons`）、允许的域名（`allowed_hosts`）、超分缓存上限（`upscale_cache_max_mb`，默认 2048 MiB，`0` 表示不限制）和超分算力模式（`upscale_mode`：`gpu` / `cpu` / `hybrid`）。

扫描确认文件缺失后，这本书从书库、搜索、最近阅读、系列和推荐中隐藏。旧链接仍可查看详情、进度和分类，控制台的“问题 → 文件丢失”可以手动删除记录。把文件放回原处，或在内容目录内找到相同快速指纹的新文件，下次扫描会恢复原 ID。已有书库的内容根目录为空时，扫描报错并保留上次状态，避免网络盘未挂载时隐藏整库。旧记录已有完整指纹时，还要核对完整指纹才能按移动认回。

新扫描的 ZIP 在后台完整指纹算完后，若与较早入库的 ZIP 逐字节相同，就共用较早的书库编号。详情、阅读器和下载都可以使用另一份仍在的文件，不必等下次扫描。升级前已各有编号的书不会自动合并：在“问题 → 重复文件”核对同组路径，选择要保留的编号。合并取标签和分类的并集、最近的翻页进度，任一本已读完就保留已读完；两条记录的标题不同时用所选记录的标题。原文件都保留，详情页删除时须选择具体路径。只有标题相同、页数相同或重新压过的归档不会因此合并。

服务运行时监视内容目录（Linux 上用 inotify）。有文件新增、改动、删除或移动后，等目录安静 10 秒再整体扫描一次并补算指纹；事件一直不停时（例如正在复制一大批文件），从第一个事件起最多等 2 分钟也扫一次。整体扫描对没变的文件只比较大小和修改时间。打开和读取文件的事件不触发扫描，跳过隐藏条目时隐藏目录里的变化也不触发，也不进隐藏目录加监视，所以下载工具只有自己能读的临时目录不影响监视。目录逐个加监视，新建或移进来的目录在下一次扫描前补上；加不上的目录（例如没有读权限）在日志里有一条警告，其余照常监视。已经有扫描在跑时，等它结束再扫。监视建不起来时（inotify 的监视数用完，或内容目录在不支持 inotify 的网络文件系统上）日志里有一条警告，服务照常运行，只是新文件要等手动扫描、定时扫描或重启才入库。控制台设置页“扫描”里的“自动扫描新文件”可以随时关掉或打开监视，改了立即生效。

服务运行期间单独执行 `scan` 只会更新数据库，不会通知已有服务进程；需要立即反映到搜索结果时，重启服务或调用 `POST /api/admin/refresh`。

客户端应原样使用 [API 文档](api.md) 返回的图片 URL。图片请求必须带 `v`，缺失返回 400，版本不符返回 404。文件已变化但尚未重新扫描时返回 409，不会把新内容缓存到旧 URL。`w` 只能是 720、1080、1440 或 2160；原图不比请求宽度大或者是动图（GIF、APNG、动画 WebP）时直接返回原图。超过 6400 万像素的图片不缩放，返回 422。缩略图始终为 JPEG，小封面不放大。JPEG 质量固定为 85。

同一秒内等长改写的 ZIP 也会在读图时返回 409。旧库还没记过高精度文件标识的 ZIP，只在请求图片时核对首尾快速指纹；发现不符就让下次扫描重建这一本的页面清单，不必为升级重读整库。

JPEG、PNG、GIF、WebP、AVIF、JXL 和 BMP 都可以读取原图并生成 JPEG 变体。AVIF 和 JXL 使用额外的 Rust 解码器；Nix 环境中的 NASM 只用于编译 AVIF 解码器的 x86 汇编，不需要系统图像库。

### 按需本地 2x 超分

只要配置了 `--upscale-bin`（GPU）和/或 `--upscale-cpu-bin`（CPU），服务端即启用按需本地 2x 超分，全程不修改任何源归档。管线设计、色彩/黑白灰度编码与 EMA 调度细节见[服务端设计（英文）](../design.md#on-demand-local-2x-upscaling)；HTTP 参数与 `X-Shuku-Upscaled` / `Server-Timing` 响应头见 [API 文档 · 图片](api.md#图片)。

- **算力模式与热切换**：`upscale_mode`（`gpu`、`cpu` 或 GPU+CPU 并行 `hybrid`）可在控制台免重启切换，也可通过 `--settings` 或 `--upscale-mode` 启动指定。GPU 任务执行 `<upscale-bin> -n <model> -s 2 -t <tile> -j 1:1:2 -g <gpu> -f png`（`upscayl*` 同时传 `-z 2`，`tile > 256` 超时或 Vulkan 报错时自动以 `-t 256` 重试一次）；CPU 任务执行 `<upscale-cpu-bin> -n <model> -m <models_dir> -s 2 -t <cpu_tile> -j <cpu_threads> -f png` 并设置 `GOMP_SPINCOUNT=5000`。
- **磁盘缓存与淘汰**：校验通过的 2x 结果以 92 质量 JPEG 原子写入 `<data_dir>/cache/upscale/`（`.tmp/` 临时文件由 RAII 自动清理）。总大小超过 `upscale_cache_max_mb`（默认 `2048` MiB，`0` 表示不限制）时，后台防抖 LRU 任务按最旧修改时间淘汰 `.jpg` 至上限的 90%。`DELETE /api/admin/cache` 会一并清理 `cache/images/` 与 `cache/upscale/`。

Shuku 与外部 NCNN 超分程序（`realesrgan-ncnn-vulkan`、`upscayl-bin`）都不会在运行时联网自动下载模型权重：

- **默认内置模型（无需额外下载）**：Nixpkgs 的 `realesrgan-ncnn-vulkan` 包与官方 GitHub Release 压缩包均已内置 `models/realesr-animevideov3-x2.{param,bin}`。传入 `--upscale-bin /path/to/realesrgan-ncnn-vulkan` 后，配合默认的 `--upscale-model realesr-animevideov3` 即可直接使用。
- **仅用 CPU**：Nix 的 `shuku-upscale-cpu` 包自带默认 2x 模型，启动 Shuku 时传入 `--upscale-cpu-bin /path/to/bin/shuku-upscale-cpu` 即可。其他安装方式下，如果模型不在可执行文件旁的 `models/` 或 `../share/models/`，请用 `--upscale-models-dir` 指定目录。混合模式下先查 GPU 包，再查 CPU 包；手动指定的目录优先。
- **自定义 2x 模型**：CPU 伴生程序会在裁剪前逐块检查倍率。误选 3x 或 4x 模型时，服务端返回普通页面，不缓存裁错的图片。如需使用社区 NCNN 模型（例如 `2x_AniScale2S_Compact` 或 `2x_Ani4Kv2_G6i2_Compact`），将 `.param` 与 `.bin` 文件放入本地目录，再传入 `--upscale-models-dir /path/to/models --upscale-model <模型名>`。

在非 NixOS 的 Linux 环境（Debian、Ubuntu、Arch 或容器配合静态发布包）中启用超分只需几步：

1. 安装系统 Vulkan 驱动（AMD/Intel 核显通常为 `mesa-vulkan-drivers`，NVIDIA 安装闭源驱动），并确保运行 `shuku` 的用户对 `/dev/dri/renderD128` 具备读写权限（一般加入 `render` 或 `video` 组）。
2. 下载解压 `realesrgan-ncnn-vulkan`（保持压缩包自带的 `models/` 目录与可执行文件同级），或通过发行版包管理器安装。
3. 启动 `shuku` 时加上 `--upscale-bin`（或环境变量 `SHUKU_UPSCALE_BIN`）；在只读加固的 systemd 服务里建议将 `MESA_SHADER_CACHE_DIR` 指向数据目录：

```bash
MESA_SHADER_CACHE_DIR=/path/to/shuku-data/cache/mesa \
./shuku \
  --content-dir /path/to/comics \
  --data-dir /path/to/shuku-data \
  --upscale-bin /opt/realesrgan/realesrgan-ncnn-vulkan \
  --upscale-tile 512 \
  --upscale-max-edge 1600
```

在 Docker 或 Podman 中，通过 `--device /dev/dri/renderD128:/dev/dri/renderD128` 映射渲染节点并挂载超分程序与模型目录即可。不传 `--upscale-bin` 时，Linux 静态发布包完全不依赖 Vulkan 或任何模型文件。

搜索的 `limit` 范围为 1 到 200，超出范围返回 400。未知 API 路径返回 JSON 404；只有 `/api` 以外的路径才使用网页端的 `index.html` 回退。

## 系列和卷

按卷或按话出版的作品，每卷或每话是一本书，扫描按路径把它们归成一个系列。书库页默认每个系列只显示一张卡，点开是系列页，列出全部成员；阅读器读完一本时提示打开下一本。

扫描认这些放法：

- 作品一个文件夹，每卷的名字只有卷号，例如 `寄宿学校的朱丽叶/VOL_1/`（散图文件夹）、`作品/第01卷.zip`、`作品/v03.cbz`。系列名取上一层文件夹名，书的标题换成“系列名 第1卷”，搜作品名也能搜到各卷。名字只有数字或无单位的（`作品/01.zip`、`作品/第01.zip`、按话分的 `结界女王/032/`、几话合在一起的 `001-005/`）分不清是卷还是话，标题写成“结界女王 032”，范围按头一个数排。
- 按话分的，名字是 `第01話`、`第10.2话`、`第3回`、`12話`、`Ch.5` 这样的，也归进上一层文件夹的系列，标题写成“系列名 原名”。话数可以有小数，`第10話`、`第10.2話`、`第11話` 依次排。`第N話` 后面跟什么字都行（`第26話_試看`、`第5話 标题`）；`12話`、`Ch.5` 这类后面要隔着空格、下划线或括号才跟别的字。
- `番外`、`番外1`、`番外篇 2`、`特典`、`附录`、`外传`、`特别篇`、`Extra`、`Omake` 这类附加篇同样归进上一层文件夹的系列，排在正篇（卷和话）后面，彼此按自己的序号排，没有序号的在最前。只有这一组里已经有正篇时番外才归进去：同人志书库里作者文件夹下只有 `番外.zip`、`外传.zip` 时不当作系列，正篇入库后的那次扫描再归进去。
- 文件名里有作品名和卷号，例如 `回复术士的重来人生 第1卷.zip`、`Berserk v01.cbz`、`作品 Vol.2.zip`。同一个文件夹里卷号前面那部分相同的归成一个系列，标题不变。

快照构建时复用同一套编号解析规则，按系列内全部可见成员（优先看路径末段，再看剥去系列名后的标题）判断显示单位：除番外外全部明确为卷时标“卷”，全部明确为话时标“话”，只要存在裸数字、无编号或卷话混杂就保持中性（界面显示“本”），既不把话误标成卷，也不把真卷或未知序号硬判成话。已入库的历史数据升级后直接从既有路径和标题生效，无需重扫。

卷号要在名字末尾。`(コミックグレープ Vol.67) [無修正]` 这样卷号夹在中间的不算，`[汉化组]v2` 这种紧贴在前文后面、只有一位数字的 `v` 也不算（通常表示第二版）。直接放在内容目录下的书不归组。只有一本的系列不当作系列显示，第二本入库后才出现。

普通漫画书库的第一级目录往往就是一部作品，里面的名字五花八门（`VOL_01`、`044-044`、`第29.5話`、`番外1`、`EPUB`）。这时在控制台设置页“扫描”里把“系列”改成“第一级目录为一部作品”：内容目录下每个第一级文件夹就是一个系列，里面的书不管叫什么、放在第几层都归进去。认得出卷号、话数或番外的仍按上面的规则排序和改标题，认不出的排在最后、按入库顺序，标题加上作品名（名字里已经有作品名的不加）。第一级文件夹本身就是一本书（里面直接是图片）时仍是单独一本，直接放在内容目录下的文件也不归组。归组依据是第一级文件夹的路径，作品文件夹下直接放卷的系列开关前后是同一个系列，编号不变。同人志书库的第一级常常是按月份或作者分的文件夹，不要打开。改了以后从下一次扫描起生效，已经归进系列的书不重新归组。

每次扫描结束前，还不属于系列的已入库书也按同样的规则认一遍，所以系列功能之前入库的书升级后第一次扫描就会归组。这些书的标题只在还是文件名时才换，编辑过或从 LANraragi 导入的标题不动。

开了 ComicInfo 功能时，新书的 ComicInfo.xml 有 `Series` 和 `Number`（没有 `Number` 时用 `Volume`）就以它为准，按系列名归组，不管放在哪个文件夹，序号决定顺序，标题不按路径加卷号。同一个文件夹在开 ComicInfo 之前已经按路径归成了系列时，新卷跟着原系列。从 LANraragi 导入的书不用 ComicInfo，只按路径归组。整个系列的文件夹搬到别处后，扫描按指纹认回各卷，之后加进新位置的卷仍归入原系列。只移动部分卷、还有卷找不到，或把各卷分散到不同目录，都保留原来的归组依据；分几次搬到同一位置也可以，最后一卷到齐后才切换。新位置已有另一个系列时不会自动合并。

## 从 LANraragi 迁移

迁移工具把 LANraragi（LRR）的标题、标签、简介、加入时间、来源、分类、Tankoubon 和阅读进度导入 Shuku，可以反复运行，每次以 LANraragi 为准。扫描前后都可以运行：它按文件路径对应归档，已经扫描入库的直接写入，还没扫描到的暂存起来，`shuku` 扫描到那个文件时自动套用。服务端在运行时也可以导入；要让已入库归档的变更马上出现在搜索结果里，可以调用 `POST /api/admin/refresh`（否则等下次扫描重建快照，或重启服务）。

```bash
nix develop -c cargo run -p shuku-migrate-lrr -- \
  --redis redis://127.0.0.1:6379/0 \
  --lrr-content-dir /LRR/看到的/内容目录 \
  --data-dir /path/to/shuku-data
```

`--redis` 填 LANraragi 所用 Redis 的地址，路径部分是元数据所在的库编号（默认 `redis://127.0.0.1:6379/0`）。`--lrr-content-dir` 填 LANraragi 自己记录的内容目录，工具用它把绝对路径换成相对内容目录的路径；它和 Shuku 的 `--content-dir` 可以不同。`--data-dir` 也支持通过 `SHUKU_DATA_DIR` 传入。路径不在这个目录下的记录不导入，会列在输出里。LANraragi 里没有 `date_added` 标签的归档用匹配路径的文件修改时间作为加入时间，即使它已是书的副本路径；输出里会报告数量。导入了 LANraragi 元数据的独立记录不会自动并入另一本书，避免丢失它的标题等人工资料。

## 元数据功能

控制台设置页的“元数据”卡片提供内置的文件名解析、`ComicInfo.xml`、Bangumi 和 AniList 等来源，默认都关着。打开“新书自动运行”后，只对扫描新加入的书生效，从 LANraragi 迁移来的书保持原有元数据；单本书可以在详情页的“获取元数据”里手动运行。接口和各项设置的含义见 [API 文档](api.md) 的元数据一节。

在设置卡片中填写的在线来源凭据保存在数据目录的 SQLite 里，接口不会再返回它们。服务端访问外部元数据接口走 `HTTPS_PROXY` 等代理环境变量。

同人志和普通漫画适合各跑一个实例：同一个 `shuku` 程序，各自的内容目录、数据目录和端口。设置存在各自的数据库里，各自配置不同的元数据来源与系列归组规则。两边的搜索、分类和阅读进度不互通。

导入 LANraragi 或合并副本不会把自动任务转给带 LANraragi 身份的主书；明确通过接口排队的任务保留。从 schema 17 升级前的队列没有记录任务来源。如果带 LANraragi 身份的书上已有这样的排队任务，查到的结果先放候选，不直接覆盖。

在线来源可以设成“查到的先放进候选”。这时后台查到的结果不直接写入，等人或 agent 通过 `/api/metadata/candidates` 读取、改写（例如把 AniList 的英文标签译成中文）后批准。已经入库的书可以用 `POST /api/metadata/queue` 成批放进某个来源的队列。

## Docker 部署

多架构镜像（`linux/amd64` 与 `linux/arm64`）发布在 `ghcr.io/chinrw/shuku`：

- 推送正式 `vX.Y.Z` 标签时发布 `ghcr.io/chinrw/shuku:latest`、`:vX.Y.Z` 与 `:vX.Y`。
- `main` 分支有服务端、网页端或 `Dockerfile` 更新时自动发布 `ghcr.io/chinrw/shuku:nightly`。

镜像内置 `/usr/local/bin/shuku`、`/usr/local/bin/shuku-migrate-lrr` 以及构建好的网页端 `/usr/local/share/shuku/web`，默认环境变量为 `SHUKU_CONTENT_DIR=/comics`、`SHUKU_DATA_DIR=/data`、`SHUKU_WEB_DIR=/usr/local/share/shuku/web`、`SHUKU_LISTEN=0.0.0.0:3002`。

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

- **本地构建**：在源码根目录执行 `docker build -t shuku .`（或在 `docker-compose.yml` 中把 `image:` 替换为 `build: .`）。
- **非 root 运行**：设置 `user: "<uid>:<gid>"`（或 `--user`）以匹配宿主机 `/path/to/shuku-data` 的属主；`/comics` 只需要读权限。
- **执行子命令**：镜像的 `ENTRYPOINT` 为 `shuku`，可直接通过 `docker exec shuku shuku token create 手机` 或 `docker exec shuku shuku scan` 执行管理命令；运行 LANraragi 迁移工具时覆盖入口即可：

```bash
docker run --rm --network host \
  -v /path/to/shuku-data:/data \
  --entrypoint shuku-migrate-lrr \
  ghcr.io/chinrw/shuku:latest \
  --redis redis://127.0.0.1:6379/0 \
  --lrr-content-dir /content \
  --data-dir /data
```

- **声明式配置**：如需使用 `--settings` 声明式 JSON，只读挂载到容器（例如 `/path/to/settings.json:/settings.json:ro`）并设置 `SHUKU_SETTINGS=/settings.json`。
- **可选 2x GPU 超分**：基础镜像保持精简，不含 Vulkan 驱动和超分程序。如需在 Docker 内启用 GPU 超分，可基于本镜像派生一层安装 `mesa-vulkan-drivers`（或对应显卡的 Vulkan 用户态驱动）与 `realesrgan-ncnn-vulkan`（保留同目录 `models/`），在 Compose 中映射 `devices: ["/dev/dri:/dev/dri"]`（非 root 运行时按需补充宿主机 `render`/`video` 组 GID 到 `group_add`），并设置 `SHUKU_UPSCALE_BIN` 与 `MESA_SHADER_CACHE_DIR=/data/cache/mesa`。

## 使用发布包

[Linux x86_64 Nightly 服务端](https://github.com/chinrw/shuku/releases/download/nightly/shuku-nightly-x86_64-linux.tar.gz)和正式版使用相同的打包方式。Nightly 跟随 main 上成功的 Clients 构建；只有服务端改动时，也可以手动运行 Clients 发布当前 main 的开发版。校验文件为同一 Release 的 `SHA256SUMS`。

推送 `vX.Y.Z` 形式的标签（例如 `git tag v0.1.0 && git push origin v0.1.0`）后，GitHub Actions 构建并发布 `shuku-<标签>-x86_64-linux.tar.gz`、`SHA256SUMS`、`ghcr.io/chinrw/shuku` 多架构 Docker 镜像，以及同一个 Release 里的桌面和 Android 客户端安装包（见 [clients.md](clients.md)），在仓库的 Releases 页面下载。包里有静态链接（musl）的 `shuku` 和 `shuku-migrate-lrr`，不依赖系统库，NixOS 上也能直接运行；网页端构建产物在 `web/build`。

在解压出的目录里运行 `./shuku`，默认的 `--web-dir web/build` 就能找到网页端；从别的目录运行时用 `--web-dir` 指向它。其余参数与上文相同。
