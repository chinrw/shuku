# Shuku

[English](README.md) | 简体中文

Shuku（拼音“书库”）是一个自托管的漫画书库服务：把一个目录里的漫画归档扫描入库，在浏览器里浏览、搜索和阅读，并记住每本书读到哪一页。它面向几十万本规模的个人书库，按卷出版的漫画和同人志都可以放在同一个库里。

使用前需要准备：

- 一台 Linux 机器，用 Nix 从源码运行、在 NixOS 上用 flake 里的模块，或者下载 Releases 里静态链接的 x86_64 二进制。
- 一个存放漫画的内容目录，支持 ZIP、CBZ 和直接放图片的子目录。目录可以只读挂载；只有明确选择连原文件一起删除时，Shuku 才会删除文件。
- 一个独立的数据目录，用来存数据库和图片缓存。

[Nightly 下载](https://github.com/chinrw/shuku/releases/tag/nightly)：[Linux x86_64 服务端（静态二进制及网页端）](https://github.com/chinrw/shuku/releases/download/nightly/shuku-nightly-x86_64-linux.tar.gz)。客户端：[Android APK](https://github.com/chinrw/shuku/releases/download/nightly/shuku-android-arm64.apk) · [Windows 安装包](https://github.com/chinrw/shuku/releases/download/nightly/shuku-windows-x86_64.setup.exe) · [macOS 通用 DMG](https://github.com/chinrw/shuku/releases/download/nightly/shuku-macos-universal.dmg)。

## 能做什么

- 扫描内容目录，记录每本书的页面清单和每页的宽高。读一页只做一次定位读取，大图可以按屏幕宽度缩小后再发给浏览器。
- 网页端在手机、平板和电脑上都能用：书库、搜索、详情页和阅读器。阅读器支持翻页和纵向滚动两种模式，翻页方向可以切换成从右到左或从左到右，横屏时可以双页并排。
- 搜索按标签、标题、页数和阅读状态组合筛选。30 万本的书库里，搜索结果的第一页一般在几毫秒内返回。
- 分类：把书加进自己建的分类。从 LRR 导入的动态分类按它的搜索语句筛选。
- 阅读进度保存在服务端，换一台设备可以从上次的页继续读。离线设备补传的旧进度不会覆盖更新的进度。
- 控制台（`/admin`）显示书库状态、扫描问题和日志，可以手动触发重新扫描等任务。
- 默认监视内容目录并在变化后触发扫描。网络挂载收不到变更通知时，可以设置定时扫描。
- 可以要求网页端和 API 使用设备令牌；HTTPS 接入方式见[服务端手册](docs/server.md)。
- 桌面（Linux、Windows、macOS）和 Android 客户端可以保存、切换服务器。Android 还能把一卷存到本机，断网重启也能读，见[客户端手册](docs/clients.md)。

## 快速开始

```bash
# 首次扫描
nix develop -c cargo run -p shuku-server --bin shuku -- scan \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data

# 启动服务，默认监听 0.0.0.0:3002
nix develop -c cargo run -p shuku-server --bin shuku -- \
  --content-dir /path/to/comics --data-dir /path/to/shuku-data
```

网页端需要先构建：在 `web/` 下运行 `nix develop -c pnpm install` 和 `nix develop -c pnpm build`，服务端默认从 `web/build` 读取。完整的参数、发布包的用法和扫描规则见 [docs/server.md](docs/server.md)，HTTP 接口见 [docs/api.md](docs/api.md)。

NixOS 上可以用 flake 里的模块，`services.shuku.instances.<名字>` 每项是一个服务，包里带着网页端，见 [docs/nixos.md](docs/nixos.md)。

## 元数据

标签、简介和分类可以从 LANraragi 导入。也可以在控制台启用文件名解析、ComicInfo.xml，或从 Bangumi、AniList、E-Hentai 获取元数据。各来源默认关闭，按需要开启。

## 从 LANraragi 迁移

Shuku 最初是为了取代 LANraragi（LRR）而写的。迁移工具 `shuku-migrate-lrr` 从 LRR 的 Redis 导入标题、标签、简介、加入时间、来源、分类、Tankoubon 和阅读进度，可以在扫描前后反复运行。两个服务可以读同一个内容目录、并行运行，确认没有问题后再下线 LRR。用法见 [docs/server.md](docs/server.md#从-lrr-导入元数据)。

Shuku 不兼容 LRR 的 HTTP API 和 Perl 插件，也不保留 LRR 的归档 ID。

## 限制

- 归档格式支持 ZIP 和 CBZ，不支持 7z、RAR、tar 和 PDF。
- 文件删除后记录仍留在库里，控制台的问题页会列出它们。

开发约定和已经定下的设计决策见 [AGENTS.md](AGENTS.md)。

## 许可

[MIT](LICENSE)
