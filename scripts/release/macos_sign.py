#!/usr/bin/env python3
"""macOS Developer ID 代码签名与 Apple 公证辅助脚本（docs/architecture/04-cicd-ota.md 的「代码签名」一节）。

使用仓库 / 组织级 5 个 Apple Secrets（P12 证书 + Apple ID 公证）：
- `APPLE_CERTIFICATE`：Base64 编码的 Developer ID Application `.p12` 证书
- `APPLE_CERTIFICATE_PASSWORD`：`.p12` 导入密码
- `APPLE_ID`：Apple 开发者账号邮箱
- `APPLE_TEAM_ID`：10 位 Apple Developer Team ID
- `APPLE_APP_SPECIFIC_PASSWORD`：App 专用密码（用于 `xcrun notarytool`）

子命令：
- `setup`：校验 Secrets、建立临时钥匙串并导入 P12、自动发现 Developer ID Application 签名身份，
  将 `APPLE_SIGNING_IDENTITY` 与 `APPLE_KEYCHAIN_PATH` 写入 `GITHUB_ENV`。
- `sign-binaries <bin>... [--notarize]`：为独立 Mach-O 二进制签 Hardened Runtime + 时间戳，
  并可选通过临时 zip 向 Apple 提交公证（覆盖 `.tar.gz` 归档及 OTA 产物）。
- `notarize <path> [--staple]`：提交 `.dmg` / `.zip` / `.pkg` 至 `xcrun notarytool submit --wait`，
  失败时拉取官方审计日志，可选执行 `stapler staple` + `stapler validate`。
- `cleanup`：删除临时钥匙串与临时目录。
- `--self-test`：无外网、无真实凭据的纯本地单元测试。
"""

from __future__ import annotations

import argparse
import base64
import binascii
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
from typing import Dict, List, Mapping, Optional, Sequence, Tuple

OFFICIAL_REPO = "ZenAppDev/zenpie"
KEYCHAIN_DIR_PREFIX = "zenpie-apple-sign-"
REQUIRED_SECRETS = (
    "APPLE_CERTIFICATE",
    "APPLE_CERTIFICATE_PASSWORD",
    "APPLE_ID",
    "APPLE_TEAM_ID",
    "APPLE_APP_SPECIFIC_PASSWORD",
)
NOTARY_SECRETS = ("APPLE_ID", "APPLE_TEAM_ID", "APPLE_APP_SPECIFIC_PASSWORD")
IDENTITY_RE = re.compile(r'^\s*\d+\)\s+([0-9A-Fa-f]{40})\s+"([^"]+)"\s*$')


class SigningError(Exception):
    pass


def _run(cmd: Sequence[str], *, check: bool = True) -> subprocess.CompletedProcess:
    p = subprocess.run(list(cmd), capture_output=True, text=True)
    if check and p.returncode != 0:
        detail = (p.stderr or p.stdout or "").strip()
        raise SigningError(f"命令失败（exit {p.returncode}）：{cmd[0]} {cmd[1] if len(cmd) > 1 else ''}\n{detail}")
    return p


def validate_secret_env(env: Mapping[str, str], repo: str = "", *, allow_unsigned: bool = False) -> bool:
    """校验 5 个 Apple Secrets：要么全齐，要么非官方仓整体跳过（绝不允许半配）。"""
    present = [k for k in REQUIRED_SECRETS if env.get(k, "").strip()]
    missing = [k for k in REQUIRED_SECRETS if k not in present]
    if not present:
        if repo == OFFICIAL_REPO and not allow_unsigned:
            raise SigningError(
                "官方仓库 macOS 发版缺少 Apple 签名与公证 Secrets（请确认组织 Secrets 已授权给 "
                f"{OFFICIAL_REPO}）：{', '.join(missing)}"
            )
        return False
    if missing:
        raise SigningError(f"Apple 签名与公证 Secrets 配置不完整，缺少：{', '.join(missing)}")
    return True


def require_notary_env(env: Mapping[str, str]) -> Tuple[str, str, str]:
    missing = [k for k in NOTARY_SECRETS if not env.get(k, "").strip()]
    if missing:
        raise SigningError(f"Apple 公证缺少必要环境变量：{', '.join(missing)}")
    return (
        env["APPLE_ID"].strip(),
        env["APPLE_TEAM_ID"].strip(),
        env["APPLE_APP_SPECIFIC_PASSWORD"].strip(),
    )


def decode_p12(raw: str) -> bytes:
    """解码 Base64 编码的 `.p12` 证书，并校验 DER PKCS#12 头字节。"""
    compact = "".join(raw.split())
    if not compact:
        raise SigningError("APPLE_CERTIFICATE 为空")
    try:
        data = base64.b64decode(compact, validate=True)
    except (binascii.Error, ValueError) as e:
        raise SigningError(f"APPLE_CERTIFICATE 不是合法的 Base64 数据：{e}") from e
    # DER 编码的 PKCS#12 PFX 必以 ASN.1 SEQUENCE (0x30) 开头；可即时拦截误贴 PEM/文本。
    if len(data) < 2 or data[0] != 0x30:
        raise SigningError("APPLE_CERTIFICATE 解码后不是有效的 PKCS#12 (.p12) 二进制文件")
    return data


def parse_developer_id_identity(output: str, team_id: str = "") -> Tuple[str, str]:
    """从 `security find-identity -v -p codesigning` 输出中定位唯一 Developer ID Application 身份。"""
    matches: Dict[str, str] = {}
    for line in output.splitlines():
        m = IDENTITY_RE.match(line)
        if not m:
            continue
        sha1, name = m.group(1).upper(), m.group(2)
        if name.startswith("Developer ID Application:"):
            matches[sha1] = name
    if not matches:
        raise SigningError(
            "临时钥匙串中未找到有效的 Developer ID Application 签名证书（请确认导出的是 Developer ID Application .p12 且未过期）"
        )
    if team_id:
        suffix = f"({team_id})"
        scoped = {k: v for k, v in matches.items() if suffix in v}
        if not scoped:
            found = ", ".join(sorted(matches.values()))
            raise SigningError(f"证书 Team ID 与 APPLE_TEAM_ID ({team_id}) 不匹配；钥匙串中找到：{found}")
        matches = scoped
    if len(matches) > 1:
        found = ", ".join(sorted(matches.values()))
        raise SigningError(f"钥匙串中存在多个匹配的 Developer ID Application 证书，无法消歧：{found}")
    sha1, name = next(iter(matches.items()))
    return sha1, name


def parse_notary_result(stdout: str) -> Tuple[str, str]:
    """解析 `xcrun notarytool submit --output-format json` 输出，返回 `(status, submission_id)`。"""
    text = stdout.strip()
    if not text:
        return "", ""
    try:
        payload = json.loads(text)
    except json.JSONDecodeError:
        # 某些版本可能在 JSON 前附带提示行，回退抓取最后一个 JSON 对象。
        start = text.rfind("{")
        if start < 0:
            return "", ""
        try:
            payload = json.loads(text[start:])
        except json.JSONDecodeError:
            return "", ""
    if not isinstance(payload, dict):
        return "", ""
    return str(payload.get("status", "")), str(payload.get("id", ""))


def write_github_env(values: Mapping[str, str], env_file: Optional[str] = None) -> None:
    target = env_file if env_file is not None else os.environ.get("GITHUB_ENV")
    if not target:
        return
    with open(target, "a", encoding="utf-8", newline="\n") as f:
        for key, value in values.items():
            if "\n" in value or "\r" in value:
                raise SigningError(f"环境变量 {key} 包含非法换行符")
            f.write(f"{key}={value}\n")


def _list_user_keychains() -> List[str]:
    p = _run(["security", "list-keychains", "-d", "user"])
    out: List[str] = []
    for line in p.stdout.splitlines():
        stripped = line.strip().strip('"')
        if stripped:
            out.append(stripped)
    return out


def setup_keychain(env: Mapping[str, str], *, allow_unsigned: bool = False) -> None:
    repo = env.get("GITHUB_REPOSITORY", "")
    if not validate_secret_env(env, repo, allow_unsigned=allow_unsigned):
        print("::warning::未配置 Apple 签名 Secrets，跳过 Developer ID 签名并回退到 ad-hoc 签名")
        return

    p12_bytes = decode_p12(env["APPLE_CERTIFICATE"])
    cert_password = env["APPLE_CERTIFICATE_PASSWORD"]
    team_id = env["APPLE_TEAM_ID"].strip()

    work = tempfile.mkdtemp(prefix=KEYCHAIN_DIR_PREFIX)
    os.chmod(work, 0o700)
    p12_path = os.path.join(work, "certificate.p12")
    keychain_path = os.path.join(work, "signing.keychain-db")
    keychain_password = secrets.token_urlsafe(32)

    try:
        fd = os.open(p12_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        try:
            os.write(fd, p12_bytes)
        finally:
            os.close(fd)

        _run(["security", "create-keychain", "-p", keychain_password, keychain_path])
        _run(["security", "set-keychain-settings", "-lut", "21600", keychain_path])
        _run(["security", "unlock-keychain", "-p", keychain_password, keychain_path])

        existing = [k for k in _list_user_keychains() if k != keychain_path]
        _run(["security", "list-keychains", "-d", "user", "-s", keychain_path, *existing])

        _run([
            "security", "import", p12_path,
            "-P", cert_password,
            "-A",
            "-t", "cert",
            "-f", "pkcs12",
            "-k", keychain_path,
        ])
        _run([
            "security", "set-key-partition-list",
            "-S", "apple-tool:,apple:,codesign:",
            "-s", "-k", keychain_password,
            keychain_path,
        ])

        identities = _run(["security", "find-identity", "-v", "-p", "codesigning", keychain_path])
        sha1, name = parse_developer_id_identity(identities.stdout, team_id)

        write_github_env({
            "APPLE_SIGNING_IDENTITY": sha1,
            "APPLE_KEYCHAIN_PATH": keychain_path,
        })
        print(f"Apple Developer ID ready: {name} ({sha1[:8]}...)")
    except Exception:
        subprocess.run(["security", "delete-keychain", keychain_path], capture_output=True)
        shutil.rmtree(work, ignore_errors=True)
        raise
    finally:
        if os.path.exists(p12_path):
            os.unlink(p12_path)


def codesign_binary(path: str, identity: str, keychain: str = "") -> None:
    if not os.path.isfile(path):
        raise SigningError(f"待签名二进制不存在：{path}")
    cmd = ["codesign", "--force", "--options", "runtime", "--timestamp", "--sign", identity]
    if keychain:
        cmd.extend(["--keychain", keychain])
    cmd.append(path)
    _run(cmd)
    _run(["codesign", "--verify", "--strict", "--verbose=2", path])


def notarize_file(
    path: str,
    env: Mapping[str, str],
    *,
    staple: bool = False,
    timeout: str = "20m",
) -> None:
    if not os.path.exists(path):
        raise SigningError(f"待公证产物不存在：{path}")
    apple_id, team_id, app_password = require_notary_env(env)
    print(f"Submitting for Apple notarization: {os.path.basename(path)}")
    p = _run(
        [
            "xcrun", "notarytool", "submit", path,
            "--apple-id", apple_id,
            "--team-id", team_id,
            "--password", app_password,
            "--wait",
            "--timeout", timeout,
            "--output-format", "json",
        ],
        check=False,
    )
    status, submission_id = parse_notary_result(p.stdout)
    if p.returncode != 0 or status != "Accepted":
        if submission_id:
            log_proc = _run(
                [
                    "xcrun", "notarytool", "log", submission_id,
                    "--apple-id", apple_id,
                    "--team-id", team_id,
                    "--password", app_password,
                ],
                check=False,
            )
            if log_proc.stdout.strip():
                print("=== Apple Notarization Log ===")
                print(log_proc.stdout.strip())
            if log_proc.stderr.strip():
                print(log_proc.stderr.strip(), file=sys.stderr)
        detail = (p.stderr or p.stdout or "").strip()
        raise SigningError(
            f"Apple 公证未通过（exit={p.returncode}, status={status or 'unknown'}, id={submission_id or 'n/a'}）：{detail}"
        )
    print(f"Apple notarization accepted: {os.path.basename(path)} (id={submission_id})")

    if staple:
        last_err = ""
        for attempt in range(1, 6):
            sp = _run(["xcrun", "stapler", "staple", path], check=False)
            if sp.returncode == 0:
                _run(["xcrun", "stapler", "validate", path])
                print(f"Stapled and validated: {os.path.basename(path)}")
                return
            last_err = (sp.stderr or sp.stdout or "").strip()
            print(f"stapler attempt {attempt}/5 failed, retrying in 10s: {last_err}")
            if attempt < 5:
                time.sleep(10)
        raise SigningError(f"stapler staple 连续 5 次失败：{last_err}")


def stage_binaries_for_notarization(paths: Sequence[str], stage: str) -> List[str]:
    """将待公证二进制拷贝到独立子目录，防止多个同名产物互相覆盖。"""
    staged: List[str] = []
    for idx, path in enumerate(paths):
        parent = os.path.basename(os.path.dirname(os.path.abspath(path)))
        bucket = f"{idx:02d}-{parent}" if parent else f"{idx:02d}"
        bucket_dir = os.path.join(stage, bucket)
        os.makedirs(bucket_dir, exist_ok=True)
        dst = os.path.join(bucket_dir, os.path.basename(path))
        shutil.copy2(path, dst)
        staged.append(dst)
    return staged


def sign_binaries(paths: Sequence[str], env: Mapping[str, str], *, notarize: bool = False) -> None:
    identity = env.get("APPLE_SIGNING_IDENTITY", "").strip()
    if not identity:
        print("APPLE_SIGNING_IDENTITY 未设置，跳过独立二进制 Developer ID 签名")
        return
    keychain = env.get("APPLE_KEYCHAIN_PATH", "").strip()
    for path in paths:
        codesign_binary(path, identity, keychain)
        print(f"Signed binary: {path}")

    if notarize:
        work = tempfile.mkdtemp(prefix="zenpie-notary-bins-")
        try:
            stage = os.path.join(work, "binaries")
            os.makedirs(stage)
            stage_binaries_for_notarization(paths, stage)
            zip_path = os.path.join(work, "zenpie-macos-binaries.zip")
            _run(["ditto", "-c", "-k", stage, zip_path])
            notarize_file(zip_path, env, staple=False)
        finally:
            shutil.rmtree(work, ignore_errors=True)


def cleanup_keychain(env: Mapping[str, str], keychain_override: str = "") -> None:
    keychain = (keychain_override or env.get("APPLE_KEYCHAIN_PATH", "")).strip()
    if not keychain:
        return
    subprocess.run(["security", "delete-keychain", keychain], capture_output=True)
    parent = os.path.dirname(os.path.abspath(keychain))
    if os.path.basename(parent).startswith(KEYCHAIN_DIR_PREFIX):
        shutil.rmtree(parent, ignore_errors=True)
    print("Cleaned up temporary macOS signing keychain")


# ---------------------------------------------------------------- 自测

def self_test() -> None:
    print("  · Secrets 完整性校验")
    full = {k: "val" for k in REQUIRED_SECRETS}
    assert validate_secret_env(full, OFFICIAL_REPO) is True
    assert validate_secret_env({}, "someone/zenpie-fork") is False
    assert validate_secret_env({}, OFFICIAL_REPO, allow_unsigned=True) is False
    try:
        validate_secret_env({}, OFFICIAL_REPO)
        raise AssertionError("官方仓缺少全部 Secrets 必须失败")
    except SigningError:
        pass
    partial = dict(full)
    partial.pop("APPLE_TEAM_ID")
    try:
        validate_secret_env(partial, "someone/zenpie-fork")
        raise AssertionError("半配 Secrets 必须失败")
    except SigningError:
        pass

    print("  · Base64 .p12 解码与头校验")
    raw_p12 = b"\x30\x82\x01\x00dummy-pkcs12"
    encoded = base64.b64encode(raw_p12).decode("ascii")
    wrapped = encoded[:8] + "\n  " + encoded[8:] + "\r\n"
    assert decode_p12(wrapped) == raw_p12
    for bad in ("", "not-valid-base64!!!", base64.b64encode(b"-----BEGIN CERTIFICATE-----").decode("ascii")):
        try:
            decode_p12(bad)
            raise AssertionError(f"非法 P12 未拦截：{bad!r}")
        except SigningError:
            pass

    print("  · find-identity 解析与 Team ID 消歧")
    sample = """
  1) 0123456789ABCDEF0123456789ABCDEF01234567 "Apple Development: Dev (DEV1234567)"
  2) AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA "Developer ID Application: ZenAppDev (TEAM000001)"
  3) BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB "Developer ID Application: Other Org (TEAM999999)"
  4) CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC "Developer ID Application: Revoked (TEAM000001)" (CSSMERR_TP_CERT_REVOKED)
     4 valid identities found
"""
    sha1, name = parse_developer_id_identity(sample, "TEAM000001")
    assert sha1 == "A" * 40 and "TEAM000001" in name
    try:
        parse_developer_id_identity(sample, "")
        raise AssertionError("多证书无 Team ID 应拒绝消歧")
    except SigningError:
        pass
    try:
        parse_developer_id_identity(sample, "UNKNOWN123")
        raise AssertionError("Team ID 不匹配必须失败")
    except SigningError:
        pass
    try:
        parse_developer_id_identity('  1) ' + 'F' * 40 + ' "Apple Development: Dev (DEV)"\n', "DEV")
        raise AssertionError("缺少 Developer ID Application 必须失败")
    except SigningError:
        pass

    print("  · notarytool JSON 结果解析")
    assert parse_notary_result('{"id":"abc-123","status":"Accepted","message":"Processing complete"}') == (
        "Accepted",
        "abc-123",
    )
    assert parse_notary_result('Conducting pre-submission checks\n{"id":"def-456","status":"Invalid"}') == (
        "Invalid",
        "def-456",
    )
    assert parse_notary_result("not json") == ("", "")

    print("  · GITHUB_ENV 写入")
    with tempfile.TemporaryDirectory(prefix="zenpie-macos-sign-test-") as tmp:
        env_file = os.path.join(tmp, "github_env")
        write_github_env({"APPLE_SIGNING_IDENTITY": "A" * 40, "APPLE_KEYCHAIN_PATH": "/tmp/k"}, env_file)
        with open(env_file, encoding="utf-8") as f:
            lines = f.read().splitlines()
        assert lines == [f"APPLE_SIGNING_IDENTITY={'A' * 40}", "APPLE_KEYCHAIN_PATH=/tmp/k"], lines

        print("  · 同名二进制公证暂存无冲突")
        dir_a = os.path.join(tmp, "a")
        dir_b = os.path.join(tmp, "b")
        os.makedirs(dir_a)
        os.makedirs(dir_b)
        p_a = os.path.join(dir_a, "zenpie")
        p_b = os.path.join(dir_b, "zenpie")
        with open(p_a, "wb") as f:
            f.write(b"binary-a")
        with open(p_b, "wb") as f:
            f.write(b"binary-b")
        stage = os.path.join(tmp, "notary-stage")
        os.makedirs(stage)
        staged = stage_binaries_for_notarization([p_a, p_b], stage)
        assert len(staged) == 2 and staged[0] != staged[1], staged
        assert open(staged[0], "rb").read() == b"binary-a"
        assert open(staged[1], "rb").read() == b"binary-b"

    print("macos_sign self-test: ok")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--self-test", action="store_true")
    sub = ap.add_subparsers(dest="cmd")

    p_setup = sub.add_parser("setup", help="导入 P12 证书到临时钥匙串并写入 GITHUB_ENV")
    p_setup.add_argument("--allow-unsigned", action="store_true", help="即使在官方仓也允许无 Secrets 跳过")

    p_bins = sub.add_parser("sign-binaries", help="签名独立 Mach-O 二进制并可选提交公证")
    p_bins.add_argument("binaries", nargs="+")
    p_bins.add_argument("--notarize", action="store_true")

    p_notarize = sub.add_parser("notarize", help="提交产物公证并可选装订票据")
    p_notarize.add_argument("path")
    p_notarize.add_argument("--staple", action="store_true")
    p_notarize.add_argument("--timeout", default="20m")

    p_clean = sub.add_parser("cleanup", help="清理临时钥匙串")
    p_clean.add_argument("--keychain", default="")

    a = ap.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not a.cmd:
        ap.error("需要子命令（setup / sign-binaries / notarize / cleanup）或 --self-test")
    try:
        if a.cmd == "setup":
            setup_keychain(os.environ, allow_unsigned=a.allow_unsigned)
        elif a.cmd == "sign-binaries":
            sign_binaries(a.binaries, os.environ, notarize=a.notarize)
        elif a.cmd == "notarize":
            notarize_file(a.path, os.environ, staple=a.staple, timeout=a.timeout)
        elif a.cmd == "cleanup":
            cleanup_keychain(os.environ, keychain_override=a.keychain)
    except SigningError as e:
        print(f"::error::macos_sign: {e}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
