"""E2E-OTA-001：本地裸 Git 仓、平台归档和发布清单验收。"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

SCRIPTS = Path(__file__).resolve().parents[2] / 'scripts' / 'release'
sys.path.insert(0, str(SCRIPTS))
from package import FAMILIES, TARGETS, package, write_sidecar
from verify_assets import verify


def expect_rejection(folder, version):
    try:
        verify(folder, version)
    except ValueError:
        return
    raise AssertionError('发布检查放行了不完整或损坏的资产')


def main():
    with tempfile.TemporaryDirectory(prefix='zenpie-release-e2e-') as tmp:
        root = Path(tmp)
        home = root / 'home'
        home.mkdir()
        env = dict(os.environ, HOME=str(home), GIT_CONFIG_NOSYSTEM='1', PYTHONDONTWRITEBYTECODE='1')
        for key in (
            'GH_TOKEN',
            'GITHUB_TOKEN',
            'GITHUB_OUTPUT',
            'GITHUB_ENV',
            'APPLE_CERTIFICATE',
            'APPLE_CERTIFICATE_PASSWORD',
            'APPLE_ID',
            'APPLE_TEAM_ID',
            'APPLE_APP_SPECIFIC_PASSWORD',
            'APPLE_SIGNING_IDENTITY',
            'APPLE_KEYCHAIN_PATH',
        ):
            env.pop(key, None)
        for script in ('release_plan', 'publish_tag', 'advance_main', 'release_notes', 'cargo_release_build', 'package', 'macos_sign'):
            subprocess.run([sys.executable, SCRIPTS / (script + '.py'), '--self-test'], env=env, check=True)
        assert set(TARGETS) == {
            'aarch64-apple-darwin',
            'x86_64-pc-windows-msvc',
            'aarch64-pc-windows-msvc',
        }, TARGETS
        bins = root / 'bin'
        bins.mkdir()
        for name in ('zenpie', 'zenpie.exe'):
            (bins / name).write_bytes(name.encode('ascii'))
        for version in ('0.0.1', '0.0.2-rc.1'):
            dist = root / f'dist-{version}'
            for target in TARGETS:
                for family in FAMILIES:
                    package(family, version, target, bins, dist)
            expect_rejection(dist, version)
            image = dist / f'zenpie-v{version}-aarch64-apple-darwin.dmg'
            image.write_bytes(b'dmg fixture for asset inventory')
            write_sidecar(str(image))
            verify(dist, version)
            image.write_bytes(b'different content')
            expect_rejection(dist, version)
        if sys.platform == 'darwin':
            subprocess.run(['bash', SCRIPTS / 'make_dmg.sh', '--self-test'], env=env, check=True)
            subprocess.run(['bash', SCRIPTS / 'make_dmg.sh', '--self-test', '0.0.2-rc.1'], env=env, check=True)
    print('E2E-OTA-001 passed')


if __name__ == '__main__':
    main()
