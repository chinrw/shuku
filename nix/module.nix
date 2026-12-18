# NixOS 模块：每个 services.shuku.instances.<名字> 是一个 shuku-<名字>.service，
# 各自的内容目录、数据目录和端口。用法见 docs/nixos.md。
{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib) mkOption types;
  cfg = config.services.shuku;
  enabled = lib.filterAttrs (_: instance: instance.enable) cfg.instances;

  # null 表示不管这一项，控制台里改的值保持不变，所以不写进设置文件。
  nullOr =
    type: description:
    mkOption {
      type = types.nullOr type;
      default = null;
      inherit description;
    };

  instanceModule =
    { name, ... }:
    {
      options = {
        enable = mkOption {
          type = types.bool;
          default = true;
          description = "运行这个实例。";
        };
        package = mkOption {
          type = types.package;
          default = cfg.package;
          defaultText = lib.literalExpression "config.services.shuku.package";
          description = "这个实例用的 Shuku 包。";
        };
        # 用 str 而不是 path：写成路径字面量时，插进命令行会把整个书库复制进 Nix store。
        libraryDir = mkOption {
          type = types.str;
          example = "/srv/manga";
          description = ''
            书库内容目录。服务以只读方式看到它，除非打开 allowFileDeletion。
            运行服务的用户要能读它。
          '';
        };
        dataDir = mkOption {
          type = types.str;
          default = "/var/lib/shuku/${name}";
          defaultText = lib.literalExpression ''"/var/lib/shuku/''${name}"'';
          description = "SQLite 和缓存目录，不能和内容目录互相包含。";
        };
        listenAddress = mkOption {
          type = types.str;
          default = "0.0.0.0";
          example = "127.0.0.1";
          description = "监听的地址。只给 tailscale serve 等本机反向代理用时设成 127.0.0.1。";
        };
        port = mkOption {
          type = types.port;
          example = 3002;
          description = "监听的端口，各实例不能相同。";
        };
        openFirewall = mkOption {
          type = types.bool;
          default = false;
          description = "在防火墙上打开这个端口。";
        };
        allowFileDeletion = mkOption {
          type = types.bool;
          default = false;
          description = ''
            让服务可以写内容目录，这样网页端的详情页可以连原文件一起删除。
            关着时内容目录在服务看来是只读的，网页端只提供删除记录。
          '';
        };
        user = mkOption {
          type = types.str;
          default = cfg.user;
          defaultText = lib.literalExpression "config.services.shuku.user";
          description = "运行这个实例的用户。不是模块建的 shuku 用户时要自己建。";
        };
        group = mkOption {
          type = types.str;
          default = cfg.group;
          defaultText = lib.literalExpression "config.services.shuku.group";
          description = "运行这个实例的用户组。";
        };
        environment = mkOption {
          type = types.attrsOf types.str;
          default = { };
          example = {
            HTTPS_PROXY = "http://127.0.0.1:8080";
          };
          description = "额外的环境变量。会进 Nix store，不要放密码或令牌，用 environmentFile。";
        };
        environmentFile = mkOption {
          type = types.nullOr types.path;
          default = null;
          example = "/run/secrets/shuku-env";
          description = "systemd 的 EnvironmentFile，放不能进 Nix store 的变量。";
        };
        extraArgs = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "追加在 shuku 命令行后面的参数。";
        };
        upscale = {
          enable = mkOption {
            type = types.bool;
            default = false;
            description = "启用按需本地 2x 漫画超分（支持 GPU、CPU 或 GPU + CPU 混合池；结果缓存在数据目录，不修改原文件）。";
          };
          gpuEnable = mkOption {
            type = types.bool;
            default = true;
            description = "启用 Vulkan GPU 超分后端。无 GPU 的机器可设为 false 仅使用 CPU 后端。";
          };
          package = mkOption {
            type = types.package;
            default = pkgs.realesrgan-ncnn-vulkan;
            defaultText = lib.literalExpression "pkgs.realesrgan-ncnn-vulkan";
            description = "提供 GPU 超分可执行文件与默认 NCNN 模型的软件包（默认 pkgs.realesrgan-ncnn-vulkan，也可换成 pkgs.upscayl-ncnn）。";
          };
          binName = mkOption {
            type = types.str;
            default = "realesrgan-ncnn-vulkan";
            description = "upscale.package 的 bin/ 下的可执行文件名（例如 realesrgan-ncnn-vulkan 或 upscayl-bin）。";
          };
          cpuEnable = mkOption {
            type = types.bool;
            default = true;
            description = "启用原生 NCNN CPU 超分伴生程序（与 GPU 同时启用时可在后台控制台实时切换 gpu / cpu / hybrid 模式）。";
          };
          cpuPackage = mkOption {
            type = types.package;
            default = self.packages.${pkgs.stdenv.hostPlatform.system}.shuku-upscale-cpu;
            defaultText = lib.literalExpression "shuku.packages.\${system}.shuku-upscale-cpu";
            description = "提供 CPU 超分可执行文件（shuku-upscale-cpu）的软件包。";
          };
          cpuThreads = mkOption {
            type = types.ints.between 1 64;
            default = 4;
            description = "传给 --upscale-cpu-threads 的 CPU 推理线程数（1–64，默认 4）。";
          };
          cpuTile = mkOption {
            type = types.ints.between 64 512;
            default = 96;
            description = "传给 --upscale-cpu-tile 的 CPU 分块边长（64–512，默认 96 以驻留 L3 缓存并避免与核显争抢内存带宽）。";
          };
          modelsDir = mkOption {
            type = types.nullOr (types.either types.str types.path);
            default = null;
            description = "可选的自定义模型目录，传给 --upscale-models-dir。留空且启用 CPU 后端时自动复用 upscale.package/share/models。";
          };
          gpu = mkOption {
            type = types.ints.unsigned;
            default = 0;
            description = "传给 --upscale-gpu 的 Vulkan GPU 编号。";
          };
          tile = mkOption {
            type = types.ints.between 64 512;
            default = 512;
            description = "传给 --upscale-tile 的 GPU 分块边长（64–512，上限 512 以防小规模核显计算超时输出黑图）。";
          };
          maxEdge = mkOption {
            type = types.ints.between 256 8192;
            default = 1600;
            description = "传给 --upscale-max-edge 的源图最大边长上限（256–8192），超过时跳过超分。";
          };
          model = mkOption {
            type = types.str;
            default = "realesr-animevideov3";
            description = "传给 --upscale-model 的模型名。";
          };
          device = mkOption {
            type = types.str;
            default = "/dev/dri/renderD128";
            description = "systemd DeviceAllow 放行的 DRM 渲染节点路径（仅 gpuEnable 为 true 时生效）。";
          };
        };
        settings = {
          scan = {
            watch = nullOr types.bool "监视内容目录，有变化时自动扫描（控制台的“自动扫描新文件”）。";
            scanHidden = nullOr types.bool "也扫描以 . 开头的目录和文件。";
            scanIntervalHours = nullOr (types.ints.between 0 720) "每隔多少小时定时扫描，0 表示不定时。";
            extraSkip = nullOr (types.listOf types.str) "额外跳过的目录或文件名，可以用 *，例如 @eaDir、*.part。";
            seriesFromTopDir = nullOr types.bool "内容目录下每个第一级文件夹是一部作品（按卷出版的普通漫画书库用）。";
          };
          server = {
            name = nullOr types.str "书库名，显示在书库页左上角和客户端的服务器列表里。";
            detectWebtoons = nullOr types.bool "按页面宽高比自动判断条漫。";
            allowedHosts = nullOr (types.listOf types.str) "除 IP、localhost 和不带点的主机名以外允许的 Host，例如 Tailscale 的完整域名。";
            upscaleCacheMaxMb = nullOr (types.ints.between 0 1048576) "本地 2x 超分缓存的最大磁盘占用（MiB，0 表示不限制，默认 2048）。";
            upscaleMode = nullOr (types.enum [
              "gpu"
              "cpu"
              "hybrid"
            ]) "本地 2x 超分算力模式（gpu / cpu / hybrid）；留空时保留控制台里保存的值。";
          };
        };
      };
    };

  settingsFile =
    name: instance:
    let
      inherit (instance.settings) scan server;
      drop = lib.filterAttrs (_: value: value != null);
      groups = lib.filterAttrs (_: group: group != { }) {
        scan = drop {
          inherit (scan) watch;
          scan_hidden = scan.scanHidden;
          scan_interval_hours = scan.scanIntervalHours;
          extra_skip = scan.extraSkip;
          series_from_top_dir = scan.seriesFromTopDir;
        };
        server = drop {
          inherit (server) name;
          detect_webtoons = server.detectWebtoons;
          allowed_hosts = server.allowedHosts;
          upscale_cache_max_mb = server.upscaleCacheMaxMb;
          upscale_mode = server.upscaleMode;
        };
      };
    in
    pkgs.writeText "shuku-${name}-settings.json" (builtins.toJSON groups);

  # IPv6 地址要加方括号才能和端口拼在一起。
  listen =
    instance:
    if lib.hasInfix ":" instance.listenAddress then
      "[${instance.listenAddress}]:${toString instance.port}"
    else
      "${instance.listenAddress}:${toString instance.port}";

  service =
    name: instance:
    let
      stateDirectory = lib.removePrefix "/var/lib/" instance.dataDir;
      managedState = lib.hasPrefix "/var/lib/" instance.dataDir;
      privilegedPort = instance.port < 1024;
      inherit (instance) upscale;
      useGpu = upscale.enable && upscale.gpuEnable;
      useCpu = upscale.enable && upscale.cpuEnable;
      effectiveModelsDir =
        if upscale.modelsDir != null then
          toString upscale.modelsDir
        else if useCpu then
          "${upscale.package}/share/models"
        else
          null;
      upscaleArgs =
        lib.optionals useGpu [
          "--upscale-bin"
          "${upscale.package}/bin/${upscale.binName}"
          "--upscale-gpu"
          (toString upscale.gpu)
          "--upscale-tile"
          (toString upscale.tile)
        ]
        ++ lib.optionals useCpu [
          "--upscale-cpu-bin"
          (lib.getExe upscale.cpuPackage)
          "--upscale-cpu-threads"
          (toString upscale.cpuThreads)
          "--upscale-cpu-tile"
          (toString upscale.cpuTile)
        ]
        ++ lib.optionals upscale.enable [
          "--upscale-max-edge"
          (toString upscale.maxEdge)
          "--upscale-model"
          upscale.model
        ]
        ++ lib.optionals (upscale.enable && effectiveModelsDir != null) [
          "--upscale-models-dir"
          effectiveModelsDir
        ];
    in
    {
      description = "Shuku manga library (${name})";
      after = [ "network.target" ];
      wantedBy = [ "multi-user.target" ];
      # 内容目录在网络盘上时等它挂载好。
      unitConfig.RequiresMountsFor = [
        instance.libraryDir
        instance.dataDir
      ];
      environment =
        lib.optionalAttrs useGpu {
          MESA_SHADER_CACHE_DIR = "${instance.dataDir}/cache/mesa";
        }
        // instance.environment;
      serviceConfig = {
        ExecStart = lib.escapeShellArgs (
          [
            (lib.getExe instance.package)
            "--content-dir"
            instance.libraryDir
            "--data-dir"
            instance.dataDir
            "--listen"
            (listen instance)
            "--settings"
            (settingsFile name instance)
          ]
          ++ upscaleArgs
          ++ instance.extraArgs
        );
        User = instance.user;
        Group = instance.group;
        SupplementaryGroups = lib.mkIf useGpu [ "render" ];
        EnvironmentFile = lib.mkIf (instance.environmentFile != null) instance.environmentFile;
        Restart = "on-failure";
        # shuku 收到 Ctrl-C（SIGINT）时才走正常退出，停掉写队列和后台任务。
        KillSignal = "SIGINT";
        StateDirectory = lib.mkIf managedState stateDirectory;
        StateDirectoryMode = "0750";
        ReadWritePaths =
          lib.optional (!managedState) instance.dataDir
          ++ lib.optional instance.allowFileDeletion instance.libraryDir;
        UMask = "0027";

        # 除了数据目录（和打开 allowFileDeletion 时的内容目录）全部只读。内容目录或数据目录在
        # /home 下时也能用，所以家目录是只读而不是隐藏。
        ProtectSystem = "strict";
        ProtectHome = "read-only";
        PrivateTmp = true;
        PrivateDevices = !useGpu;
        DevicePolicy = lib.mkIf useGpu "closed";
        DeviceAllow = lib.mkIf useGpu [ "${upscale.device} rw" ];
        NoNewPrivileges = true;
        CapabilityBoundingSet = lib.optional privilegedPort "CAP_NET_BIND_SERVICE";
        AmbientCapabilities = lib.optional privilegedPort "CAP_NET_BIND_SERVICE";
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectKernelLogs = true;
        ProtectControlGroups = true;
        ProtectClock = true;
        ProtectHostname = true;
        ProtectProc = "invisible";
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
        ];
      };
    };
in
{
  options.services.shuku = {
    enable = lib.mkEnableOption "Shuku 漫画书库服务";
    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "shuku.packages.\${system}.default";
      description = "Shuku 包，含网页端。";
    };
    user = mkOption {
      type = types.str;
      default = "shuku";
      description = "运行服务的用户。保持默认时由模块创建。";
    };
    group = mkOption {
      type = types.str;
      default = "shuku";
      description = "运行服务的用户组。保持默认时由模块创建。";
    };
    instances = mkOption {
      type = types.attrsOf (types.submodule instanceModule);
      default = { };
      description = "各个实例，每个是一个 shuku-<名字>.service。";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions =
      let
        duplicates = values: lib.unique (lib.filter (v: lib.count (x: x == v) values > 1) values);
        ports = duplicates (lib.mapAttrsToList (_: i: i.port) enabled);
        dataDirs = duplicates (lib.mapAttrsToList (_: i: toString i.dataDir) enabled);
        upscaledInstances = lib.filterAttrs (_: i: i.upscale.enable) enabled;
        gpuUpscaledInstances = lib.filterAttrs (_: i: i.upscale.gpuEnable) upscaledInstances;
        noBackendUpscaled = lib.attrNames (
          lib.filterAttrs (_: i: !(i.upscale.gpuEnable || i.upscale.cpuEnable)) upscaledInstances
        );
        validModel =
          model:
          model != ""
          && builtins.stringLength model <= 128
          && !(lib.hasPrefix "-" model)
          && model != "."
          && model != ".."
          && !(lib.hasInfix ".." model)
          && builtins.match "[A-Za-z0-9._-]+" model != null;
        invalidModels = lib.mapAttrsToList (n: i: "${n}=${i.upscale.model}") (
          lib.filterAttrs (_: i: !(validModel i.upscale.model)) upscaledInstances
        );
        validBinName =
          binName:
          binName != ""
          && binName != "."
          && binName != ".."
          && !(lib.hasInfix "/" binName)
          && !(lib.hasInfix ".." binName);
        invalidBinNames = lib.mapAttrsToList (n: i: "${n}=${i.upscale.binName}") (
          lib.filterAttrs (_: i: !(validBinName i.upscale.binName)) gpuUpscaledInstances
        );
        invalidDevices = lib.mapAttrsToList (n: i: "${n}=${i.upscale.device}") (
          lib.filterAttrs (_: i: !(lib.hasPrefix "/dev/" i.upscale.device)) gpuUpscaledInstances
        );
      in
      [
        {
          assertion = ports == [ ];
          message = "services.shuku.instances 的端口重复：${lib.concatMapStringsSep ", " toString ports}";
        }
        {
          assertion = dataDirs == [ ];
          message = "services.shuku.instances 的数据目录重复：${lib.concatStringsSep ", " dataDirs}";
        }
        {
          assertion = noBackendUpscaled == [ ];
          message = "services.shuku.instances.<name>.upscale.enable 开启时，gpuEnable 与 cpuEnable 不能同时为 false：${lib.concatStringsSep ", " noBackendUpscaled}";
        }
        {
          assertion = invalidModels == [ ];
          message = "services.shuku.instances.<name>.upscale.model 无效：${lib.concatStringsSep ", " invalidModels}";
        }
        {
          assertion = invalidBinNames == [ ];
          message = "services.shuku.instances.<name>.upscale.binName 无效：${lib.concatStringsSep ", " invalidBinNames}";
        }
        {
          assertion = invalidDevices == [ ];
          message = "services.shuku.instances.<name>.upscale.device 必须是 /dev/ 下的设备路径：${lib.concatStringsSep ", " invalidDevices}";
        }
      ];

    users.users = lib.mkIf (cfg.user == "shuku") {
      shuku = {
        isSystemUser = true;
        inherit (cfg) group;
      };
    };
    users.groups = lib.mkIf (cfg.group == "shuku") { shuku = { }; };

    # 新建设备令牌等命令要在命令行运行 shuku。
    environment.systemPackages = [ cfg.package ];

    # 数据目录不在 /var/lib 下时 StateDirectory 管不了，由 tmpfiles 建好并交给服务的用户。
    systemd.tmpfiles.rules = lib.concatLists (
      lib.mapAttrsToList (
        _: instance:
        lib.optional (
          !lib.hasPrefix "/var/lib/" instance.dataDir
        ) "d ${instance.dataDir} 0750 ${instance.user} ${instance.group} - -"
      ) enabled
    );

    systemd.services = lib.mapAttrs' (
      name: instance: lib.nameValuePair "shuku-${name}" (service name instance)
    ) enabled;

    networking.firewall.allowedTCPPorts = lib.mapAttrsToList (_: i: i.port) (
      lib.filterAttrs (_: i: i.openFirewall) enabled
    );
  };
}
