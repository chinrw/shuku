"""用小型安装包夹具验证两渠道清单；验签、安装另用原生 Updater 测试。"""
import base64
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
            for tag, channel in [('nightly', 'nightly'), ('v3.0.0', 'stable'), ('v4.0.0', 'stable')]:
                data = release.manifest(version, tag, assets)
                self.assertEqual((data['version'], data['build'], data['channel']), ('0.1.3+1004', 1004, channel))
                self.assertTrue(data['android'].endswith('/' + tag + '/' + release.APK))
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


if __name__ == '__main__':
    unittest.main()
