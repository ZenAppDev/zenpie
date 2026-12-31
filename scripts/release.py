from __future__ import annotations

import argparse, base64, binascii, contextlib, datetime, gzip, hashlib, http.server, io, json, os, plistlib, re, secrets, shutil, subprocess, sys, tarfile, tempfile, threading, time, urllib.error, urllib.parse, urllib.request, zipfile
from pathlib import Path
from typing import Callable, Dict, Iterable, List, Mapping, Optional, Sequence, Set, Tuple

ROOT = Path(__file__).resolve().parent.parent
REPO_URL = "https://github.com/ZenAppDev/zenpie"
OFFICIAL_REPO = "ZenAppDev/zenpie"
DEFAULT_IMAGE = "ghcr.io/zenappdev/zenpie"
MAC_TARGET = "aarch64-apple-darwin"
WINDOWS_LOGO = "data:image/svg+xml;base64," + base64.b64encode(
    b'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="#fff"><path d="M0 0h11.4v11.4H0zm12.6 0H24v11.4H12.6zM0 12.6h11.4V24H0zm12.6 0H24V24H12.6z"/></svg>'
).decode("ascii")
FAMILY_BINARIES: Mapping[str, str] = {
    "zenpie-gateway": "zenpie",
    "zenpie-gui": "zenpie-gui",
}
ALL_MODULES: Tuple[str, ...] = ("gateway", "desktop", "docker")
MODULE_PATHS: Mapping[str, Tuple[str, ...]] = {
    "gateway": (
        "crates/gateway/",
        "crates/shared/zenpie-abi/",
        "crates/shared/zenpie-api/",
        "crates/shared/zenpie-decl/",
        "crates/shared/zenpie-x/",
        "scripts/build/",
        "assets/brand/icons/",
        "Cargo.toml",
        "Cargo.lock",
        "scripts/release.py",
        ".github/workflows/gateway.yml",
    ),
    "desktop": (
        "apps/desktop-ui/",
        "crates/gui/",
        "crates/shared/zenpie-abi/",
        "crates/shared/zenpie-api/",
        "crates/shared/zenpie-client/",
        "crates/shared/zenpie-decl/",
        "crates/shared/zenpie-x/",
        "scripts/build/",
        "assets/",
        "Cargo.toml",
        "Cargo.lock",
        "scripts/release.py",
        ".github/workflows/desktop.yml",
        ".github/workflows/desktop-native.yml",
    ),
    "docker": (
        "Dockerfile",
        ".github/workflows/docker.yml",
    ),
}
WINDOWS_TARGETS = {
    "x86_64-pc-windows-msvc": "x64",
    "aarch64-pc-windows-msvc": "arm64",
}
LINUX_DESKTOP_TARGETS = {
    "x86_64-unknown-linux-gnu": ("amd64", "x86_64"),
    "aarch64-unknown-linux-gnu": ("arm64", "aarch64"),
}
TARGETS = {
    "aarch64-apple-darwin": "tar.gz",
    "x86_64-pc-windows-msvc": "zip",
    "aarch64-pc-windows-msvc": "zip",
    "x86_64-unknown-linux-musl": "tar.gz",
    "aarch64-unknown-linux-musl": "tar.gz",
    "x86_64-unknown-linux-gnu": "tar.gz",
    "aarch64-unknown-linux-gnu": "tar.gz",
}
PLATFORMS: Mapping[str, Tuple[Tuple[str, str], ...]] = {
    "macos": (
        ("zenpie-gateway", "aarch64-apple-darwin"),
        ("zenpie-gui", "aarch64-apple-darwin"),
    ),
    "windows-x64": (
        ("zenpie-gateway", "x86_64-pc-windows-msvc"),
        ("zenpie-gui", "x86_64-pc-windows-msvc"),
    ),
    "windows-arm64": (
        ("zenpie-gateway", "aarch64-pc-windows-msvc"),
        ("zenpie-gui", "aarch64-pc-windows-msvc"),
    ),
    "linux-x64": (
        ("zenpie-gateway", "x86_64-unknown-linux-musl"),
        ("zenpie-gui", "x86_64-unknown-linux-gnu"),
    ),
    "linux-arm64": (
        ("zenpie-gateway", "aarch64-unknown-linux-musl"),
        ("zenpie-gui", "aarch64-unknown-linux-gnu"),
    ),
}
PLATFORM_WINDOWS_TARGET = {
    "windows-x64": "x86_64-pc-windows-msvc",
    "windows-arm64": "aarch64-pc-windows-msvc",
}
PLATFORM_LINUX_DESKTOP_TARGET = {
    "linux-x64": "x86_64-unknown-linux-gnu",
    "linux-arm64": "aarch64-unknown-linux-gnu",
}
BOT_NAME = "github-actions[bot]"
BOT_EMAIL = "41898282+github-actions[bot]@users.noreply.github.com"
VERSION_FILES = ("Cargo.toml", "Cargo.lock", "CHANGELOG.md")
ZERO = "0" * 40
SEMVER_STABLE_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
SEMVER_RC_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-rc\.([1-9]\d*)$")
SEMVER_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-rc\.([1-9]\d*))?$")
TAG_RE = re.compile(r"^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-rc\.([1-9]\d*))?$")
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$")
BUMP_RE = re.compile(r"^chore\(release\): bump to (\d+\.\d+\.\d+(?:-rc\.[1-9]\d*)?)$")
HEADING_RE = re.compile(r"^## \[([^\]]+)\]")
CLOSING_RE = re.compile(r"\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+(?:(?P<owner>[A-Za-z0-9_.-]+)/(?P<name>[A-Za-z0-9_.-]+))?#(?P<num>\d+)", re.I)
IDENTITY_RE = re.compile(r'^\s*\d+\)\s+([0-9A-Fa-f]{40})\s+"([^"]+)"\s*$')
PLACEHOLDERS = {"-", "- none", "- n/a", "- tbd", "- todo", "无", "- 无", "tbd", "todo"}
PROT_MARKERS = ("protected branch", "GH006", "GH013", "rule violations", "Changes must be made through a pull request")
NON_FF_MARKERS = ("non-fast-forward", "fetch first", "[rejected]", "stale info")
REQ_SECRETS = ("APPLE_CERTIFICATE", "APPLE_CERTIFICATE_PASSWORD", "APPLE_ID", "APPLE_TEAM_ID", "APPLE_APP_SPECIFIC_PASSWORD")
NOTARY_SECRETS = ("APPLE_ID", "APPLE_TEAM_ID", "APPLE_APP_SPECIFIC_PASSWORD")
KC_PREFIX = "zenpie-apple-sign-"
DMG_BG = "ZenPie.app/Contents/Resources/installer-background.tiff"
APPLE_TSA_URL = "http://timestamp.apple.com/ts01"
Version = Tuple[int, int, int]
Api = Callable[[str, str, Optional[dict]], dict]


class ReleaseError(Exception):
    pass


def run_cmd(cmd: Sequence[str], *, check: bool = True, cwd: Optional[str] = None, env: Optional[dict] = None) -> subprocess.CompletedProcess:
    proc = subprocess.run(list(cmd), cwd=cwd, env=env, capture_output=True, text=True)
    if check and proc.returncode != 0:
        raise ReleaseError(f"command failed ({proc.returncode}): {' '.join(cmd[:2])}\n{(proc.stderr or proc.stdout or '').strip()}")
    return proc


def git(args: Sequence[str], cwd: Optional[str] = None, check: bool = True, env: Optional[dict] = None) -> str:
    full_env = {**os.environ, "GIT_TERMINAL_PROMPT": "0", **(env or {})}
    return run_cmd(["git", *args], cwd=cwd, env=full_env, check=check).stdout.strip()


def is_ancestor(a: str, b: str, cwd: Optional[str] = None) -> bool:
    return subprocess.run(["git", "merge-base", "--is-ancestor", a, b], cwd=cwd).returncode == 0


def write_output(**kv: str) -> None:
    lines = [f"{k}<<__ZENPIE_EOF__\n{v}\n__ZENPIE_EOF__" if "\n" in str(v) else f"{k}={v}" for k, v in kv.items()]
    text = "\n".join(lines) + "\n"
    if path := os.environ.get("GITHUB_OUTPUT"):
        with open(path, "a", encoding="utf-8") as f:
            f.write(text)
    else:
        print(text, end="")


def parse_ver(text: str) -> Version:
    m = SEMVER_STABLE_RE.match(text.strip())
    if not m:
        raise ReleaseError(f"invalid version: {text!r}")
    return int(m[1]), int(m[2]), int(m[3])


def parse_rel_ver(text: str) -> Tuple[Version, Optional[int]]:
    m = SEMVER_RE.match(text.strip())
    if not m:
        raise ReleaseError(f"invalid release version: {text!r}")
    return (int(m[1]), int(m[2]), int(m[3])), (int(m[4]) if m[4] else None)


def fmt_ver(v: Version, rc: Optional[int] = None) -> str:
    base = f"{v[0]}.{v[1]}.{v[2]}"
    return f"{base}-rc.{rc}" if rc is not None else base


def norm_tag(raw: str) -> str:
    return raw.strip().removeprefix("refs/tags/").removesuffix("^{}")


def stable_versions(tags: Iterable[str]) -> List[Version]:
    return sorted({parse_ver(t[1:]) for r in tags if (t := norm_tag(r)).startswith("v") and SEMVER_STABLE_RE.match(t[1:])})


def choose_rc(base: Version, tags: Iterable[str]) -> Tuple[int, Optional[int]]:
    found = [int(m[4]) for r in tags if (t := norm_tag(r)).startswith("v") and (m := SEMVER_RC_RE.match(t[1:])) and (int(m[1]), int(m[2]), int(m[3])) == base]
    return (max(found) + 1, max(found)) if found else (1, None)


def choose_version(ws: Version, occupied: Iterable[Version]) -> Version:
    occ = set(occupied)
    hi = max(occ) if occ else None
    if ws not in occ and (hi is None or ws > hi):
        return ws
    cur = max(ws, hi) if hi is not None else ws
    while cur in occ or (hi is not None and cur <= hi):
        cur = (cur[0], cur[1] + 1, 0) if cur[2] >= 9 else (cur[0], cur[1], cur[2] + 1)
    return cur


def changelog_section(text: str, name: str) -> Optional[str]:
    lines, start = text.splitlines(), None
    for i, line in enumerate(lines):
        m = HEADING_RE.match(line)
        if m and start is None and m[1] == name:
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


def has_real_entries(section: Optional[str]) -> bool:
    if not section:
        return False
    for line in re.sub(r"<!--.*?-->", "", section, flags=re.S).splitlines():
        s = line.strip()
        if s and not s.startswith(("#", "**Full Changelog**")) and not re.match(r"^\[[^\]]+\]:\s", s) and s.lower() not in PLACEHOLDERS:
            return True
    return False


def promote_changelog(text: str, ver: str, date: str, prev: Optional[str], allow_empty: bool = False) -> str:
    if changelog_section(text, ver) is None:
        if changelog_section(text, "Unreleased") is None:
            if allow_empty:
                return text
            raise ReleaseError("CHANGELOG.md missing ## [Unreleased]")
        text = re.sub(r"^## \[Unreleased\][^\n]*$", f"## [Unreleased]\n\n## [{ver}] - {date}", text, count=1, flags=re.M)
    if not has_real_entries(changelog_section(text, ver)):
        if allow_empty:
            return text
        raise ReleaseError(f"CHANGELOG.md section {ver} has no real entries")
    unrel = f"[Unreleased]: {REPO_URL}/compare/v{ver}...HEAD"
    this = f"[{ver}]: {REPO_URL}/compare/v{prev}...v{ver}" if prev else f"[{ver}]: {REPO_URL}/releases/tag/v{ver}"
    lines = [l for l in text.rstrip("\n").splitlines() if not l.startswith(("[Unreleased]: ", f"[{ver}]: "))]
    pos = next((i for i, l in enumerate(lines) if re.match(r"^\[[^\]]+\]:\s", l)), len(lines))
    while pos > 0 and not lines[pos - 1].strip():
        pos -= 1
    return "\n".join(lines[:pos] + ["", unrel, this] + [l for l in lines[pos:] if l.strip()]) + "\n"


def workspace_version(toml: str) -> str:
    sec = re.search(r"^\[workspace\.package\]\s*$(.*?)(?=^\[)", toml, flags=re.M | re.S)
    m = sec and re.search(r'^version\s*=\s*"([^"]+)"', sec[1], flags=re.M)
    if not m:
        raise ReleaseError("Cargo.toml missing [workspace.package] version")
    return m[1]


def rewrite_cargo_toml(text: str, new: str) -> str:
    out, sec = [], ""
    for line in text.splitlines(keepends=True):
        if m := re.match(r"^\[([^\]]+)\]\s*$", line):
            sec = m[1]
        elif sec == "workspace.package" and re.match(r'^version\s*=\s*"', line):
            line = re.sub(r'"[^"]+"', f'"{new}"', line, count=1)
        elif sec == "workspace.dependencies" and "path =" in line and re.search(r'version\s*=\s*"[^"]+"', line):
            line = re.sub(r'version\s*=\s*"[^"]+"', f'version = "{new}"', line, count=1)
        out.append(line)
    res = "".join(out)
    if workspace_version(res) != new:
        raise ReleaseError(f"failed to rewrite Cargo.toml to {new}")
    return res


def rewrite_cargo_lock(text: str, new: str) -> str:
    return "".join(
        re.sub(r'(?m)^version = "[^"]+"', f'version = "{new}"', b, count=1)
        if b.startswith("[[package]]") and not re.search(r"(?m)^source\s*=", b) else b
        for b in re.split(r"(?m)^(?=\[\[package\]\]\s*$)", text)
    )


def github_api(token: str) -> Api:
    def call(method: str, path: str, body: Optional[dict]) -> dict:
        req = urllib.request.Request(
            f"https://api.github.com{path}",
            data=json.dumps(body).encode() if body is not None else None,
            method=method,
            headers={"Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json", "Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req, timeout=30) as resp:
            return json.load(resp)
    return call


def remote_tags(remote: str, cwd: str) -> dict:
    tags: dict = {}
    for line in git(["ls-remote", "--tags", remote, "refs/tags/v*"], cwd=cwd).splitlines():
        sha, ref = line.split("\t", 1)
        name = ref.removeprefix("refs/tags/")
        if name.endswith("^{}"):
            tags[name[:-3]] = sha
        else:
            tags.setdefault(name, sha)
    return tags


def github_releases(repo: str) -> List[dict]:
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not token or not repo:
        return []
    api, releases = github_api(token), []
    for page in range(1, 11):
        batch = api("GET", f"/repos/{repo}/releases?per_page=100&page={page}", None)
        if not isinstance(batch, list):
            break
        releases.extend(batch)
        if len(batch) < 100:
            break
    return releases


def github_release_tags(repo: str, releases: Optional[Sequence[dict]] = None) -> List[str]:
    items = releases if releases is not None else github_releases(repo)
    return [t for r in items if (t := r.get("tag_name", ""))]


def release_version_key(tag: str) -> Optional[Tuple[int, int, int, int, int]]:
    t = norm_tag(tag)
    if not t.startswith("v"):
        return None
    m = SEMVER_RE.match(t[1:])
    if not m:
        return None
    return (int(m[1]), int(m[2]), int(m[3]), 0 if m[4] else 1, int(m[4]) if m[4] else 0)


def release_modules(rel: Mapping[str, object]) -> Set[str]:
    mods: Set[str] = set()
    assets = rel.get("assets") or []
    names = [str(a.get("name", "")) for a in assets if isinstance(a, Mapping)]
    if any(n.startswith(("zenpie-gateway-", "zenpie-v")) for n in names):
        mods.add("gateway")
    if any(n.startswith(("zenpie-gui-", "zenpie-desktop-")) for n in names):
        mods.add("desktop")
    body = str(rel.get("body") or "")
    if "gateway" in mods or "ghcr.io/" in body or "| Docker |" in body:
        mods.add("docker")
    return mods


def latest_module_tag(module: str, releases: Sequence[dict], git_tags: Mapping[str, str], *, prerelease: bool) -> Optional[str]:
    candidates: List[Tuple[Tuple[int, int, int, int, int], str]] = []
    for rel in releases:
        if rel.get("draft"):
            continue
        tag = str(rel.get("tag_name") or "")
        if tag not in git_tags:
            continue
        key = release_version_key(tag)
        if key is None:
            continue
        is_pre = bool(rel.get("prerelease")) or key[3] == 0
        if not prerelease and is_pre:
            continue
        if module in release_modules(rel):
            candidates.append((key, tag))
    if candidates:
        return max(candidates)[1]
    if releases:
        return None
    fallback = [
        (key, tag)
        for tag in git_tags
        if (key := release_version_key(tag)) is not None and (prerelease or key[3] == 1)
    ]
    return max(fallback)[1] if fallback else None


def changed_files_since(cwd: str, base_tag: Optional[str], head: str) -> Optional[Set[str]]:
    if not base_tag:
        return None
    if run_cmd(["git", "rev-parse", "--verify", f"refs/tags/{base_tag}^{{commit}}"], cwd=cwd, check=False).returncode != 0:
        return None
    out = git(
        [
            "log",
            "--no-merges",
            "--invert-grep",
            "--grep=^chore(release): bump to ",
            "--name-only",
            "--pretty=format:",
            f"{base_tag}..{head}",
        ],
        cwd=cwd,
    )
    return {line.strip() for line in out.splitlines() if line.strip()}


def path_matches(files: Iterable[str], patterns: Sequence[str]) -> bool:
    for f in files:
        for pat in patterns:
            if pat.endswith("/") and f.startswith(pat):
                return True
            if f == pat:
                return True
    return False


def parse_modules_arg(raw: str) -> List[str]:
    spec = (raw or "").strip().lower()
    if not spec:
        raise ReleaseError("at least one release module is required")
    if spec == "all":
        return list(ALL_MODULES)
    chosen: Set[str] = set()
    for item in spec.split(","):
        mod = item.strip()
        if not mod:
            continue
        if mod not in ALL_MODULES:
            raise ReleaseError(f"unknown release module: {mod!r}")
        chosen.add(mod)
    if not chosen:
        raise ReleaseError("at least one release module is required")
    return [m for m in ALL_MODULES if m in chosen]


def resolve_modules(spec: str, cwd: str, head: str, releases: Sequence[dict], git_tags: Mapping[str, str], *, prerelease: bool) -> List[str]:
    mode = (spec or "auto").strip().lower()
    if mode != "auto":
        return parse_modules_arg(mode)
    gw_base = latest_module_tag("gateway", releases, git_tags, prerelease=prerelease)
    gui_base = latest_module_tag("desktop", releases, git_tags, prerelease=prerelease)
    dk_base = latest_module_tag("docker", releases, git_tags, prerelease=prerelease)
    gw_files = changed_files_since(cwd, gw_base, head)
    gui_files = changed_files_since(cwd, gui_base, head)
    dk_files = changed_files_since(cwd, dk_base, head)
    gw = gw_files is None or path_matches(gw_files, MODULE_PATHS["gateway"])
    gui = gui_files is None or path_matches(gui_files, MODULE_PATHS["desktop"])
    dk_changed = dk_files is None or path_matches(dk_files, MODULE_PATHS["docker"])
    if dk_changed:
        gw = True
    dk = gw or dk_changed
    selected: List[str] = []
    if gw:
        selected.append("gateway")
    if gui:
        selected.append("desktop")
    if dk:
        selected.append("docker")
    return selected


def already_released(head: str, tags: dict, cwd: str, prerelease: bool = False) -> Optional[str]:
    for name, sha in tags.items():
        ok = (name.startswith("v") and SEMVER_RE.match(name[1:]) is not None) if prerelease else bool(stable_versions([name]))
        if not ok:
            continue
        if sha == head:
            return f"source already released as {name}"
        if git(["cat-file", "-t", sha], cwd=cwd, check=False) == "commit":
            if BUMP_RE.match(git(["log", "-1", "--format=%s", sha], cwd=cwd)) and git(["log", "-1", "--format=%P", sha], cwd=cwd).split() == [head]:
                return f"source already released as {name}"
    return None


def write_files(cwd: str, files: Sequence[Tuple[str, str]]) -> None:
    for name, text in files:
        with open(os.path.join(cwd, name), "w", encoding="utf-8", newline="\n") as f:
            f.write(text)


def commit_bot(cwd: str, message: str) -> str:
    git(["-c", f"user.name={BOT_NAME}", "-c", f"user.email={BOT_EMAIL}", "commit", "--quiet", "-m", message], cwd=cwd)
    return git(["rev-parse", "HEAD"], cwd=cwd)


def emit_no_release(reason: str) -> int:
    write_output(
        release="false",
        prerelease="false",
        build_gateway="false",
        build_desktop="false",
        build_docker="false",
        modules="",
        reason=reason,
    )
    return 0


def cmd_plan(args: argparse.Namespace) -> int:
    cwd = args.repo_dir
    rng = f"{args.before}..{args.head}" if args.before and args.before != ZERO and git(["cat-file", "-t", args.before], cwd=cwd, check=False) == "commit" else None
    subjects = [s for s in git(["log", *([] if rng else ["-1"]), "--format=%s", rng or args.head], cwd=cwd).splitlines() if s.strip()]
    if args.mode in ("stable", "rc"):
        prerelease: Optional[bool] = args.mode == "rc"
    else:
        hs = any("[release]" in s for s in subjects)
        hr = any("[release:rc]" in s for s in subjects)
        if hs and hr:
            raise ReleaseError("push cannot contain both [release] and [release:rc]")
        prerelease = True if hr else (False if hs else None)
    if prerelease is None:
        return emit_no_release("no [release] marker")
    tags = remote_tags("origin", cwd)
    if tags:
        git(["fetch", "--quiet", "origin", "--tags"], cwd=cwd, check=False)
    if reason := already_released(args.head, tags, cwd, prerelease=prerelease):
        return emit_no_release(reason)
    repo = os.environ.get("GITHUB_REPOSITORY", OFFICIAL_REPO)
    releases = github_releases(repo)
    modules = resolve_modules(args.modules, cwd, args.head, releases, tags, prerelease=prerelease)
    if not modules:
        return emit_no_release("no releasable module changes since previous release")
    mod_flags = {
        "build_gateway": "true" if "gateway" in modules else "false",
        "build_desktop": "true" if "desktop" in modules else "false",
        "build_docker": "true" if "docker" in modules else "false",
        "modules": ",".join(modules),
    }
    all_tags = list(tags) + github_release_tags(repo, releases)
    occupied = set(stable_versions(all_tags))
    highest = max(occupied) if occupied else None
    prev_stable = fmt_ver(highest) if highest else ""
    cargo_toml = git(["show", f"{args.head}:Cargo.toml"], cwd=cwd)
    ws_base, ws_rc = parse_rel_ver(workspace_version(cargo_toml))
    manual = BUMP_RE.match(git(["log", "-1", "--format=%s", args.head], cwd=cwd))
    try:
        changelog: Optional[str] = git(["show", f"{args.head}:CHANGELOG.md"], cwd=cwd)
    except ReleaseError:
        if not prerelease:
            raise ReleaseError("missing CHANGELOG.md") from None
        changelog = None
    target_base = choose_version(ws_base, occupied)
    if not prerelease:
        if manual and ws_rc is None and manual[1] == fmt_ver(ws_base) and ws_base not in occupied and (highest is None or ws_base >= highest):
            ver = fmt_ver(ws_base)
            if not has_real_entries(changelog_section(changelog or "", ver)):
                raise ReleaseError(f"CHANGELOG.md missing real entries for {ver}")
            write_output(release="true", prerelease="false", reason="manual bump commit", version=ver, tag=f"v{ver}", sha=args.head, prev_tag=f"v{prev_stable}" if prev_stable else "", cleanup_ref="", **mod_flags)
            return 0
        ver, prev = fmt_ver(target_base), prev_stable
    else:
        next_rc, prev_rc = choose_rc(target_base, all_tags)
        prev = f"{fmt_ver(target_base)}-rc.{prev_rc}" if prev_rc is not None else prev_stable
        if manual and ws_rc is not None and manual[1] == fmt_ver(ws_base, ws_rc) and f"v{manual[1]}" not in set(all_tags) and ws_base >= target_base:
            write_output(release="true", prerelease="true", reason="manual rc bump commit", version=manual[1], tag=f"v{manual[1]}", sha=args.head, prev_tag=f"v{prev}" if prev else "", cleanup_ref="", **mod_flags)
            return 0
        ver = fmt_ver(target_base, next_rc)
    today = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    new_cl = promote_changelog(changelog, ver, today, prev or None, allow_empty=prerelease) if changelog is not None else None
    updates = [("Cargo.toml", rewrite_cargo_toml(cargo_toml + "\n", ver)), ("Cargo.lock", rewrite_cargo_lock(git(["show", f"{args.head}:Cargo.lock"], cwd=cwd) + "\n", ver))]
    if new_cl is not None and new_cl != changelog:
        updates.append(("CHANGELOG.md", new_cl))
    git(["checkout", "--quiet", "--detach", args.head], cwd=cwd)
    write_files(cwd, updates)
    git(["add", *(n for n, _ in updates)], cwd=cwd)
    if git(["diff", "--cached", "--name-only"], cwd=cwd):
        sha = commit_bot(cwd, f"chore(release): bump to {ver}")
        cleanup_ref = f"ci/release-{ver}-{os.environ.get('GITHUB_RUN_ID', 'local')}"
        git(["push", "--quiet", "origin", f"{sha}:refs/heads/{cleanup_ref}"], cwd=cwd)
    else:
        sha, cleanup_ref = args.head, ""
    write_output(release="true", prerelease="true" if prerelease else "false", reason="planned rc" if prerelease else "planned", version=ver, tag=f"v{ver}", sha=sha, prev_tag=f"v{prev}" if prev else "", cleanup_ref=cleanup_ref, **mod_flags)
    return 0


def merge_changelog(main_text: str, rel_text: str, ver: str) -> str:
    m_head, body = re.search(rf"^## \[{re.escape(ver)}\][^\n]*$", rel_text, flags=re.M), changelog_section(rel_text, ver)
    if m_head is None or body is None:
        raise ReleaseError(f"released CHANGELOG.md missing section {ver}")
    if re.search(rf"^## \[{re.escape(ver)}\][^\n]*$", main_text, flags=re.M) is None:
        rel_lines = {l.strip() for l in body.splitlines() if l.strip()}
        kept = "\n".join(l for l in (changelog_section(main_text, "Unreleased") or "").splitlines() if not (l.strip() and l.strip() in rel_lines)).strip("\n")
        block = "## [Unreleased]\n\n" + (kept + "\n\n" if kept else "") + m_head[0] + "\n\n" + body + "\n\n"
        pat = re.compile(r"^## \[Unreleased\][^\n]*\n(.*?)(?=^## \[|^\[[^\]]+\]:\s|\Z)", flags=re.M | re.S)
        if not pat.search(main_text):
            raise ReleaseError("main CHANGELOG.md missing ## [Unreleased]")
        main_text = pat.sub(lambda _m: block, main_text, count=1)
    for line in rel_text.splitlines():
        if line.startswith(f"[{ver}]: ") and line not in main_text:
            main_text = main_text.rstrip("\n") + "\n" + line + "\n"
    m_link = re.search(r"^\[Unreleased\]: \S+/compare/v(\d+\.\d+\.\d+)\.\.\.HEAD$", main_text, flags=re.M)
    if not m_link or parse_ver(m_link[1]) < parse_ver(ver):
        new_link = f"[Unreleased]: {REPO_URL}/compare/v{ver}...HEAD"
        main_text = main_text.replace(m_link[0], new_link) if m_link else main_text.rstrip("\n") + "\n" + new_link + "\n"
    return re.sub(r"\n{3,}", "\n\n", main_text)


def advance_main(cwd: str, built_sha: str, ver: str, branch: str = "main") -> None:
    last = ""
    for _ in range(3):
        git(["fetch", "--quiet", "origin", branch], cwd=cwd)
        base = git(["rev-parse", "FETCH_HEAD"], cwd=cwd)
        if is_ancestor(built_sha, base, cwd=cwd):
            return
        if is_ancestor(base, built_sha, cwd=cwd):
            target = built_sha
        else:
            subject = git(["log", "-1", "--format=%s", built_sha], cwd=cwd)
            if not BUMP_RE.match(subject):
                raise ReleaseError(f"unexpected release commit subject: {subject!r}")
            extra = [f for f in git(["diff", "--name-only", f"{built_sha}^", built_sha], cwd=cwd).splitlines() if f not in VERSION_FILES]
            if extra or not is_ancestor(f"{built_sha}^", base, cwd=cwd):
                raise ReleaseError(f"refusing to replay commit touching {extra}")
            git(["checkout", "--quiet", "--detach", base], cwd=cwd)
            main_toml = git(["show", f"{base}:Cargo.toml"], cwd=cwd) + "\n"
            updates = [("CHANGELOG.md", merge_changelog(git(["show", f"{base}:CHANGELOG.md"], cwd=cwd) + "\n", git(["show", f"{built_sha}:CHANGELOG.md"], cwd=cwd) + "\n", ver))]
            if parse_rel_ver(workspace_version(main_toml))[0] < parse_ver(ver):
                updates += [("Cargo.toml", rewrite_cargo_toml(main_toml, ver)), ("Cargo.lock", rewrite_cargo_lock(git(["show", f"{base}:Cargo.lock"], cwd=cwd) + "\n", ver))]
            for n, t in updates:
                if re.search(r"^(<<<<<<<|=======|>>>>>>>)( |$)", t, flags=re.M):
                    raise ReleaseError(f"conflict marker in {n}")
            write_files(cwd, updates)
            git(["add", *VERSION_FILES], cwd=cwd)
            if not git(["diff", "--cached", "--name-only"], cwd=cwd):
                return
            target = commit_bot(cwd, subject)
        proc = subprocess.run(["git", "push", "origin", f"{target}:refs/heads/{branch}"], cwd=cwd, capture_output=True, text=True)
        if proc.returncode == 0:
            return
        last = (proc.stderr + proc.stdout).strip()
        if any(k in last for k in PROT_MARKERS):
            sync = f"release/sync-v{ver}"
            run_cmd(["git", "push", "--force", "origin", f"{target}:refs/heads/{sync}"], cwd=cwd)
            if shutil.which("gh") and os.environ.get("GH_TOKEN"):
                existing = run_cmd(["gh", "pr", "list", "--base", branch, "--head", sync, "--state", "open", "--json", "number", "--jq", "length"], cwd=cwd, check=False)
                if existing.returncode != 0 or existing.stdout.strip() in ("", "0"):
                    run_cmd(["gh", "pr", "create", "--base", branch, "--head", sync, "--title", f"chore(release): sync main to v{ver}", "--body", f"Synced version files for release v{ver}."], cwd=cwd, check=False)
            return
        if not any(k in last for k in NON_FF_MARKERS):
            raise ReleaseError(f"push {branch} failed: {last}")
    raise ReleaseError(f"push {branch} failed after retries: {last}")


def badge_part(text: str) -> str:
    return urllib.parse.quote(text.replace("-", "--").replace("_", "__"), safe="")


def badge_url(label: str, message: str, color: str, *, logo: Optional[str] = None, logo_color: Optional[str] = None) -> str:
    params = {k: v for k, v in (("logo", logo), ("logoColor", logo_color)) if v}
    query = f"?{urllib.parse.urlencode(params)}" if params else ""
    return f"https://img.shields.io/badge/{badge_part(label)}-{badge_part(message)}-{color}{query}"


def badge_link(alt: str, label: str, message: str, color: str, url: str, *, logo: Optional[str] = None, logo_color: Optional[str] = None) -> str:
    return f"[![{alt}]({badge_url(label, message, color, logo=logo, logo_color=logo_color)})]({url})"


def release_title(modules: Sequence[str], tag: str) -> str:
    mods = set(modules)
    if "desktop" in mods and "gateway" in mods:
        return f"ZenPie {tag}"
    if "desktop" in mods:
        return f"ZenPie Desktop {tag}"
    if "gateway" in mods:
        return f"ZenPie Gateway {tag}"
    return f"ZenPie Docker {tag}"


def render_downloads(ver: str, repo: str, tag: str, modules: Sequence[str], image: str = DEFAULT_IMAGE) -> str:
    base = f"https://github.com/{repo}/releases/download/{tag}"
    mods = set(modules)
    desktop_cells: Dict[str, str] = {}
    gateway_cells: Dict[str, str] = {}
    if "desktop" in mods:
        desktop_cells["macOS"] = badge_link("macOS Desktop DMG Apple Silicon", "Desktop DMG", "Apple Silicon", "374151", f"{base}/{dmg_name(ver, bundled=True)}", logo="apple", logo_color="white")
        desktop_cells["Windows"] = "<br>".join([
            badge_link("Windows Desktop Installer X64", "Desktop Installer", "X64", "0078D4", f"{base}/{setup_name(ver, 'x86_64-pc-windows-msvc')}", logo=WINDOWS_LOGO),
            badge_link("Windows Desktop Installer ARM64", "Desktop Installer", "ARM64", "3B82A6", f"{base}/{setup_name(ver, 'aarch64-pc-windows-msvc')}", logo=WINDOWS_LOGO),
        ])
        desktop_cells["Linux"] = "<br>".join([
            badge_link("Linux Desktop DEB X64", "Desktop DEB", "X64", "D70A53", f"{base}/{deb_name(ver, 'x86_64-unknown-linux-gnu')}", logo="debian", logo_color="white"),
            badge_link("Linux Desktop DEB ARM64", "Desktop DEB", "ARM64", "A80030", f"{base}/{deb_name(ver, 'aarch64-unknown-linux-gnu')}", logo="debian", logo_color="white"),
            badge_link("Linux Desktop RPM X64", "Desktop RPM", "X64", "EE0000", f"{base}/{rpm_name(ver, 'x86_64-unknown-linux-gnu')}", logo="redhat", logo_color="white"),
            badge_link("Linux Desktop RPM ARM64", "Desktop RPM", "ARM64", "CC0000", f"{base}/{rpm_name(ver, 'aarch64-unknown-linux-gnu')}", logo="redhat", logo_color="white"),
        ])
    if "gateway" in mods:
        gateway_cells["macOS"] = badge_link("macOS Gateway ZIP Apple Silicon", "Gateway ZIP", "Apple Silicon", "6B7280", f"{base}/{archive_name('zenpie-gateway', ver, MAC_TARGET)}", logo="apple", logo_color="white")
        gateway_cells["Windows"] = "<br>".join([
            badge_link("Windows Gateway ZIP X64", "Gateway ZIP", "X64", "4A4A4A", f"{base}/{archive_name('zenpie-gateway', ver, 'x86_64-pc-windows-msvc')}", logo=WINDOWS_LOGO),
            badge_link("Windows Gateway ZIP ARM64", "Gateway ZIP", "ARM64", "6B7280", f"{base}/{archive_name('zenpie-gateway', ver, 'aarch64-pc-windows-msvc')}", logo=WINDOWS_LOGO),
        ])
        gateway_cells["Linux"] = "<br>".join([
            badge_link("Linux Gateway ZIP X64 (musl)", "Gateway ZIP", "X64 (musl)", "E95420", f"{base}/{archive_name('zenpie-gateway', ver, 'x86_64-unknown-linux-musl')}", logo="linux"),
            badge_link("Linux Gateway ZIP ARM64 (musl)", "Gateway ZIP", "ARM64 (musl)", "F28C28", f"{base}/{archive_name('zenpie-gateway', ver, 'aarch64-unknown-linux-musl')}", logo="linux"),
        ])
    rows: List[Tuple[str, str, str]] = []
    for os_name in ("macOS", "Windows", "Linux"):
        d_cell = desktop_cells.get(os_name)
        g_cell = gateway_cells.get(os_name)
        if d_cell or g_cell:
            rows.append((os_name, d_cell or "—", g_cell or "—"))
    if "docker" in mods and image:
        pkg = image.rsplit("/", 1)[-1]
        img_url = f"https://github.com/{repo}/pkgs/container/{pkg}" if image.startswith("ghcr.io/") else f"https://{image}"
        rows.append((
            "Docker",
            "—",
            badge_link("Gateway Docker AMD64 / ARM64", "Gateway Docker", "AMD64 / ARM64", "2496ED", img_url, logo="docker", logo_color="white"),
        ))
    lines = [
        "<!-- zenpie-downloads:start -->",
        "**Download based on your OS:**",
        "",
        "| OS | Desktop (All-in-One) | Gateway (Only) |",
        "| --- | --- | --- |",
        *(f"| {os_name} | {desktop_cell} | {gateway_cell} |" for os_name, desktop_cell, gateway_cell in rows),
        "<!-- zenpie-downloads:end -->",
    ]
    return "\n".join(lines)

def compose_notes(changelog: str, ver: str, repo: str, tag: str, prev_tag: str, sha: str, api: Api, modules: Sequence[str], image: str = DEFAULT_IMAGE) -> str:
    _, rc = parse_rel_ver(ver)
    summary = changelog_section(changelog, ver)
    has_sum = has_real_entries(summary)
    if not has_sum and rc is None:
        raise ReleaseError(f"CHANGELOG.md missing entries for {ver}")
    try:
        commits = api("GET", f"/repos/{repo}/compare/{prev_tag}...{sha}", None).get("commits", []) if prev_tag else []
    except (urllib.error.URLError, OSError, ValueError):
        commits = []
    changed = ""
    try:
        body = {"tag_name": tag, "target_commitish": sha, **({"previous_tag_name": prev_tag} if prev_tag else {})}
        changed = "\n".join(l for l in api("POST", f"/repos/{repo}/releases/generate-notes", body).get("body", "").splitlines() if not l.startswith("**Full Changelog**")).strip()
    except (urllib.error.URLError, OSError, ValueError):
        pass
    if not changed:
        lines = ["## What's Changed", ""] + [f"- {subj} ({c.get('sha', '')[:7]})" for c in commits if (subj := (c.get("commit", {}).get("message", "").splitlines() or [""])[0]) and not subj.startswith("chore(release): bump to")]
        changed = "\n".join(lines if len(lines) > 2 else lines + ["- Initial release" if not prev_tag else "- No merged commits"])
    owner, name = repo.split("/", 1)
    urls: Dict[str, str] = {}
    for c in commits:
        msg = c.get("commit", {}).get("message", "")
        for m in CLOSING_RE.finditer(msg):
            if not m["owner"] or f"{m['owner']}/{m['name']}".lower() == repo.lower():
                urls.setdefault(f"https://github.com/{repo}/issues/{int(m['num'])}", f"#{int(m['num'])}")
        for pr in re.findall(r"\(#(\d+)\)", (msg.splitlines() or [""])[0]):
            q = "query($o:String!,$n:String!,$p:Int!){repository(owner:$o,name:$n){pullRequest(number:$p){closingIssuesReferences(first:50){nodes{number url title repository{nameWithOwner}}}}}}"
            try:
                nodes = api("POST", "/graphql", {"query": q, "variables": {"o": owner, "n": name, "p": int(pr)}})["data"]["repository"]["pullRequest"]["closingIssuesReferences"]["nodes"]
            except (urllib.error.URLError, OSError, ValueError, KeyError, TypeError):
                nodes = []
            for node in nodes:
                if node.get("repository", {}).get("nameWithOwner", repo).lower() == repo.lower():
                    urls[node["url"]] = f"#{node['number']} {node.get('title', '')}".strip()
    parts = ([summary.strip(), changed] if has_sum and summary else [changed])
    if urls:
        parts.append("## Fixed issues\n\n" + "\n".join(f"- [{l}]({u})" for u, l in urls.items()))
    parts.append(f"**Full Changelog**: {REPO_URL}/compare/{prev_tag}...{tag}" if prev_tag else f"**Full Changelog**: {REPO_URL}/commits/{tag}")
    parts.append(render_downloads(ver, repo, tag, modules, image))
    return "\n\n".join(parts) + "\n"


def cmd_publish(args: argparse.Namespace) -> int:
    if not TAG_RE.fullmatch(args.tag):
        raise ReleaseError(f"invalid tag: {args.tag!r}")
    modules = parse_modules_arg(args.modules)
    title = release_title(modules, args.tag)
    sha = git(["rev-parse", "--verify", f"{args.sha.strip()}^{{commit}}"], cwd=args.repo_dir)
    ref = f"refs/tags/{args.tag}"
    if any(len(p) == 2 and p[1] == ref for l in git(["ls-remote", "--tags", "origin", ref], cwd=args.repo_dir).splitlines() if (p := l.split("\t", 1))):
        git(["fetch", "--quiet", "--no-tags", "origin", f"+{ref}:{ref}"], cwd=args.repo_dir)
        if (got := git(["rev-list", "-n", "1", ref], cwd=args.repo_dir)) != sha:
            raise ReleaseError(f"tag {args.tag} points to {got}, expected {sha}")
    else:
        now = f"{int(datetime.datetime.now(datetime.timezone.utc).timestamp())} +0000"
        git(["-c", f"user.name={BOT_NAME}", "-c", f"user.email={BOT_EMAIL}", "-c", "tag.gpgSign=false", "tag", "-a", "-f", args.tag, sha, "-m", title], cwd=args.repo_dir, env={"GIT_COMMITTER_NAME": BOT_NAME, "GIT_COMMITTER_EMAIL": BOT_EMAIL, "GIT_COMMITTER_DATE": now})
        git(["push", "--quiet", "origin", f"{ref}:{ref}"], cwd=args.repo_dir)
    _, rc = parse_rel_ver(args.version)
    cl_path = Path(args.repo_dir) / "CHANGELOG.md"
    if not cl_path.is_file() and rc is None:
        raise ReleaseError("missing CHANGELOG.md")
    changelog = cl_path.read_text(encoding="utf-8") if cl_path.is_file() else ""
    notes_path = Path(args.repo_dir) / "release-notes.md"
    notes_path.write_text(compose_notes(changelog, args.version, os.environ.get("GITHUB_REPOSITORY", OFFICIAL_REPO), args.tag, args.prev_tag or "", sha, github_api(os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""), modules, args.image), encoding="utf-8")
    if run_cmd(["gh", "release", "view", args.tag, "--json", "tagName"], cwd=args.repo_dir, check=False).returncode == 0:
        run_cmd(["gh", "release", "edit", args.tag, "--title", title, "--notes-file", str(notes_path)], cwd=args.repo_dir)
    else:
        run_cmd(["gh", "release", "create", args.tag, "--verify-tag", "--draft", "--title", title, "--notes-file", str(notes_path), *(["--prerelease"] if args.prerelease else [])], cwd=args.repo_dir)
    return 0


def cmd_advance_main(args: argparse.Namespace) -> int:
    sha = git(["rev-parse", "--verify", f"{args.sha.strip()}^{{commit}}"], cwd=args.repo_dir)
    parse_ver(args.version)
    advance_main(args.repo_dir, sha, args.version, branch=args.branch)
    return 0


def cmd_latest_docker_tag(args: argparse.Namespace) -> int:
    repo = args.repo or os.environ.get("GITHUB_REPOSITORY", OFFICIAL_REPO)
    releases = github_releases(repo)
    candidates: List[Tuple[Tuple[int, int, int, int, int], str]] = []
    for rel in releases:
        if rel.get("draft") or rel.get("prerelease"):
            continue
        tag = str(rel.get("tag_name") or "")
        key = release_version_key(tag)
        if key is None or key[3] == 0:
            continue
        if "docker" in release_modules(rel):
            candidates.append((key, tag))
    tag = max(candidates)[1] if candidates else ""
    write_output(tag=tag)
    return 0


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def write_sidecar(path: Path) -> str:
    d = sha256_file(path)
    (path.parent / (path.name + ".sha256")).write_text(f"{d}  {path.name}\n", encoding="ascii", newline="\n")
    return d


def archive_ext(family: str, target: str) -> str:
    if family not in FAMILY_BINARIES or target not in TARGETS:
        raise ReleaseError(f"invalid archive args: {family} {target}")
    return "zip" if family == "zenpie-gateway" else TARGETS[target]


def archive_name(family: str, ver: str, target: str) -> str:
    if family not in FAMILY_BINARIES or target not in TARGETS or not VERSION_RE.match(ver):
        raise ReleaseError(f"invalid package args: {family} {ver} {target}")
    return f"{family}-v{ver}-{target}.{archive_ext(family, target)}"


def dmg_name(ver: str, *, bundled: bool = False) -> str:
    if not VERSION_RE.match(ver):
        raise ReleaseError(f"invalid dmg version: {ver}")
    prefix = "zenpie-desktop" if bundled else "zenpie-gui"
    return f"{prefix}-v{ver}-{MAC_TARGET}.dmg"


def setup_name(ver: str, target: str) -> str:
    if target not in WINDOWS_TARGETS or not VERSION_RE.match(ver):
        raise ReleaseError(f"invalid windows installer args: {ver} {target}")
    return f"zenpie-desktop-v{ver}-{target}-setup.exe"


def deb_name(ver: str, target: str) -> str:
    if target not in LINUX_DESKTOP_TARGETS or not VERSION_RE.match(ver):
        raise ReleaseError(f"invalid linux deb args: {ver} {target}")
    return f"zenpie-desktop-v{ver}-{target}.deb"


def rpm_name(ver: str, target: str) -> str:
    if target not in LINUX_DESKTOP_TARGETS or not VERSION_RE.match(ver):
        raise ReleaseError(f"invalid linux rpm args: {ver} {target}")
    return f"zenpie-desktop-v{ver}-{target}.rpm"


def linux_pkg_version(ver: str) -> str:
    (major, minor, patch), rc = parse_rel_ver(ver)
    base = f"{major}.{minor}.{patch}"
    return f"{base}~rc.{rc}" if rc is not None else base


def expected_platform_assets(ver: str, platforms: Iterable[str], family: str = "") -> Set[str]:
    names: Set[str] = set()
    for plat in platforms:
        if plat not in PLATFORMS:
            raise ReleaseError(f"unknown platform: {plat}")
        targets = dict(PLATFORMS[plat])
        if family in ("", "zenpie-gateway"):
            names.add(archive_name("zenpie-gateway", ver, targets["zenpie-gateway"]))
        if family in ("", "zenpie-gui"):
            names.add(archive_name("zenpie-gui", ver, targets["zenpie-gui"]))
            if plat == "macos":
                names.add(dmg_name(ver, bundled=False))
                names.add(dmg_name(ver, bundled=True))
            elif plat in PLATFORM_WINDOWS_TARGET:
                names.add(setup_name(ver, PLATFORM_WINDOWS_TARGET[plat]))
            elif plat in PLATFORM_LINUX_DESKTOP_TARGET:
                linux_target = PLATFORM_LINUX_DESKTOP_TARGET[plat]
                names.add(deb_name(ver, linux_target))
                names.add(rpm_name(ver, linux_target))
    return names


def windows_vi_version(ver: str) -> str:
    (major, minor, patch), rc = parse_rel_ver(ver)
    return f"{major}.{minor}.{patch}.{rc or 0}"


def find_makensis() -> str:
    if found := shutil.which("makensis"):
        return found
    for candidate in (
        Path(r"C:\Program Files (x86)\NSIS\makensis.exe"),
        Path(r"C:\Program Files\NSIS\makensis.exe"),
    ):
        if candidate.is_file():
            return str(candidate)
    raise ReleaseError("makensis not found; install NSIS first")


def cmd_windows_installer(args: argparse.Namespace) -> int:
    if args.target not in WINDOWS_TARGETS or not SEMVER_RE.fullmatch(args.version):
        raise ReleaseError(f"invalid windows installer args: {args.version!r} {args.target!r}")
    gui_bin = Path(args.gui_bin).resolve()
    gateway_bin = Path(args.gateway_bin).resolve()
    nsi_path = (ROOT / "assets/installer/zenpie.nsi").resolve()
    license_path = (ROOT / "LICENSE").resolve()
    icon_path = (ROOT / "assets/brand/icons/zenpie-graphite-light.ico").resolve()
    for p in (gui_bin, gateway_bin, nsi_path, license_path, icon_path):
        if not p.is_file():
            raise ReleaseError(f"missing installer asset: {p}")
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    dest = out_dir / setup_name(args.version, args.target)
    prefix = "/" if os.name == "nt" else "-"
    makensis = find_makensis()
    defines = {
        "VERSION": args.version,
        "VI_VERSION": windows_vi_version(args.version),
        "ARCH": WINDOWS_TARGETS[args.target],
        "GUI_BIN_PATH": str(gui_bin),
        "GATEWAY_BIN_PATH": str(gateway_bin),
        "LICENSE_PATH": str(license_path),
        "ICON_PATH": str(icon_path),
        "OUT_FILE": str(dest),
    }
    cmd = [makensis, *(f"{prefix}D{k}={v}" for k, v in defines.items()), str(nsi_path)]
    run_cmd(cmd)
    if not dest.is_file():
        raise ReleaseError(f"installer output not created: {dest}")
    print(f"{write_sidecar(dest)}  {dest}")
    return 0


def stage_linux_desktop_root(stage: Path, ver: str, gui_bin: Path, gateway_bin: Path) -> int:
    desktop_src = (ROOT / "assets/installer/linux/zenpie.desktop").resolve()
    launcher_src = (ROOT / "assets/installer/linux/zenpie-launcher.sh").resolve()
    icon_png_src = (ROOT / "assets/brand/png/avatar/zenpie-avatar-graphite-light-square-512.png").resolve()
    icon_svg_src = (ROOT / "assets/brand/svg/icon/zenpie-icon-graphite-light.svg").resolve()
    license_src = (ROOT / "LICENSE").resolve()
    for p in (gui_bin, gateway_bin, desktop_src, launcher_src, icon_png_src, icon_svg_src, license_src):
        if not p.is_file():
            raise ReleaseError(f"missing linux installer asset: {p}")

    dirs = (
        stage / "usr/bin",
        stage / "usr/lib/zenpie",
        stage / "usr/share/applications",
        stage / "usr/share/icons/hicolor/512x512/apps",
        stage / "usr/share/icons/hicolor/scalable/apps",
        stage / "usr/share/licenses/zenpie",
    )
    for d in dirs:
        d.mkdir(parents=True, exist_ok=True)
        os.chmod(d, 0o755)

    for src, dst in (
        (gui_bin, stage / "usr/lib/zenpie/zenpie-gui"),
        (gateway_bin, stage / "usr/lib/zenpie/zenpie"),
    ):
        shutil.copy2(src, dst)
        os.chmod(dst, 0o755)

    ver_file = stage / "usr/lib/zenpie/VERSION"
    ver_file.write_text(f"{ver}\n", encoding="ascii", newline="\n")
    os.chmod(ver_file, 0o644)

    launcher_tpl = launcher_src.read_text(encoding="utf-8")
    if "@TARGET_BIN@" not in launcher_tpl:
        raise ReleaseError(f"launcher template missing @TARGET_BIN@ placeholder: {launcher_src}")
    for name in ("zenpie-gui", "zenpie"):
        wrapper = stage / "usr/bin" / name
        wrapper.write_text(launcher_tpl.replace("@TARGET_BIN@", name), encoding="utf-8", newline="\n")
        os.chmod(wrapper, 0o755)

    for src, dst in (
        (desktop_src, stage / "usr/share/applications/zenpie.desktop"),
        (icon_png_src, stage / "usr/share/icons/hicolor/512x512/apps/zenpie.png"),
        (icon_svg_src, stage / "usr/share/icons/hicolor/scalable/apps/zenpie.svg"),
        (license_src, stage / "usr/share/licenses/zenpie/LICENSE"),
    ):
        shutil.copy2(src, dst)
        os.chmod(dst, 0o644)

    total_bytes = sum(p.stat().st_size for p in stage.rglob("*") if p.is_file())
    return max(1, (total_bytes + 1023) // 1024)


def build_deb_package(stage: Path, ver: str, target: str, installed_kb: int, out_dir: Path, work: Path) -> Path:
    dpkg_deb = shutil.which("dpkg-deb")
    if not dpkg_deb:
        raise ReleaseError("dpkg-deb not found; install dpkg first")
    deb_arch, _ = LINUX_DESKTOP_TARGETS[target]
    pkg_ver = linux_pkg_version(ver)
    pkg_root = work / "deb-root"
    shutil.copytree(stage, pkg_root)
    debian_dir = pkg_root / "DEBIAN"
    debian_dir.mkdir(mode=0o755)
    control = "\n".join([
        "Package: zenpie",
        f"Version: {pkg_ver}",
        "Section: utils",
        "Priority: optional",
        f"Architecture: {deb_arch}",
        "Maintainer: ZenAppDev <noreply@zenappdev.com>",
        f"Homepage: {REPO_URL}",
        f"Installed-Size: {installed_kb}",
        "Depends: libgtk-3-0t64 | libgtk-3-0, libwebkit2gtk-4.1-0, libayatana-appindicator3-1 | libappindicator3-1",
        "Description: A lightweight desktop workspace for all your AI tools",
        " ZenPie bundles the desktop GUI (zenpie-gui) and local AI gateway (zenpie)",
        " with user-space binary seeding so both components support in-app OTA updates.",
        "",
    ])
    control_path = debian_dir / "control"
    control_path.write_text(control, encoding="utf-8", newline="\n")
    os.chmod(control_path, 0o644)

    hook = "\n".join([
        "#!/bin/sh",
        "set -e",
        "if command -v update-desktop-database >/dev/null 2>&1; then",
        "    update-desktop-database -q /usr/share/applications || true",
        "fi",
        "if command -v gtk-update-icon-cache >/dev/null 2>&1; then",
        "    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true",
        "fi",
        "",
    ])
    for script_name in ("postinst", "postrm"):
        sp = debian_dir / script_name
        sp.write_text(hook, encoding="utf-8", newline="\n")
        os.chmod(sp, 0o755)

    dest = out_dir / deb_name(ver, target)
    run_cmd([dpkg_deb, "--root-owner-group", "-Zxz", "-z9", "--build", str(pkg_root), str(dest)])
    if not dest.is_file():
        raise ReleaseError(f"deb package not created: {dest}")
    print(f"{write_sidecar(dest)}  {dest}")
    return dest


def build_rpm_package(stage: Path, ver: str, target: str, out_dir: Path, work: Path) -> Path:
    rpmbuild = shutil.which("rpmbuild")
    if not rpmbuild:
        raise ReleaseError("rpmbuild not found; install rpm first")
    _, rpm_arch = LINUX_DESKTOP_TARGETS[target]
    pkg_ver = linux_pkg_version(ver)
    topdir = work / "rpmbuild"
    for sub in ("BUILD", "BUILDROOT", "RPMS", "SOURCES", "SPECS", "SRPMS"):
        (topdir / sub).mkdir(parents=True, exist_ok=True)
    spec_path = topdir / "SPECS/zenpie.spec"
    spec = "\n".join([
        "%define _build_id_links none",
        "%define __strip /bin/true",
        "%global debug_package %{nil}",
        "",
        "Name:           zenpie",
        f"Version:        {pkg_ver}",
        "Release:        1",
        "Summary:        A lightweight desktop workspace for all your AI tools",
        "License:        MIT",
        f"URL:            {REPO_URL}",
        "AutoReqProv:    no",
        "Requires:       libgtk-3.so.0()(64bit)",
        "Requires:       libwebkit2gtk-4.1.so.0()(64bit)",
        "Requires:       (libayatana-appindicator3.so.1()(64bit) or libappindicator3.so.1()(64bit))",
        "",
        "%description",
        "ZenPie bundles the desktop GUI (zenpie-gui) and local AI gateway (zenpie)",
        "with user-space binary seeding so both components support in-app OTA updates.",
        "",
        "%install",
        "mkdir -p %{buildroot}/usr",
        f'cp -a "{stage}/usr/." "%{{buildroot}}/usr/"',
        "",
        "%files",
        "%defattr(-,root,root,-)",
        "/usr/bin/zenpie",
        "/usr/bin/zenpie-gui",
        "%dir /usr/lib/zenpie",
        "/usr/lib/zenpie/VERSION",
        "/usr/lib/zenpie/zenpie",
        "/usr/lib/zenpie/zenpie-gui",
        "/usr/share/applications/zenpie.desktop",
        "/usr/share/icons/hicolor/512x512/apps/zenpie.png",
        "/usr/share/icons/hicolor/scalable/apps/zenpie.svg",
        "%dir /usr/share/licenses/zenpie",
        "%license /usr/share/licenses/zenpie/LICENSE",
        "",
        "%post",
        "if command -v update-desktop-database >/dev/null 2>&1; then update-desktop-database -q /usr/share/applications || true; fi",
        "if command -v gtk-update-icon-cache >/dev/null 2>&1; then gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true; fi",
        "",
        "%postun",
        "if command -v update-desktop-database >/dev/null 2>&1; then update-desktop-database -q /usr/share/applications || true; fi",
        "if command -v gtk-update-icon-cache >/dev/null 2>&1; then gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true; fi",
        "",
    ])
    spec_path.write_text(spec, encoding="utf-8", newline="\n")
    run_cmd([
        rpmbuild,
        "--define", f"_topdir {topdir}",
        "--define", "_binary_payload w9.xzdio",
        "--target", rpm_arch,
        "-bb", str(spec_path),
    ])
    built = list((topdir / "RPMS" / rpm_arch).glob("zenpie-*.rpm"))
    if len(built) != 1:
        raise ReleaseError(f"expected 1 rpm output under {topdir / 'RPMS' / rpm_arch}, got {built}")
    dest = out_dir / rpm_name(ver, target)
    shutil.copy2(built[0], dest)
    print(f"{write_sidecar(dest)}  {dest}")
    return dest


def cmd_linux_packages(args: argparse.Namespace) -> int:
    if args.target not in LINUX_DESKTOP_TARGETS or not SEMVER_RE.fullmatch(args.version):
        raise ReleaseError(f"invalid linux packages args: {args.version!r} {args.target!r}")
    gui_bin = Path(args.gui_bin).resolve()
    gateway_bin = Path(args.gateway_bin).resolve()
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="zenpie-linux-pkg-")).resolve()
    try:
        stage = work / "stage"
        installed_kb = stage_linux_desktop_root(stage, args.version, gui_bin, gateway_bin)
        if args.format in ("all", "deb"):
            build_deb_package(stage, args.version, args.target, installed_kb, out_dir, work)
        if args.format in ("all", "rpm"):
            build_rpm_package(stage, args.version, args.target, out_dir, work)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    return 0


def cmd_package(args: argparse.Namespace) -> int:
    out_dir = Path(args.out)
    if args.verify_only:
        platforms = [args.platform] if args.platform else list(PLATFORMS)
        names = expected_platform_assets(args.version, platforms, args.family)
        expected, actual = names | {n + ".sha256" for n in names}, {p.name for p in out_dir.iterdir()}
        if expected != actual:
            raise ReleaseError(f"missing {sorted(expected - actual)}, extra {sorted(actual - expected)}")
        for n in sorted(names):
            if (out_dir / (n + ".sha256")).read_bytes() != f"{sha256_file(out_dir / n)}  {n}\n".encode("ascii"):
                raise ReleaseError(f"checksum mismatch for {n}")
        print(f"verified {len(names)} release assets")
        return 0
    if not args.family or not args.target or not args.bin_dir:
        raise ReleaseError("package requires --family, --target, and --bin-dir")
    ext = archive_ext(args.family, args.target)
    name = archive_name(args.family, args.version, args.target)
    top, exe = name[: -len("." + ext)], ".exe" if "windows" in args.target else ""
    bin_name = f"{FAMILY_BINARIES[args.family]}{exe}"
    bin_path = Path(args.bin_dir) / bin_name
    if not bin_path.is_file():
        raise ReleaseError(f"missing binary: {bin_path}")
    files = [(bin_name, bin_path.read_bytes(), 0o755), ("LICENSE", (ROOT / "LICENSE").read_bytes(), 0o644)]
    out_dir.mkdir(parents=True, exist_ok=True)
    dest = out_dir / name
    if ext == "zip":
        with zipfile.ZipFile(dest, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as z:
            for rel, data, mode in files:
                info = zipfile.ZipInfo(f"{top}/{rel}", date_time=(1980, 1, 1, 0, 0, 0))
                info.external_attr, info.compress_type = (0o100000 | mode) << 16, zipfile.ZIP_DEFLATED
                z.writestr(info, data)
    else:
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w", format=tarfile.GNU_FORMAT) as t:
            for rel, data, mode in files:
                info = tarfile.TarInfo(f"{top}/{rel}")
                info.size, info.mode, info.mtime, info.uname, info.gname = len(data), mode, 0, "", ""
                t.addfile(info, io.BytesIO(data))
        with open(dest, "wb") as f, gzip.GzipFile(filename="", mode="wb", fileobj=f, compresslevel=9, mtime=0) as g:
            g.write(raw.getvalue())
    print(f"{write_sidecar(dest)}  {dest}")
    return 0


def retry_hdiutil(cmd_args: Sequence[str]) -> None:
    for i in range(1, 6):
        if run_cmd(["hdiutil", *cmd_args], check=False).returncode == 0:
            return
        time.sleep(i * 2)
    raise ReleaseError(f"hdiutil failed: {' '.join(cmd_args)}")


def detach_volume(mp: Path) -> None:
    subprocess.run(["sync"], check=False)
    for i in range(1, 6):
        if f" on {mp} (" not in run_cmd(["mount"], check=False).stdout:
            return
        if run_cmd(["hdiutil", "detach", "-quiet", str(mp)], check=False).returncode == 0:
            return
        time.sleep(i * 2)
    if f" on {mp} (" in run_cmd(["mount"], check=False).stdout:
        run_cmd(["hdiutil", "detach", "-force", "-quiet", str(mp)])


def parse_env_proxy(env: Mapping[str, str], keys: Sequence[str]) -> Optional[Tuple[str, int]]:
    for key in keys:
        raw = env.get(key, "").strip()
        if not raw:
            continue
        parsed = urllib.parse.urlparse(raw if "://" in raw else f"http://{raw}")
        if parsed.hostname and parsed.port:
            return parsed.hostname, parsed.port
    return None


def macos_system_proxy_enabled() -> bool:
    proc = run_cmd(["scutil", "--proxy"], check=False)
    if proc.returncode != 0:
        return False
    return "HTTPEnable : 1" in proc.stdout or "HTTPSEnable : 1" in proc.stdout


def run_networksetup(args: Sequence[str]) -> bool:
    if run_cmd(["networksetup", *args], check=False).returncode == 0:
        return True
    return run_cmd(["sudo", "-n", "networksetup", *args], check=False).returncode == 0


def sync_macos_system_proxy(env: Mapping[str, str]) -> List[str]:
    http_proxy = parse_env_proxy(env, ("http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY"))
    https_proxy = parse_env_proxy(env, ("https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY"))
    if not http_proxy and not https_proxy:
        return []
    if macos_system_proxy_enabled():
        return []
    proc = run_cmd(["networksetup", "-listallnetworkservices"], check=False)
    if proc.returncode != 0:
        return []
    services = [
        line.strip()
        for line in proc.stdout.splitlines()[1:]
        if line.strip() and not line.strip().startswith("*")
    ]
    configured: List[str] = []
    for svc in services:
        ok = False
        if http_proxy:
            h, p = http_proxy
            if run_networksetup(["-setwebproxy", svc, h, str(p)]) and run_networksetup(["-setwebproxystate", svc, "on"]):
                ok = True
        if https_proxy:
            h, p = https_proxy
            if run_networksetup(["-setsecurewebproxy", svc, h, str(p)]) and run_networksetup(["-setsecurewebproxystate", svc, "on"]):
                ok = True
        if ok:
            run_networksetup(["-setproxybypassdomains", svc, "localhost", "127.0.0.1", "::1"])
            configured.append(svc)
    return configured


def clear_macos_system_proxy(services: Sequence[str]) -> None:
    for svc in services:
        if not svc:
            continue
        run_networksetup(["-setwebproxystate", svc, "off"])
        run_networksetup(["-setsecurewebproxystate", svc, "off"])


@contextlib.contextmanager
def apple_tsa_relay():
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self) -> None:
            length = int(self.headers.get("Content-Length") or "0")
            body = self.rfile.read(length) if length > 0 else b""
            ctype = self.headers.get("Content-Type") or "application/timestamp-query"
            last_err = ""
            for attempt in range(1, 4):
                req = urllib.request.Request(APPLE_TSA_URL, data=body, headers={"Content-Type": ctype}, method="POST")
                try:
                    with urllib.request.urlopen(req, timeout=30) as resp:
                        data = resp.read()
                        self.send_response(resp.status)
                        self.send_header("Content-Type", resp.headers.get("Content-Type") or "application/timestamp-reply")
                        self.send_header("Content-Length", str(len(data)))
                        self.end_headers()
                        self.wfile.write(data)
                        return
                except (urllib.error.URLError, OSError) as e:
                    last_err = str(e)
                    if attempt < 3:
                        time.sleep(attempt)
            msg = last_err.encode("utf-8", errors="replace")
            self.send_response(502)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(msg)))
            self.end_headers()
            self.wfile.write(msg)

        def log_message(self, format: str, *args: object) -> None:
            return

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}/ts01"
    finally:
        server.shutdown()
        server.server_close()


def retry_codesign(cmd_args: Sequence[str]) -> None:
    if "--timestamp" not in cmd_args:
        run_cmd(cmd_args)
        return
    has_env_proxy = parse_env_proxy(os.environ, ("http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY")) is not None
    sys_proxy = macos_system_proxy_enabled()
    last = ""
    with (apple_tsa_relay() if has_env_proxy else contextlib.nullcontext(None)) as relay_url:
        for attempt in range(1, 6):
            use_relay = relay_url is not None and ((attempt == 1 and not sys_proxy) or attempt >= 2)
            args = [f"--timestamp={relay_url}" if (use_relay and a == "--timestamp") else a for a in cmd_args]
            proc = run_cmd(args, check=False)
            if proc.returncode == 0:
                return
            last = (proc.stderr or proc.stdout or "").strip()
            if attempt < 5:
                print(f"codesign attempt {attempt}/5 failed, retrying: {last}", file=sys.stderr)
                time.sleep(attempt * 2)
    raise ReleaseError(f"command failed (1): {' '.join(cmd_args[:2])}\n{last}")


def notarize_file(path: Path, env: Mapping[str, str], *, staple: bool, timeout: str = "20m") -> None:
    missing = [k for k in NOTARY_SECRETS if not env.get(k, "").strip()]
    if missing or not path.exists():
        raise ReleaseError(f"notarize prerequisite failed: missing={missing} exists={path.exists()}")
    aid, tid, pw = env["APPLE_ID"].strip(), env["APPLE_TEAM_ID"].strip(), env["APPLE_APP_SPECIFIC_PASSWORD"].strip()
    sid = ""
    for i in range(1, 4):
        proc = run_cmd(["xcrun", "notarytool", "submit", str(path), "--apple-id", aid, "--team-id", tid, "--password", pw, "--wait", "--timeout", timeout, "--output-format", "json"], check=False)
        txt = proc.stdout.strip()
        try:
            payload = json.loads(txt[txt.rfind("{"):]) if "{" in txt else {}
        except json.JSONDecodeError:
            payload = {}
        status, sid = str(payload.get("status", "")), str(payload.get("id", ""))
        if proc.returncode == 0 and status == "Accepted":
            break
        detail = (proc.stderr or txt).strip()
        if status in ("Invalid", "Rejected") or i == 3:
            if sid:
                print(run_cmd(["xcrun", "notarytool", "log", sid, "--apple-id", aid, "--team-id", tid, "--password", pw], check=False).stdout.strip())
            raise ReleaseError(f"notarization failed (exit={proc.returncode}, status={status}, id={sid}): {detail}")
        print(f"notarytool attempt {i}/3 failed, retrying: {detail}", file=sys.stderr)
        time.sleep(15 * i)
    if staple:
        for i in range(1, 6):
            if run_cmd(["xcrun", "stapler", "staple", str(path)], check=False).returncode == 0:
                run_cmd(["xcrun", "stapler", "validate", str(path)])
                return
            if i < 5:
                time.sleep(10)
        raise ReleaseError(f"stapler failed for {path}")


def cmd_dmg(args: argparse.Namespace) -> int:
    from ds_store import DSStore
    from mac_alias import Alias
    if not SEMVER_RE.fullmatch(args.version):
        raise ReleaseError(f"invalid version: {args.version!r}")
    gui_src = Path(args.bin_dir) / "zenpie-gui"
    if not gui_src.is_file():
        raise ReleaseError(f"missing gui binary: {gui_src}")
    gw_src = Path(args.gateway_bin) if args.gateway_bin else None
    if gw_src is not None and not gw_src.is_file():
        raise ReleaseError(f"missing gateway binary: {gw_src}")
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    dmg_path = out_dir / dmg_name(args.version, bundled=gw_src is not None)
    bg_src = ROOT / "assets/installer/zenpie-dmg-background.png"
    work = Path(tempfile.mkdtemp(prefix="zenpie-dmg-")).resolve()
    mp = work / "volume"
    mp.mkdir()
    try:
        app = work / "ZenPie.app"
        (app / "Contents/Resources").mkdir(parents=True)
        (app / "Contents/MacOS").mkdir(parents=True)
        (app / "Contents/Helpers").mkdir(parents=True)
        bin_dst = app / "Contents/MacOS/zenpie-gui"
        shutil.copy2(gui_src, bin_dst)
        os.chmod(bin_dst, 0o755)
        shutil.copy2(ROOT / "assets/brand/icons/zenpie-graphite-light.icns", app / "Contents/Resources/icon.icns")
        os.chmod(app / "Contents/Resources/icon.icns", 0o644)
        m = SEMVER_RC_RE.fullmatch(args.version)
        bundle_ver = f"{m[1]}.{m[2]}.{m[3]}.{m[4]}" if m else args.version
        with open(app / "Contents/Info.plist", "wb") as f:
            plistlib.dump({"CFBundleName": "ZenPie", "CFBundleDisplayName": "ZenPie", "CFBundleIdentifier": "com.zenappdev.zenpie", "CFBundleExecutable": "zenpie-gui", "CFBundlePackageType": "APPL", "CFBundleIconFile": "icon.icns", "CFBundleVersion": bundle_ver, "CFBundleShortVersionString": args.version, "NSHighResolutionCapable": True, "LSMinimumSystemVersion": "11.0"}, f)
        helper = app / "Contents/Helpers/ZenPieTray.app"
        (helper / "Contents/Resources").mkdir(parents=True)
        (helper / "Contents/MacOS").mkdir(parents=True)
        helper_bin = helper / "Contents/MacOS/zenpie-gui"
        shutil.copy2(gui_src, helper_bin)
        os.chmod(helper_bin, 0o755)
        shutil.copy2(ROOT / "assets/brand/icons/zenpie-graphite-light.icns", helper / "Contents/Resources/icon.icns")
        os.chmod(helper / "Contents/Resources/icon.icns", 0o644)
        with open(helper / "Contents/Info.plist", "wb") as f:
            plistlib.dump({"CFBundleName": "ZenPie Tray", "CFBundleDisplayName": "ZenPie Tray", "CFBundleIdentifier": "com.zenappdev.zenpie.tray", "CFBundleExecutable": "zenpie-gui", "CFBundlePackageType": "APPL", "CFBundleIconFile": "icon.icns", "CFBundleVersion": bundle_ver, "CFBundleShortVersionString": args.version, "NSHighResolutionCapable": True, "LSMinimumSystemVersion": "11.0", "LSUIElement": True}, f)
        gw_dst: Optional[Path] = None
        if gw_src is not None:
            gw_dst = app / "Contents/Helpers/zenpie"
            shutil.copy2(gw_src, gw_dst)
            os.chmod(gw_dst, 0o755)
        bg1, bg2 = work / "background-1x.tiff", work / "background-2x.tiff"
        run_cmd(["sips", "-z", "512", "768", "-s", "format", "tiff", str(bg_src), "--out", str(bg1)])
        run_cmd(["sips", "-s", "format", "tiff", str(bg_src), "--out", str(bg2)])
        run_cmd(["tiffutil", "-cathidpicheck", str(bg1), str(bg2), "-out", str(app / "Contents/Resources/installer-background.tiff")])
        identity, keychain = os.environ.get("APPLE_SIGNING_IDENTITY", "").strip(), os.environ.get("APPLE_KEYCHAIN_PATH", "").strip()
        extra = ["--keychain", keychain] if keychain else []
        if identity:
            if gw_dst is not None:
                retry_codesign(["codesign", "--force", "--options", "runtime", "--timestamp", "--sign", identity, *extra, str(gw_dst)])
            retry_codesign(["codesign", "--force", "--options", "runtime", "--timestamp", "--sign", identity, *extra, str(helper)])
            retry_codesign(["codesign", "--force", "--options", "runtime", "--timestamp", "--sign", identity, *extra, str(app)])
            run_cmd(["codesign", "--verify", "--strict", "--deep", "--verbose=2", str(app)])
        else:
            if gw_dst is not None:
                run_cmd(["codesign", "--force", "--sign", "-", str(gw_dst)])
            run_cmd(["codesign", "--force", "--sign", "-", str(helper)])
            run_cmd(["codesign", "--force", "--sign", "-", str(app)])
            run_cmd(["codesign", "--verify", "--strict", "--deep", str(app)])
        kb = int(run_cmd(["du", "-sk", str(app)]).stdout.split()[0])
        rw = work / "rw.dmg"
        retry_hdiutil(["create", "-quiet", "-fs", "HFS+", "-volname", "ZenPie", "-size", f"{2 * kb // 1024 + 129}m", str(rw)])
        retry_hdiutil(["attach", "-quiet", "-nobrowse", "-mountpoint", str(mp), str(rw)])
        (mp / ".metadata_never_index").touch(exist_ok=True)
        run_cmd(["mdutil", "-i", "off", str(mp)], check=False)
        run_cmd(["ditto", str(app), str(mp / "ZenPie.app")])
        os.symlink("/Applications", mp / "Applications")
        alias = Alias.for_file(str(mp / DMG_BG))
        with DSStore.open(str(mp / ".DS_Store"), "w+") as store:
            r = store["."]
            r["vSrn"], r["icvl"] = ("long", 1), (b"type", b"icnv")
            r["bwsp"] = {"WindowBounds": "{{160, 150}, {768, 544}}", "ContainerShowSidebar": False, "ShowSidebar": False, "ShowToolbar": False, "ShowStatusBar": False, "ShowPathbar": False, "ShowTabView": False}
            r["icvp"] = {"viewOptionsVersion": 1, "backgroundType": 2, "backgroundColorRed": 1.0, "backgroundColorGreen": 1.0, "backgroundColorBlue": 1.0, "backgroundImageAlias": alias.to_bytes(), "arrangeBy": "none", "gridOffsetX": 0.0, "gridOffsetY": 0.0, "gridSpacing": 100.0, "showIconPreview": False, "showItemInfo": False, "labelOnBottom": True, "textSize": 13.0, "iconSize": 128.0, "scrollPositionX": 0.0, "scrollPositionY": 0.0}
            store["ZenPie.app"]["Iloc"], store["Applications"]["Iloc"] = (192, 245), (576, 245)
        detach_volume(mp)
        mp.mkdir(exist_ok=True)
        retry_hdiutil(["convert", "-quiet", str(rw), "-format", "UDZO", "-imagekey", "zlib-level=9", "-o", str(dmg_path)])
        if identity:
            retry_codesign(["codesign", "--force", "--timestamp", "--sign", identity, *extra, str(dmg_path)])
            run_cmd(["codesign", "--verify", "--verbose=2", str(dmg_path)])
            if not args.skip_notarize and any(os.environ.get(k, "").strip() for k in NOTARY_SECRETS):
                notarize_file(dmg_path, os.environ, staple=True)
        write_sidecar(dmg_path)
    finally:
        detach_volume(mp)
        shutil.rmtree(work, ignore_errors=True)
    return 0


def cmd_macos_sign(args: argparse.Namespace) -> int:
    env, act = os.environ, args.action
    if act == "setup":
        missing = [k for k in REQ_SECRETS if not env.get(k, "").strip()]
        if len(missing) == len(REQ_SECRETS):
            if env.get("GITHUB_REPOSITORY", "") == OFFICIAL_REPO:
                raise ReleaseError(f"missing Apple signing secrets: {', '.join(missing)}")
            return 0
        if missing:
            raise ReleaseError(f"incomplete Apple signing secrets: {', '.join(missing)}")
        try:
            p12 = base64.b64decode("".join(env["APPLE_CERTIFICATE"].split()), validate=True)
        except (binascii.Error, ValueError) as e:
            raise ReleaseError(f"invalid APPLE_CERTIFICATE base64: {e}") from e
        if len(p12) < 2 or p12[0] != 0x30:
            raise ReleaseError("invalid PKCS#12 certificate")
        work = tempfile.mkdtemp(prefix=KC_PREFIX)
        os.chmod(work, 0o700)
        p12_p, kc_p, kc_pw = os.path.join(work, "certificate.p12"), os.path.join(work, "signing.keychain-db"), secrets.token_urlsafe(32)
        try:
            fd = os.open(p12_p, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            try:
                os.write(fd, p12)
            finally:
                os.close(fd)
            run_cmd(["security", "create-keychain", "-p", kc_pw, kc_p])
            run_cmd(["security", "set-keychain-settings", "-lut", "21600", kc_p])
            run_cmd(["security", "unlock-keychain", "-p", kc_pw, kc_p])
            existing = [s for l in run_cmd(["security", "list-keychains", "-d", "user"]).stdout.splitlines() if (s := l.strip().strip('"')) and s != kc_p]
            run_cmd(["security", "list-keychains", "-d", "user", "-s", kc_p, *existing])
            run_cmd(["security", "import", p12_p, "-P", env["APPLE_CERTIFICATE_PASSWORD"], "-A", "-t", "cert", "-f", "pkcs12", "-k", kc_p])
            run_cmd(["security", "set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", kc_pw, kc_p])
            tid = env["APPLE_TEAM_ID"].strip()
            matches = {m[1].upper(): m[2] for l in run_cmd(["security", "find-identity", "-v", "-p", "codesigning", kc_p]).stdout.splitlines() if (m := IDENTITY_RE.match(l)) and m[2].startswith("Developer ID Application:") and (not tid or f"({tid})" in m[2])}
            if len(matches) != 1:
                raise ReleaseError(f"expected 1 Developer ID identity, got {list(matches.values())}")
            proxy_services = sync_macos_system_proxy(env)
            if gh_env := env.get("GITHUB_ENV"):
                with open(gh_env, "a", encoding="utf-8", newline="\n") as f:
                    f.write(f"APPLE_SIGNING_IDENTITY={next(iter(matches))}\nAPPLE_KEYCHAIN_PATH={kc_p}\n")
                    if proxy_services:
                        f.write(f"MACOS_PROXY_SERVICES={json.dumps(proxy_services)}\n")
        except Exception:
            subprocess.run(["security", "delete-keychain", kc_p], capture_output=True)
            shutil.rmtree(work, ignore_errors=True)
            raise
        finally:
            if os.path.exists(p12_p):
                os.unlink(p12_p)
    elif act == "sign-binaries":
        ident, kc = env.get("APPLE_SIGNING_IDENTITY", "").strip(), env.get("APPLE_KEYCHAIN_PATH", "").strip()
        if not ident:
            return 0
        for p in args.paths:
            retry_codesign(["codesign", "--force", "--options", "runtime", "--timestamp", "--sign", ident, *(["--keychain", kc] if kc else []), p])
            run_cmd(["codesign", "--verify", "--strict", "--verbose=2", p])
    elif act == "notarize-binaries":
        work = Path(tempfile.mkdtemp(prefix="zenpie-notary-bins-"))
        try:
            stage = work / "binaries"
            for i, raw in enumerate(args.paths):
                src = Path(raw)
                b = stage / f"{i:02d}-{src.resolve().parent.name}"
                b.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src, b / src.name)
            z = work / "zenpie-macos-binaries.zip"
            run_cmd(["ditto", "-c", "-k", str(stage), str(z)])
            notarize_file(z, env, staple=False)
        finally:
            shutil.rmtree(work, ignore_errors=True)
    elif act == "notarize-dmg":
        for raw in args.paths:
            dmg_path = Path(raw)
            notarize_file(dmg_path, env, staple=True)
            write_sidecar(dmg_path)
    elif act == "cleanup":
        if raw_svcs := env.get("MACOS_PROXY_SERVICES", "").strip():
            try:
                svcs = json.loads(raw_svcs)
                if isinstance(svcs, list):
                    clear_macos_system_proxy([str(s) for s in svcs])
            except json.JSONDecodeError:
                pass
        if kc := env.get("APPLE_KEYCHAIN_PATH", "").strip():
            subprocess.run(["security", "delete-keychain", kc], capture_output=True)
            parent = os.path.dirname(os.path.abspath(kc))
            if os.path.basename(parent).startswith(KC_PREFIX):
                shutil.rmtree(parent, ignore_errors=True)
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(prog="release.py")
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--repo-dir", default="."); p.add_argument("--mode", choices=("auto", "stable", "rc"), default="auto"); p.add_argument("--modules", default="auto"); p.add_argument("--before", default=""); p.add_argument("--head", required=True)
    p = sub.add_parser("publish")
    p.add_argument("--repo-dir", default="."); p.add_argument("--modules", default="all"); p.add_argument("--tag", required=True); p.add_argument("--sha", required=True); p.add_argument("--version", required=True); p.add_argument("--prev-tag", default=""); p.add_argument("--image", default=os.environ.get("IMAGE", DEFAULT_IMAGE)); p.add_argument("--prerelease", action="store_true")
    p = sub.add_parser("advance-main")
    p.add_argument("--repo-dir", default="."); p.add_argument("--sha", required=True); p.add_argument("--version", required=True); p.add_argument("--branch", default="main")
    p = sub.add_parser("latest-docker-tag")
    p.add_argument("--repo", default="")
    p = sub.add_parser("package")
    p.add_argument("--version", required=True); p.add_argument("--family", choices=sorted(FAMILY_BINARIES), default=""); p.add_argument("--target", choices=sorted(TARGETS), default=""); p.add_argument("--platform", choices=sorted(PLATFORMS), default=""); p.add_argument("--bin-dir", default=""); p.add_argument("--out", default="dist"); p.add_argument("--verify-only", action="store_true")
    p = sub.add_parser("dmg")
    p.add_argument("--version", required=True); p.add_argument("--bin-dir", required=True); p.add_argument("--gateway-bin", default=""); p.add_argument("--out", default="dist"); p.add_argument("--skip-notarize", action="store_true")
    p = sub.add_parser("windows-installer")
    p.add_argument("--version", required=True); p.add_argument("--target", choices=sorted(WINDOWS_TARGETS), required=True); p.add_argument("--gui-bin", required=True); p.add_argument("--gateway-bin", required=True); p.add_argument("--out", default="dist")
    p = sub.add_parser("linux-packages")
    p.add_argument("--version", required=True); p.add_argument("--target", choices=sorted(LINUX_DESKTOP_TARGETS), required=True); p.add_argument("--gui-bin", required=True); p.add_argument("--gateway-bin", required=True); p.add_argument("--format", choices=("all", "deb", "rpm"), default="all"); p.add_argument("--out", default="dist")
    p = sub.add_parser("macos-sign")
    p.add_argument("action", choices=("setup", "sign-binaries", "notarize-binaries", "notarize-dmg", "cleanup")); p.add_argument("paths", nargs="*")
    args = ap.parse_args()
    try:
        return {"plan": cmd_plan, "publish": cmd_publish, "advance-main": cmd_advance_main, "latest-docker-tag": cmd_latest_docker_tag, "package": cmd_package, "dmg": cmd_dmg, "windows-installer": cmd_windows_installer, "linux-packages": cmd_linux_packages, "macos-sign": cmd_macos_sign}[args.cmd](args)
    except ReleaseError as e:
        print(f"::error::release: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
