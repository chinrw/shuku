"""用小型安装包夹具验证两渠道清单；验签、安装另用原生 Updater 测试。"""
import base64
import hashlib
import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import release


class ManifestTest(unittest.TestCase):
    def test_build_numbers_increase_at_each_version_boundary(self):
        self.assertEqual(release.build_number('0.1.3'), 1004)
        versions = ['0.1.3', '0.1.4', '0.1.999', '0.2.0', '0.999.999', '1.0.0']
        codes = [release.build_number(v) for v in versions]
        self.assertEqual(codes, sorted(set(codes)))
        for invalid in ['0.1.3+1004', '0.1.3-rc.1', '0.1.03', '0.1.1000', '0.1000.0', '2100.0.0']:
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                release.build_number(invalid)

    def test_server_release_tag_is_not_a_client_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets = Path(tmp)
            version = '0.1.3'
            for name in [release.APK, release.WINDOWS, release.MAC, 'shuku-macos-universal.dmg']:
                (assets / name).write_bytes(b'installer fixture')
            sig = base64.b64encode(f'untrusted comment: test\nx\ntrusted comment: timestamp:1\tversion:0.1.3+1004\nx'.encode()).decode()
            for name in [release.WINDOWS, release.MAC]:
                (assets / (name + '.sig')).write_text(sig)
            expected_apk_sha256 = hashlib.sha256(b'installer fixture').hexdigest()
            for tag, channel in [('nightly', 'nightly'), ('v3.0.0', 'stable'), ('v4.0.0', 'stable')]:
                data = release.manifest(version, tag, assets)
                self.assertEqual((data['version'], data['build'], data['channel']), ('0.1.3+1004', 1004, channel))
                self.assertTrue(data['android'].endswith('/' + tag + '/' + release.APK))
                self.assertEqual(data['android_sha256'], expected_apk_sha256)
                self.assertRegex(data['android_sha256'], r'^[0-9a-f]{64}$')
                self.assertEqual(data['platforms']['darwin-x86_64'], data['platforms']['darwin-aarch64'])
                self.assertNotIn('linux-x86_64', data['platforms'])
            # 相同三段版本、但签名没有绑定旧客户端收到的构建号时，不能发布。
            plain_sig = base64.b64encode(base64.b64decode(sig).replace(b'0.1.3+1004', b'0.1.3')).decode()
            (assets / (release.MAC + '.sig')).write_text(plain_sig)
            with self.assertRaises(ValueError):
                release.manifest(version, 'nightly', assets)
            (assets / (release.MAC + '.sig')).write_text(sig)
            with self.assertRaises(ValueError):
                release.manifest('0.1.4', 'nightly', assets)
            with self.assertRaises(ValueError):
                release.manifest(version, 'unstable', assets)

    def test_properties_upd1_upd3(self):
        state = 0x5EED1234

        def next_u64():
            nonlocal state
            state = (state + 0x9E3779B97F4A7C15) & ((1 << 64) - 1)
            z = state
            z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & ((1 << 64) - 1)
            z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & ((1 << 64) - 1)
            return (z ^ (z >> 31)) & ((1 << 64) - 1)

        def rand_int(lo, hi):
            return lo + (next_u64() % (hi - lo + 1))

        # UPD-1：随机版本对严格保序，且越界/前置零/Unicode 数字必拒。
        for _ in range(120):
            v1 = (rand_int(0, 2099), rand_int(0, 999), rand_int(0, 999))
            v2 = (rand_int(0, 2099), rand_int(0, 999), rand_int(0, 999))
            s1, s2 = f'{v1[0]}.{v1[1]}.{v1[2]}', f'{v2[0]}.{v2[1]}.{v2[2]}'
            b1, b2 = release.build_number(s1), release.build_number(s2)
            self.assertTrue(1 <= b1 <= 2_100_000_000 and 1 <= b2 <= 2_100_000_000)
            self.assertEqual(v1 < v2, b1 < b2)
            self.assertEqual(v1 == v2, b1 == b2)
        for bad in ['0.1.٣', '00.1.2', '1.02.3', '1.2.1000', '2100.0.0', '1.2.3-rc.1']:
            with self.assertRaises(ValueError):
                release.build_number(bad)

        # UPD-3a / UPD-3b：严格稳定版 tag 与 trusted comment 首字段/乱序字段验签绑定。
        with tempfile.TemporaryDirectory() as tmp:
            assets = Path(tmp)
            for name in [release.APK, release.WINDOWS, release.MAC, 'shuku-macos-universal.dmg']:
                (assets / name).write_bytes(b'installer fixture')
            for i in range(60):
                maj, min_, pat = rand_int(0, 50), rand_int(0, 999), rand_int(0, 999)
                ver = f'{maj}.{min_}.{pat}'
                full_ver = f'{ver}+{release.build_number(ver)}'
                fields = [f'version:{full_ver}', f'timestamp:{1000 + i}', f'file:{release.WINDOWS}']
                # 轮换 version 字段位置，包含 index 0（紧跟 trusted comment: ）
                shift = i % len(fields)
                rotated = fields[shift:] + fields[:shift]
                good_sig = base64.b64encode(
                    f'untrusted comment: test\nx\ntrusted comment: {"\t".join(rotated)}\nx'.encode()
                ).decode()
                for name in [release.WINDOWS, release.MAC]:
                    (assets / (name + '.sig')).write_text(good_sig)
                tag = f'v{rand_int(0, 20)}.{rand_int(0, 99)}.{rand_int(0, 99)}'
                data = release.manifest(ver, tag, assets)
                self.assertEqual((data['channel'], data['version']), ('stable', full_ver))

                bad_tags = [
                    f'v0{maj}.{min_}.{pat}' if maj > 0 else f'v{maj}.0{min_ or 1}.{pat}',
                    f'v{maj}.{min_}.٣',
                    f'v{ver}-rc.1',
                    f'v{ver}+100',
                    f'release-{ver}',
                ]
                for bad_tag in bad_tags:
                    with self.assertRaises(ValueError):
                        release.manifest(ver, bad_tag, assets)

                # 缺少 trusted comment: 前缀、版本不匹配或含重复 version: 字段必须拒绝
                for bad_comment in [
                    "\t".join(rotated),
                    f'trusted comment: version:0.0.1\tversion:{full_ver}',
                    f'trusted comment: version:{full_ver}\tversion:{full_ver}',
                ]:
                    bad_sig = base64.b64encode(
                        f'untrusted comment: test\nx\n{bad_comment}\nx'.encode()
                    ).decode()
                    (assets / (release.MAC + '.sig')).write_text(bad_sig)
                    with self.assertRaises(ValueError):
                        release.manifest(ver, tag, assets)

    def test_android_sha256_matches_apk_and_requires_apk_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets = Path(tmp)
            version = '0.2.3'
            full_ver = release.update_version(version)
            sig = base64.b64encode(
                f'untrusted comment: test\nx\ntrusted comment: timestamp:1\tversion:{full_ver}\nx'.encode()
            ).decode()
            for name in [release.WINDOWS, release.MAC, 'shuku-macos-universal.dmg']:
                (assets / name).write_bytes(b'desktop fixture')
            for name in [release.WINDOWS, release.MAC]:
                (assets / (name + '.sig')).write_text(sig)

            with self.assertRaises(ValueError):
                release.manifest(version, 'nightly', assets)

            apk_v1 = b'PK\x03\x04' + (b'shuku-apk-payload-' * 5000)
            (assets / release.APK).write_bytes(apk_v1)
            first = release.manifest(version, 'nightly', assets)
            self.assertEqual(first['android_sha256'], hashlib.sha256(apk_v1).hexdigest())
            self.assertTrue(re.fullmatch(r'[0-9a-f]{64}', first['android_sha256']))

            apk_v2 = apk_v1 + b'\x00'
            (assets / release.APK).write_bytes(apk_v2)
            second = release.manifest(version, 'v0.2.3', assets)
            self.assertEqual(second['android_sha256'], hashlib.sha256(apk_v2).hexdigest())
            self.assertNotEqual(first['android_sha256'], second['android_sha256'])

    def test_missing_or_malformed_sig_raises_descriptive_value_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            assets = Path(tmp)
            version = '0.2.7'
            full_ver = release.update_version(version)
            sig = base64.b64encode(
                f'untrusted comment: test\nx\ntrusted comment: timestamp:1\tversion:{full_ver}\nx'.encode()
            ).decode()
            for name in [release.APK, release.WINDOWS, release.MAC, 'shuku-macos-universal.dmg']:
                (assets / name).write_bytes(b'fixture')
            (assets / (release.WINDOWS + '.sig')).write_text(sig)

            # Missing .sig file
            with self.assertRaisesRegex(ValueError, 'missing updater signature'):
                release.manifest(version, 'nightly', assets)

            # Invalid base64
            (assets / (release.MAC + '.sig')).write_text('not-valid-base64!!!')
            with self.assertRaisesRegex(ValueError, 'not valid base64'):
                release.manifest(version, 'nightly', assets)

            # Truncated signature (< 3 lines)
            (assets / (release.MAC + '.sig')).write_text(base64.b64encode(b'only-one-line').decode())
            with self.assertRaisesRegex(ValueError, 'truncated'):
                release.manifest(version, 'nightly', assets)


if __name__ == '__main__':
    unittest.main()
