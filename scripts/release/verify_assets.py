"""发布前核对所有平台的归档、安装镜像与 sidecar。"""
import argparse
from pathlib import Path
from package import FAMILIES, TARGETS, archive_name, sha256_file


def verify(folder, version):
    names = {archive_name(family, version, target) for target in TARGETS for family in FAMILIES}
    names.add(f'zenpie-desktop-v{version}-aarch64-apple-darwin.dmg')
    expected = names | {name + '.sha256' for name in names}
    actual = {p.name for p in folder.iterdir()}
    if expected != actual:
        raise ValueError(f'缺失 {sorted(expected - actual)}，多出 {sorted(actual - expected)}')
    for name in sorted(names):
        checksum = (folder / (name + '.sha256')).read_bytes()
        if checksum != f'{sha256_file(folder / name)}  {name}\n'.encode('ascii'):
            raise ValueError(f'{name} 校验失败')
    print(f'已验证 {len(names)} 个发布产物及其 SHA-256')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('version')
    args = parser.parse_args()
    verify(args.folder, args.version)
