"""在 Dependabot 分支上同步 Nix 依赖哈希和客户端版本。"""
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from app.release import CONFIG, build_number


def pnpm_hash():
    # 只重算固定输出，不构建整个服务器。git+file 排除未跟踪的 target 等目录。
    expr = """
      let repo = builtins.getFlake ("git+file://" + toString ./.);
      in repo.packages.${builtins.currentSystem}.default.web.pnpmDeps.overrideAttrs {
        outputHash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
      }
    """
    result = subprocess.run(
        ["nix", "build", "--no-link", "--impure", "--expr", expr],
        cwd=ROOT, stderr=subprocess.PIPE, text=True,
    )
    match = re.search(r"^\s*got:\s+(sha256-[A-Za-z0-9+/]{43}=)\s*$", result.stderr, re.M)
    if not match or "hash mismatch" not in result.stderr:
        sys.stderr.write(result.stderr)
        raise SystemExit("未取得 pnpm 依赖哈希")
    return match[1]


def sync_web():
    path = ROOT / "nix/package.nix"
    text = path.read_text()
    updated, count = re.subn(r'(?m)^(\s*hash = )"sha256-[^"]+";', rf'\g<1>"{pnpm_hash()}";', text)
    if count != 1:
        raise SystemExit("无法唯一定位 fetchPnpmDeps 的哈希")
    path.write_text(updated)


def sync_client(base):
    path = ROOT / CONFIG
    config = json.loads(path.read_text())
    old = json.loads(subprocess.check_output(["git", "show", f"{base}:{CONFIG}"], cwd=ROOT))
    if build_number(config["version"]) > build_number(old["version"]):
        return
    # 构建号从 1 开始，下一版本的三段数值正好对应当前构建号。
    major, rest = divmod(build_number(old["version"]), 1_000_000)
    minor, patch = divmod(rest, 1000)
    config["version"] = f"{major}.{minor}.{patch}"
    build_number(config["version"])
    path.write_text(json.dumps(config, ensure_ascii=False, indent=2) + "\n")


if __name__ == "__main__":
    if sys.argv[1:] == ["web"]:
        sync_web()
    elif len(sys.argv) == 3 and sys.argv[1] == "client":
        sync_client(sys.argv[2])
    else:
        raise SystemExit("用法：sync-deps.py web | client <base>")
