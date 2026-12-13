"""发版脚本共用工具（docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」一节）：SemVer、CHANGELOG、三份版本文件改写与 git 封装。

只用 Python 标准库（3.9+），三平台 Runner 与开发机都能直接跑。
"""

from __future__ import annotations

import os
import re
import subprocess
from typing import Iterable, List, Optional, Sequence, Tuple

REPO_URL = "https://github.com/ZenAppDev/zenpie"

SEMVER_STABLE_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
SEMVER_RC_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-rc\.([1-9]\d*)$")
SEMVER_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-rc\.([1-9]\d*))?$")
BUMP_SUBJECT_RE = re.compile(r"^chore\(release\): bump to (\d+\.\d+\.\d+(?:-rc\.[1-9]\d*)?)$")
CLEANUP_REF_RE = re.compile(r"^ci/release-[0-9]+\.[0-9]+\.[0-9]+(?:-rc\.[1-9][0-9]*)?-[0-9]+$")
VERSION_FILES = ("Cargo.toml", "Cargo.lock", "CHANGELOG.md")


class ReleaseError(Exception):
    """发版前置条件不满足（脚本以非零退出，消息直接展示在 CI 日志里）。"""


# ---------------------------------------------------------------- SemVer

Version = Tuple[int, int, int]


def parse_version(text: str) -> Version:
    m = SEMVER_STABLE_RE.match(text.strip())
    if not m:
        raise ReleaseError(f"版本号 {text!r} 不是严格的 MAJOR.MINOR.PATCH")
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)))


def parse_release_version(text: str) -> Tuple[Version, Optional[int]]:
    """解析正式版本 `X.Y.Z` 或预发布版本 `X.Y.Z-rc.N`（N >= 1）。"""
    m = SEMVER_RE.match(text.strip())
    if not m:
        raise ReleaseError(f"版本号 {text!r} 不是合法的 MAJOR.MINOR.PATCH 或 MAJOR.MINOR.PATCH-rc.N")
    base = (int(m.group(1)), int(m.group(2)), int(m.group(3)))
    rc = int(m.group(4)) if m.group(4) is not None else None
    return base, rc


def fmt_version(v: Version) -> str:
    return f"{v[0]}.{v[1]}.{v[2]}"


def fmt_release_version(base: Version, rc: Optional[int] = None) -> str:
    return f"{fmt_version(base)}-rc.{rc}" if rc is not None else fmt_version(base)


def _normalize_tag(t: str) -> str:
    t = t.strip()
    if t.startswith("refs/tags/"):
        t = t[len("refs/tags/"):]
    if t.endswith("^{}"):
        t = t[:-3]
    return t


def stable_tag_versions(tags: Iterable[str]) -> List[Version]:
    """从 `v1.2.3` 形式的标签里取稳定版本；预发布、构建元数据与其它标签一律忽略。"""
    out = []
    for raw in tags:
        t = _normalize_tag(raw)
        if t.startswith("v") and SEMVER_STABLE_RE.match(t[1:]):
            out.append(parse_version(t[1:]))
    return sorted(set(out))


def is_release_tag(tag: str) -> bool:
    """判断标签是否为受控的正式标签 `vX.Y.Z` 或预发布标签 `vX.Y.Z-rc.N`。"""
    t = _normalize_tag(tag)
    return t.startswith("v") and SEMVER_RE.match(t[1:]) is not None


def rc_tag_numbers(tags: Iterable[str], base: Version) -> List[int]:
    """提取所有匹配 `v{base}-rc.<N>` 的正整数序号（升序去重）。"""
    out = []
    for raw in tags:
        t = _normalize_tag(raw)
        if not t.startswith("v"):
            continue
        m = SEMVER_RC_RE.match(t[1:])
        if m and (int(m.group(1)), int(m.group(2)), int(m.group(3))) == base:
            out.append(int(m.group(4)))
    return sorted(set(out))


def choose_rc_version(base: Version, tags: Iterable[str]) -> Tuple[int, Optional[int]]:
    """为目标正式基线版本分配下一个空闲 `-rc.N`，返回 `(next_rc, prev_rc)`。"""
    existing = rc_tag_numbers(tags, base)
    if not existing:
        return 1, None
    highest = existing[-1]
    return highest + 1, highest


PATCH_CARRY_MAX = 9


def choose_version(workspace: Version, occupied: Iterable[Version]) -> Version:
    """选下一个版本号：空闲且不低于最高稳定标签就直接用；否则从 max(workspace, highest) 起递增 PATCH，满 9 进位 MINOR（0.4.9 → 0.5.0，MINOR 不自动进位至 1.0.0）。"""
    occ = set(occupied)
    highest = max(occ) if occ else None
    if workspace not in occ and (highest is None or workspace > highest):
        return workspace
    cur = max(workspace, highest) if highest is not None else workspace
    while cur in occ or (highest is not None and cur <= highest):
        if cur[2] >= PATCH_CARRY_MAX:
            cur = (cur[0], cur[1] + 1, 0)
        else:
            cur = (cur[0], cur[1], cur[2] + 1)
    return cur


# ---------------------------------------------------------------- CHANGELOG

_HEADING = re.compile(r"^## \[([^\]]+)\]")


def changelog_section(text: str, name: str) -> Optional[str]:
    """`## [name]` 区段正文（不含标题行）；不存在返回 None。"""
    lines = text.splitlines()
    start = None
    for i, line in enumerate(lines):
        m = _HEADING.match(line)
        if m and start is None and m.group(1) == name:
            start = i + 1
        elif m and start is not None:
            return "\n".join(lines[start:i]).strip("\n")
    if start is None:
        return None
    body = []
    for line in lines[start:]:
        if re.match(r"^\[[^\]]+\]:\s", line):
            break
        body.append(line)
    return "\n".join(body).strip("\n")


_PLACEHOLDERS = {"-", "- none", "- n/a", "- tbd", "- todo", "无", "- 无", "tbd", "todo"}


def has_real_entries(section: Optional[str]) -> bool:
    """CHANGELOG 非空门禁（docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」一节）：剥离标题、HTML 注释、链接定义与 Full Changelog 行后必须还有真实条目。"""
    if not section:
        return False
    text = re.sub(r"<!--.*?-->", "", section, flags=re.S)
    for line in text.splitlines():
        s = line.strip()
        if not s or s.startswith("#") or s.startswith("**Full Changelog**"):
            continue
        if re.match(r"^\[[^\]]+\]:\s", s):
            continue
        if s.lower() in _PLACEHOLDERS:
            continue
        return True
    return False


def _link_defs(prev: Optional[str], version: str, repo: str) -> Tuple[str, str]:
    unreleased = f"[Unreleased]: {repo}/compare/v{version}...HEAD"
    if prev:
        this = f"[{version}]: {repo}/compare/v{prev}...v{version}"
    else:
        this = f"[{version}]: {repo}/releases/tag/v{version}"
    return unreleased, this


def promote_changelog(
    text: str,
    version: str,
    date: str,
    prev: Optional[str],
    repo: str = REPO_URL,
    allow_empty: bool = False,
) -> str:
    """把 `## [Unreleased]` 晋升为 `## [version] - date`（已手写目标区段时原样保留），并更新文末链接。

    `allow_empty=True` 用于 `-rc.N` 预发布：目标区段没有真实条目时原样返回，不触发非空门禁。
    """
    original = text
    has_target = changelog_section(text, version) is not None
    if not has_target:
        if changelog_section(text, "Unreleased") is None:
            if allow_empty:
                return original
            raise ReleaseError("CHANGELOG.md 缺少 `## [Unreleased]` 区段")
        text = re.sub(
            r"^## \[Unreleased\][^\n]*$",
            f"## [Unreleased]\n\n## [{version}] - {date}",
            text,
            count=1,
            flags=re.M,
        )
    if not has_real_entries(changelog_section(text, version)):
        if allow_empty:
            return original
        raise ReleaseError(f"CHANGELOG.md 的 {version} 区段没有真实变更条目（§3.3 非空门禁）")
    unreleased, this = _link_defs(prev, version, repo)
    lines = [l for l in text.rstrip("\n").splitlines()]
    lines = [l for l in lines if not l.startswith("[Unreleased]: ") and not l.startswith(f"[{version}]: ")]
    # 链接定义统一放在文末：Unreleased 在最前，新版本紧随其后
    first_def = next((i for i, l in enumerate(lines) if re.match(r"^\[[^\]]+\]:\s", l)), len(lines))
    while first_def > 0 and lines[first_def - 1].strip() == "":
        first_def -= 1
    head, defs = lines[:first_def], [l for l in lines[first_def:] if l.strip()]
    return "\n".join(head + ["", unreleased, this] + defs) + "\n"


# ---------------------------------------------------------------- 版本文件改写

def workspace_version(cargo_toml: str) -> str:
    section = re.search(r"^\[workspace\.package\]\s*$(.*?)(?=^\[)", cargo_toml, flags=re.M | re.S)
    if not section:
        raise ReleaseError("Cargo.toml 缺少 [workspace.package]")
    m = re.search(r'^version\s*=\s*"([^"]+)"', section.group(1), flags=re.M)
    if not m:
        raise ReleaseError("[workspace.package] 缺少 version")
    return m.group(1)


def rewrite_cargo_toml(text: str, new: str) -> str:
    """改写 [workspace.package].version 与全部工作区内部 path 依赖版本，第三方依赖一律不动。"""
    old = workspace_version(text)
    out, section = [], ""
    for line in text.splitlines(keepends=True):
        m = re.match(r"^\[([^\]]+)\]\s*$", line)
        if m:
            section = m.group(1)
        elif section == "workspace.package" and re.match(r'^version\s*=\s*"', line):
            line = re.sub(r'"[^"]+"', f'"{new}"', line, count=1)
        elif section == "workspace.dependencies" and "path =" in line and re.search(r'version\s*=\s*"[^"]+"', line):
            line = re.sub(r'version\s*=\s*"[^"]+"', f'version = "{new}"', line, count=1)
        out.append(line)
    result = "".join(out)
    if workspace_version(result) != new:
        raise ReleaseError(f"改写 Cargo.toml 失败（{old} -> {new}）")
    return result


def rewrite_cargo_lock(text: str, new: str, old: Optional[str] = None) -> str:
    """改写全部没有 `source` 的工作区内部 crate 版本（第三方包不动）。"""
    _ = old
    blocks = re.split(r"(?m)^(?=\[\[package\]\]\s*$)", text)
    out = []
    for b in blocks:
        if b.startswith("[[package]]") and not re.search(r"(?m)^source\s*=", b):
            b = re.sub(r'(?m)^version = "[^"]+"', f'version = "{new}"', b, count=1)
        out.append(b)
    return "".join(out)


# ---------------------------------------------------------------- git

def git(args: Sequence[str], cwd: Optional[str] = None, check: bool = True, env: Optional[dict] = None) -> str:
    full_env = dict(os.environ)
    full_env.setdefault("GIT_TERMINAL_PROMPT", "0")
    if env:
        full_env.update(env)
    p = subprocess.run(
        ["git", *args], cwd=cwd, env=full_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
    )
    if check and p.returncode != 0:
        raise ReleaseError(f"git {' '.join(args)} 失败：{p.stderr.strip() or p.stdout.strip()}")
    return p.stdout.strip()


def git_ok(args: Sequence[str], cwd: Optional[str] = None) -> Tuple[bool, str]:
    p = subprocess.run(["git", *args], cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    return p.returncode == 0, (p.stderr + p.stdout).strip()


def is_ancestor(a: str, b: str, cwd: Optional[str] = None) -> bool:
    return subprocess.run(["git", "merge-base", "--is-ancestor", a, b], cwd=cwd).returncode == 0


def write_output(**kv: str) -> None:
    """写 `$GITHUB_OUTPUT`（多行值用 heredoc 语法）；本地运行时打印。"""
    path = os.environ.get("GITHUB_OUTPUT")
    lines = []
    for k, v in kv.items():
        v = str(v)
        if "\n" in v:
            lines.append(f"{k}<<__ZENPIE_EOF__\n{v}\n__ZENPIE_EOF__")
        else:
            lines.append(f"{k}={v}")
    if path:
        with open(path, "a", encoding="utf-8") as f:
            f.write("\n".join(lines) + "\n")
    else:
        print("\n".join(lines))
