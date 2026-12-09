#!/usr/bin/env python3
"""三平台归档打包（04-cicd-ota.md §4.1 / §4.2）。

    package.py --family zenpie-desktop --version 0.1.0 --target aarch64-apple-darwin \
               --bin-dir target/aarch64-apple-darwin/dist --out dist

产出 `<family>-v<version>-<target>.<tar.gz|zip>` 与同名 `.sha256`（`<64 hex>  <filename>`）。
归档内是一个 `<family>-v<version>-<target>/` 目录：

- `zenpie-desktop`：`zenpie-desktop[.exe]` + 同版本 `zenpied[.exe]`（消除管理 API 漂移）；
- `zenpied`：只有 `zenpied[.exe]`；
- 都附 `README.md`、`LICENSE`；Linux 桌面套件另附 `zenpie.desktop` 与 `zenpie.svg`。

只用标准库（`tarfile` / `zipfile` / `hashlib`），Windows Runner 不依赖 7z / tar。
桌面图标资产统一读取 `assets/brand/`（由 `assets/brand/build.py` 生成，默认 `graphite-light`）。
`--self-test` 回归命名、内容白名单、可执行位、sidecar 格式与非法参数。
"""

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
    "x86_64-unknown-linux-gnu": "tar.gz",
    "aarch64-unknown-linux-gnu": "tar.gz",
}
FAMILIES = {"zenpie-desktop": ["zenpie-desktop", "zenpied"], "zenpied": ["zenpied"]}
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$")

BRAND_ICON_SVG = os.path.join(ROOT, "assets", "brand", "svg", "icon", "zenpie-icon-graphite-light.svg")
BRAND_ICON_PNG_DIR = os.path.join(ROOT, "assets", "brand", "png", "icon", "graphite")

DESKTOP_ENTRY = """[Desktop Entry]
Type=Application
Name=ZenPie
Comment=Plugin loader and agent hub
Exec=zenpie-desktop
Icon=zenpie
Terminal=false
Categories=Development;Utility;
"""

WINDOWS_DESKTOP_README_NOTE = """

---

## Windows Installation

Running `zenpie-desktop.exe` from this archive automatically installs `zenpie-desktop.exe`
and `zenpied.exe` into `%USERPROFILE%\\.zenpie\\bin\\` and creates **Desktop** and
**Start Menu** (`ZenPie.lnk`) shortcuts so future OTA updates run cleanly from a fixed
user-writable location.

To run directly from an extracted folder without installing or creating shortcuts
(portable mode), set the environment variable `ZENPIE_NO_INSTALL=1` before launching
`zenpie-desktop.exe`.
"""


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
    """归档条目：`(相对路径, 内容, 权限)`。"""
    exe = ".exe" if "windows" in target else ""
    files: List[Tuple[str, bytes, int]] = []
    for name in FAMILIES[family]:
        src = os.path.join(bin_dir, name + exe)
        if not os.path.isfile(src):
            raise PackageError(f"缺少二进制 {src}")
        with open(src, "rb") as f:
            files.append((name + exe, f.read(), 0o755))
    for doc in ("README.md", "LICENSE"):
        with open(os.path.join(ROOT, doc), "rb") as f:
            data = f.read()
        if doc == "README.md" and family == "zenpie-desktop" and "windows" in target:
            data = data + WINDOWS_DESKTOP_README_NOTE.encode("utf-8")
        files.append((doc, data, 0o644))
    if family == "zenpie-desktop" and "linux" in target:
        files.append(("zenpie.desktop", DESKTOP_ENTRY.encode(), 0o644))
        files.append(("zenpie.svg", icon_svg(), 0o644))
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
            # mtime=0 + 无文件名：同输入同输出
            with gzip.GzipFile(filename="", mode="wb", fileobj=f, compresslevel=9, mtime=0) as g:
                g.write(raw.getvalue())
    return path, write_sidecar(path)


# ---------------------------------------------------------------- 图标（读取 assets/brand/ 单一事实源）

def icon_svg() -> bytes:
    with open(BRAND_ICON_SVG, "rb") as f:
        return f.read()


def icon_png(size: int = 1024) -> bytes:
    path = os.path.join(BRAND_ICON_PNG_DIR, f"zenpie-icon-graphite-light-{size}.png")
    if not os.path.isfile(path):
        raise PackageError(f"缺少品牌图标资产 {path}")
    with open(path, "rb") as f:
        return f.read()


# ---------------------------------------------------------------- 自测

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
        for n in ("zenpie-desktop", "zenpied", "zenpie-desktop.exe", "zenpied.exe"):
            with open(os.path.join(bins, n), "wb") as f:
                f.write(f"fake {n}".encode())
        out = os.path.join(tmp, "dist")
        for target, ext in TARGETS.items():
            for family, binaries in FAMILIES.items():
                print(f"  · {family} / {target}")
                path, digest = package(family, "0.1.0", target, bins, out)
                assert os.path.basename(path) == f"{family}-v0.1.0-{target}.{ext}", path
                with open(path + ".sha256", encoding="ascii") as f:
                    line = f.read()
                assert re.fullmatch(r"[0-9a-f]{64}  " + re.escape(os.path.basename(path)) + "\n", line), line
                assert line.split()[0] == digest == sha256_file(path)
                members = _members(path)
                top = os.path.basename(path)[: -len(ext) - 1]
                exe = ".exe" if "windows" in target else ""
                expect = {f"{top}/{b}{exe}" for b in binaries} | {f"{top}/README.md", f"{top}/LICENSE"}
                if family == "zenpie-desktop" and "linux" in target:
                    expect |= {f"{top}/zenpie.desktop", f"{top}/zenpie.svg"}
                assert set(members) == expect, (set(members) ^ expect)
                readme_text = members[f"{top}/README.md"][0].decode("utf-8")
                if family == "zenpie-desktop" and "windows" in target:
                    assert WINDOWS_DESKTOP_README_NOTE in readme_text, "Windows zip README 缺少 Windows 安装附加说明"
                    assert "%USERPROFILE%\\.zenpie\\bin\\" in readme_text, "Windows zip README 缺少安装目录说明"
                    assert "ZENPIE_NO_INSTALL=1" in readme_text, "Windows zip README 缺少便携模式开关说明"
                else:
                    assert WINDOWS_DESKTOP_README_NOTE not in readme_text, "非 Windows 桌面归档不应附加 Windows 安装说明"
                    assert "## Windows Installation" not in readme_text, "非 Windows 桌面归档不应附加 Windows 安装说明"
                for name, (_, mode) in members.items():
                    assert ".." not in name and not name.startswith("/") and "\\" not in name, name
                    if name.endswith(tuple(f"/{b}{exe}" for b in binaries)):
                        assert mode & 0o111, f"{name} 缺可执行位"
        print("  · 确定性：同输入同摘要")
        a = package("zenpied", "0.1.0", "x86_64-unknown-linux-gnu", bins, os.path.join(tmp, "d1"))[1]
        b = package("zenpied", "0.1.0", "x86_64-unknown-linux-gnu", bins, os.path.join(tmp, "d2"))[1]
        assert a == b
        print("  · 非法参数")
        for args in (("x", "0.1.0", "x86_64-unknown-linux-gnu"), ("zenpied", "v0.1", "x86_64-unknown-linux-gnu"),
                     ("zenpied", "0.1.0", "i686-unknown-linux-gnu")):
            try:
                archive_name(*args)
                raise AssertionError(args)
            except PackageError:
                pass
        os.remove(os.path.join(bins, "zenpied.exe"))
        try:
            package("zenpied", "0.1.0", "x86_64-pc-windows-msvc", bins, out)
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
    ap.add_argument("--icon-png", metavar="OUT", help="只输出 1024px 图标 PNG")
    ap.add_argument("--family", choices=sorted(FAMILIES))
    ap.add_argument("--version")
    ap.add_argument("--target")
    ap.add_argument("--bin-dir")
    ap.add_argument("--out", default="dist")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    if a.icon_png:
        with open(a.icon_png, "wb") as f:
            f.write(icon_png())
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
