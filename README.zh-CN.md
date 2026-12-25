# Shuku

[English](README.md) | 简体中文

Shuku（拼音“书库”）是一个自托管的漫画与同人志书库服务：指向你的收藏目录，即可按标题或标签搜索、在浏览器或客户端阅读，并在设备间同步阅读进度。它面向几十万本规模的个人书库。按卷出版的漫画和同人志可以放在同一个库里，也可以运行多个实例，各自配置元数据来源与系列归组规则。

网页端与客户端界面目前仅提供简体中文。

![Shuku 桌面端与手机端书库界面](docs/assets/desktop-mobile-hero.webp)

## 快速开始

Shuku 支持通过 **Docker**（`linux/amd64` 与 `linux/arm64`）、Linux 预编译包，或 **Nix / NixOS**（`x86_64-linux` 与 `aarch64-linux`）部署。

漫画和 Shuku 自身的数据须放在独立目录中。内容目录存放 ZIP、CBZ 归档或直接放图片的子目录，可以只读挂载（包括 NFS/SMB 网络盘）：只有明确选择连原文件一起删除时，Shuku 才会删除原文件。数据目录存放 SQLite 数据库（WAL）和图片缓存，必须放在本地 POSIX 文件系统上。

### Docker 部署

GitHub Container Registry 提供 `linux/amd64` 与 `linux/arm64` 多架构预构建镜像：

- 正式版：`ghcr.io/chinrw/shuku:latest`（以及 `v0.2.0` 等版本标签）
- 跟随 `main` 的开发版：`ghcr.io/chinrw/shuku:nightly`

新建 `docker-compose.yml`（仓库根目录也提供同名示例文件），然后运行 `docker compose up -d`：

```yaml
services:
  shuku:
    image: ghcr.io/chinrw/shuku:latest
    # 如需使用最新开发版，可改为：ghcr.io/chinrw/shuku:nightly
    container_name: shuku
    restart: unless-stopped
    ports:
      - "3002:3002"
    environment:
      TZ: Asia/Shanghai
    volumes:
      - /path/to/comics:/comics:ro
      - /path/to/shuku-data:/data
    # 可选：指定为宿主机拥有 /path/to/shuku-data 的 UID:GID
    # user: "1000:1000"
```

也可以直接用 `docker run` 启动：

```bash
docker run -d --name shuku --restart unless-stopped \
  -p 3002:3002 \
  -v /path/to/comics:/comics:ro \
  -v /path/to/shuku-data:/data \
  ghcr.io/chinrw/shuku:latest
```

启动后打开 [http://localhost:3002](http://localhost:3002)，服务会自动在后台扫描 `/comics`。本地构建镜像、在容器内执行 `token` / `scan` / `shuku-migrate-lrr` 命令以及传入 `/dev/dri` 启用 GPU 2x 超分等细节见[服务端手册 · Docker 部署](docs/zh-CN/server.md#docker-部署)。

### 预编译包与客户端

正式版发布在 [GitHub Releases](https://github.com/chinrw/shuku/releases)，开发版发布在 [Nightly 下载](https://github.com/chinrw/shuku/releases/tag/nightly)，两者均附带 `SHA256SUMS` 校验文件：

- 服务端（Linux x86_64 静态二进制与网页端）：[Nightly 压缩包](https://github.com/chinrw/shuku/releases/download/nightly/shuku-nightly-x86_64-linux.tar.gz)
- 客户端：[Android APK](https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk) · [Windows 安装包](https://github.com/chinrw/shuku/releases/download/nightly/shuku-windows-x86_64.setup.exe) · [macOS 通用 DMG](https://github.com/chinrw/shuku/releases/download/nightly/shuku-macos-universal.dmg)
- Release 不提供 Linux 桌面安装包。Linux 上可直接用浏览器访问，或通过 `nix develop .#app` 从源码构建桌面客户端。

### Nix 与 NixOS

使用 Nix 时，可以一步打包服务端和网页端：

```bash
nix build .#default
./result/bin/shuku --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

从源码目录直接运行时，先构建网页端，再启动服务。提前单独执行 `scan` 是可选的，启动服务时本身也会自动触发后台扫描：

```bash
(cd web && nix develop -c pnpm install && nix develop -c pnpm build)

nix develop -c cargo run -p shuku-server --bin shuku -- scan \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data

nix develop -c cargo run -p shuku-server --bin shuku -- \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

在服务端本机打开 [http://localhost:3002](http://localhost:3002)。Shuku 默认监听 `0.0.0.0:3002`，从 `web/build` 读取网页端（Nix 包已自动内置网页端）。在 NixOS 上，`services.shuku.instances.<名字>` 会为每个书库创建独立的 systemd 服务，见 [NixOS 模块](docs/zh-CN/nixos.md)。

## 浏览、搜索与阅读

- 组合标题、标签、页数、阅读状态和收藏标签筛选书库，并按共有标签推荐相似作品。在 30 万本书的库中，搜索结果第一页通常在几毫秒内返回。
- 把书整理进静态分类，或直接把当前搜索语句保存为动态分类（动态书架）；从 LANraragi 导入的动态分类同样按搜索语句筛选。
- 按文件夹路径、文件名或 `ComicInfo.xml` 自动把多卷或多话作品归为系列。书库默认按系列折叠为单张卡片，最近阅读按系列归并，读完一卷或一话后会提示进入下一卷。
- 网页端适配手机、平板和电脑，支持翻页（从右到左或从左到右，横屏双页并排）和纵向滚动模式，支持自动识别条漫、竖屏自动拆跨页以及多套明暗主题。
- 可选启用按需本地 GPU 2x 超分，不修改原文件即可提升低清漫扫清晰度：自动保留彩页 ICC 色彩配置、将黑白页锁定为纯灰度消除偏色，支持配置阅读器预超分页数与服务端 LRU 缓存上限。运行时不会自动联网下载模型，模型准备与非 Nix 部署见[服务端手册](docs/zh-CN/server.md#按需本地-2x-超分)。
- 跨设备实时同步阅读进度。另一台设备翻页或标记读完后，打开着的书库页会即时更新；离线设备补传的旧进度不会覆盖更新的进度。
- 通过 HTTPS（例如 `tailscale serve`）可将网页端安装为 PWA，离线缓存读过的页面、缩略图和书库接口结果。
- 使用 Windows、macOS、Android 以及源码构建的 Linux 客户端保存并切换多台服务器。客户端支持 Stable 与 Nightly 渠道的签名应用内更新，Android 客户端还可以把整卷下载到本机离线阅读，断网重启后仍可打开。见[客户端手册](docs/zh-CN/clients.md)。

### 界面与 2x 超分预览

| 深浅双主题对比（Catppuccin Latte / Mocha） | 桌面端书库（Catppuccin Mocha） |
| :---: | :---: |
| ![深浅双主题对比](docs/assets/theme-split.webp) | ![桌面端深色书库](docs/assets/library-dark.webp) |

| 阅读器与超分设置面板 | 控制台概览 |
| :---: | :---: |
| ![阅读器与超分设置](docs/assets/reader-upscale.webp) | ![控制台概览](docs/assets/admin-console.webp) |

![本地 GPU 2x 超分真实前后对比](docs/assets/upscale-compare.webp)

*以上展示封面与内页均采用原创漫画插画；2x 对比图为 `560×840` 低清 JPEG 经 `realesrgan-ncnn-vulkan`（`realesr-animevideov3` + `L8` 纯灰度）实机超分效果。*

## 书库维护与接口

Shuku 默认监视内容目录并在文件变化后触发扫描，也支持为不推送变更事件的网络挂载配置定时扫描。扫描时记录每本书的页面清单和图片宽高（支持 JPEG、PNG、GIF、WebP、AVIF、JXL 和 BMP），读一页只需一次定位读取，大图可按屏幕宽度缩小后再发给浏览器。归档格式支持 ZIP、CBZ 和散图文件夹，不支持 7z、RAR、tar 和 PDF。

控制台（`/admin`）显示书库状态、扫描问题、日志与后台任务。文件消失后记录会留在库里并列在问题页，直到手动清理。你可以在网页端单本或批量编辑标题、简介、来源和标签，核对并合并逐字节相同的重复副本，或通过 `POST /api/archives/check-duplicate` 在不上传文件的情况下做入库前页面级查重。

网页端和 HTTP API 可按需开启设备令牌认证，外部工具或 agent 可直接通过标准 HTTP 接口搜索书库、审计与核对来源、编辑元数据、管理分类以及审核在线来源抓回的候选元数据。

## 元数据与从 LANraragi 迁移

内置元数据来源默认关闭，可在 `/admin` 按需启用，包括文件名解析、`ComicInfo.xml`、Bangumi 和 AniList 等。在线来源支持开启候选审核队列，查到的结果先暂存，由人工或外部 agent 修改、翻译并批准后再写入书库。

Shuku 最初是为了取代 LANraragi（LRR）而写的。迁移工具 `shuku-migrate-lrr` 从 LRR 的 Redis 导入标题、标签、简介、加入时间、来源、分类、Tankoubon 和阅读进度，可在扫描前后反复运行。两个服务可以共读同一个内容目录并行运行，确认无误后再下线 LRR。用法见[迁移说明](docs/zh-CN/server.md#从-lanraragi-迁移)。

Shuku 不兼容 LRR 的 HTTP API 和 Perl 插件，也不保留 LRR 的归档 ID。

## 文档

| 文档 | 内容 |
| --- | --- |
| [服务端手册](docs/zh-CN/server.md) | 启动参数、扫描与系列规则、设备令牌、HTTPS/PWA、元数据、LRR 迁移与发布包 |
| [HTTP API](docs/zh-CN/api.md) | REST 接口、搜索语法、入库前查重、来源审计与阅读进度实时同步 |
| [NixOS 模块](docs/zh-CN/nixos.md) | Flake 输出、多实例服务选项、声明式控制台设置与构建检查 |
| [桌面和 Android 客户端](docs/zh-CN/clients.md) | 安装包、应用内更新、服务器切换、Android 离线书架与源码构建 |
| [开发约定（英文）](AGENTS.md) | 贡献约定、部署威胁模型、验证命令与内部工程文档（[设计](docs/design.md)、[存储](docs/storage.md)、[网页端](docs/web.md)、[不变量](docs/invariants.md)，均为英文） |

## 许可

[MIT](LICENSE)
