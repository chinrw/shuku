# 在 NixOS 上运行

[English](../nixos.md) | 简体中文

仓库的 flake 为 `x86_64-linux` 和 `aarch64-linux` 提供 Shuku 软件包、NixOS 模块、开发环境和测试检查。包里同时包含构建好的网页端以及 `shuku`、`shuku-migrate-lrr` 两个服务端程序，不需要另外构建 `web/`。NixOS 模块为每个书库实例创建一个独立的 systemd 服务。

Flake 输出：

- `packages.<system>.default`（别名 `packages.<system>.shuku`）：服务端程序和包装好的网页端。
- `packages.<system>.shuku-upscale-cpu`：原生 NCNN CPU 2x 超分伴生程序及内置默认 2x 模型（不引入 Vulkan 依赖）。
- `nixosModules.default`（别名 `nixosModules.shuku`）：多实例 NixOS 模块。
- `checks.<system>.reading` 和 `checks.<system>.nixos-module`：无头浏览器回归检查与 NixOS 虚拟机测试。
- `devShells.<system>.default` 和 `devShells.<system>.app`：服务端/网页端开发环境与 Linux 桌面客户端（`app/`）开发环境。

## 加进配置

在系统的 flake 里加上输入并导入模块（ARM64 机器将 `system` 改为 `aarch64-linux`）：

```nix
{
  inputs.shuku.url = "github:chinrw/shuku";

  outputs = { nixpkgs, shuku, ... }: {
    nixosConfigurations.nas = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        shuku.nixosModules.default
        ./configuration.nix
      ];
    };
  };
}
```

然后在 `configuration.nix` 里开启服务。下面的例子跑两个实例，一个放同人志，一个放按卷出版的普通漫画：

```nix
{
  services.shuku = {
    enable = true;
    instances.doujinshi = {
      libraryDir = "/srv/doujinshi";
      port = 3002;
      openFirewall = true;
      settings.server.name = "同人志";
    };
    instances.manga = {
      libraryDir = "/srv/manga";
      port = 3003;
      openFirewall = true;
      settings.scan.seriesFromTopDir = true;
      settings.server.name = "漫画";
    };
  };
}
```

`nixos-rebuild switch` 之后，每个启用的实例对应一个 `shuku-<名字>.service`（例如 `shuku-manga.service`），启动时自动扫描内容目录，数据默认存放在 `/var/lib/shuku/<名字>`。

## 选项

`services.shuku` 下面：

| 选项 | 默认值 | 说明 |
| --- | --- | --- |
| `enable` | `false` | 开启模块。 |
| `package` | flake 里的 `default` 包 | 所有实例默认使用的包。 |
| `user`、`group` | `"shuku"` | 运行服务的用户和组。保持默认值时由模块自动创建系统用户和组。 |
| `instances.<名字>` | `{}` | 各个实例，选项见下表。 |

每个实例（`services.shuku.instances.<名字>`）：

| 选项 | 默认值 | 说明 |
| --- | --- | --- |
| `enable` | `true` | 写了实例就运行，设成 `false` 暂时停掉。 |
| `libraryDir` | 必填 | 内容目录，以字符串传入而不是 Nix 路径字面量，避免把整个书库复制进 Nix store。 |
| `dataDir` | `"/var/lib/shuku/<名字>"` | 数据库和缓存目录，各启用实例不能重复。不在 `/var/lib/` 下时由 `systemd.tmpfiles` 按 `0750` 权限建好并交给实例用户和组。 |
| `listenAddress` | `"0.0.0.0"` | 监听地址，只给本机的 `tailscale serve` 等反向代理转发时设成 `"127.0.0.1"`。IPv6 地址会自动加方括号。 |
| `port` | 必填 | 监听端口，各启用实例不能重复。低于 `1024` 的端口会自动授予 `CAP_NET_BIND_SERVICE`。 |
| `openFirewall` | `false` | 在防火墙上打开这个 TCP 端口。 |
| `allowFileDeletion` | `false` | 让服务可以写 `libraryDir`，详情页才能连原文件一起删除。 |
| `user`、`group` | 上一级的值 | 单独为该实例覆盖用户和组。非默认用户需自行创建。 |
| `environment` | `{}` | 额外的环境变量，例如外部元数据请求用的 `HTTPS_PROXY`。值会进 Nix store，不要放密钥。 |
| `environmentFile` | `null` | systemd 的 `EnvironmentFile` 路径字符串（`nullOr str`，不要传 Nix 路径字面量），放不能进 Nix store 的变量。 |
| `extraArgs` | `[]` | 追加在 `shuku` 命令行后面的参数。 |
| `upscale.enable` | `false` | 为该实例启用按需本地 2x 超分（支持 GPU、CPU 或 GPU + CPU 混合池）。 |
| `upscale.gpuEnable` | `true` | 启用 Vulkan GPU 超分后端；无 `/dev/dri` 的纯 CPU 机器可设为 `false`。 |
| `upscale.package` | `pkgs.realesrgan-ncnn-vulkan` | 提供 GPU 超分可执行文件与默认 NCNN 模型的软件包（例如 `pkgs.realesrgan-ncnn-vulkan` 或 `pkgs.upscayl-ncnn`）。 |
| `upscale.binName` | `"realesrgan-ncnn-vulkan"` | `${upscale.package}/bin` 下的可执行文件名（使用 `pkgs.upscayl-ncnn` 时设为 `"upscayl-bin"`）。 |
| `upscale.cpuEnable` | `true` | 启用原生 NCNN CPU 超分伴生程序（`shuku-upscale-cpu`），可在后台控制台免重启切换 `gpu` / `cpu` / `hybrid`。 |
| `upscale.cpuPackage` | `shuku.packages.${system}.shuku-upscale-cpu` | 提供 `shuku-upscale-cpu` 的软件包。 |
| `upscale.cpuThreads` | `4` | 传给 `--upscale-cpu-threads` 的 CPU 推理线程数（`1`–`64`）。 |
| `upscale.cpuTile` | `96` | 传给 `--upscale-cpu-tile` 的 CPU 分块边长（`64`–`512`）。 |
| `upscale.gpu` | `0` | 传给 `--upscale-gpu` 的 Vulkan GPU 编号。 |
| `upscale.tile` | `512` | 传给 `--upscale-tile` 的 GPU 分块边长（`64`–`512`）。 |
| `upscale.maxEdge` | `1600` | 传给 `--upscale-max-edge` 的源图最大边长上限（`256`–`8192`）。 |
| `upscale.model` | `"realesr-animevideov3"` | 传给 `--upscale-model` 的模型名。 |
| `upscale.modelsDir` | `null` | 可选的自定义 NCNN `.param`/`.bin` 模型目录（路径字符串或 Nix 派生），仅设置时传入 `--upscale-models-dir`；留空时省略该参数，由 `shuku` 按启用的后端自动发现模型（混合模式优先 `upscale.package`，纯 CPU 模式仅查 `upscale.cpuPackage`，绝不引入 GPU `upscale.package` 与 Vulkan 依赖）。 |
| `upscale.device` | `"/dev/dri/renderD128"` | 通过 systemd `DeviceAllow` 放行的 DRM 渲染节点路径（仅 `upscale.gpuEnable = true` 时生效）。 |
| `package` | 上一级的值 | 单独为该实例覆盖软件包。 |

模块通过断言确保启用的各实例之间 `port` 和 `dataDir` 均不重复，并在开启 `upscale.enable = true` 时校验 `upscale.model`、后端配置（`upscale.gpuEnable || upscale.cpuEnable`），以及开启 `upscale.gpuEnable = true` 时的 `upscale.binName` 与 `upscale.device`。

运行服务的用户需要具备 `libraryDir` 的读权限。systemd 加固配置把整个文件系统设为只读（`ProtectSystem=strict`、`ProtectHome=read-only`），只放开 `dataDir`（以及开启 `allowFileDeletion` 时的 `libraryDir`），所以放在 `/home` 下的书库也能正常读取。`RequiresMountsFor` 会在启动服务前等待外部挂载就绪。**存储安全警告**：只读挂载的 `libraryDir` 可以安全放在 NFS/SMB 网络盘上，但 `dataDir` **必须**放在本地 POSIX 文件系统（如本机硬盘或本地挂载的 NVMe 块设备）——SQLite WAL（`-wal`/`-shm`）与 2 GiB `mmap_size` 依赖本地 POSIX 文件锁和共享内存，放在 NFS/SMB 上可能导致 `SQLITE_IOERR` 或静默数据库损坏。

开启 `upscale.enable = true` 时，模块会按 `upscale.gpuEnable` / `upscale.cpuEnable` 自动传入 `--upscale-bin`、`--upscale-cpu-bin`，仅在设置 `upscale.modelsDir` 时额外传入 `--upscale-models-dir`；留空时省略该参数，由 `shuku` 自动从已启用的后端软件包中发现内置模型（混合模式优先查 `upscale.package`，纯 CPU 实例仅使用 `upscale.cpuPackage` 且完全不拉取 `upscale.package` 或 Vulkan 闭包）。仅当 `upscale.gpuEnable = true` 时才将 `PrivateDevices` 改为 `false` 并配合 `DevicePolicy = "closed"`、`DeviceAllow = [ "${upscale.device} rw" ]`、`SupplementaryGroups = [ "render" ]` 和 `MESA_SHADER_CACHE_DIR = "${dataDir}/cache/mesa"`；纯 CPU 部署（`upscale.gpuEnable = false`）保持 `PrivateDevices = true`，无需 `/dev/dri` 或 Vulkan。`ProtectSystem = "strict"` 与 `MemoryDenyWriteExecute = true` 始终保持开启。使用 GPU 超分时，请确保宿主机或 Proxmox LXC 容器上的 DRM 渲染节点（如 `/dev/dri/renderD128`）对 `render` 组可读写（例如 `root:render`，权限 `0660`）。模型准备与超分管线细节见[服务端手册](server.md#按需本地-2x-超分)与[服务端设计（英文）](../design.md#on-demand-local-2x-upscaling)。

```nix
services.shuku.instances.manga.upscale = {
  enable = true;
  tile = 512;
  maxEdge = 1600;
};
```

## 声明控制台里的设置

`settings` 下的选项对应控制台设置页里的开关。默认都是 `null`，表示不接管该项，保留控制台里改过的值。写了非空值的项会在每次服务启动时套用并写进 SQLite：运行期间仍可在控制台修改，但下次重启后会恢复为 Nix 配置里的值。

| 选项 | 控制台里的名字 |
| --- | --- |
| `settings.scan.watch` | 扫描：自动扫描新文件 |
| `settings.scan.scanHidden` | 扫描：扫描隐藏的目录和文件 |
| `settings.scan.scanIntervalHours` | 扫描：定时扫描的间隔（小时，`0` 到 `720`，`0` 表示不定时） |
| `settings.scan.extraSkip` | 扫描：额外跳过的名字，例如 `[ "@eaDir" "*.part" ]` |
| `settings.scan.seriesFromTopDir` | 扫描：第一级目录为一部作品 |
| `settings.server.name` | 书库名 |
| `settings.server.detectWebtoons` | 自动判断条漫 |
| `settings.server.allowedHosts` | 允许的域名，例如 `[ "nas.example.ts.net" ]` |
| `settings.server.upscaleCacheMaxMb` | 超分缓存磁盘上限（MiB，`0` 到 `1048576`，`0` 表示不限制） |
| `settings.server.upscaleMode` | 超分算力模式（`"gpu"`、`"cpu"` 或 `"hybrid"`） |

元数据功能（各在线来源的凭据、令牌及开关）和“网页端也需要令牌”（`require_token`）不放在这里，仍在控制台设置：带凭据的配置写进 Nix 会以全局可读方式进入 Nix store。

模块把这些值写成一个 JSON 文件，通过 `--settings` 交给 `shuku`。不用 NixOS 时也可以手写这个文件，字段格式见[服务端手册](server.md)和 [HTTP API](api.md)。

## 日常操作

看日志用 `journalctl -u shuku-manga`。模块把 `cfg.package` 加入了 `environment.systemPackages`，系统路径里同时提供 `shuku` 和 `shuku-migrate-lrr`。

新建、查看或吊销设备令牌时，以服务的用户运行 `shuku` 并指向该实例的 `--data-dir`（令牌子命令不需要 `--content-dir`）：

```bash
sudo -u shuku shuku --data-dir /var/lib/shuku/manga token create 手机
```

也可以以同样的服务用户和 `--data-dir` 直接运行 `shuku-migrate-lrr`，参数见[服务端手册](server.md)。

服务停止时会收到 `SIGINT`，和在终端里按 Ctrl-C 一样正常结束写队列和后台任务。

## 检查包和模块

构建完整的 Nix 包（支持 `x86_64-linux` 和 `aarch64-linux`）：

```bash
nix build .#default -L
```

该命令构建网页端、`shuku` 和 `shuku-migrate-lrr`，并在包实际使用的 Nixpkgs SQLite 上运行 `shuku-store` 测试，不需要 KVM。普通 Cargo 构建和 musl 发布仍使用 bundled SQLite。

运行无头 Chromium 浏览器回归检查（CI 在 `x86_64-linux` 上运行此检查，不需要 KVM）：

```bash
nix build .#checks.x86_64-linux.reading --no-link -L
```

该命令先构建完整包，再用打包后的服务配合无头 Chromium 执行 `nix/reading.mjs`、`nix/layout.mjs` 和 `nix/interactions.mjs`，验证阅读流程、手机端交互、布局和控制台。

运行 NixOS 虚拟机测试（需要 KVM）：

```bash
nix build .#checks.x86_64-linux.nixos-module -L
```

虚拟机测试会启动两个实例，各自读取构建时生成的测试 CBZ 书库，验证扫描入库、声明式设置生效、自定义 `dataDir` 属主、systemd 加固下文件监视正常、网页端可访问以及 `SIGINT` 正常停机。
