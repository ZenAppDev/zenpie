"""发版脚本共用工具（04-cicd-ota.md §3）：SemVer、CHANGELOG、三份版本文件改写与 git 封装。

只用 Python 标准库（3.9+），三平台 Runner 与开发机都能直接跑。
"""

from __future__ import annotations

import os
import re
import subprocess
from typing import Iterable, List, Optional, Sequence, Tuple

REPO_URL = "https://github.com/ZenAppDev/zenpie"

SEMVER_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
BUMP_SUBJECT_RE = re.compile(r"^chore\(release\): bump to (\d+\.\d+\.\d+)$")
CLEANUP_REF_RE = re.compile(r"^ci/release-[0-9]+\.[0-9]+\.[0-9]+-[0-9]+$")
VERSION_FILES = ("Cargo.toml", "Cargo.lock", "CHANGELOG.md")


class ReleaseError(Exception):
    """发版前置条件不满足（脚本以非零退出，消息直接展示在 CI 日志里）。"""


# ---------------------------------------------------------------- SemVer

Version = Tuple[int, int, int]


def parse_version(text: str) -> Version:
    m = SEMVER_RE.match(text.strip())
    if not m:
        raise ReleaseError(f"版本号 {text!r} 不是严格的 MAJOR.MINOR.PATCH")
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)))


def fmt_version(v: Version) -> str:
    return f"{v[0]}.{v[1]}.{v[2]}"


def stable_tag_versions(tags: Iterable[str]) -> List[Version]:
    """从 `v1.2.3` 形式的标签里取稳定版本；预发布、构建元数据与其它标签一律忽略。"""
    out = []
    for t in tags:
        t = t.strip()
        if t.startswith("refs/tags/"):
            t = t[len("refs/tags/"):]
        if t.endswith("^{}"):
            t = t[:-3]
        if t.startswith("v") and SEMVER_RE.match(t[1:]):
            out.append(parse_version(t[1:]))
    return sorted(set(out))


PATCH_CARRY_MAX = 9


def choose_version(workspace: Version, occupied: Iterable[Version]) -> Version:
    """§3.2：空闲且不低于最高稳定标签就直接用；否则从 max(workspace, highest) 起递增 PATCH，满 9 进位 MINOR（0.4.9 → 0.5.0，MINOR 不自动进位至 1.0.0）。"""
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
    """§3.3：剥离标题、HTML 注释、链接定义与 Full Changelog 行后必须还有真实条目。"""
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


def promote_changelog(text: str, version: str, date: str, prev: Optional[str], repo: str = REPO_URL) -> str:
    """把 `## [Unreleased]` 晋升为 `## [version] - date`（已手写目标区段时原样保留），并更新文末链接。"""
    has_target = changelog_section(text, version) is not None
    if not has_target:
        if changelog_section(text, "Unreleased") is None:
            raise ReleaseError("CHANGELOG.md 缺少 `## [Unreleased]` 区段")
        text = re.sub(
            r"^## \[Unreleased\][^\n]*$",
            f"## [Unreleased]\n\n## [{version}] - {date}",
            text,
            count=1,
            flags=re.M,
        )
    if not has_real_entries(changelog_section(text, version)):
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
    """只改 [workspace.package].version 与跟随它的工作区内部依赖版本，第三方依赖一律不动。

    契约 crate（`zenpie-abi` 等，03-plugin-abi.md §8.1）按自己的 SemVer 独立发版，版本号与宿主不同：
    内部依赖只有在版本号等于旧工作区版本时才跟着改，独立版本的条目保持原样。
    """
    old = workspace_version(text)
    out, section = [], ""
    for line in text.splitlines(keepends=True):
        m = re.match(r"^\[([^\]]+)\]\s*$", line)
        if m:
            section = m.group(1)
        elif section == "workspace.package" and re.match(r'^version\s*=\s*"', line):
            line = re.sub(r'"[^"]+"', f'"{new}"', line, count=1)
        elif section == "workspace.dependencies" and "path =" in line and re.search(rf'version\s*=\s*"{re.escape(old)}"', line):
            line = re.sub(r'version\s*=\s*"[^"]+"', f'version = "{new}"', line, count=1)
        out.append(line)
    result = "".join(out)
    if workspace_version(result) != new:
        raise ReleaseError(f"改写 Cargo.toml 失败（{old} -> {new}）")
    return result


def rewrite_cargo_lock(text: str, new: str, old: Optional[str] = None) -> str:
    """只改没有 `source` 的包（即工作区内部 crate）的 version。

    给了 `old` 时只改版本号等于 `old` 的包，独立发版的契约 crate 保持原样。
    """
    blocks = re.split(r"(?m)^(?=\[\[package\]\]\s*$)", text)
    out = []
    for b in blocks:
        if b.startswith("[[package]]") and not re.search(r"(?m)^source\s*=", b):
            pattern = rf'(?m)^version = "{re.escape(old)}"' if old else r'(?m)^version = "[^"]+"'
            b = re.sub(pattern, f'version = "{new}"', b, count=1)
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
