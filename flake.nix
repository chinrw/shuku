{
  description = "Shuku: a self-hosted manga archive server";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
      picoShell = pkgs: pkgs.mkShell {
        packages = with pkgs; [ jdk21_headless unzip android-tools ];
        JAVA_HOME = pkgs.jdk21_headless.home;
      };
    in
    {
      packages = forAllSystems (pkgs: rec {
        shuku = pkgs.callPackage ./nix/package.nix { };
        shuku-upscale-cpu = pkgs.callPackage ./nix/upscale-cpu.nix { };
        default = shuku;
      });

      nixosModules = rec {
        shuku = import ./nix/module.nix { inherit self; };
        default = shuku;
      };

      # 虚拟机测试要 KVM：`nix build .#checks.x86_64-linux.nixos-module`。
      # 纯模块断言与纯 CPU 闭包检查无需 KVM：`nix build .#checks.x86_64-linux.module-eval`。
      checks = forAllSystems (pkgs: {
        nixos-module = import ./nix/test.nix { inherit self pkgs; };
        module-eval = import ./nix/module-eval.nix { inherit self nixpkgs pkgs; };
        reading = pkgs.runCommand "shuku-reading" {
          nativeBuildInputs = [ pkgs.nodejs self.packages.${pkgs.stdenv.hostPlatform.system}.shuku ];
          # 构建沙箱没有宿主机的字体配置，Chromium 绘制书库首页时需要中文字体。
          FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.noto-fonts-cjk-sans ]; };
          PLAYWRIGHT_BROWSERS_PATH = pkgs.playwright-driver.selectBrowsers {
            withChromium = false;
            withFirefox = false;
            withWebkit = false;
            withFfmpeg = false;
          };
        } ''
          export HOME="$TMPDIR"
          export TMPDIR="$PWD/e2e-tmp"
          mkdir -p "$TMPDIR"
          node ${./nix}/reading.mjs ${pkgs.playwright-driver}/index.mjs \
            ${pkgs.lib.getExe self.packages.${pkgs.stdenv.hostPlatform.system}.shuku-upscale-cpu} \
            ${pkgs.realesrgan-ncnn-vulkan.models}/models
          leaked=$(find "$TMPDIR" -maxdepth 1 \( -name 'reading-*' -o -name 'shuku-*' \))
          if [ -n "$leaked" ]; then
            echo "Leaked E2E temporary directories:" >&2
            printf '%s\n' "$leaked" >&2
            exit 1
          fi
          touch "$out"
        '';
      });

      devShells = forAllSystems (pkgs: {
        pico = picoShell pkgs;
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            rust-analyzer
            # AVIF 解码器的 x86 SIMD 汇编需要 NASM，不链接系统图像库。
            nasm
            sqlite
            nodejs
            pnpm
          ];
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        };
        # 桌面客户端（app/）在 Linux 上编译和运行要的 WebKitGTK 等系统库，用
        # `nix develop .#app` 进入。Android 和其他平台只在 CI 上构建。
        app = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            clippy
            rustfmt
            cargo-tauri
            nodejs
            python3
            pkg-config
            webkitgtk_4_1
            libsoup_3
            gtk3
            librsvg
            openssl
            glib-networking
          ];
        };
      }) // {
        aarch64-darwin.pico = picoShell nixpkgs.legacyPackages.aarch64-darwin;
      };
    };
}
