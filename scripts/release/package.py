
from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import os
import re
import shutil
import struct
import sys
import tarfile
import tempfile
import zipfile
from typing import Dict, List, Tuple

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))

TARGETS = {
    "aarch64-apple-darwin": "tar.gz",
    "x86_64-pc-windows-msvc": "zip",
    "aarch64-pc-windows-msvc": "zip",
    "x86_64-unknown-linux-musl": "tar.gz",
    "aarch64-unknown-linux-musl": "tar.gz",
}
FAMILIES = {"zenpie": ["zenpie"]}
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$")

BRAND_ICON_PNG_DIR = os.path.join(ROOT, "assets", "brand", "png", "icon", "graphite")

class PackageError(Exception):
    pass


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(64 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def write_sidecar(path: str) -> str:
    digest = sha256_file(path)
    with open(path + ".sha256", "w", encoding="ascii", newline="\n") as f:
        f.write(f"{digest}  {os.path.basename(path)}\n")
    return digest


def archive_name(family: str, version: str, target: str) -> str:
    if family not in FAMILIES:
        raise PackageError(f"未知产物家族 {family}")
    if target not in TARGETS:
        raise PackageError(f"未发布的目标平台 {target}")
    if not VERSION_RE.match(version):
        raise PackageError(f"版本号 {version!r} 不合法")
    return f"{family}-v{version}-{target}.{TARGETS[target]}"


def collect(family: str, target: str, bin_dir: str) -> List[Tuple[str, bytes, int]]:
    exe = ".exe" if "windows" in target else ""
    files: List[Tuple[str, bytes, int]] = []
    for name in FAMILIES[family]:
        src = os.path.join(bin_dir, name + exe)
        if not os.path.isfile(src):
            raise PackageError(f"缺少二进制 {src}")
        with open(src, "rb") as f:
            files.append((name + exe, f.read(), 0o755))
    with open(os.path.join(ROOT, "LICENSE"), "rb") as f:
        files.append(("LICENSE", f.read(), 0o644))
    return files


def package(family: str, version: str, target: str, bin_dir: str, out_dir: str) -> Tuple[str, str]:
    name = archive_name(family, version, target)
    top = name[: -len("." + TARGETS[target])]
    files = collect(family, target, bin_dir)
    os.makedirs(out_dir, exist_ok=True)
    path = os.path.join(out_dir, name)
    if TARGETS[target] == "zip":
        with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as z:
            for rel, data, mode in files:
                info = zipfile.ZipInfo(f"{top}/{rel}", date_time=(1980, 1, 1, 0, 0, 0))
                info.external_attr = (0o100000 | mode) << 16
                info.compress_type = zipfile.ZIP_DEFLATED
                z.writestr(info, data)
    else:
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w", format=tarfile.GNU_FORMAT) as t:
            for rel, data, mode in files:
                info = tarfile.TarInfo(f"{top}/{rel}")
                info.size, info.mode, info.mtime = len(data), mode, 0
                info.uname = info.gname = ""
                t.addfile(info, io.BytesIO(data))
        with open(path, "wb") as f:
            with gzip.GzipFile(filename="", mode="wb", fileobj=f, compresslevel=9, mtime=0) as g:
                g.write(raw.getvalue())
    return path, write_sidecar(path)


def icon_png(size: int = 1024) -> bytes:
    path = os.path.join(BRAND_ICON_PNG_DIR, f"zenpie-icon-graphite-light-{size}.png")
    if not os.path.isfile(path):
        raise PackageError(f"缺少品牌图标资产 {path}")
    with open(path, "rb") as f:
        return f.read()



def _members(path: str) -> Dict[str, Tuple[bytes, int]]:
    out: Dict[str, Tuple[bytes, int]] = {}
    if path.endswith(".zip"):
        with zipfile.ZipFile(path) as z:
            for i in z.infolist():
                out[i.filename] = (z.read(i), (i.external_attr >> 16) & 0o777)
    else:
        with tarfile.open(path, "r:gz") as t:
            for m in t.getmembers():
                f = t.extractfile(m)
                out[m.name] = (f.read() if f else b"", m.mode)
    return out


def self_test() -> None:
    tmp = tempfile.mkdtemp(prefix="zenpie-package-")
    try:
        bins = os.path.join(tmp, "bin")
        os.makedirs(bins)
        for n in ("zenpie", "zenpie.exe"):
            with open(os.path.join(bins, n), "wb") as f:
                f.write(f"fake {n}".encode())
        out = os.path.join(tmp, "dist")
        for target, ext in TARGETS.items():
            for family, binaries in FAMILIES.items():
                print(f"  · {family} / {target}")
                path, digest = package(family, "0.0.1", target, bins, out)
                assert os.path.basename(path) == f"{family}-v0.0.1-{target}.{ext}", path
                with open(path + ".sha256", encoding="ascii") as f:
                    line = f.read()
                assert re.fullmatch(r"[0-9a-f]{64}  " + re.escape(os.path.basename(path)) + "\n", line), line
                assert line.split()[0] == digest == sha256_file(path)
                members = _members(path)
                top = os.path.basename(path)[: -len(ext) - 1]
                exe = ".exe" if "windows" in target else ""
                expect = {f"{top}/{b}{exe}" for b in binaries} | {f"{top}/LICENSE"}
                assert set(members) == expect, (set(members) ^ expect)
                for name, (_, mode) in members.items():
                    assert ".." not in name and not name.startswith("/") and "\\" not in name, name
                    if name.endswith(tuple(f"/{b}{exe}" for b in binaries)):
                        assert mode & 0o111, f"{name} 缺可执行位"
        print("  · 确定性：同输入同摘要")
        a = package("zenpie", "0.0.1", "aarch64-apple-darwin", bins, os.path.join(tmp, "d1"))[1]
        b = package("zenpie", "0.0.1", "aarch64-apple-darwin", bins, os.path.join(tmp, "d2"))[1]
        assert a == b
        c = package("zenpie", "0.0.1", "x86_64-unknown-linux-musl", bins, os.path.join(tmp, "d1"))[1]
        d = package("zenpie", "0.0.1", "x86_64-unknown-linux-musl", bins, os.path.join(tmp, "d2"))[1]
        assert c == d
        print("  · invalid args and unshipped targets")
        for args in (
            ("x", "0.0.1", "aarch64-apple-darwin"),
            ("zenpie", "v0.1", "aarch64-apple-darwin"),
            ("zenpie", "0.0.1", "x86_64-unknown-linux-gnu"),
            ("zenpie", "0.0.1", "aarch64-unknown-linux-gnu"),
            ("zenpie", "0.0.1", "i686-unknown-linux-gnu"),
            ("zenpie", "0.0.1", "i686-unknown-linux-musl"),
        ):
            try:
                archive_name(*args)
                raise AssertionError(args)
            except PackageError:
                pass
        os.remove(os.path.join(bins, "zenpie.exe"))
        try:
            package("zenpie", "0.0.1", "x86_64-pc-windows-msvc", bins, out)
            raise AssertionError("缺二进制必须失败")
        except PackageError:
            pass
        print("  · 图标 PNG")
        png = icon_png(64)
        assert png.startswith(b"\x89PNG") and struct.unpack(">II", png[16:24]) == (64, 64)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    print("package self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--family", choices=sorted(FAMILIES))
    ap.add_argument("--version")
    ap.add_argument("--target")
    ap.add_argument("--bin-dir")
    ap.add_argument("--out", default="dist")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not (a.family and a.version and a.target and a.bin_dir):
        ap.error("需要 --family --version --target --bin-dir")
    try:
        path, digest = package(a.family, a.version, a.target, a.bin_dir, a.out)
    except PackageError as e:
        print(f"::error::package: {e}")
        return 1
    print(f"{digest}  {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
