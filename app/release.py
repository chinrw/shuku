"""生成客户端清单；服务器的版本号、提交号和 Actions 运行次数都不是客户端版本。"""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent.parent
CONFIG = 'app/src-tauri/tauri.conf.json'
APK = 'shuku-android-arm64.apk'
WINDOWS = 'shuku-windows-x86_64.setup.exe'
MAC = 'shuku-macos-universal.app.tar.gz'
LINUX = 'shuku-linux-x86_64.AppImage'


SEMVER_CORE = r'(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}'


def build_number(version):
    if not re.fullmatch(SEMVER_CORE, version):
        raise ValueError('expected a client version in MAJOR.MINOR.PATCH format')
    major, minor, patch = map(int, version.split('.'))
    # Tauri 的 Android 编码加一，让 0.1.3 能覆盖已发布的 0.1.2+1003。
    build = major * 1_000_000 + minor * 1000 + patch + 1
    if minor >= 1000 or patch >= 1000 or build > 2_100_000_000:
        raise ValueError('client version exceeds the Android versionCode range')
    return build


def update_version(version):
    return f'{version}+{build_number(version)}'


def check_version(version, base):
    build = build_number(version)
    if not base or not base.strip('0'):
        return
    diff = subprocess.check_output(['git', 'diff', '--name-only', base, 'HEAD', '--', 'app/ui', 'app/src-tauri'], cwd=ROOT)
    if not diff:
        return
    old = json.loads(subprocess.check_output(['git', 'show', f'{base}:{CONFIG}'], cwd=ROOT))
    if 'version' in old:
        previous, _, legacy_build = old['version'].partition('+')
        if build <= build_number(previous) or (legacy_build and build <= int(legacy_build)):
            raise ValueError('client changes require a newer version than the base revision')


def sha256_file(path):
    digest = hashlib.sha256()
    with path.open('rb') as handle:
        while chunk := handle.read(65536):
            digest.update(chunk)
    return digest.hexdigest()


def manifest(version, tag, assets):
    build = build_number(version)
    version = update_version(version)
    channel = 'nightly' if tag == 'nightly' else 'stable'
    if channel == 'stable' and not re.fullmatch(f'v{SEMVER_CORE}', tag):
        raise ValueError('Stable requires a vMAJOR.MINOR.PATCH tag')
    base = f'https://github.com/chinrw/shuku/releases/download/{tag}/'
    def signed(name):
        if not (assets / name).is_file():
            raise ValueError(f'missing updater payload: {name}')
        sig_path = assets / (name + '.sig')
        if not sig_path.is_file():
            raise ValueError(f'missing updater signature: {name}.sig')
        sig = sig_path.read_text().strip()
        try:
            lines = base64.b64decode(sig, validate=True).decode().splitlines()
        except Exception as err:
            raise ValueError(f'{name} signature is not valid base64 UTF-8') from err
        if len(lines) < 3:
            raise ValueError(f'{name} signature is truncated')
        comment = lines[2]
        prefix = 'trusted comment: '
        fields = comment[len(prefix):].split('\t') if comment.startswith(prefix) else []
        versions = [field for field in fields if field.startswith('version:')]
        if versions != [f'version:{version}']:
            raise ValueError(f'{name} has no signature bound to client version {version}')
        return {'url': base + name, 'signature': sig}

    for name in [APK, 'shuku-macos-universal.dmg']:
        if not (assets / name).is_file():
            raise ValueError(f'missing installer: {name}')
    mac = signed(MAC)
    platforms = {'windows-x86_64': signed(WINDOWS), 'darwin-x86_64': mac, 'darwin-aarch64': mac}
    if (assets / LINUX).is_file():
        platforms['linux-x86_64'] = signed(LINUX)
    return {'channel': channel, 'tag': tag, 'version': version, 'build': build,
            'android': base + APK, 'android_sha256': sha256_file(assets / APK),
            'platforms': platforms}


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--base')
    parser.add_argument('--print-update-version', action='store_true')
    parser.add_argument('--tag')
    parser.add_argument('--assets', type=Path)
    args = parser.parse_args()
    version = json.loads((ROOT / CONFIG).read_text())['version']
    check_version(version, args.base)
    if args.print_update_version:
        print(update_version(version))
    if args.tag:
        result = manifest(version, args.tag, args.assets)
        (args.assets / 'client-update.json').write_text(json.dumps(result, indent=2) + '\n')
