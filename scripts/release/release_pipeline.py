import os
from pathlib import Path
import subprocess
import sys
import tempfile

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
from package import FAMILIES, TARGETS, package, write_sidecar
from verify_assets import verify


def expect_rejection(folder, version, target=None):
    try:
        verify(folder, version, target)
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
        for script in ('release_plan', 'publish_tag', 'advance_main', 'release_notes', 'cargo_release_build', 'package', 'macos_sign', 'verify_linux_static'):
            subprocess.run([sys.executable, SCRIPTS / (script + '.py'), '--self-test'], env=env, check=True)
        assert set(TARGETS) == {
            'aarch64-apple-darwin',
            'x86_64-pc-windows-msvc',
            'aarch64-pc-windows-msvc',
            'x86_64-unknown-linux-musl',
            'aarch64-unknown-linux-musl',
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
            for target in TARGETS:
                part = root / f'part-{version}-{target}'
                for family in FAMILIES:
                    package(family, version, target, bins, part)
                if target == 'aarch64-apple-darwin':
                    expect_rejection(part, version, target)
                    part_dmg = part / f'zenpie-v{version}-{target}.dmg'
                    part_dmg.write_bytes(b'dmg fixture for single target')
                    write_sidecar(str(part_dmg))
                verify(part, version, target)
                expect_rejection(part, version)
        if sys.platform == 'darwin':
            subprocess.run(['bash', SCRIPTS / 'make_dmg.sh', '--self-test'], env=env, check=True)
            subprocess.run(['bash', SCRIPTS / 'make_dmg.sh', '--self-test', '0.0.2-rc.1'], env=env, check=True)
    print('E2E-OTA-001 passed')


if __name__ == '__main__':
    main()
