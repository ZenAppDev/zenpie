import argparse
from pathlib import Path
from package import FAMILIES, TARGETS, archive_name, sha256_file

MAC_TARGET = 'aarch64-apple-darwin'


def asset_names(version, target=None):
    targets = [target] if target is not None else list(TARGETS)
    for name in targets:
        if name not in TARGETS:
            raise ValueError(f'未发布的目标平台 {name}')
    names = {archive_name(family, version, t) for t in targets for family in FAMILIES}
    if MAC_TARGET in targets:
        names.update(f'{family}-v{version}-{MAC_TARGET}.dmg' for family in FAMILIES)
    return names


def verify(folder, version, target=None):
    names = asset_names(version, target)
    expected = names | {name + '.sha256' for name in names}
    actual = {p.name for p in folder.iterdir()}
    if expected != actual:
        raise ValueError(f'缺失 {sorted(expected - actual)}，多出 {sorted(actual - expected)}')
    for name in sorted(names):
        checksum = (folder / (name + '.sha256')).read_bytes()
        if checksum != f'{sha256_file(folder / name)}  {name}\n'.encode('ascii'):
            raise ValueError(f'{name} 校验失败')
    print(f'verified {len(names)} release assets and SHA-256')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('version')
    parser.add_argument('--target', choices=sorted(TARGETS), default=None)
    args = parser.parse_args()
    verify(args.folder, args.version, args.target)
