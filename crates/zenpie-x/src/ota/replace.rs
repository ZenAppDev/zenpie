//! 三平台单二进制 OTA 原子替换器（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
//!
//! - 跨进程排他锁（`<first-target>.zenpie-update-lock`，永不 unlink）串行化兄弟替换器；
//! - 幂等校验：若目标文件已全部匹配预期 SHA-256，后到替换器跳过覆盖仅按自身 `relaunch` 决定重启；
//! - 整组事务：全部校验 → 全部拷贝至 `.zenpie-incoming` 并校验（第 3 重）→ 逐个备份至 `.zenpie-previous`
//!   → 逐个原子替换到位 → 全部复验目标 SHA-256（第 4 重）；任一失败按 `.zenpie-previous` 整组回滚；
//! - Unix：严格单引号转义的脱离 `/bin/sh` 脚本 + 同目录原子 `mkdir` 锁 + 新 inode `mv -f`；
//! - Windows：可执行文件自拷贝脱离 helper（`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP |
//!   CREATE_BREAKAWAY_FROM_JOB` 回退）+ 继承管道等待原进程退出（零 PID 复用竞态、零 unsafe）。

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

use crate::{suffixed, unique_stamp};

use super::archive::sha256_file;
use super::{APPLY_ARG, OtaError, PendingManifest};

/// Windows 杀软或句柄释放时的重试次数与间隔。
const REPLACE_MAX_RETRIES: u32 = 30;
const CLEANUP_MAX_RETRIES: u32 = 10;
const COPY_MAX_RETRIES: u32 = 10;
const BRIEF_CLEANUP_RETRIES: u32 = 5;

/// `--zenpie-apply-update` 辅助模式解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyArgs {
    /// 待应用清单路径（`<data-dir>/update/manifest.json`）。
    pub manifest: PathBuf,
    /// 需要等待退出的宿主 PID（`0` 表示不等待）。
    pub wait_pid: u32,
    /// 替换完成后是否重新拉起主程序。
    pub relaunch: bool,
}

/// 在 `main()` 最早期拦截 `--zenpie-apply-update`（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
///
/// 未命中时返回 `Ok(None)`，命中但参数不完整时返回 `Err`。
pub fn parse_apply_args<I, S>(args: I) -> Result<Option<ApplyArgs>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let owned: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    parse_apply_args_os(owned.iter().map(OsStr::new))
}

/// [`parse_apply_args`] 的 `OsStr` 版本：直接解析 `std::env::args_os()`，避免在 Windows 上因非 UTF-8 参数 panic 或丢失路径字符。
pub fn parse_apply_args_os<I, S>(args: I) -> Result<Option<ApplyArgs>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let list: Vec<std::ffi::OsString> = args
        .into_iter()
        .map(|s| s.as_ref().to_os_string())
        .collect();
    let apply_os = OsStr::new(APPLY_ARG);
    if !list.iter().any(|a| a.as_os_str() == apply_os) {
        return Ok(None);
    }
    let mut manifest: Option<PathBuf> = None;
    let mut wait_pid: u32 = 0;
    let mut relaunch = false;
    let mut it = list.into_iter();
    while let Some(arg) = it.next() {
        if arg.as_os_str() == apply_os {
            continue;
        }
        match arg.to_str() {
            Some("--manifest") => {
                let v = it
                    .next()
                    .ok_or_else(|| "--manifest 缺少路径参数".to_string())?;
                manifest = Some(PathBuf::from(v));
            }
            Some("--wait-pid") => {
                let v = it.next().ok_or_else(|| "--wait-pid 缺少 PID".to_string())?;
                let s = v.to_string_lossy();
                wait_pid = s
                    .parse::<u32>()
                    .map_err(|_| format!("--wait-pid `{s}` 不是有效整数"))?;
            }
            Some("--relaunch") => relaunch = true,
            _ => {}
        }
    }
    let manifest = manifest.ok_or_else(|| format!("{APPLY_ARG} 需要 --manifest <path>"))?;
    Ok(Some(ApplyArgs {
        manifest,
        wait_pid,
        relaunch,
    }))
}

/// 进程内执行 `--zenpie-apply-update`（Windows 自拷贝脱离 helper 及跨平台单元测试共用）。
///
/// 若 `wait_stdin_eof` 为 `true`，先阻塞读取 stdin 至 EOF：父进程退出（含崩溃或强杀）时
/// 内核立即关闭管道写端，实现抗 PID 复用且零 unsafe 的精准等待；随后若指定了 `wait_pid`，
/// 再做一次进程退出确认，确保 Windows 进程收尾阶段已彻底释放 `.exe` 映像锁与单实例命名管道。
pub fn run_apply_helper(args: &ApplyArgs, wait_stdin_eof: bool) -> Result<(), OtaError> {
    if wait_stdin_eof {
        let mut sink = Vec::new();
        let _ = io::stdin().read_to_end(&mut sink);
    }
    if args.wait_pid != 0 {
        wait_for_pid_exit(args.wait_pid);
    }
    let res = apply_manifest_atomic(&args.manifest, args.relaunch);
    record_apply_diagnostic(&args.manifest, &res);
    res
}

/// 在 `<data-dir>/update/last-apply-error.txt` 记录最近一次脱离 helper 的失败原因（成功时自动清理），
/// 避免 Windows `WINDOWS_GUI` 子系统下 stderr 丢弃后无法排障。
fn record_apply_diagnostic(manifest_path: &Path, res: &Result<(), OtaError>) {
    let Some(dir) = manifest_path.parent() else {
        return;
    };
    let diag = dir.join("last-apply-error.txt");
    match res {
        Ok(()) => {
            let _ = crate::remove_if_exists(&diag);
        }
        Err(e) => {
            let _ = crate::atomic_write(&diag, format!("{e}\n").as_bytes());
        }
    }
}

/// 持久化更新锁路径（永不 unlink，确保并发兄弟替换器锁住同一内核对象）。
pub fn lock_path_for(target: &Path) -> PathBuf {
    suffixed(target, ".zenpie-update-lock")
}

/// 检查目标目录是否可写（只读挂载 `.dmg` 或系统目录 `/usr/bin` 提前返回清晰错误）。
pub fn ensure_target_writable(target_dir: &Path) -> Result<(), OtaError> {
    let probe = tempfile::Builder::new()
        .prefix(".zenpie-write-probe-")
        .tempfile_in(target_dir)
        .map_err(|e| {
            OtaError::TargetNotWritable(format!(
                "安装目录 {} 不可写（请移至可写路径或手动下载安装）：{e}",
                target_dir.display()
            ))
        })?;
    drop(probe);
    Ok(())
}

/// 跨进程排他锁保护下的原子替换（含第 3、第 4 重 SHA-256 与全量回滚）。
pub fn apply_manifest_atomic(manifest_path: &Path, relaunch: bool) -> Result<(), OtaError> {
    let raw = fs::read(manifest_path)
        .map_err(|e| OtaError::Io(format!("{}: {e}", manifest_path.display())))?;
    let manifest: PendingManifest = serde_json::from_slice(&raw)
        .map_err(|e| OtaError::InvalidManifest(format!("解析清单失败：{e}")))?;
    if manifest.entries.is_empty() {
        return Err(OtaError::InvalidManifest("清单没有待替换二进制".into()));
    }
    let update_dir = manifest_path
        .parent()
        .ok_or_else(|| OtaError::InvalidManifest("清单缺少父目录".into()))?;

    // 1. 抢占持久化跨进程排他锁（永不 unlink）
    let lock_path = lock_path_for(&manifest.entries[0].target_path);
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| OtaError::Io(format!("{}: {e}", parent.display())))?;
    }
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|e| OtaError::Io(format!("{}: {e}", lock_path.display())))?;
    lock_file
        .lock()
        .map_err(|e| OtaError::Replace(format!("无法获取更新排他锁：{e}")))?;

    // 2. 幂等校验：若兄弟替换器已完成全部目标替换，直接跳过写盘，仅按自身 relaunch 决定是否拉起
    let already_applied = manifest.entries.iter().all(|e| {
        e.target_path.is_file()
            && sha256_file(&e.target_path)
                .map(|actual| actual == e.sha256)
                .unwrap_or(false)
    });

    if !already_applied {
        // 3. 校验全部 `.pending` 源文件 SHA-256
        let mut pairs: Vec<(PathBuf, PathBuf, String)> = Vec::with_capacity(manifest.entries.len());
        for entry in &manifest.entries {
            let pending = update_dir.join(&entry.pending_file);
            let actual = sha256_file(&pending)?;
            if actual != entry.sha256 {
                return Err(OtaError::ChecksumMismatch {
                    what: format!("暂存文件 {}", entry.pending_file),
                    expected: entry.sha256.clone(),
                    actual,
                });
            }
            pairs.push((pending, entry.target_path.clone(), entry.sha256.clone()));
        }

        // 4. 全部拷贝至目标同目录 `.zenpie-incoming` 并做第 3 重 SHA-256 校验（解决跨盘符 rename）
        let mut incoming_paths = Vec::with_capacity(pairs.len());
        for (pending, target, expected_sha) in &pairs {
            let incoming = suffixed(target, ".zenpie-incoming");
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| OtaError::Io(format!("{}: {e}", parent.display())))?;
            }
            copy_file_synced(pending, &incoming)?;
            let actual = sha256_file(&incoming)?;
            if actual != *expected_sha {
                for p in &incoming_paths {
                    let _ = fs::remove_file(p);
                }
                let _ = fs::remove_file(&incoming);
                return Err(OtaError::ChecksumMismatch {
                    what: format!("同目录副本 {}", incoming.display()),
                    expected: expected_sha.clone(),
                    actual,
                });
            }
            set_executable_if_unix(&incoming)?;
            incoming_paths.push(incoming);
        }

        // 5. 逐个备份原目标 → 原子替换到位 → 第 4 重复验；任一步失败全组回滚
        let mut backed_up: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
        let mut replace_err: Option<OtaError> = None;

        for ((_, target, expected_sha), incoming) in pairs.iter().zip(incoming_paths.iter()) {
            if target.is_dir() {
                replace_err = Some(OtaError::Replace(format!(
                    "目标路径 {} 是目录而非可执行文件",
                    target.display()
                )));
                break;
            }
            let default_previous = suffixed(target, ".zenpie-previous");
            let _ = remove_file_with_retry(&default_previous, 3);
            // Windows 上若旧进程仍持有上次残留的 `.zenpie-previous` 映像映射，直接覆盖会报
            // ERROR_ACCESS_DENIED (5)；退化为带唯一后缀的备份名，避免阻塞后续更新。
            let previous = if cfg!(windows) && default_previous.exists() {
                suffixed(target, &format!(".zenpie-previous.{}", unique_stamp()))
            } else {
                default_previous
            };
            let had_existing = target.exists();
            if had_existing && let Err(e) = rename_with_retry(target, &previous) {
                replace_err = Some(OtaError::Replace(format!(
                    "备份旧版本 {} 失败：{e}",
                    target.display()
                )));
                break;
            }
            backed_up.push((target.clone(), previous, had_existing));
            if let Err(e) = rename_with_retry(incoming, target) {
                replace_err = Some(OtaError::Replace(format!(
                    "替换目标 {} 失败：{e}",
                    target.display()
                )));
                break;
            }
            match sha256_file(target) {
                Ok(actual) if actual == *expected_sha => {}
                Ok(actual) => {
                    replace_err = Some(OtaError::ChecksumMismatch {
                        what: format!("替换后目标 {}", target.display()),
                        expected: expected_sha.clone(),
                        actual,
                    });
                    break;
                }
                Err(e) => {
                    replace_err = Some(e);
                    break;
                }
            }
        }

        if let Some(err) = replace_err {
            // 整组回滚到升级前一致版本
            for (target, previous, had_existing) in backed_up.into_iter().rev() {
                let _ = remove_file_with_retry(&target, 5);
                if had_existing && previous.exists() {
                    let _ = rename_with_retry(&previous, &target);
                }
            }
            for incoming in &incoming_paths {
                let _ = fs::remove_file(incoming);
            }
            return Err(err);
        }

        // 6. macOS `.app` 包同步刷新 Info.plist 版本（非签名/ad-hoc 场景）
        #[cfg(target_os = "macos")]
        {
            if let Some(first) = manifest.entries.first() {
                let _ = update_macos_info_plist(&first.target_path, &manifest.version);
            }
        }

        // 7. 清理 `.zenpie-previous`（Windows 杀软瞬时占用重试最多 10 次）
        for (_, previous, had_existing) in backed_up {
            if had_existing {
                let _ = remove_file_with_retry(&previous, CLEANUP_MAX_RETRIES);
            }
        }
    }

    drop(lock_file);

    // 8. 按 relaunch 决定是否拉起新版本
    if relaunch {
        let relaunch_target = manifest
            .relaunch_target
            .as_ref()
            .or_else(|| manifest.entries.first().map(|e| &e.target_path));
        if let Some(exe) = relaunch_target {
            let args: Vec<&str> = manifest.relaunch_args.iter().map(String::as_str).collect();
            spawn_detached(exe, &args)?;
        }
    }
    Ok(())
}

/// 装弹后的替换器句柄：在 Windows 上持有子进程 stdin 管道写端，
/// 宿主进程退出（含崩溃）时内核自动关闭管道以立即唤醒脱离 helper。
#[derive(Debug)]
pub struct ArmedReplacer {
    /// 替换器脚本或脱离辅助进程路径。
    pub artifact: PathBuf,
    _keep_stdin: Option<ChildStdin>,
    _child: Option<Child>,
}

impl ArmedReplacer {
    /// 主动取消尚未触发的替换器（例如被新版下载或「立即重启更新」取代）。
    ///
    /// 必须先终止子进程并等待其退出，再关闭 `_keep_stdin` 与删除临时 helper 文件，
    /// 避免在 Windows 上先关管道意外唤醒旧 helper 抢先替换运行中的二进制。
    pub fn cancel(mut self) {
        if let Some(mut child) = self._child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(self._keep_stdin.take());
        let _ = remove_file_with_retry(&self.artifact, BRIEF_CLEANUP_RETRIES);
    }

    /// 交由操作系统在当前进程真正退出时再关闭 stdin 管道唤醒替换器，
    /// 避免后台线程或控制结构体提前 `Drop` 在窗口尚未关闭时误触发替换。
    pub fn keep_until_exit(self) {
        std::mem::forget(self);
    }
}

/// 装弹平台原生替换器（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
///
/// - Unix：生成严格单引号转义的 `/bin/sh` 脚本并在后台启动；
/// - Windows：自拷贝当前可执行文件为唯一 helper 并以脱离进程组启动。
pub fn arm_replacer(
    data_dir: &Path,
    manifest_path: &Path,
    current_exe: &Path,
    relaunch: bool,
) -> Result<ArmedReplacer, OtaError> {
    let raw = fs::read(manifest_path)
        .map_err(|e| OtaError::Io(format!("{}: {e}", manifest_path.display())))?;
    let manifest: PendingManifest = serde_json::from_slice(&raw)
        .map_err(|e| OtaError::InvalidManifest(format!("解析清单失败：{e}")))?;
    if let Some(first) = manifest.entries.first()
        && let Some(dir) = first.target_path.parent()
    {
        ensure_target_writable(dir)?;
    }
    #[cfg(unix)]
    {
        let _ = current_exe;
        arm_unix_script(data_dir, manifest_path, &manifest, relaunch)
    }
    #[cfg(windows)]
    {
        let _ = manifest;
        arm_windows_helper(data_dir, manifest_path, current_exe, relaunch)
    }
}

/// 严格 POSIX 单引号转义：把 `'` 替换为 `'\''`，确保 `$`、`` ` ``、`"` 保持字面量。
pub fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// 生成 Unix 原子替换 `/bin/sh` 脚本（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
///
/// 单独公开以便在跨平台单元测试中校验严格单引号转义、新 inode `mv -f` 与回滚分支。
pub fn render_unix_script(
    manifest_path: &Path,
    manifest: &PendingManifest,
    wait_pid: u32,
    relaunch: bool,
) -> Result<String, OtaError> {
    let update_dir = manifest_path
        .parent()
        .ok_or_else(|| OtaError::InvalidManifest("清单缺少父目录".into()))?;
    let first_target = manifest
        .entries
        .first()
        .ok_or_else(|| OtaError::InvalidManifest("清单为空".into()))?
        .target_path
        .clone();
    let lock_dir = suffixed(&first_target, ".zenpie-update-lock.d");
    let relaunch_target = manifest
        .relaunch_target
        .as_ref()
        .unwrap_or(&first_target)
        .to_string_lossy()
        .into_owned();

    let mut s = String::new();
    s.push_str("#!/bin/sh\nset -eu\n");
    s.push_str("SCRIPT_SELF=\"$0\"\n");
    s.push_str(&format!("WAIT_PID={wait_pid}\n"));
    s.push_str(&format!(
        "LOCK_DIR={}\n",
        shell_quote(&lock_dir.to_string_lossy())
    ));
    s.push_str(&format!("RELAUNCH={}\n", u8::from(relaunch)));
    s.push_str(&format!(
        "RELAUNCH_TARGET={}\n",
        shell_quote(&relaunch_target)
    ));
    s.push_str(
        r#"
sha256_of() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    sha256sum "$1" | awk '{print $1}'
  fi
}

cleanup() {
  if [ "$LOCK_ACQUIRED" -eq 1 ]; then
    rmdir "$LOCK_DIR" 2>/dev/null || true
  fi
  rm -f "$SCRIPT_SELF" 2>/dev/null || true
}
LOCK_ACQUIRED=0
trap cleanup EXIT

if [ "$WAIT_PID" -gt 0 ]; then
  i=0
  while kill -0 "$WAIT_PID" 2>/dev/null; do
    sleep 0.1
    i=$((i + 1))
    if [ "$i" -gt 36000 ]; then
      exit 1
    fi
  done
fi

lock_i=0
while ! mkdir "$LOCK_DIR" 2>/dev/null; do
  sleep 0.1
  lock_i=$((lock_i + 1))
  if [ "$lock_i" -gt 3000 ]; then
    exit 1
  fi
done
LOCK_ACQUIRED=1
"#,
    );

    // 幂等检查：全部目标是否已是预期 SHA-256
    s.push_str("ALREADY=1\n");
    for entry in &manifest.entries {
        let target = shell_quote(&entry.target_path.to_string_lossy());
        let sha = shell_quote(&entry.sha256);
        s.push_str(&format!(
            "if [ ! -f {target} ] || [ \"$(sha256_of {target})\" != {sha} ]; then ALREADY=0; fi\n"
        ));
    }

    s.push_str("if [ \"$ALREADY\" -eq 0 ]; then\n");
    // 准备回滚函数
    s.push_str("  rollback() {\n");
    for entry in manifest.entries.iter().rev() {
        let target = shell_quote(&entry.target_path.to_string_lossy());
        let prev = shell_quote(&suffixed(&entry.target_path, ".zenpie-previous").to_string_lossy());
        let inc = shell_quote(&suffixed(&entry.target_path, ".zenpie-incoming").to_string_lossy());
        s.push_str(&format!("    rm -f {inc} 2>/dev/null || true\n"));
        s.push_str(&format!(
            "    if [ -f {prev} ]; then mv -f {prev} {target} 2>/dev/null || true; fi\n"
        ));
    }
    s.push_str("  }\n");

    // 第 3 重：全部拷贝至同目录 `.zenpie-incoming` 并校验 SHA-256
    for entry in &manifest.entries {
        let pending = shell_quote(&update_dir.join(&entry.pending_file).to_string_lossy());
        let inc = shell_quote(&suffixed(&entry.target_path, ".zenpie-incoming").to_string_lossy());
        let sha = shell_quote(&entry.sha256);
        s.push_str(&format!("  cp {pending} {inc}\n"));
        s.push_str(&format!("  chmod +x {inc}\n"));
        s.push_str(&format!(
            "  if [ \"$(sha256_of {inc})\" != {sha} ]; then rollback; exit 1; fi\n"
        ));
    }

    // 备份原文件（cp -p 保留权限）并原子 mv -f 到位（新 inode，保护 Apple Silicon 签名页）
    for entry in &manifest.entries {
        let target = shell_quote(&entry.target_path.to_string_lossy());
        let prev = shell_quote(&suffixed(&entry.target_path, ".zenpie-previous").to_string_lossy());
        let inc = shell_quote(&suffixed(&entry.target_path, ".zenpie-incoming").to_string_lossy());
        let sha = shell_quote(&entry.sha256);
        s.push_str(&format!(
            "  if [ -f {target} ]; then cp -p {target} {prev}; fi\n"
        ));
        s.push_str(&format!(
            "  if ! mv -f {inc} {target}; then rollback; exit 1; fi\n"
        ));
        s.push_str(&format!("  chmod +x {target}\n"));
        // 第 4 重：复验替换后目标 SHA-256
        s.push_str(&format!(
            "  if [ \"$(sha256_of {target})\" != {sha} ]; then rollback; exit 1; fi\n"
        ));
    }

    // macOS `.app` 包同步更新 `Contents/Info.plist` 版本号
    if let Some(macos_dir) = first_target.parent()
        && macos_dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
        && let Some(contents_dir) = macos_dir.parent()
        && contents_dir.file_name().and_then(|n| n.to_str()) == Some("Contents")
    {
        let plist = shell_quote(&contents_dir.join("Info.plist").to_string_lossy());
        let short_ver = shell_quote(&manifest.version);
        let bundle_ver = shell_quote(
            &super::SemVer::parse(&manifest.version)
                .map(|v| v.macos_bundle_version())
                .unwrap_or_else(|| manifest.version.clone()),
        );
        s.push_str(&format!(
            "  if command -v plutil >/dev/null 2>&1 && [ -f {plist} ]; then\n"
        ));
        s.push_str(&format!(
            "    plutil -replace CFBundleShortVersionString -string {short_ver} {plist} 2>/dev/null || true\n"
        ));
        s.push_str(&format!(
            "    plutil -replace CFBundleVersion -string {bundle_ver} {plist} 2>/dev/null || true\n"
        ));
        s.push_str("  fi\n");
    }

    // 全部校验通过后清理 `.zenpie-previous`
    for entry in &manifest.entries {
        let prev = shell_quote(&suffixed(&entry.target_path, ".zenpie-previous").to_string_lossy());
        s.push_str(&format!("  rm -f {prev} 2>/dev/null || true\n"));
    }
    s.push_str("fi\n");

    let extra_args: String = manifest
        .relaunch_args
        .iter()
        .map(|a| format!(" {}", shell_quote(a)))
        .collect();
    s.push_str(&format!(
        r#"
if [ "$LOCK_ACQUIRED" -eq 1 ]; then
  rmdir "$LOCK_DIR" 2>/dev/null || true
  LOCK_ACQUIRED=0
fi
if [ "$RELAUNCH" -eq 1 ]; then
  nohup "$RELAUNCH_TARGET"{extra_args} >/dev/null 2>&1 </dev/null &
fi
"#
    ));
    Ok(s)
}

#[cfg(unix)]
fn arm_unix_script(
    data_dir: &Path,
    manifest_path: &Path,
    manifest: &PendingManifest,
    relaunch: bool,
) -> Result<ArmedReplacer, OtaError> {
    use std::os::unix::fs::PermissionsExt;
    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", update_dir.display())))?;
    let pid = std::process::id();
    let script_path = update_dir.join(format!("update-{}.sh", unique_stamp()));
    let body = render_unix_script(manifest_path, manifest, pid, relaunch)?;
    crate::atomic_write(&script_path, body.as_bytes())
        .map_err(|e| OtaError::Io(format!("{}: {e}", script_path.display())))?;
    fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700))
        .map_err(|e| OtaError::Io(format!("{}: {e}", script_path.display())))?;

    let child = Command::new("/bin/sh")
        .arg(&script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| OtaError::Replace(format!("无法启动 Unix 替换脚本：{e}")))?;

    Ok(ArmedReplacer {
        artifact: script_path,
        _keep_stdin: None,
        _child: Some(child),
    })
}

#[cfg(windows)]
fn arm_windows_helper(
    data_dir: &Path,
    manifest_path: &Path,
    current_exe: &Path,
    relaunch: bool,
) -> Result<ArmedReplacer, OtaError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let no_window = crate::process::CREATE_NO_WINDOW;

    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", update_dir.display())))?;
    let pid = std::process::id();
    let helper_path = update_dir.join(format!("zenpie-update-helper-{}.exe", unique_stamp()));
    copy_file_synced(current_exe, &helper_path)?;

    let pid_str = pid.to_string();
    let spawn_with = |flags: u32| -> io::Result<Child> {
        let mut cmd = Command::new(&helper_path);
        // 直接传递 OsStr 路径，保留任意空格/Unicode 路径字符，不做 lossy UTF-8 转换
        cmd.arg(APPLY_ARG)
            .arg("--manifest")
            .arg(manifest_path)
            .arg("--wait-pid")
            .arg(&pid_str);
        if relaunch {
            cmd.arg("--relaunch");
        }
        cmd.creation_flags(flags)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };

    let mut child =
        match spawn_with(no_window | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(c) => c,
            // Job 不允许脱离时自动回退去掉 CREATE_BREAKAWAY_FROM_JOB（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）
            Err(e) if e.raw_os_error() == Some(5) => {
                spawn_with(no_window | CREATE_NEW_PROCESS_GROUP)
                    .map_err(|e| OtaError::Replace(format!("无法启动 Windows 更新助手：{e}")))?
            }
            Err(e) => {
                return Err(OtaError::Replace(format!("无法启动 Windows 更新助手：{e}")));
            }
        };
    let keep_stdin = child.stdin.take();
    Ok(ArmedReplacer {
        artifact: helper_path,
        _keep_stdin: keep_stdin,
        _child: Some(child),
    })
}

fn copy_file_synced(src: &Path, dst: &Path) -> Result<(), OtaError> {
    for attempt in 0..=COPY_MAX_RETRIES {
        let res = (|| -> io::Result<()> {
            let mut reader = File::open(src)?;
            let mut writer = File::create(dst)?;
            io::copy(&mut reader, &mut writer)?;
            writer.sync_all()
        })();
        match res {
            Ok(()) => return Ok(()),
            Err(e) if is_retryable_windows_lock(&e) && attempt < COPY_MAX_RETRIES => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                return Err(OtaError::Io(format!(
                    "拷贝 {} -> {}: {e}",
                    src.display(),
                    dst.display()
                )));
            }
        }
    }
    Err(OtaError::Io(format!(
        "拷贝 {} -> {} 重试耗尽",
        src.display(),
        dst.display()
    )))
}

fn set_executable_if_unix(path: &Path) -> Result<(), OtaError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|e| OtaError::Io(format!("{}: {e}", path.display())))?;
    }
    let _ = path;
    Ok(())
}

fn is_retryable_windows_lock(e: &io::Error) -> bool {
    cfg!(windows)
        && (e.kind() == io::ErrorKind::PermissionDenied
            || matches!(e.raw_os_error(), Some(32) | Some(33) | Some(5)))
}

pub(crate) fn rename_with_retry(src: &Path, dst: &Path) -> io::Result<()> {
    let mut last_err = None;
    for attempt in 0..=REPLACE_MAX_RETRIES {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) if is_retryable_windows_lock(&e) && attempt < REPLACE_MAX_RETRIES => {
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("重命名重试耗尽")))
}

/// Windows 上清除只读文件属性（Unix 上为空操作，绝不放宽 `o+w` 权限位）。
#[cfg(windows)]
#[expect(
    clippy::permissions_set_readonly_false,
    reason = "Windows-only FILE_ATTRIBUTE_READONLY clear; Unix branch is a no-op"
)]
fn clear_windows_readonly(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

#[cfg(not(windows))]
fn clear_windows_readonly(_path: &Path) {}

fn remove_file_backoff(path: &Path, max_retries: u32, delay_ms: u64) -> io::Result<()> {
    let mut last_err = None;
    for attempt in 0..=max_retries {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if is_retryable_windows_lock(&e) && attempt < max_retries => {
                if attempt == 0 {
                    clear_windows_readonly(path);
                }
                last_err = Some(e);
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("删除重试耗尽")))
}

pub(crate) fn remove_file_with_retry(path: &Path, max_retries: u32) -> io::Result<()> {
    remove_file_backoff(path, max_retries, 200)
}

/// 启动期短促重试删除（最多 250ms），覆盖刚完成重启拉起、正处于最后退出收尾的 Windows helper。
pub(crate) fn remove_file_brief_retry(path: &Path) {
    let _ = remove_file_backoff(path, BRIEF_CLEANUP_RETRIES, 50);
}

fn spawn_detached(exe: &Path, args: &[&str]) -> Result<(), OtaError> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let no_window = crate::process::CREATE_NO_WINDOW;
        let spawn_with = |flags: u32| -> io::Result<Child> {
            Command::new(exe)
                .args(args)
                .creation_flags(flags)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        };
        match spawn_with(no_window | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(_) => Ok(()),
            Err(e) if e.raw_os_error() == Some(5) => {
                spawn_with(no_window | CREATE_NEW_PROCESS_GROUP)
                    .map(|_| ())
                    .map_err(|e| OtaError::Replace(format!("无法重新拉起 {}: {e}", exe.display())))
            }
            Err(e) => Err(OtaError::Replace(format!(
                "无法重新拉起 {}: {e}",
                exe.display()
            ))),
        }
    }
    #[cfg(not(windows))]
    {
        Command::new(exe)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| OtaError::Replace(format!("无法重新拉起 {}: {e}", exe.display())))
    }
}

/// 解析 Windows `tasklist /FI "PID eq <pid>" /NH /FO CSV` 输出，精确校验第 2 列（PID 列），
/// 避免仅做子串匹配误命中镜像名、会话号或本地化提示文案。
#[cfg(any(windows, test))]
pub(crate) fn parse_tasklist_csv_has_pid(stdout: &str, pid: u32) -> bool {
    let want = pid.to_string();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        // 第 1 列（Image Name）结束于 `","`
        let Some((_, after_img)) = rest.split_once("\",\"") else {
            continue;
        };
        let Some((pid_col, _)) = after_img.split_once('"') else {
            continue;
        };
        if pid_col == want {
            return true;
        }
    }
    false
}

/// 等待指定 PID 退出（用于管道 EOF 后的退出收尾确认及无管道兜底）。
fn wait_for_pid_exit(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    for _ in 0..300 {
        if !is_pid_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(unix)]
fn is_unix_zombie_state(state: &str) -> bool {
    matches!(
        state.trim().as_bytes().first().copied(),
        Some(b'Z' | b'z' | b'X' | b'x')
    )
}

#[cfg(target_os = "linux")]
fn parse_linux_proc_stat_state(stat: &str) -> Option<&str> {
    let rparen = stat.rfind(')')?;
    stat.get(rparen + 1..)?.split_whitespace().next()
}

/// 探活指定 PID（纯安全实现，零 unsafe）。
///
/// 在 Unix 上显式排除尚未被父进程 `wait` 回收的僵尸进程（`Z` 状态），
/// 避免同进程拉起的子进程已优雅退出却被 `kill -0` 误判为存活。
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => {
                return parse_linux_proc_stat_state(&stat)
                    .is_some_and(|state| !is_unix_zombie_state(state));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && Path::new("/proc/self").exists() => {
                return false;
            }
            Err(_) => {}
        }
    }
    #[cfg(unix)]
    {
        let pid_str = pid.to_string();
        if let Ok(out) = Command::new("ps")
            .args(["-o", "state=", "-p", &pid_str])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        {
            if !out.status.success() {
                return false;
            }
            let state = String::from_utf8_lossy(&out.stdout);
            return !state.trim().is_empty() && !is_unix_zombie_state(&state);
        }
        Command::new("kill")
            .args(["-0", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .stdin(Stdio::null());
        crate::process::configure_no_window(&mut cmd);
        cmd.output()
            .map(|o| {
                o.status.success()
                    && parse_tasklist_csv_has_pid(&String::from_utf8_lossy(&o.stdout), pid)
            })
            .unwrap_or(false)
    }
}

/// 若运行于 `ZenPie.app/Contents/MacOS/` 内，同步更新 `Contents/Info.plist` 版本号。
#[cfg(target_os = "macos")]
fn update_macos_info_plist(exe: &Path, version: &str) -> io::Result<()> {
    let Some(macos_dir) = exe.parent() else {
        return Ok(());
    };
    if macos_dir.file_name().and_then(|s| s.to_str()) != Some("MacOS") {
        return Ok(());
    }
    let Some(contents_dir) = macos_dir.parent() else {
        return Ok(());
    };
    if contents_dir.file_name().and_then(|s| s.to_str()) != Some("Contents") {
        return Ok(());
    }
    let plist_path = contents_dir.join("Info.plist");
    if !plist_path.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&plist_path)?;
    let bundle_version = super::SemVer::parse(version)
        .map(|v| v.macos_bundle_version())
        .unwrap_or_else(|| version.to_string());
    let updated = replace_plist_key(
        &replace_plist_key(&text, "CFBundleShortVersionString", version),
        "CFBundleVersion",
        &bundle_version,
    );
    if updated != text {
        crate::atomic_write(&plist_path, updated.as_bytes())?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn replace_plist_key(xml: &str, key: &str, value: &str) -> String {
    let needle = format!("<key>{key}</key>");
    let Some(pos) = xml.find(&needle) else {
        return xml.to_string();
    };
    let after = &xml[pos + needle.len()..];
    let Some(start) = after.find("<string>") else {
        return xml.to_string();
    };
    let val_start = start + "<string>".len();
    let Some(end) = after[val_start..].find("</string>") else {
        return xml.to_string();
    };
    let mut out = String::with_capacity(xml.len() + value.len());
    out.push_str(&xml[..pos + needle.len() + val_start]);
    out.push_str(value);
    out.push_str(&after[val_start + end..]);
    out
}
