#!/usr/bin/env python3
"""Stage 1 `release-plan`（docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」一节）。

1. 扫描 `before..HEAD` 的提交主题，没有 `[release]` 就静默结束（`release=false`）；
2. 防重跑：HEAD 已被稳定 Tag 指向，或某个稳定 Tag 指向的 `chore(release): bump to X.Y.Z` 提交的唯一父提交就是 HEAD；
3. 已占版本 = 远端 Git Tags ∪ GitHub Releases；按 releaselib.py `choose_version` 的规则仲裁空闲版本；
4. 手工预备的 bump 提交（版本空闲且不低于最高标签）直接复用；
5. 否则在内存里改写 Cargo.toml / Cargo.lock / CHANGELOG.md，全部校验通过后落盘、提交，
   推到临时引用 `refs/heads/ci/release-<version>-<run_id>`，**绝不动 main**。

输出（`$GITHUB_OUTPUT`）：release、reason、version、tag、sha、prev_tag、cleanup_ref、notes。

`--self-test` 在临时裸仓里回归全部分支，不触网。
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import shutil
import sys
import tempfile
import urllib.request
from typing import Iterable, List, Optional, Set

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from releaselib import (  # noqa: E402
    BUMP_SUBJECT_RE,
    ReleaseError,
    Version,
    changelog_section,
    choose_rc_version,
    choose_version,
    fmt_release_version,
    fmt_version,
    git,
    has_real_entries,
    is_release_tag,
    parse_release_version,
    parse_version,
    promote_changelog,
    rewrite_cargo_lock,
    rewrite_cargo_toml,
    stable_tag_versions,
    workspace_version,
    write_output,
)

ZERO = "0" * 40


def release_subjects(before: Optional[str], head: str, cwd: str) -> List[str]:
    if before and before != ZERO and git(["cat-file", "-t", before], cwd=cwd, check=False) == "commit":
        out = git(["log", "--format=%s", f"{before}..{head}"], cwd=cwd)
    else:
        out = git(["log", "-1", "--format=%s", head], cwd=cwd)
    return [s for s in out.splitlines() if s.strip()]


def remote_tags(remote: str, cwd: str) -> dict:
    """`tag -> commit sha`（annotated tag 优先取 peeled `^{}`）。"""
    out = git(["ls-remote", "--tags", remote, "refs/tags/v*"], cwd=cwd)
    tags: dict = {}
    for line in out.splitlines():
        sha, ref = line.split("\t", 1)
        name = ref[len("refs/tags/"):]
        if name.endswith("^{}"):
            tags[name[:-3]] = sha
        else:
            tags.setdefault(name, sha)
    return tags


def github_release_tags(repo: str) -> List[str]:
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not token or not repo:
        return []
    tags: List[str] = []
    for page in range(1, 11):
        req = urllib.request.Request(
            f"https://api.github.com/repos/{repo}/releases?per_page=100&page={page}",
            headers={"Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json"},
        )
        with urllib.request.urlopen(req, timeout=30) as resp:  # noqa: S310 - 固定 api.github.com
            batch = json.load(resp)
        tags.extend(r.get("tag_name", "") for r in batch)
        if len(batch) < 100:
            break
    return tags


def already_released(head: str, tags: dict, cwd: str, prerelease: bool = False) -> Optional[str]:
    for name, sha in tags.items():
        if prerelease:
            if not is_release_tag(name):
                continue
        else:
            if not stable_tag_versions([name]):
                continue
        if sha == head:
            return f"source already released as {name}"
        if git(["cat-file", "-t", sha], cwd=cwd, check=False) != "commit":
            continue
        subject = git(["log", "-1", "--format=%s", sha], cwd=cwd)
        parents = git(["log", "-1", "--format=%P", sha], cwd=cwd).split()
        if BUMP_SUBJECT_RE.match(subject) and parents == [head]:
            return f"source already released as {name}"
    return None


def detect_release_mode(subjects: List[str], mode: str, force: bool) -> Optional[bool]:
    """返回 `None`（不发版）、`False`（正式版）或 `True`（`-rc.N` 预发布）。"""
    if mode == "stable":
        return False
    if mode == "rc":
        return True
    if mode != "auto":
        raise ReleaseError(f"未知发版模式 {mode!r}（仅支持 auto / stable / rc）")
    has_stable = any("[release]" in s for s in subjects)
    has_rc = any("[release:rc]" in s for s in subjects)
    if has_stable and has_rc:
        raise ReleaseError("同一次推送不能同时包含 [release] 与 [release:rc] 标记")
    if has_rc:
        return True
    if has_stable or force:
        return False
    return None


def plan(
    cwd: str,
    head: str,
    before: Optional[str],
    run_id: str,
    remote: str = "origin",
    extra_tags: Iterable[str] = (),
    push: bool = True,
    force: bool = False,
    mode: str = "auto",
    today: Optional[str] = None,
) -> dict:
    subjects = release_subjects(before, head, cwd)
    prerelease = detect_release_mode(subjects, mode, force)
    if prerelease is None:
        return {"release": "false", "prerelease": "false", "reason": "no [release] marker"}

    tags = remote_tags(remote, cwd)
    if tags:
        git(["fetch", "--quiet", remote, "--tags"], cwd=cwd, check=False)
    reason = already_released(head, tags, cwd, prerelease=prerelease)
    if reason:
        return {"release": "false", "prerelease": "false", "reason": reason}

    all_tags = list(tags) + list(extra_tags)
    occupied: Set[Version] = set(stable_tag_versions(all_tags))
    highest = max(occupied) if occupied else None
    prev_stable = fmt_version(highest) if highest else ""

    cargo_toml = git(["show", f"{head}:Cargo.toml"], cwd=cwd)
    ws_raw = workspace_version(cargo_toml)
    ws_base, ws_rc = parse_release_version(ws_raw)
    head_subject = git(["log", "-1", "--format=%s", head], cwd=cwd)
    manual = BUMP_SUBJECT_RE.match(head_subject)
    try:
        changelog: Optional[str] = git(["show", f"{head}:CHANGELOG.md"], cwd=cwd)
    except ReleaseError:
        if prerelease:
            changelog = None
        else:
            raise ReleaseError("仓库根目录缺少 CHANGELOG.md（§3.3）") from None

    if not prerelease:
        if (
            manual
            and ws_rc is None
            and manual.group(1) == fmt_version(ws_base)
            and ws_base not in occupied
            and (highest is None or ws_base >= highest)
        ):
            version = fmt_version(ws_base)
            section = changelog_section(changelog, version)
            if not has_real_entries(section):
                raise ReleaseError(f"手工 bump 提交的 CHANGELOG.md 缺少 {version} 的真实条目")
            return {
                "release": "true",
                "prerelease": "false",
                "reason": "manual bump commit",
                "version": version,
                "tag": f"v{version}",
                "sha": head,
                "prev_tag": f"v{prev_stable}" if prev_stable else "",
                "cleanup_ref": "",
                "notes": section or "",
            }

        target_base = choose_version(ws_base, occupied)
        version = fmt_version(target_base)
        prev = prev_stable
    else:
        target_base = choose_version(ws_base, occupied)
        next_rc, prev_rc = choose_rc_version(target_base, all_tags)
        prev = f"{fmt_version(target_base)}-rc.{prev_rc}" if prev_rc is not None else prev_stable
        if (
            manual
            and ws_rc is not None
            and manual.group(1) == fmt_release_version(ws_base, ws_rc)
            and f"v{manual.group(1)}" not in set(all_tags)
            and ws_base >= target_base
        ):
            version = manual.group(1)
            section = changelog_section(changelog, version) if changelog is not None else None
            return {
                "release": "true",
                "prerelease": "true",
                "reason": "manual rc bump commit",
                "version": version,
                "tag": f"v{version}",
                "sha": head,
                "prev_tag": f"v{prev}" if prev else "",
                "cleanup_ref": "",
                "notes": section if has_real_entries(section) else "",
            }
        version = fmt_release_version(target_base, next_rc)

    date = today or datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    # 先在内存里完成改写与校验，全部通过才落盘；预发布允许 CHANGELOG 为空
    new_changelog = (
        promote_changelog(changelog, version, date, prev or None, allow_empty=prerelease)
        if changelog is not None
        else None
    )
    new_toml = rewrite_cargo_toml(cargo_toml, version)
    new_lock = rewrite_cargo_lock(git(["show", f"{head}:Cargo.lock"], cwd=cwd), version, ws_raw)

    git(["checkout", "--quiet", "--detach", head], cwd=cwd)
    files_to_commit = [("Cargo.toml", new_toml), ("Cargo.lock", new_lock)]
    if new_changelog is not None and new_changelog != changelog:
        files_to_commit.append(("CHANGELOG.md", new_changelog))
    for name, text in files_to_commit:
        with open(os.path.join(cwd, name), "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
    git(["add", *(name for name, _ in files_to_commit)], cwd=cwd)
    git(
        ["-c", "user.name=github-actions[bot]", "-c", "user.email=41898282+github-actions[bot]@users.noreply.github.com",
         "commit", "--quiet", "-m", f"chore(release): bump to {version}"],
        cwd=cwd,
    )
    sha = git(["rev-parse", "HEAD"], cwd=cwd)
    cleanup_ref = f"ci/release-{version}-{run_id}"
    if push:
        git(["push", "--quiet", remote, f"{sha}:refs/heads/{cleanup_ref}"], cwd=cwd)
    notes_section = changelog_section(new_changelog, version) if new_changelog is not None else None
    return {
        "release": "true",
        "prerelease": "true" if prerelease else "false",
        "reason": "planned rc" if prerelease else "planned",
        "version": version,
        "tag": f"v{version}",
        "sha": sha,
        "prev_tag": f"v{prev}" if prev else "",
        "cleanup_ref": cleanup_ref,
        "notes": notes_section if has_real_entries(notes_section) else "",
    }


# ---------------------------------------------------------------- 自测

CHANGELOG_TMPL = """# Changelog

## [Unreleased]

{entries}
"""

CARGO_TOML_TMPL = """[workspace]
members = ["a", "contract"]

[workspace.package]
version = "{v}"

[workspace.dependencies]
a = {{ version = "{v}", path = "a" }}
contract = {{ version = "1.0.0", path = "contract" }}
serde = {{ version = "1.0.200" }}

[profile.release]
lto = "thin"
"""

CARGO_LOCK_TMPL = """version = 4

[[package]]
name = "a"
version = "{v}"

[[package]]
name = "contract"
version = "1.0.0"

[[package]]
name = "serde"
version = "1.0.200"
source = "registry+https://github.com/rust-lang/crates.io-index"
"""


def _write(root: str, name: str, text: str) -> None:
    with open(os.path.join(root, name), "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def make_fixture(tmp: str, version: str = "0.1.0", entries: str = "- Add a feature") -> tuple:
    """临时裸仓 + 工作克隆，main 上有一条带 `[release]` 的提交。返回 (bare, work)。"""
    bare = os.path.join(tmp, "origin.git")
    work = os.path.join(tmp, "work")
    git(["init", "--quiet", "--bare", "-b", "main", bare])
    git(["init", "--quiet", "-b", "main", work])
    for k, v in (("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")):
        git(["config", k, v], cwd=work)
    _write(work, "Cargo.toml", CARGO_TOML_TMPL.format(v=version))
    _write(work, "Cargo.lock", CARGO_LOCK_TMPL.format(v=version))
    _write(work, "CHANGELOG.md", CHANGELOG_TMPL.format(entries=entries))
    _write(work, "src.txt", "code\n")
    git(["add", "-A"], cwd=work)
    git(["commit", "--quiet", "-m", "feat: ✨ first [release]"], cwd=work)
    git(["remote", "add", "origin", bare], cwd=work)
    git(["push", "--quiet", "origin", "main"], cwd=work)
    return bare, work


def self_test() -> None:
    def case(name: str):
        print(f"  · {name}")

    tmp = tempfile.mkdtemp(prefix="zenpie-release-plan-")
    try:
        # 1. 无 [release] 标记：静默结束
        case("无 [release] 标记静默结束")
        _, work = make_fixture(os.path.join(tmp, "c1"))
        git(["commit", "--quiet", "--allow-empty", "-m", "fix: 🐛 normal"], cwd=work)
        head = git(["rev-parse", "HEAD"], cwd=work)
        r = plan(work, head, git(["rev-parse", "HEAD~1"], cwd=work), "1")
        assert r["release"] == "false", r

        # 2. 正常规划：版本空闲 → 三文件改写，推临时引用，main 不动
        case("空闲版本：改写三文件并推送临时引用，main 不动")
        bare, work = make_fixture(os.path.join(tmp, "c2"), "0.1.0")
        head = git(["rev-parse", "HEAD"], cwd=work)
        r = plan(work, head, ZERO, "42", today="2026-01-02")
        assert r["release"] == "true" and r["version"] == "0.1.0" and r["tag"] == "v0.1.0", r
        assert r["cleanup_ref"] == "ci/release-0.1.0-42", r
        assert git(["rev-parse", "refs/heads/ci/release-0.1.0-42"], cwd=bare) == r["sha"]
        assert git(["rev-parse", "refs/heads/main"], cwd=bare) == head, "main 绝不能被改动"
        lock = git(["show", f"{r['sha']}:Cargo.lock"], cwd=work)
        assert 'name = "serde"\nversion = "1.0.200"' in lock, "第三方依赖版本不得改动"
        assert 'name = "contract"\nversion = "0.1.0"' in lock, "全部工作区 crate 统一跟随宿主版本"
        toml = git(["show", f"{r['sha']}:Cargo.toml"], cwd=work)
        assert 'contract = { version = "0.1.0", path = "contract" }' in toml, toml
        changelog = git(["show", f"{r['sha']}:CHANGELOG.md"], cwd=work)
        assert "## [Unreleased]\n\n## [0.1.0] - 2026-01-02" in changelog, changelog
        assert "[0.1.0]: https://github.com/ZenAppDev/zenpie/releases/tag/v0.1.0" in changelog, changelog
        assert r["notes"].strip() == "- Add a feature", r

        # 3. 版本已被 Tag 占用：PATCH 递增；GitHub Release 残留占名同样跳过
        case("版本被 Tag / Release 占用时递增 PATCH")
        bare, work = make_fixture(os.path.join(tmp, "c3"), "0.1.0")
        git(["tag", "v0.1.0"], cwd=work)
        git(["push", "--quiet", "origin", "v0.1.0"], cwd=work)
        git(["commit", "--quiet", "--allow-empty", "-m", "feat: ✨ more [release]"], cwd=work)
        _write(work, "CHANGELOG.md", CHANGELOG_TMPL.format(entries="- Second change"))
        git(["commit", "--quiet", "-am", "docs: 📝 changelog [release]"], cwd=work)
        head = git(["rev-parse", "HEAD"], cwd=work)
        r = plan(work, head, ZERO, "7", extra_tags=["v0.1.1"])
        assert r["version"] == "0.1.2" and r["prev_tag"] == "v0.1.1", r
        assert "[0.1.2]: https://github.com/ZenAppDev/zenpie/compare/v0.1.1...v0.1.2" in git(
            ["show", f"{r['sha']}:CHANGELOG.md"], cwd=work
        )

        # 4. 空 CHANGELOG：正式版硬门禁，预发布放行且保持原 CHANGELOG 不变
        case("空 CHANGELOG 区段：正式版拦截，RC 预发布放行")
        _, work = make_fixture(os.path.join(tmp, "c4"), entries="<!-- 在这里写变更 -->\n- TBD")
        head_empty = git(["rev-parse", "HEAD"], cwd=work)
        try:
            plan(work, head_empty, ZERO, "1")
            raise AssertionError("正式版空 CHANGELOG 必须失败")
        except ReleaseError as e:
            assert "真实变更条目" in str(e), e
        r_rc_empty = plan(work, head_empty, ZERO, "2", mode="rc", push=False, today="2026-03-04")
        assert r_rc_empty["release"] == "true" and r_rc_empty["prerelease"] == "true", r_rc_empty
        assert r_rc_empty["version"] == "0.1.0-rc.1" and r_rc_empty["notes"] == "", r_rc_empty
        rc_changelog = git(["show", f"{r_rc_empty['sha']}:CHANGELOG.md"], cwd=work)
        assert "## [0.1.0-rc.1]" not in rc_changelog, rc_changelog
        assert git(["diff", "--name-only", f"{head_empty}..{r_rc_empty['sha']}"], cwd=work).splitlines() == [
            "Cargo.lock",
            "Cargo.toml",
        ]

        # 4b. 手工 RC bump 提交缺少 CHANGELOG 条目同样放行
        case("手工 RC bump 提交缺少 CHANGELOG 条目时放行")
        git(["checkout", "--quiet", "main"], cwd=work)
        _write(work, "Cargo.toml", CARGO_TOML_TMPL.format(v="0.1.0-rc.2"))
        _write(work, "Cargo.lock", CARGO_LOCK_TMPL.format(v="0.1.0-rc.2"))
        git(["commit", "--quiet", "-am", "chore(release): bump to 0.1.0-rc.2"], cwd=work)
        manual_rc_head = git(["rev-parse", "HEAD"], cwd=work)
        r_manual_rc = plan(work, manual_rc_head, ZERO, "3", mode="rc", push=False)
        assert r_manual_rc["reason"] == "manual rc bump commit" and r_manual_rc["notes"] == "", r_manual_rc

        # 5. 防重跑：HEAD 已发布 / bump 提交的父提交就是 HEAD
        case("重跑同一提交不凭空造新补丁号")
        bare, work = make_fixture(os.path.join(tmp, "c5"))
        head = git(["rev-parse", "HEAD"], cwd=work)
        r = plan(work, head, ZERO, "9")
        git(["push", "--quiet", "origin", f"{r['sha']}:refs/tags/v0.1.0"], cwd=work)
        r2 = plan(work, head, ZERO, "10")
        assert r2["release"] == "false" and "already released" in r2["reason"], r2
        git(["tag", "-f", "v9.9.9", head], cwd=work)
        git(["push", "--quiet", "origin", "v9.9.9"], cwd=work)
        r3 = plan(work, head, ZERO, "11")
        assert r3["release"] == "false", r3

        # 6. 手工预备 bump 提交：直接复用，不叠加二次 bump
        case("复用手工 bump 提交")
        bare, work = make_fixture(os.path.join(tmp, "c6"), "0.3.0")
        _write(work, "CHANGELOG.md", "# Changelog\n\n## [Unreleased]\n\n## [0.3.0] - 2026-01-01\n\n- Hand written\n")
        git(["commit", "--quiet", "-am", "chore(release): bump to 0.3.0"], cwd=work)
        head = git(["rev-parse", "HEAD"], cwd=work)
        r = plan(work, head, ZERO, "1", force=True, push=False)
        assert r["reason"] == "manual bump commit" and r["sha"] == head and r["cleanup_ref"] == "", r
        assert r["notes"] == "- Hand written", r

        # 7. 工作区版本低于最高标签：从最高标签起递增
        case("工作区版本低于最高标签")
        bare, work = make_fixture(os.path.join(tmp, "c7"), "0.1.0")
        git(["tag", "v0.4.0", "HEAD"], cwd=work)
        git(["push", "--quiet", "origin", "v0.4.0"], cwd=work)
        git(["commit", "--quiet", "--allow-empty", "-m", "feat: ✨ x [release]"], cwd=work)
        r = plan(work, git(["rev-parse", "HEAD"], cwd=work), ZERO, "1", push=False)
        assert r["version"] == "0.4.1", r

        # 8. 预发布 / 非 v 前缀标签不参与仲裁
        case("预发布与无关标签不占名")
        assert stable_tag_versions(["v1.0.0-rc.1", "sdk-v2.0.0", "v1.2.3", "refs/tags/v1.2.4^{}"]) == [(1, 2, 3), (1, 2, 4)]

        # 9. PATCH 满 9 进位 MINOR（0.4.9 → 0.5.0；MINOR 不自动越过 1.0.0）
        case("PATCH 满 9 进位 MINOR 且不自动跨主版本")
        assert choose_version((0, 0, 3), [(0, 0, 1), (0, 0, 2)]) == (0, 0, 3)
        assert choose_version((0, 4, 0), [(0, 4, 0)]) == (0, 4, 1)
        assert choose_version((0, 4, 8), [(0, 4, 8)]) == (0, 4, 9)
        assert choose_version((0, 4, 9), [(0, 4, 9)]) == (0, 5, 0)
        assert choose_version((0, 4, 0), [(0, 4, 9), (0, 5, 0)]) == (0, 5, 1)
        assert choose_version((0, 9, 9), [(0, 9, 9)]) == (0, 10, 0)

        # 10. [release:rc] 预发布规划、递增、防重跑与同提交转正
        case("[release:rc] 预发布递增、不改 main，且允许同提交转正发布正式版")
        bare, work = make_fixture(os.path.join(tmp, "c10"), "0.1.0")
        git(["tag", "v0.1.0", "HEAD"], cwd=work)
        git(["push", "--quiet", "origin", "v0.1.0"], cwd=work)
        _write(work, "CHANGELOG.md", CHANGELOG_TMPL.format(entries="- RC feature"))
        git(["commit", "--quiet", "-am", "feat: ✨ preview [release:rc]"], cwd=work)
        git(["push", "--quiet", "origin", "main"], cwd=work)
        head1 = git(["rev-parse", "HEAD"], cwd=work)
        r_rc1 = plan(work, head1, git(["rev-parse", "HEAD~1"], cwd=work), "101", today="2026-03-01")
        assert r_rc1["release"] == "true" and r_rc1["prerelease"] == "true", r_rc1
        assert r_rc1["version"] == "0.1.1-rc.1" and r_rc1["tag"] == "v0.1.1-rc.1", r_rc1
        assert r_rc1["prev_tag"] == "v0.1.0" and r_rc1["cleanup_ref"] == "ci/release-0.1.1-rc.1-101", r_rc1
        assert git(["rev-parse", "refs/heads/main"], cwd=bare) == head1
        git(["push", "--quiet", "origin", f"{r_rc1['sha']}:refs/tags/v0.1.1-rc.1"], cwd=work)

        # 同一提交重复 [release:rc] 必须拦截
        r_rc1_dup = plan(work, head1, ZERO, "102", mode="rc", push=False)
        assert r_rc1_dup["release"] == "false" and "already released" in r_rc1_dup["reason"], r_rc1_dup

        # 修复提交继续 [release:rc] → rc.2，prev_tag 指向 rc.1；extra_tags 含 rc.2 时跳到 rc.3
        git(["checkout", "--quiet", "main"], cwd=work)
        _write(work, "CHANGELOG.md", CHANGELOG_TMPL.format(entries="- RC feature\n- RC fix"))
        git(["commit", "--quiet", "-am", "fix: 🐛 rc fix [release:rc]"], cwd=work)
        head2 = git(["rev-parse", "HEAD"], cwd=work)
        r_rc2 = plan(work, head2, head1, "103", push=False, today="2026-03-02")
        assert r_rc2["version"] == "0.1.1-rc.2" and r_rc2["prev_tag"] == "v0.1.1-rc.1", r_rc2
        r_rc3 = plan(work, head2, head1, "104", extra_tags=["v0.1.1-rc.2"], push=False)
        assert r_rc3["version"] == "0.1.1-rc.3" and r_rc3["prev_tag"] == "v0.1.1-rc.2", r_rc3

        # 同一 head1 虽已发 rc.1，仍可通过 mode=stable 直接转正发布正式版 0.1.1
        r_stable = plan(work, head1, ZERO, "105", mode="stable", push=False, today="2026-03-03")
        assert r_stable["release"] == "true" and r_stable["prerelease"] == "false", r_stable
        assert r_stable["version"] == "0.1.1" and r_stable["prev_tag"] == "v0.1.0", r_stable

        # 11. 同时包含 [release] 与 [release:rc] 时报错
        case("同时包含 [release] 与 [release:rc] 时报错中止")
        try:
            detect_release_mode(["feat: a [release]", "fix: b [release:rc]"], "auto", False)
            raise AssertionError("冲突标记必须报错")
        except ReleaseError as e:
            assert "不能同时包含" in str(e), e
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    print("release_plan self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--repo-dir", default=".")
    ap.add_argument("--head", default="HEAD")
    ap.add_argument("--before", default="")
    ap.add_argument("--run-id", default=os.environ.get("GITHUB_RUN_ID", "0"))
    ap.add_argument("--github-repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    ap.add_argument("--mode", choices=("auto", "stable", "rc"), default="auto", help="发版模式：auto / stable / rc")
    ap.add_argument("--force", action="store_true", help="不要求 [release] 标记（workflow_dispatch 干跑）")
    ap.add_argument("--no-push", action="store_true")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    try:
        head = git(["rev-parse", a.head], cwd=a.repo_dir)
        result = plan(
            a.repo_dir,
            head,
            a.before or None,
            a.run_id,
            extra_tags=github_release_tags(a.github_repo),
            push=not a.no_push,
            force=a.force,
            mode=a.mode,
        )
    except ReleaseError as e:
        print(f"::error::release-plan: {e}")
        return 1
    print(f"release-plan: {result.get('reason')} {result.get('tag', '')}")
    write_output(**result)
    return 0


if __name__ == "__main__":
    sys.exit(main())
