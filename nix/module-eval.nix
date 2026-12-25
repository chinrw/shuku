# Pure NixOS module evaluation tests (zero KVM required):
# verifies all module assertions (positive and negative cases), IPv6 bracketing,
# multi-user /var/lib/shuku isolation, environmentFile path-literal rejection,
# and CPU-only upscale closure stripping (no realesrgan-ncnn-vulkan reference).
{
  self,
  nixpkgs,
  pkgs,
}:
let
  inherit (nixpkgs) lib;
  system = pkgs.stdenv.hostPlatform.system;

  evalConfig =
    module:
    (lib.nixosSystem {
      inherit system;
      modules = [
        self.nixosModules.default
        {
          system.stateVersion = "25.05";
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "nodev";
            fsType = "tmpfs";
          };
        }
        module
      ];
    }).config;

  failedMessages =
    module:
    let
      cfg = evalConfig module;
    in
    map (a: a.message) (lib.filter (a: !a.assertion) cfg.assertions);

  check = name: cond: msg: if cond then true else throw "module-eval check '${name}' failed: ${msg}";

  # 1. Positive: standard single-user multi-instance, bare & bracketed IPv6,
  #    environmentFile string, trailing-slash dataDir normalization, quoted tmpfiles.
  cfgStandard = evalConfig {
    services.shuku = {
      enable = true;
      instances.main = {
        libraryDir = "/srv/manga/";
        port = 3002;
        listenAddress = "::1";
        environmentFile = "/run/secrets/shuku.env";
      };
      instances.extra = {
        libraryDir = "/srv/doujin";
        dataDir = "/srv/shuku-extra/";
        port = 3003;
        listenAddress = "[::1]";
      };
    };
  };

  # 2. Positive: CPU-only upscaling must not reference realesrgan-ncnn-vulkan or Vulkan.
  cfgCpuOnly = evalConfig {
    services.shuku = {
      enable = true;
      instances.cpu = {
        libraryDir = "/srv/manga";
        port = 3002;
        upscale = {
          enable = true;
          gpuEnable = false;
          cpuEnable = true;
        };
      };
    };
  };
  gpuDrv = builtins.unsafeDiscardStringContext pkgs.realesrgan-ncnn-vulkan.drvPath;
  gpuOut = builtins.unsafeDiscardStringContext "${pkgs.realesrgan-ncnn-vulkan}";
  cpuUnitText = cfgCpuOnly.systemd.units."shuku-cpu.service".text;
  cpuExecStart = cfgCpuOnly.systemd.services.shuku-cpu.serviceConfig.ExecStart;
  cpuContextPaths = builtins.attrNames (builtins.getContext cpuUnitText);
  # Force evaluation of system.build.toplevel.drvPath so NixOS assertion + module graph
  # succeeds end-to-end without KVM, and check that the shuku service unit carries no GPU drv.
  cpuToplevelDrv = builtins.unsafeDiscardStringContext cfgCpuOnly.system.build.toplevel.drvPath;

  # 3. Positive: GPU + CPU hybrid upscaling omits --upscale-models-dir when modelsDir == null
  #    (allowing custom GPU packages without share/models) and sets GPU device access.
  cfgHybrid = evalConfig {
    services.shuku = {
      enable = true;
      instances.hybrid = {
        libraryDir = "/srv/manga";
        port = 3002;
        upscale = {
          enable = true;
          gpuEnable = true;
          cpuEnable = true;
        };
      };
    };
  };
  hybridUnitText = cfgHybrid.systemd.units."shuku-hybrid.service".text;
  hybridExecStart = cfgHybrid.systemd.services.shuku-hybrid.serviceConfig.ExecStart;
  hybridContextPaths = builtins.attrNames (builtins.getContext hybridUnitText);

  # 3b. Positive: explicit modelsDir is forwarded via --upscale-models-dir.
  cfgExplicitModels = evalConfig {
    services.shuku = {
      enable = true;
      instances.custom = {
        libraryDir = "/srv/manga";
        port = 3002;
        upscale = {
          enable = true;
          gpuEnable = false;
          cpuEnable = true;
          modelsDir = "/opt/shuku-models";
        };
      };
    };
  };
  customModelsExecStart = cfgExplicitModels.systemd.services.shuku-custom.serviceConfig.ExecStart;

  # 4. Positive: multi-user instances under /var/lib/shuku/* avoid nested StateDirectory clash.
  cfgMultiUser = evalConfig {
    users.users.alice = {
      isSystemUser = true;
      group = "alice";
    };
    users.groups.alice = { };
    users.users.bob = {
      isSystemUser = true;
      group = "bob";
    };
    users.groups.bob = { };
    services.shuku = {
      enable = true;
      instances.alice = {
        libraryDir = "/srv/alice-manga";
        port = 3002;
        user = "alice";
        group = "alice";
      };
      instances.bob = {
        libraryDir = "/srv/bob-manga";
        port = 3003;
        user = "bob";
        group = "bob";
      };
      instances.solo = {
        libraryDir = "/srv/solo-manga";
        dataDir = "/var/lib/shuku-solo";
        port = 3004;
      };
    };
  };

  indexOf =
    needle: list:
    let
      go =
        idx: xs:
        if xs == [ ] then
          -1
        else if builtins.head xs == needle then
          idx
        else
          go (idx + 1) (builtins.tail xs);
    in
    go 0 list;

  # Negative assertion cases: each must fail with a message matching `needle`.
  negativeCases = [
    {
      name = "duplicate-port";
      needle = "端口重复";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/a";
            port = 3002;
          };
          instances.b = {
            libraryDir = "/srv/b";
            port = 3002;
          };
        };
      };
    }
    {
      name = "duplicate-datadir-normalized";
      needle = "数据目录重复";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/a";
            dataDir = "/var/lib/shuku/same";
            port = 3002;
          };
          instances.b = {
            libraryDir = "/srv/b";
            dataDir = "/var/lib/shuku/same/";
            port = 3003;
          };
        };
      };
    }
    {
      name = "nested-datadirs";
      needle = "数据目录不能互相包含";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/a";
            dataDir = "/srv/shuku-data";
            port = 3002;
          };
          instances.b = {
            libraryDir = "/srv/b";
            dataDir = "/srv/shuku-data/nested";
            port = 3003;
          };
        };
      };
    }
    {
      name = "equal-data-and-library";
      needle = "数据目录不能与内容目录相同或互相包含";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga/";
            dataDir = "/srv/manga";
            port = 3002;
          };
        };
      };
    }
    {
      name = "datadir-inside-library";
      needle = "数据目录不能与内容目录相同或互相包含";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            dataDir = "/srv/manga/data";
            port = 3002;
          };
        };
      };
    }
    {
      name = "library-inside-datadir";
      needle = "数据目录不能与内容目录相同或互相包含";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/shuku/books";
            dataDir = "/srv/shuku";
            port = 3002;
          };
        };
      };
    }
    {
      name = "bare-var-lib-slash";
      needle = "dataDir";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            dataDir = "/var/lib/";
            port = 3002;
          };
        };
      };
    }
    {
      name = "datadir-whitespace";
      needle = "dataDir";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            dataDir = "/srv/my data";
            port = 3002;
          };
        };
      };
    }
    {
      name = "datadir-dotdot";
      needle = "dataDir";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            dataDir = "/var/lib/shuku/../other";
            port = 3002;
          };
        };
      };
    }
    {
      name = "relative-librarydir";
      needle = "libraryDir";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "relative/manga";
            port = 3002;
          };
        };
      };
    }
    {
      name = "relative-envfile";
      needle = "environmentFile";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            environmentFile = "secrets/shuku.env";
            port = 3002;
          };
        };
      };
    }
    {
      name = "invalid-instance-name-slash";
      needle = "实例名无效";
      module = {
        services.shuku = {
          enable = true;
          instances."bad/name" = {
            libraryDir = "/srv/manga";
            dataDir = "/srv/shuku-bad";
            port = 3002;
          };
        };
      };
    }
    {
      name = "bare-var-lib";
      needle = "dataDir";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            dataDir = "/var/lib";
            port = 3002;
          };
        };
      };
    }
    {
      name = "cross-instance-data-inside-library";
      needle = "数据目录不能与内容目录相同或互相包含";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/shared";
            dataDir = "/var/lib/shuku/a";
            port = 3002;
          };
          instances.b = {
            libraryDir = "/srv/other";
            dataDir = "/srv/shared/shuku-b";
            port = 3003;
          };
        };
      };
    }
    {
      name = "invalid-instance-name-dotdot";
      needle = "实例名无效";
      module = {
        services.shuku = {
          enable = true;
          instances."a..b" = {
            libraryDir = "/srv/manga";
            dataDir = "/srv/shuku-bad";
            port = 3002;
          };
        };
      };
    }
    {
      name = "invalid-instance-name-space";
      needle = "实例名无效";
      module = {
        services.shuku = {
          enable = true;
          instances."bad name" = {
            libraryDir = "/srv/manga";
            dataDir = "/srv/shuku-bad";
            port = 3002;
          };
        };
      };
    }
    {
      name = "invalid-instance-name-leading-dash";
      needle = "实例名无效";
      module = {
        services.shuku = {
          enable = true;
          instances."-bad" = {
            libraryDir = "/srv/manga";
            dataDir = "/srv/shuku-bad";
            port = 3002;
          };
        };
      };
    }
    {
      name = "upscale-no-backend";
      needle = "gpuEnable 与 cpuEnable 不能同时为 false";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            port = 3002;
            upscale = {
              enable = true;
              gpuEnable = false;
              cpuEnable = false;
            };
          };
        };
      };
    }
    {
      name = "upscale-invalid-model";
      needle = "upscale.model 无效";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            port = 3002;
            upscale = {
              enable = true;
              model = "../bad";
            };
          };
        };
      };
    }
    {
      name = "upscale-invalid-binname";
      needle = "upscale.binName 无效";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            port = 3002;
            upscale = {
              enable = true;
              binName = "sub/bin";
            };
          };
        };
      };
    }
    {
      name = "upscale-invalid-device";
      needle = "upscale.device 必须是 /dev/";
      module = {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            port = 3002;
            upscale = {
              enable = true;
              device = "/tmp/renderD128";
            };
          };
        };
      };
    }
  ];

  # Path literal passed to environmentFile must fail type checking (never copy into /nix/store).
  envFilePathRejected =
    !(builtins.tryEval (
      evalConfig {
        services.shuku = {
          enable = true;
          instances.a = {
            libraryDir = "/srv/manga";
            environmentFile = ./module.nix;
            port = 3002;
          };
        };
      }
    ).services.shuku.instances.a.environmentFile).success;

  multiUserRules = cfgMultiUser.systemd.tmpfiles.rules;
  parentRule = ''d "/var/lib/shuku" 0755 root root - -'';
  aliceRule = ''d "/var/lib/shuku/alice" 0750 alice alice - -'';
  bobRule = ''d "/var/lib/shuku/bob" 0750 bob bob - -'';

  results = [
    (check "standard-assertions" (failedMessages {
      services.shuku = {
        enable = true;
        instances.main = {
          libraryDir = "/srv/manga/";
          port = 3002;
          listenAddress = "::1";
          environmentFile = "/run/secrets/shuku.env";
        };
        instances.extra = {
          libraryDir = "/srv/doujin";
          dataDir = "/srv/shuku-extra/";
          port = 3003;
          listenAddress = "[::1]";
        };
      };
    } == [ ]) "standard config had failed assertions")

    (check "ipv6-bare" (lib.hasInfix "[::1]:3002" cfgStandard.systemd.services.shuku-main.serviceConfig.ExecStart)
      "bare IPv6 address was not bracketed")

    (check "ipv6-no-double-bracket" (
      lib.hasInfix "[::1]:3003" cfgStandard.systemd.services.shuku-extra.serviceConfig.ExecStart
      && !(lib.hasInfix "[[::1]]" cfgStandard.systemd.services.shuku-extra.serviceConfig.ExecStart)
    ) "bracketed IPv6 address was double-bracketed")

    (check "normalized-paths-in-execstart" (
      lib.hasInfix "--content-dir /srv/manga " cfgStandard.systemd.services.shuku-main.serviceConfig.ExecStart
      && lib.hasInfix "--data-dir /srv/shuku-extra " cfgStandard.systemd.services.shuku-extra.serviceConfig.ExecStart
    ) "trailing slashes were not normalized in ExecStart")

    (check "envfile-string-preserved" (
      cfgStandard.systemd.services.shuku-main.serviceConfig.EnvironmentFile == "/run/secrets/shuku.env"
    ) "environmentFile was not passed verbatim")

    (check "envfile-path-literal-rejected" envFilePathRejected
      "environmentFile accepted a Nix path literal instead of rejecting it")

    (check "quoted-tmpfiles" (
      builtins.elem ''d "/srv/shuku-extra" 0750 shuku shuku - -'' cfgStandard.systemd.tmpfiles.rules
    ) "tmpfiles rule did not quote dataDir")

    (check "single-user-state-dir" (
      cfgStandard.systemd.services.shuku-main.serviceConfig.StateDirectory == "shuku/main"
    ) "single-user instance did not keep StateDirectory")

    (check "cpu-only-assertions" (
      lib.filter (a: !a.assertion) cfgCpuOnly.assertions == [ ]
    ) "CPU-only config had failed assertions")

    (check "cpu-only-toplevel-eval" (lib.hasSuffix ".drv" cpuToplevelDrv)
      "CPU-only system.build.toplevel failed to evaluate")

    (check "cpu-only-no-gpu-closure" (
      let
        unitPlain = lib.toLower (builtins.unsafeDiscardStringContext cpuUnitText);
        sysPkgsPlain = map (p: lib.toLower (builtins.unsafeDiscardStringContext (toString p))) cfgCpuOnly.environment.systemPackages;
      in
      lib.hasInfix "--upscale-cpu-bin" cpuExecStart
      && lib.hasInfix "shuku-upscale-cpu" cpuExecStart
      && !(lib.hasInfix "--upscale-bin" cpuExecStart)
      && !(lib.hasInfix "--upscale-models-dir" cpuExecStart)
      && !(lib.hasInfix (lib.toLower gpuOut) unitPlain)
      && !(lib.hasInfix "realesrgan-ncnn-vulkan" unitPlain)
      && !(lib.hasInfix "real-esrgan-ncnn-vulkan" unitPlain)
      && !(builtins.elem gpuDrv cpuContextPaths)
      && !(lib.any (p: let lp = lib.toLower p; in lib.hasInfix "esrgan" lp || lib.hasInfix "vulkan" lp) cpuContextPaths)
      && !(lib.any (p: lib.hasInfix "esrgan" p || lib.hasInfix "vulkan" p) sysPkgsPlain)
      && cfgCpuOnly.systemd.services.shuku-cpu.serviceConfig.PrivateDevices == true
      && !(cfgCpuOnly.systemd.services.shuku-cpu.environment ? MESA_SHADER_CACHE_DIR)
    ) "CPU-only unit still referenced GPU package, modelsDir, or Vulkan closure")

    (check "hybrid-execstart" (
      lib.filter (a: !a.assertion) cfgHybrid.assertions == [ ]
      && lib.hasInfix "--upscale-bin" hybridExecStart
      && lib.hasInfix "--upscale-cpu-bin" hybridExecStart
      && !(lib.hasInfix "--upscale-models-dir" hybridExecStart)
      && builtins.elem gpuDrv hybridContextPaths
      && lib.hasInfix gpuOut (builtins.unsafeDiscardStringContext hybridExecStart)
      && cfgHybrid.systemd.services.shuku-hybrid.serviceConfig.PrivateDevices == false
      && builtins.elem "render" cfgHybrid.systemd.services.shuku-hybrid.serviceConfig.SupplementaryGroups
    ) "hybrid upscale config did not match expected ExecStart/device settings")

    (check "explicit-models-dir" (
      let
        customPlain = lib.toLower (builtins.unsafeDiscardStringContext customModelsExecStart);
      in
      lib.filter (a: !a.assertion) cfgExplicitModels.assertions == [ ]
      && lib.hasInfix "--upscale-models-dir /opt/shuku-models" customModelsExecStart
      && !(lib.hasInfix (lib.toLower gpuOut) customPlain)
      && !(lib.hasInfix "esrgan" customPlain)
    ) "explicit modelsDir was not forwarded to ExecStart")

    (check "multi-user-state-dir-isolation" (
      lib.filter (a: !a.assertion) cfgMultiUser.assertions == [ ]
      && !(cfgMultiUser.systemd.services.shuku-alice.serviceConfig ? StateDirectory)
      && !(cfgMultiUser.systemd.services.shuku-bob.serviceConfig ? StateDirectory)
      && cfgMultiUser.systemd.services.shuku-solo.serviceConfig.StateDirectory == "shuku-solo"
      && builtins.elem "/var/lib/shuku/alice" cfgMultiUser.systemd.services.shuku-alice.serviceConfig.ReadWritePaths
      && builtins.elem "/var/lib/shuku/bob" cfgMultiUser.systemd.services.shuku-bob.serviceConfig.ReadWritePaths
      && indexOf parentRule multiUserRules >= 0
      && indexOf aliceRule multiUserRules > indexOf parentRule multiUserRules
      && indexOf bobRule multiUserRules > indexOf parentRule multiUserRules
    ) "multi-user /var/lib/shuku isolation rules did not match")
  ]
  ++ map (
    c:
    let
      msgs = failedMessages c.module;
    in
    check "negative-${c.name}" (msgs != [ ] && lib.any (lib.hasInfix c.needle) msgs)
      "expected failure containing '${c.needle}', got: ${builtins.toJSON msgs}"
  ) negativeCases;
in
assert lib.all (x: x) results;
pkgs.runCommand "shuku-module-eval" { } ''
  echo "Verified ${toString (builtins.length results)} NixOS module eval checks (zero KVM)" > "$out"
''
