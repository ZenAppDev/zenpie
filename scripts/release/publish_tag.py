#!/usr/bin/env python3
"""Stage 3 `publish-tag`：在发布瞬间推送带当前 UTC 时间戳的 annotated Git tag。

`release-plan` 在多平台构建前 16–25 分钟创建 `chore(release): bump to X.Y.Z` 提交。
若由 `gh release create --target "$SHA"` 隐式创建 lightweight tag，GitHub 会回退到提交时间，
使刚发布的 Release 在 `/tags` 与 API `created_at` 上立即显示「20 分钟前」。

本脚本在 `gh release create --verify-tag` 之前运行：
1. 校验 `TAG` 严格符合 `vMAJOR.MINOR.PATCH`，且 `SHA` 解析为真实提交；
2. 用 `git ls-remote --tags` 检查远端 `refs/tags/$TAG`：
   - 已存在（部分发布失败后的幂等重试）：拉取并剥离到提交 SHA，确认与 `$SHA` 一致后直接返回，不重推；
     若指向其他提交则抛出 `ReleaseError`；
   - 不存在：以 `github-actions[bot]` 和当前 UTC 墙钟时间创建 annotated tag（绝不复用提交时间）并推到远端。

`--self-test` 在临时裸仓里回归全部路径，不触网。
"""

from __future__ import annotations

import argparse
import datetime
import os
import re
import shutil
import sys
import tempfile
from typing import Optional

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from releaselib import ReleaseError, git  # noqa: E402

TAG_RE = re.compile(r"^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-rc\.([1-9]\d*))?$")
BOT_NAME = "github-actions[bot]"
BOT_EMAIL = "41898282+github-actions[bot]@users.noreply.github.com"


def validate_tag(tag: str) -> str:
    if not TAG_RE.fullmatch(tag):
        raise ReleaseError(f"标签 {tag!r} 不符合严格的 vMAJOR.MINOR.PATCH 或 vMAJOR.MINOR.PATCH-rc.N 格式")
    return tag


def resolve_commit(cwd: str, sha: str) -> str:
    sha = sha.strip()
    if not sha:
        raise ReleaseError("缺少目标提交 SHA")
    return git(["rev-parse", "--verify", f"{sha}^{{commit}}"], cwd=cwd)


def remote_tag_exists(cwd: str, remote: str, tag: str) -> bool:
    ref = f"refs/tags/{tag}"
    out = git(["ls-remote", "--tags", remote, ref], cwd=cwd)
    for line in out.splitlines():
        parts = line.split("\t", 1)
        if len(parts) == 2 and parts[1] == ref:
            return True
    return False


def publish_tag(
    cwd: str,
    tag: str,
    sha: str,
    title: Optional[str] = None,
    remote: str = "origin",
) -> dict:
    validate_tag(tag)
    target_sha = resolve_commit(cwd, sha)
    ref = f"refs/tags/{tag}"

    if remote_tag_exists(cwd, remote, tag):
        git(["fetch", "--quiet", "--no-tags", remote, f"+{ref}:{ref}"], cwd=cwd)
        existing_sha = git(["rev-list", "-n", "1", ref], cwd=cwd)
        if existing_sha != target_sha:
            raise ReleaseError(
                f"远端标签 {tag} 已指向 {existing_sha or '<非提交对象>'}，与预期提交 {target_sha} 不一致"
            )
        return {"status": "exists", "tag": tag, "sha": target_sha}

    message = (title or "").strip() or f"ZenPie {tag}"
    now_utc = f"{int(datetime.datetime.now(datetime.timezone.utc).timestamp())} +0000"
    git(
        [
            "-c", f"user.name={BOT_NAME}",
            "-c", f"user.email={BOT_EMAIL}",
            "-c", "tag.gpgSign=false",
            "tag", "-a", "-f", tag, target_sha, "-m", message,
        ],
        cwd=cwd,
        env={
            "GIT_COMMITTER_NAME": BOT_NAME,
            "GIT_COMMITTER_EMAIL": BOT_EMAIL,
            "GIT_COMMITTER_DATE": now_utc,
        },
    )
    git(["push", "--quiet", remote, f"{ref}:{ref}"], cwd=cwd)
    return {"status": "created", "tag": tag, "sha": target_sha}


# ---------------------------------------------------------------- 自测

def self_test() -> None:
    from release_plan import ZERO, already_released, make_fixture, plan, remote_tags  # noqa: PLC0415

    def case(name: str):
        print(f"  · {name}")

    tmp = tempfile.mkdtemp(prefix="zenpie-publish-tag-")
    try:
        # 1. 首次推送：创建真正的 annotated tag，指向目标提交且 tagger 时间严格晚于回溯提交时间
        case("首次推送创建 annotated tag，tagger 时间采用当前 UTC 墙钟")
        bare, work = make_fixture(os.path.join(tmp, "c1"), "0.1.0")
        backdated = "2020-01-01T00:00:00Z"
        git(
            ["commit", "--quiet", "--allow-empty", "-m", "chore(release): bump to 0.1.0"],
            cwd=work,
            env={"GIT_AUTHOR_DATE": backdated, "GIT_COMMITTER_DATE": backdated},
        )
        sha = git(["rev-parse", "HEAD"], cwd=work)
        commit_ts = int(git(["show", "-s", "--format=%ct", sha], cwd=work))
        assert commit_ts == 1577836800, commit_ts

        before_ts = int(datetime.datetime.now(datetime.timezone.utc).timestamp())
        res = publish_tag(work, "v0.1.0", sha, title="ZenPie v0.1.0")
        assert res == {"status": "created", "tag": "v0.1.0", "sha": sha}, res
        assert git(["cat-file", "-t", "refs/tags/v0.1.0"], cwd=bare) == "tag"
        assert git(["rev-list", "-n", "1", "refs/tags/v0.1.0"], cwd=bare) == sha
        tag_body = git(["cat-file", "-p", "refs/tags/v0.1.0"], cwd=bare)
        assert f"tagger {BOT_NAME} <{BOT_EMAIL}>" in tag_body, tag_body
        assert "+0000" in tag_body, tag_body
        assert git(["for-each-ref", "--format=%(contents:subject)", "refs/tags/v0.1.0"], cwd=bare) == "ZenPie v0.1.0"
        tagger_ts = int(git(["for-each-ref", "--format=%(taggerdate:unix)", "refs/tags/v0.1.0"], cwd=bare))
        assert tagger_ts > commit_ts, (tagger_ts, commit_ts)
        assert tagger_ts >= before_ts - 1, (tagger_ts, before_ts)

        # 2. 同 (tag, sha) 重跑：幂等成功且不改写远端标签对象
        case("同 (tag, sha) 重跑幂等成功，不重推")
        tag_oid = git(["rev-parse", "refs/tags/v0.1.0"], cwd=bare)
        git(["tag", "-d", "v0.1.0"], cwd=work)
        res2 = publish_tag(work, "v0.1.0", sha, title="ZenPie v0.1.0")
        assert res2 == {"status": "exists", "tag": "v0.1.0", "sha": sha}, res2
        assert git(["rev-parse", "refs/tags/v0.1.0"], cwd=bare) == tag_oid

        # 3. 同 tag 指向不同提交：报错中止且远端标签不动
        case("同 tag 指向不同提交时抛出 ReleaseError")
        git(["commit", "--quiet", "--allow-empty", "-m", "feat: ✨ another commit"], cwd=work)
        other_sha = git(["rev-parse", "HEAD"], cwd=work)
        assert other_sha != sha
        try:
            publish_tag(work, "v0.1.0", other_sha)
            raise AssertionError("冲突提交必须失败")
        except ReleaseError as e:
            assert sha in str(e) and other_sha in str(e), e
        assert git(["rev-parse", "refs/tags/v0.1.0"], cwd=bare) == tag_oid

        # 4. 合法 -rc.N 标签通过；非法 tag / 非提交 SHA 被拦截
        case("支持 vX.Y.Z-rc.N 标签，同时拦截其他非法标签与非提交 SHA")
        res_rc = publish_tag(work, "v0.1.0-rc.1", sha, title="ZenPie v0.1.0-rc.1")
        assert res_rc == {"status": "created", "tag": "v0.1.0-rc.1", "sha": sha}, res_rc
        assert git(["rev-list", "-n", "1", "refs/tags/v0.1.0-rc.1"], cwd=bare) == sha
        for bad_tag in (
            "0.1.0",
            "0.1.0-rc.1",
            "v01.0.0",
            "v0.1.0-rc.0",
            "v0.1.0-rc.01",
            "v0.1.0-alpha.1",
            "v0.1.0-beta.1",
            "v0.1.0\n",
            "release-1",
        ):
            try:
                publish_tag(work, bad_tag, sha)
                raise AssertionError(f"非法标签 {bad_tag!r} 必须失败")
            except ReleaseError:
                pass
        blob_sha = git(["rev-parse", "HEAD:src.txt"], cwd=work)
        for bad_sha in ("", "0" * 40, blob_sha):
            try:
                publish_tag(work, "v0.2.0", bad_sha)
                raise AssertionError(f"非法 SHA {bad_sha!r} 必须失败")
            except ReleaseError:
                pass

        # 5. 与 release_plan.py 联动：remote_tags 与 already_released 正确剥离并拦截重复发版
        case("release_plan.remote_tags 与 already_released 正确识别 annotated tag")
        bare2, work2 = make_fixture(os.path.join(tmp, "c2"), "0.1.0")
        head = git(["rev-parse", "HEAD"], cwd=work2)
        planned = plan(work2, head, ZERO, "99", today="2026-01-02")
        assert planned["release"] == "true" and planned["tag"] == "v0.1.0", planned
        publish_tag(work2, planned["tag"], planned["sha"])
        assert git(["cat-file", "-t", "refs/tags/v0.1.0"], cwd=bare2) == "tag"
        assert git(["rev-parse", "refs/tags/v0.1.0"], cwd=bare2) != planned["sha"]

        tags = remote_tags("origin", work2)
        assert tags.get("v0.1.0") == planned["sha"], tags
        reason = already_released(head, tags, work2)
        assert reason and "already released" in reason and "v0.1.0" in reason, reason
        dup = plan(work2, head, ZERO, "100", today="2026-01-02")
        assert dup["release"] == "false" and "already released" in dup["reason"], dup
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    print("publish_tag self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--repo-dir", default=".")
    ap.add_argument("--tag")
    ap.add_argument("--sha")
    ap.add_argument("--title", default=None)
    ap.add_argument("--remote", default="origin")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not a.tag or not a.sha:
        ap.error("需要 --tag 与 --sha")
    try:
        res = publish_tag(a.repo_dir, a.tag, a.sha, title=a.title, remote=a.remote)
    except ReleaseError as e:
        print(f"::error::publish-tag: {e}")
        return 1
    print(f"publish-tag: {res['status']} {res['tag']} -> {res['sha']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
