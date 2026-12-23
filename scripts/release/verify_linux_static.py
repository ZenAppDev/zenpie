from __future__ import annotations

import argparse
from pathlib import Path
import subprocess
import sys


class StaticVerifyError(Exception):
    pass


def check_elf_text(dynamic_out: str, phdr_out: str) -> None:
    if "(NEEDED)" in dynamic_out:
        raise StaticVerifyError("ELF dynamic section contains NEEDED shared libraries")
    for line in phdr_out.splitlines():
        if line.split()[:1] == ["INTERP"]:
            raise StaticVerifyError("ELF program headers contain dynamic loader INTERP")


def verify_binary(binary: Path) -> None:
    if not binary.is_file():
        raise StaticVerifyError(f"missing binary: {binary}")
    file_res = subprocess.run(["file", str(binary)], capture_output=True, text=True, check=True)
    print(file_res.stdout.strip())
    dyn_res = subprocess.run(["readelf", "-d", str(binary)], capture_output=True, text=True, check=True)
    phdr_res = subprocess.run(["readelf", "-l", str(binary)], capture_output=True, text=True, check=True)
    check_elf_text(dyn_res.stdout, phdr_res.stdout)
    ver_res = subprocess.run([str(binary), "--version"], capture_output=True, text=True, check=True)
    print(ver_res.stdout.strip())


def self_test() -> None:
    check_elf_text("There is no dynamic section in this file.\n", "  LOAD 0x0\n")
    check_elf_text(" 0x000000006ffffffb (FLAGS_1) Flags: PIE\n", "  LOAD 0x0\n  DYNAMIC 0x100\n")
    for dyn, phdr in (
        (" 0x0000000000000001 (NEEDED) Shared library: [libc.so.6]\n", "  LOAD 0x0\n"),
        ("There is no dynamic section in this file.\n", "  INTERP 0x0\n"),
    ):
        try:
            check_elf_text(dyn, phdr)
            raise AssertionError("expected StaticVerifyError")
        except StaticVerifyError:
            pass
    print("verify_linux_static self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("binary", nargs="?", type=Path)
    args = ap.parse_args()
    if args.self_test:
        self_test()
        return 0
    if args.binary is None:
        ap.error("binary path is required")
    try:
        verify_binary(args.binary)
    except (StaticVerifyError, subprocess.CalledProcessError) as exc:
        print(f"::error::verify_linux_static: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
