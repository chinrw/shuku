# Running on NixOS

English | [简体中文](zh-CN/nixos.md)

The repository flake provides Shuku packages, a NixOS module, development shells, and test checks for both `x86_64-linux` and `aarch64-linux`. The package bundles the built web interface alongside the `shuku` and `shuku-migrate-lrr` binaries, so you do not need to build `web/` separately. The NixOS module creates one systemd service per library instance.

Flake outputs:

- `packages.<system>.default` (alias `packages.<system>.shuku`): server binaries and wrapped web interface.
- `packages.<system>.shuku-upscale-cpu`: native NCNN CPU 2x upscaler companion with bundled default 2x model (no Vulkan closure).
- `nixosModules.default` (alias `nixosModules.shuku`): multi-instance NixOS module.
- `checks.<system>.reading` and `checks.<system>.nixos-module`: browser regression check and NixOS VM test.
- `devShells.<system>.default` and `devShells.<system>.app`: development shells for server/web and the Linux desktop client (`app/`).

## Adding Shuku to your configuration

Add the repository as a flake input and import the module in your system flake (use `aarch64-linux` on ARM64 hosts):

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

Enable the service in `configuration.nix`. This example runs two instances, one for doujinshi and one for serialized manga:

```nix
{
  services.shuku = {
    enable = true;
    instances.doujinshi = {
      libraryDir = "/srv/doujinshi";
      port = 3002;
      openFirewall = true;
      settings.server.name = "Doujinshi";
    };
    instances.manga = {
      libraryDir = "/srv/manga";
      port = 3003;
      openFirewall = true;
      settings.scan.seriesFromTopDir = true;
      settings.server.name = "Manga";
    };
  };
}
```

After `nixos-rebuild switch`, each enabled instance runs as `shuku-<name>.service` (for example `shuku-manga.service`), scans its content directory on startup, and stores its database and image cache in `/var/lib/shuku/<name>` by default.

## Module options

Under `services.shuku`:

| Option | Default | Description |
| --- | --- | --- |
| `enable` | `false` | Enable the module. |
| `package` | Flake `default` package | Default package used by all instances. |
| `user`, `group` | `"shuku"` | User and group running the services. At the default `"shuku"`, the module creates this system user and group automatically. |
| `instances.<name>` | `{}` | Library instances, configured with the options below. |

Per instance (`services.shuku.instances.<name>`):

| Option | Default | Description |
| --- | --- | --- |
| `enable` | `true` | Run this instance. Set to `false` to stop it temporarily. |
| `libraryDir` | Required | Content directory for this instance, passed as a string rather than a Nix path literal so Nix does not copy the library into the store. |
| `dataDir` | `"/var/lib/shuku/<name>"` | Database and cache directory. Must be unique across enabled instances. Paths outside `/var/lib/` are created by `systemd.tmpfiles` with mode `0750` for the instance user and group. |
| `listenAddress` | `"0.0.0.0"` | Listen address. Set to `"127.0.0.1"` when forwarding through a local proxy such as `tailscale serve`. IPv6 addresses are bracketed automatically. |
| `port` | Required | Listen port. Must be unique across enabled instances. Ports below `1024` receive `CAP_NET_BIND_SERVICE` automatically. |
| `openFirewall` | `false` | Open this TCP port in the NixOS firewall. |
| `allowFileDeletion` | `false` | Grant write access to `libraryDir` so the detail page can delete original files. |
| `user`, `group` | Top-level values | Override the user and group for this instance. Non-default users must be created separately. |
| `environment` | `{}` | Extra environment variables such as `HTTPS_PROXY` for outbound metadata requests. Values enter the Nix store, so do not put secrets here. |
| `environmentFile` | `null` | systemd `EnvironmentFile` path string (`nullOr str`, not a Nix path literal) for variables that should not enter the Nix store. |
| `extraArgs` | `[]` | Extra arguments appended to the `shuku` command line. |
| `upscale.enable` | `false` | Opt in to on-demand local 2x upscaling (GPU, CPU, or GPU+CPU hybrid pool) for this instance. |
| `upscale.gpuEnable` | `true` | Enable the Vulkan GPU upscaler backend. Set to `false` on CPU-only machines without `/dev/dri`. |
| `upscale.package` | `pkgs.realesrgan-ncnn-vulkan` | Package providing the GPU upscaler executable and default NCNN models (e.g. `pkgs.realesrgan-ncnn-vulkan` or `pkgs.upscayl-ncnn`). |
| `upscale.binName` | `"realesrgan-ncnn-vulkan"` | Executable name inside `${upscale.package}/bin` (set to `"upscayl-bin"` when using `pkgs.upscayl-ncnn`). |
| `upscale.cpuEnable` | `true` | Enable the native NCNN CPU upscaler companion (`shuku-upscale-cpu`), allowing live `gpu` / `cpu` / `hybrid` switching in the admin console. |
| `upscale.cpuPackage` | `shuku.packages.${system}.shuku-upscale-cpu` | Package providing `shuku-upscale-cpu`. |
| `upscale.cpuThreads` | `4` | CPU inference thread count (`1`–`64`) passed to `--upscale-cpu-threads`. |
| `upscale.cpuTile` | `96` | CPU tile size (`64`–`512`) passed to `--upscale-cpu-tile`. |
| `upscale.gpu` | `0` | Vulkan GPU index passed to `--upscale-gpu`. |
| `upscale.tile` | `512` | GPU tile size (`64`–`512`) passed to `--upscale-tile`. |
| `upscale.maxEdge` | `1600` | Source max-edge threshold (`256`–`8192`) passed to `--upscale-max-edge`. |
| `upscale.model` | `"realesr-animevideov3"` | Model name passed to `--upscale-model`. |
| `upscale.modelsDir` | `null` | Optional path or Nix derivation containing custom NCNN `.param`/`.bin` models, passed to `--upscale-models-dir` only when set. When `null`, `--upscale-models-dir` is omitted and `shuku` auto-discovers models from enabled backend packages (`upscale.package` first on hybrid, `upscale.cpuPackage` on CPU-only so GPU `upscale.package`/Vulkan is not pulled). |
| `upscale.device` | `"/dev/dri/renderD128"` | DRM render node granted via systemd `DeviceAllow` (only used when `upscale.gpuEnable = true`). |
| `package` | Top-level value | Override the Shuku package for this instance. |

The module asserts that no two enabled instances share the same `port` or `dataDir`, and when `upscale.enable = true` validates `upscale.model`, backend availability (`upscale.gpuEnable || upscale.cpuEnable`), plus `upscale.binName` and `upscale.device` when `upscale.gpuEnable = true`.

The service user needs read access to `libraryDir`. Systemd hardening mounts the filesystem read-only (`ProtectSystem=strict`, `ProtectHome=read-only`), leaving only `dataDir` writable (and `libraryDir` when `allowFileDeletion` is enabled). Libraries stored under `/home` remain readable. `RequiresMountsFor` waits for external mounts before starting the service. **Storage safety warning:** `libraryDir` is opened read-only and works safely on NFS/SMB network mounts, whereas `dataDir` **must** reside on a local POSIX filesystem (such as local disk or an externally mounted NVMe volume) — SQLite WAL (`-wal`/`-shm`) and 2 GiB `mmap_size` rely on local POSIX locking and shared memory and risk `SQLITE_IOERR` or silent database corruption on NFS/SMB.

When `upscale.enable = true`, the module wires the enabled GPU (`--upscale-bin`) and/or native NCNN CPU (`--upscale-cpu-bin`) backends, passing `--upscale-models-dir` only when `upscale.modelsDir` is set; when `upscale.modelsDir = null`, `shuku` auto-discovers models from the enabled backend packages (checking `upscale.package` first in hybrid mode, and using `upscale.cpuPackage` alone on CPU-only instances so `upscale.package` and Vulkan are never pulled). When `upscale.gpuEnable = true`, it switches `PrivateDevices` to `false` with `DevicePolicy = "closed"` and `DeviceAllow = [ "${upscale.device} rw" ]`, adds `SupplementaryGroups = [ "render" ]`, and sets `MESA_SHADER_CACHE_DIR = "${dataDir}/cache/mesa"`; CPU-only deployments (`upscale.gpuEnable = false`) keep `PrivateDevices = true` with no `/dev/dri` or Vulkan requirement. `ProtectSystem = "strict"` and `MemoryDenyWriteExecute = true` remain enabled. On Linux hosts or Proxmox LXC containers using GPU upscaling, ensure the DRM render node (such as `/dev/dri/renderD128`) is accessible to the `render` group (for example `root:render`, mode `0660`). See [server.md](server.md#on-demand-local-2x-upscaling) and [design.md](design.md#on-demand-local-2x-upscaling) for model setup and upscaling pipeline behavior.

```nix
services.shuku.instances.manga.upscale = {
  enable = true;
  tile = 512;
  maxEdge = 1600;
};
```

## Declaring admin console settings

Options under `settings` correspond to controls on the admin console settings page. Each defaults to `null`, leaving the console value unmanaged. Any option set to a non-null value is applied on every startup and written to SQLite: you can still change it in the console while the server is running, but the next restart restores the Nix value.

| Option | Admin console setting |
| --- | --- |
| `settings.scan.watch` | Scan: watch content directory automatically |
| `settings.scan.scanHidden` | Scan: include dotfiles and hidden directories |
| `settings.scan.scanIntervalHours` | Scan: periodic scan interval in hours (`0` to `720`; `0` disables) |
| `settings.scan.extraSkip` | Scan: extra skipped names, e.g. `[ "@eaDir" "*.part" ]` |
| `settings.scan.seriesFromTopDir` | Scan: treat each top-level directory as one series |
| `settings.server.name` | Library name |
| `settings.server.detectWebtoons` | Detect webtoons automatically |
| `settings.server.allowedHosts` | Allowed `Host` names, e.g. `[ "nas.example.ts.net" ]` |
| `settings.server.upscaleCacheMaxMb` | Upscale cache disk cap in MiB (`0` to `1048576`; `0` = unlimited) |
| `settings.server.upscaleMode` | Upscale compute mode (`"gpu"`, `"cpu"`, or `"hybrid"`) |

Metadata sources (provider credentials, tokens, and toggles) and the web token gate (`require_token`) stay in the admin console because credentials written into Nix configuration would be stored world-readable in the Nix store.

The module writes declared settings to a JSON file and passes it to `shuku --settings`. Outside NixOS, you can write the same JSON file by hand; see the [server guide](server.md) and [API reference](api.md) for field names.

## Day-to-day operations

Inspect logs with `journalctl -u shuku-manga`. The module adds `cfg.package` to `environment.systemPackages`, installing both `shuku` and `shuku-migrate-lrr` on the system PATH.

To create, list, or revoke device tokens, run `shuku` as the service user against the instance's `--data-dir` (`--content-dir` is not required for token subcommands):

```bash
sudo -u shuku shuku --data-dir /var/lib/shuku/manga token create phone
```

You can also run `shuku-migrate-lrr` as the service user against the same `--data-dir`; see the [server guide](server.md) for its flags.

Stopping a service sends `SIGINT`, matching Ctrl-C so the write queue and background tasks shut down cleanly.

## Building and testing

Build the full Nix package (supported on `x86_64-linux` and `aarch64-linux`):

```bash
nix build .#default -L
```

This builds the web interface, `shuku`, and `shuku-migrate-lrr`, and runs `shuku-store` tests against Nixpkgs SQLite without needing KVM. Cargo builds and musl release binaries continue to use bundled SQLite.

Run the headless Chromium browser regression check (also run by CI on `x86_64-linux`, no KVM required):

```bash
nix build .#checks.x86_64-linux.reading --no-link -L
```

This builds the package, starts the packaged server against a temporary library, and runs `nix/reading.mjs`, `nix/layout.mjs`, and `nix/interactions.mjs` in Chromium to verify reading flows, mobile gestures, layout, and the admin console.

Run the NixOS VM test (requires KVM):

```bash
nix build .#checks.x86_64-linux.nixos-module -L
```

The VM test starts two instances against generated CBZ libraries and checks initial scanning, declarative settings, custom `dataDir` ownership, file watching under systemd hardening, web interface delivery, and clean `SIGINT` shutdown.
