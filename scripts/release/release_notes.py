#!/usr/bin/env python3
"""三段式 Release 正文（docs/architecture/04-cicd-ota.md 的「正式版与预发布怎么触发」一节）。

1. 人工变更摘要（置顶）：CHANGELOG.md 的该版本区段，绝不用 commit 主题覆盖；
   正式版强制非空，`-rc.N` 预发布为空时跳过本段，直接由下一段承接；
2. `## What's Changed`：`POST /repos/{repo}/releases/generate-notes`；不可用时降级为 `compare` 接口的提交列表；
3. `## Fixed issues` + `**Full Changelog**`：GraphQL `closingIssuesReferences` 与提交信息里的
   `Closes / Fixes / Resolves #N`（过滤跨仓引用、按 URL 去重）。

`--self-test` 用假的 GitHub 客户端回归全部降级分支，不触网。
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.request
from typing import Callable, Dict, List, Optional

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from releaselib import ReleaseError, changelog_section, has_real_entries, parse_release_version  # noqa: E402

CLOSING_RE = re.compile(
    r"\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+"
    r"(?:(?P<owner>[A-Za-z0-9_.-]+)/(?P<name>[A-Za-z0-9_.-]+))?#(?P<num>\d+)",
    flags=re.I,
)

Api = Callable[[str, str, Optional[dict]], dict]


def github_api(token: str) -> Api:
    def call(method: str, path: str, body: Optional[dict]) -> dict:
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(
            f"https://api.github.com{path}",
            data=data,
            method=method,
            headers={
                "Authorization": f"Bearer {token}",
                "Accept": "application/vnd.github+json",
                "Content-Type": "application/json",
            },
        )
        with urllib.request.urlopen(req, timeout=30) as resp:  # noqa: S310 - 固定 api.github.com
            return json.load(resp)

    return call


def closing_refs(message: str, repo: str) -> List[int]:
    """提交信息里的关闭关键字；跨仓引用（owner/name#N 且不是本仓）一律过滤。"""
    out = []
    for m in CLOSING_RE.finditer(message):
        if m.group("owner") and f"{m.group('owner')}/{m.group('name')}".lower() != repo.lower():
            continue
        out.append(int(m.group("num")))
    return out


def whats_changed(api: Api, repo: str, tag: str, prev_tag: str, sha: str) -> tuple:
    """返回 (markdown, commits)；generate-notes 不可用时降级到 compare。"""
    commits: List[dict] = []
    if prev_tag:
        try:
            commits = api("GET", f"/repos/{repo}/compare/{prev_tag}...{sha}", None).get("commits", [])
        except (urllib.error.URLError, OSError, ValueError):
            commits = []
    try:
        body = {"tag_name": tag, "target_commitish": sha}
        if prev_tag:
            body["previous_tag_name"] = prev_tag
        notes = api("POST", f"/repos/{repo}/releases/generate-notes", body).get("body", "")
        # generate-notes 自带 Full Changelog 行，这里统一由第 3 段生成
        notes = "\n".join(l for l in notes.splitlines() if not l.startswith("**Full Changelog**")).strip()
        if notes:
            return notes, commits
    except (urllib.error.URLError, OSError, ValueError):
        pass
    lines = ["## What's Changed", ""]
    for c in commits:
        subject = c.get("commit", {}).get("message", "").splitlines()[0] if c.get("commit") else ""
        if subject.startswith("chore(release): bump to"):
            continue
        lines.append(f"- {subject} ({c.get('sha', '')[:7]})")
    if len(lines) == 2:
        lines.append("- 首个版本" if not prev_tag else "- 无合并记录")
    return "\n".join(lines), commits


def fixed_issues(api: Api, repo: str, commits: List[dict]) -> List[str]:
    owner, name = repo.split("/", 1)
    urls: Dict[str, str] = {}
    for c in commits:
        msg = c.get("commit", {}).get("message", "")
        for n in closing_refs(msg, repo):
            urls.setdefault(f"https://github.com/{repo}/issues/{n}", f"#{n}")
        for pr in re.findall(r"\(#(\d+)\)", msg.splitlines()[0] if msg else ""):
            q = (
                "query($o:String!,$n:String!,$p:Int!){repository(owner:$o,name:$n){pullRequest(number:$p)"
                "{closingIssuesReferences(first:50){nodes{number url title repository{nameWithOwner}}}}}}"
            )
            try:
                data = api("POST", "/graphql", {"query": q, "variables": {"o": owner, "n": name, "p": int(pr)}})
                nodes = data["data"]["repository"]["pullRequest"]["closingIssuesReferences"]["nodes"]
            except (urllib.error.URLError, OSError, ValueError, KeyError, TypeError):
                nodes = []
            for node in nodes:
                if node.get("repository", {}).get("nameWithOwner", repo).lower() != repo.lower():
                    continue
                urls[node["url"]] = f"#{node['number']} {node.get('title', '')}".strip()
    return [f"- [{label}]({url})" for url, label in urls.items()]


def compose(changelog: str, version: str, repo: str, tag: str, prev_tag: str, sha: str, api: Api) -> str:
    _, rc = parse_release_version(version)
    is_prerelease = rc is not None
    summary = changelog_section(changelog, version)
    has_summary = has_real_entries(summary)
    if not has_summary and not is_prerelease:
        raise ReleaseError(f"CHANGELOG.md 缺少 {version} 的真实条目")
    changed, commits = whats_changed(api, repo, tag, prev_tag, sha)
    parts = [summary.strip(), changed.strip()] if has_summary else [changed.strip()]
    issues = fixed_issues(api, repo, commits)
    if issues:
        parts.append("## Fixed issues\n\n" + "\n".join(issues))
    if prev_tag:
        parts.append(f"**Full Changelog**: https://github.com/{repo}/compare/{prev_tag}...{tag}")
    else:
        parts.append(f"**Full Changelog**: https://github.com/{repo}/commits/{tag}")
    return "\n\n".join(parts) + "\n"


def self_test() -> None:
    repo = "ZenAppDev/zenpie"
    changelog = "# Changelog\n\n## [Unreleased]\n\n## [0.1.0] - 2026-01-01\n\n### Added\n\n- Gateway\n"
    commits = [
        {"sha": "a" * 40, "commit": {"message": "feat: ✨ gateway (#13)\n\nCloses #4, fixes other/repo#9"}},
        {"sha": "b" * 40, "commit": {"message": "fix: 🐛 x\n\nResolves ZenAppDev/zenpie#5\nfixes #4"}},
        {"sha": "c" * 40, "commit": {"message": "chore(release): bump to 0.1.0"}},
    ]

    def ok_api(method: str, path: str, body: Optional[dict]) -> dict:
        if path.endswith("/compare/v0.0.9...deadbeef"):
            return {"commits": commits}
        if path.endswith("/generate-notes"):
            return {"body": "## What's Changed\n* gateway by @a in #13\n\n**Full Changelog**: x"}
        if path == "/graphql":
            return {"data": {"repository": {"pullRequest": {"closingIssuesReferences": {"nodes": [
                {"number": 7, "url": f"https://github.com/{repo}/issues/7", "title": "Bug", "repository": {"nameWithOwner": repo}},
                {"number": 8, "url": "https://github.com/x/y/issues/8", "title": "Other", "repository": {"nameWithOwner": "x/y"}},
            ]}}}}}
        raise AssertionError(path)

    def down_api(method: str, path: str, body: Optional[dict]) -> dict:
        if "/compare/" in path:
            return {"commits": commits}
        raise urllib.error.URLError("offline")

    print("  · 三段式：CHANGELOG 置顶 + generate-notes + 关闭议题")
    notes = compose(changelog, "0.1.0", repo, "v0.1.0", "v0.0.9", "deadbeef", ok_api)
    assert notes.startswith("### Added\n\n- Gateway"), notes
    assert "* gateway by @a in #13" in notes and notes.count("**Full Changelog**") == 1, notes
    assert "[#4](https://github.com/ZenAppDev/zenpie/issues/4)" in notes, notes
    assert "issues/5" in notes and "issues/7" in notes, notes
    assert "other/repo" not in notes and "x/y" not in notes, "跨仓引用必须过滤"
    assert notes.count("issues/4)") == 1, "按 URL 去重"

    print("  · generate-notes 不可用时降级为 compare 提交列表")
    notes = compose(changelog, "0.1.0", repo, "v0.1.0", "v0.0.9", "deadbeef", down_api)
    assert "## What's Changed\n\n- feat: ✨ gateway (#13) (aaaaaaa)" in notes, notes
    assert "bump to 0.1.0" not in notes

    print("  · 首个版本无 prev_tag")
    notes = compose(changelog, "0.1.0", repo, "v0.1.0", "", "deadbeef", down_api)
    assert "commits/v0.1.0" in notes and "- 首个版本" in notes, notes

    print("  · 正式版空 CHANGELOG 区段拒绝组装")
    try:
        compose("## [0.1.0]\n\n<!-- x -->\n", "0.1.0", repo, "v0.1.0", "", "d", ok_api)
        raise AssertionError("必须失败")
    except ReleaseError:
        pass

    print("  · 预发布版无 CHANGELOG 条目时跳过摘要直接用 What's Changed")
    rc_notes = compose("# Changelog\n\n## [Unreleased]\n", "0.1.0-rc.1", repo, "v0.1.0-rc.1", "v0.0.9", "deadbeef", ok_api)
    assert rc_notes.startswith("## What's Changed\n* gateway by @a in #13"), rc_notes
    assert "[#4](https://github.com/ZenAppDev/zenpie/issues/4)" in rc_notes, rc_notes
    assert "**Full Changelog**: https://github.com/ZenAppDev/zenpie/compare/v0.0.9...v0.1.0-rc.1" in rc_notes, rc_notes

    print("  · 预发布版有 CHANGELOG 条目时照旧置顶展示")
    rc_with_summary = "# Changelog\n\n## [Unreleased]\n\n## [0.1.0-rc.1] - 2026-01-01\n\n- RC note\n"
    rc_notes2 = compose(rc_with_summary, "0.1.0-rc.1", repo, "v0.1.0-rc.1", "v0.0.9", "deadbeef", ok_api)
    assert rc_notes2.startswith("- RC note\n\n## What's Changed"), rc_notes2
    print("release_notes self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    ap.add_argument("--changelog", default="CHANGELOG.md")
    ap.add_argument("--version")
    ap.add_argument("--tag")
    ap.add_argument("--prev-tag", default="")
    ap.add_argument("--sha")
    ap.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", "ZenAppDev/zenpie"))
    ap.add_argument("--out", default="release-notes.md")
    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    try:
        _, rc = parse_release_version(a.version or "")
        try:
            with open(a.changelog, encoding="utf-8") as f:
                text = f.read()
        except FileNotFoundError:
            if rc is not None:
                text = ""
            else:
                raise ReleaseError(f"缺少 {a.changelog}") from None
        notes = compose(text, a.version, a.repo, a.tag, a.prev_tag, a.sha, github_api(token))
    except ReleaseError as e:
        print(f"::error::release-notes: {e}")
        return 1
    with open(a.out, "w", encoding="utf-8") as f:
        f.write(notes)
    print(notes)
    return 0


if __name__ == "__main__":
    sys.exit(main())
