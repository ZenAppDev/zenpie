#!/usr/bin/env python3
"""Stage 3 `advance-main`（docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」一节）：把版本提交无强推地写回 main。

1. 快进优先：origin/main 是 built_sha 的祖先 → `git push <built_sha>:main`；
2. 安全重放：main 在构建期间前进了 → 在最新 origin/main 上重做三份版本文件的改写：
   - 只允许 Cargo.toml / Cargo.lock / CHANGELOG.md；版本提交若改了别的文件立即中止；
   - 永不降级：main 已是更高版本时保留更高版本，只补入本次 CHANGELOG 区段与链接；
   - 从 main 的 `## [Unreleased]` 剔除本次已晋升的条目，保留构建期间新落入的条目；
   - 产物残留冲突标记即中止；non-fast-forward 竞态最多重试 3 次；
3. 分支保护拒绝（ruleset / protected branch）不盲目重试：退化为推送 `release/sync-v<ver>` 并尝试开同步 PR
   （Tag 与 Release 已指向不可变的 built_sha，不受影响）。

全程绝不 `--force`。`--self-test` 在临时裸仓里回归快进、重放、越界中止与保护降级。
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from typing import Optional

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from releaselib import (  # noqa: E402
    BUMP_SUBJECT_RE,
    REPO_URL,
    VERSION_FILES,
    ReleaseError,
    changelog_section,
    fmt_version,
    git,
    is_ancestor,
    parse_version,
    rewrite_cargo_lock,
    rewrite_cargo_toml,
    workspace_version,
    write_output,
)

PROTECTION_MARKERS = ("protected branch", "GH006", "GH013", "rule violations", "Changes must be made through a pull request")
NON_FF_MARKERS = ("non-fast-forward", "fetch first", "[rejected]", "stale info")


def _heading(text: str, version: str) -> Optional[str]:
    m = re.search(rf"^## \[{re.escape(version)}\][^\n]*$", text, flags=re.M)
    return m.group(0) if m else None


def merge_changelog(main_text: str, released_text: str, version: str, repo: str = REPO_URL) -> str:
    """把已发布区段补进 main 的 CHANGELOG，并从 main 的 Unreleased 里剔除已晋升条目。"""
    heading = _heading(released_text, version)
    body = changelog_section(released_text, version)
    if heading is None or body is None:
        raise ReleaseError(f"版本提交的 CHANGELOG.md 缺少 {version} 区段")
    if _heading(main_text, version) is None:
        released_lines = {l.strip() for l in body.splitlines() if l.strip()}
        unreleased = changelog_section(main_text, "Unreleased") or ""
        kept = [l for l in unreleased.splitlines() if not (l.strip() and l.strip() in released_lines)]
        kept_text = "\n".join(kept).strip("\n")
        block = "## [Unreleased]\n\n" + (kept_text + "\n\n" if kept_text else "") + heading + "\n\n" + body + "\n\n"
        # 用 Unreleased 区段整体替换
        pattern = re.compile(r"^## \[Unreleased\][^\n]*\n(.*?)(?=^## \[|^\[[^\]]+\]:\s|\Z)", flags=re.M | re.S)
        if not pattern.search(main_text):
            raise ReleaseError("main 的 CHANGELOG.md 缺少 `## [Unreleased]` 区段")
        main_text = pattern.sub(lambda _m: block, main_text, count=1)
    # 链接：补本次版本链接；Unreleased 对比基线只前进不后退
    for line in released_text.splitlines():
        if line.startswith(f"[{version}]: ") and line not in main_text:
            main_text = main_text.rstrip("\n") + "\n" + line + "\n"
    m = re.search(r"^\[Unreleased\]: \S+/compare/v(\d+\.\d+\.\d+)\.\.\.HEAD$", main_text, flags=re.M)
    if not m or parse_version(m.group(1)) < parse_version(version):
        new = f"[Unreleased]: {repo}/compare/v{version}...HEAD"
        if m:
            main_text = main_text.replace(m.group(0), new)
        else:
            main_text = main_text.rstrip("\n") + "\n" + new + "\n"
    main_text = re.sub(r"\n{3,}", "\n\n", main_text)
    return main_text


def replay(cwd: str, built_sha: str, base: str) -> str:
    """在 base 上重做版本提交，返回新提交 sha。"""
    subject = git(["log", "-1", "--format=%s", built_sha], cwd=cwd)
    m = BUMP_SUBJECT_RE.match(subject)
    if not m:
        raise ReleaseError(f"非预期的版本提交主题：{subject!r}")
    version = m.group(1)
    changed = git(["diff", "--name-only", f"{built_sha}^", built_sha], cwd=cwd).splitlines()
    extra = [f for f in changed if f not in VERSION_FILES]
    if extra:
        raise ReleaseError(f"版本提交改动了非版本文件 {extra}，拒绝自动重放")
    if not is_ancestor(f"{built_sha}^", base, cwd=cwd):
        raise ReleaseError("版本提交的父提交不在 main 历史上，拒绝自动重放")

    git(["checkout", "--quiet", "--detach", base], cwd=cwd)
    main_toml = git(["show", f"{base}:Cargo.toml"], cwd=cwd) + "\n"
    main_version = parse_version(workspace_version(main_toml))
    if main_version < parse_version(version):
        new_toml = rewrite_cargo_toml(main_toml, version)
        new_lock = rewrite_cargo_lock(
            git(["show", f"{base}:Cargo.lock"], cwd=cwd) + "\n", version, fmt_version(main_version)
        )
    else:
        new_toml, new_lock = None, None  # 永不降级
    new_changelog = merge_changelog(
        git(["show", f"{base}:CHANGELOG.md"], cwd=cwd) + "\n",
        git(["show", f"{built_sha}:CHANGELOG.md"], cwd=cwd) + "\n",
        version,
    )
    for name, text in (("Cargo.toml", new_toml), ("Cargo.lock", new_lock), ("CHANGELOG.md", new_changelog)):
        if text is None:
            continue
        if re.search(r"^(<<<<<<<|=======|>>>>>>>)( |$)", text, flags=re.M):
            raise ReleaseError(f"{name} 残留冲突标记")
        with open(os.path.join(cwd, name), "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
    git(["add", *VERSION_FILES], cwd=cwd)
    if not git(["diff", "--cached", "--name-only"], cwd=cwd):
        return base  # main 已包含全部内容
    git(
        ["-c", "user.name=github-actions[bot]", "-c", "user.email=41898282+github-actions[bot]@users.noreply.github.com",
         "commit", "--quiet", "-m", subject],
        cwd=cwd,
    )
    return git(["rev-parse", "HEAD"], cwd=cwd)


def _push(cwd: str, remote: str, sha: str, ref: str) -> tuple:
    p = subprocess.run(["git", "push", remote, f"{sha}:refs/heads/{ref}"], cwd=cwd, capture_output=True, text=True)
    return p.returncode == 0, p.stderr + p.stdout


def open_sync_pr(cwd: str, remote: str, sha: str, version: str, branch: str) -> str:
    sync = f"release/sync-v{version}"
    ok, out = _push(cwd, remote, sha, sync)
    if not ok:
        raise ReleaseError(f"推送同步分支 {sync} 失败：{out.strip()}")
    if shutil.which("gh") and os.environ.get("GH_TOKEN"):
        p = subprocess.run(
            ["gh", "pr", "create", "--base", branch, "--head", sync,
             "--title", f"chore(release): sync main to v{version}",
             "--body", f"自动发版 v{version} 已发布（Tag 指向构建提交）。本 PR 把版本文件同步回 `{branch}`。"],
            cwd=cwd, capture_output=True, text=True,
        )
        if p.returncode == 0:
            return p.stdout.strip()
        print(f"::warning::无法自动开同步 PR（{p.stderr.strip()}），请手动从 {sync} 开 PR")
    return sync


def advance(cwd: str, built_sha: str, version: str, remote: str = "origin", branch: str = "main") -> dict:
    last = ""
    for attempt in range(1, 4):
        git(["fetch", "--quiet", remote, branch], cwd=cwd)
        base = git(["rev-parse", "FETCH_HEAD"], cwd=cwd)
        if is_ancestor(built_sha, base, cwd=cwd):
            return {"advance": "noop", "main_sha": base}
        if is_ancestor(base, built_sha, cwd=cwd):
            target, mode = built_sha, "fast-forward"
        else:
            target, mode = replay(cwd, built_sha, base), "replay"
        ok, out = _push(cwd, remote, target, branch)
        if ok:
            return {"advance": mode, "main_sha": target}
        last = out.strip()
        if any(k in out for k in PROTECTION_MARKERS):
            where = open_sync_pr(cwd, remote, target, version, branch)
            return {"advance": "sync-pr", "main_sha": base, "sync": where}
        if not any(k in out for k in NON_FF_MARKERS):
            raise ReleaseError(f"推送 {branch} 失败：{last}")
        print(f"advance-main: 第 {attempt} 次推送遇到竞态，重试")
    raise ReleaseError(f"连续 3 次 non-fast-forward，放弃：{last}")


# ---------------------------------------------------------------- 自测

def self_test() -> None:
    from release_plan import CHANGELOG_TMPL, make_fixture, plan, _write  # noqa: PLC0415

    def case(name: str):
        print(f"  · {name}")

    tmp = tempfile.mkdtemp(prefix="zenpie-advance-main-")
    try:
        case("快进：main 未前进")
        bare, work = make_fixture(os.path.join(tmp, "ff"), "0.1.0")
        r = plan(work, git(["rev-parse", "HEAD"], cwd=work), None, "1")
        res = advance(work, r["sha"], r["version"])
        assert res["advance"] == "fast-forward" and git(["rev-parse", "main"], cwd=bare) == r["sha"], res
        assert advance(work, r["sha"], r["version"])["advance"] == "noop"

        case("重放：保留新 Unreleased 条目，只改三份版本文件")
        bare, work = make_fixture(os.path.join(tmp, "rp"), "0.1.0")
        head = git(["rev-parse", "HEAD"], cwd=work)
        r = plan(work, head, None, "2", today="2026-02-02")
        other = os.path.join(tmp, "rp-other")
        git(["clone", "--quiet", bare, other])
        for k, v in (("user.name", "o"), ("user.email", "o@example.com")):
            git(["config", k, v], cwd=other)
        _write(other, "CHANGELOG.md", CHANGELOG_TMPL.format(entries="- Add a feature\n- Landed during build"))
        _write(other, "new.txt", "new\n")
        git(["add", "-A"], cwd=other)
        git(["commit", "--quiet", "-m", "feat: ✨ during build"], cwd=other)
        git(["push", "--quiet", "origin", "main"], cwd=other)
        res = advance(work, r["sha"], r["version"])
        assert res["advance"] == "replay", res
        main = git(["rev-parse", "main"], cwd=bare)
        assert git(["log", "-1", "--format=%s", main], cwd=bare) == "chore(release): bump to 0.1.0"
        cl = git(["show", "main:CHANGELOG.md"], cwd=bare)
        unreleased = changelog_section(cl + "\n", "Unreleased")
        assert unreleased.strip() == "- Landed during build", cl
        assert "## [0.1.0] - 2026-02-02\n\n- Add a feature" in cl, cl
        assert "[0.1.0]: " in cl and "[Unreleased]: https://github.com/ZenAppDev/zenpie/compare/v0.1.0...HEAD" in cl, cl
        assert 'version = "0.1.0"' in git(["show", "main:Cargo.toml"], cwd=bare)
        assert git(["show", "main:new.txt"], cwd=bare) == "new", "构建期间的新提交必须保留"

        case("永不降级：main 已升到更高版本")
        bare, work = make_fixture(os.path.join(tmp, "nd"), "0.1.0")
        r = plan(work, git(["rev-parse", "HEAD"], cwd=work), None, "3")
        other = os.path.join(tmp, "nd-other")
        git(["clone", "--quiet", bare, other])
        for k, v in (("user.name", "o"), ("user.email", "o@example.com")):
            git(["config", k, v], cwd=other)
        toml = open(os.path.join(other, "Cargo.toml"), encoding="utf-8").read()
        _write(other, "Cargo.toml", rewrite_cargo_toml(toml, "0.2.0"))
        git(["commit", "--quiet", "-am", "chore: 🔧 bump dev version"], cwd=other)
        git(["push", "--quiet", "origin", "main"], cwd=other)
        advance(work, r["sha"], r["version"])
        assert 'version = "0.2.0"' in git(["show", "main:Cargo.toml"], cwd=bare)
        assert "## [0.1.0]" in git(["show", "main:CHANGELOG.md"], cwd=bare)

        case("越界：版本提交改了非版本文件 → 中止")
        bare, work = make_fixture(os.path.join(tmp, "oob"), "0.1.0")
        git(["checkout", "--quiet", "--detach"], cwd=work)
        _write(work, "src.txt", "tampered\n")
        git(["commit", "--quiet", "-am", "chore(release): bump to 0.1.0"], cwd=work)
        bad = git(["rev-parse", "HEAD"], cwd=work)
        other = os.path.join(tmp, "oob-other")
        git(["clone", "--quiet", bare, other])
        for k, v in (("user.name", "o"), ("user.email", "o@example.com")):
            git(["config", k, v], cwd=other)
        git(["commit", "--quiet", "--allow-empty", "-m", "feat: ✨ moved"], cwd=other)
        git(["push", "--quiet", "origin", "main"], cwd=other)
        try:
            advance(work, bad, "0.1.0")
            raise AssertionError("越界提交必须中止")
        except ReleaseError as e:
            assert "非版本文件" in str(e), e

        case("分支保护拒绝 → 推同步分支，不重试、不强推")
        bare, work = make_fixture(os.path.join(tmp, "prot"), "0.1.0")
        hook = os.path.join(bare, "hooks", "pre-receive")
        with open(hook, "w", encoding="utf-8", newline="\n") as f:
            f.write("#!/bin/sh\nwhile read o n ref; do\n  [ \"$ref\" = refs/heads/main ] && "
                    "echo 'GH013: Repository rule violations found' >&2 && exit 1\ndone\nexit 0\n")
        os.chmod(hook, 0o755)
        r = plan(work, git(["rev-parse", "HEAD"], cwd=work), None, "4")
        before = git(["rev-parse", "main"], cwd=bare)
        env_token = os.environ.pop("GH_TOKEN", None)
        try:
            res = advance(work, r["sha"], r["version"])
        finally:
            if env_token is not None:
                os.environ["GH_TOKEN"] = env_token
        assert res["advance"] == "sync-pr" and res["sync"] == "release/sync-v0.1.0", res
        assert git(["rev-parse", "main"], cwd=bare) == before
        assert git(["rev-parse", "release/sync-v0.1.0"], cwd=bare) == r["sha"]
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    print("advance_main self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--repo-dir", default=".")
    ap.add_argument("--sha")
    ap.add_argument("--version")
    ap.add_argument("--branch", default="main")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not a.sha or not a.version:
        ap.error("需要 --sha 与 --version")
    try:
        res = advance(a.repo_dir, a.sha, a.version, branch=a.branch)
    except ReleaseError as e:
        print(f"::error::advance-main: {e}")
        return 1
    print(f"advance-main: {res}")
    write_output(**res)
    return 0


if __name__ == "__main__":
    sys.exit(main())
