#!/usr/bin/env python3
"""发布构建包装（docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」一节；用 Python 以便三平台 Runner 共用）。

- 索引预热：探测 `https://index.crates.io/config.json`，最多 5 次线性退避；
- 构建：`cargo auditable build --profile <profile> --locked --target <triple> -p <pkg>...`（默认 `--profile dist`，`RUSTFLAGS=-Dwarnings` 由调用方注入）；
- 错误分流：剥离 ANSI 后只对网络 / 下载瞬时错误重试（最多 5 次，退避 15s * attempt）；
  任何编译、类型或 Clippy 错误第 1 次即非零退出。

`--self-test` 回归错误分类与重试策略（用假命令，不触网、不编译）。
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import time
import urllib.request
from typing import Callable, List, Sequence

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")

NETWORK_PATTERNS = [
    r"failed to resolve address",
    r"Could not resolve host",
    r"dns error",
    r"download of config\.json failed",
    r"failed to download from",
    r"failed to get .* as a dependency",
    r"connection reset",
    r"Connection reset by peer",
    r"connection refused",
    r"SSL connect error",
    r"TLS handshake",
    r"operation timed out",
    r"Timeout was reached",
    r"spurious network error",
    r"failed to verify the checksum of",
    r"HTTP/2 stream \d+ was not closed cleanly",
    r"error sending request",
    r"\[(?:6|7|28|35|52|56)\] ",
]
COMPILE_PATTERNS = [r"^error\[E\d{4}\]", r"could not compile `", r"^error: aborting due to", r"^error: (?:unused|this|the|use of|expected|mismatched)"]
NETWORK_RE = re.compile("|".join(NETWORK_PATTERNS), flags=re.I)
COMPILE_RE = re.compile("|".join(COMPILE_PATTERNS), flags=re.M)

MAX_ATTEMPTS = 5


def classify(output: str) -> str:
    """`compile` | `network` | `other`。编译错误优先：日志里同时出现两类时绝不重试。"""
    text = ANSI.sub("", output)
    if COMPILE_RE.search(text):
        return "compile"
    if NETWORK_RE.search(text):
        return "network"
    return "other"


def warm_index(fetch: Callable[[], None], sleep: Callable[[float], None]) -> bool:
    for attempt in range(1, MAX_ATTEMPTS + 1):
        try:
            fetch()
            return True
        except Exception as e:  # noqa: BLE001 - 预热只是尽力而为
            print(f"index warm-up {attempt}/{MAX_ATTEMPTS} failed: {e}")
            sleep(5 * attempt)
    return False


def run_with_retry(
    cmd: Sequence[str],
    runner: Callable[[Sequence[str]], "tuple[int, str]"],
    sleep: Callable[[float], None],
) -> int:
    for attempt in range(1, MAX_ATTEMPTS + 1):
        code, out = runner(cmd)
        if code == 0:
            return 0
        kind = classify(out)
        if kind != "network":
            print(f"::error::release build failed ({kind}), not retrying")
            return code
        if attempt == MAX_ATTEMPTS:
            break
        delay = 15 * attempt
        print(f"::warning::transient network error (attempt {attempt}/{MAX_ATTEMPTS}), retrying in {delay}s")
        sleep(delay)
    print("::error::release build failed after network retries")
    return 1


def _real_runner(cmd: Sequence[str]) -> "tuple[int, str]":
    p = subprocess.Popen(list(cmd), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
    chunks: List[str] = []
    assert p.stdout is not None
    for line in p.stdout:
        sys.stdout.write(line)
        sys.stdout.flush()
        chunks.append(line)
    return p.wait(), "".join(chunks)


def _fetch_index() -> None:
    with urllib.request.urlopen("https://index.crates.io/config.json", timeout=20) as r:  # noqa: S310
        r.read()


def self_test() -> None:
    print("  · 错误分类")
    assert classify("\x1b[31merror\x1b[0m: failed to download from `https://static.crates.io/x`") == "network"
    assert classify("warning: spurious network error (2 tries remaining): [6] Could not resolve host") == "network"
    assert classify("error: download of config.json failed\nCaused by: [35] SSL connect error") == "network"
    assert classify("error[E0308]: mismatched types\nerror: could not compile `zenpie`") == "compile"
    assert classify("error: unused import: `PathBuf`") == "compile"
    assert classify("Connection reset by peer\nerror[E0425]: cannot find value") == "compile", "编译错误优先"
    assert classify("linker `cc` not found") == "other"

    sleeps: List[float] = []

    def seq(results):
        it = iter(results)
        calls = []

        def runner(cmd):
            calls.append(cmd)
            return next(it)

        return runner, calls

    print("  · 网络错误重试，退避 15s * attempt")
    runner, calls = seq([(101, "error: failed to download from x"), (101, "Could not resolve host"), (0, "ok")])
    assert run_with_retry(["cargo"], runner, sleeps.append) == 0 and len(calls) == 3
    assert sleeps == [15, 30], sleeps

    print("  · 编译错误第 1 次即失败")
    sleeps.clear()
    runner, calls = seq([(101, "error[E0308]: mismatched types")])
    assert run_with_retry(["cargo"], runner, sleeps.append) == 101 and len(calls) == 1 and not sleeps

    print("  · 网络错误最多 5 次")
    sleeps.clear()
    runner, calls = seq([(101, "dns error")] * 5)
    assert run_with_retry(["cargo"], runner, sleeps.append) == 1 and len(calls) == 5 and len(sleeps) == 4

    print("  · 索引预热线性退避")
    sleeps.clear()
    state = {"n": 0}

    def flaky():
        state["n"] += 1
        if state["n"] < 3:
            raise OSError("dns")

    assert warm_index(flaky, sleeps.append) and sleeps == [5, 10], sleeps
    print("cargo_release_build self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--target")
    ap.add_argument("--profile", default="dist")
    ap.add_argument("-p", "--package", action="append", default=[])
    ap.add_argument("--bin", default="")
    ap.add_argument("--no-default-features", action="store_true")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not a.target or not a.package:
        ap.error("需要 --target 与至少一个 -p")
    warm_index(_fetch_index, time.sleep)
    cmd = ["cargo", "auditable", "build", "--profile", a.profile, "--locked", "--target", a.target]
    for p in a.package:
        cmd += ["-p", p]
    if a.no_default_features:
        cmd.append("--no-default-features")
    if a.bin:
        cmd += ["--bin", a.bin]
    os.environ.setdefault("CARGO_TERM_COLOR", "always")
    return run_with_retry(cmd, _real_runner, time.sleep)


if __name__ == "__main__":
    sys.exit(main())
