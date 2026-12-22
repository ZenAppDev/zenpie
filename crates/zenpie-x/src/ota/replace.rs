use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use crate::{suffixed, unique_stamp};

use super::archive::sha256_file;
use super::locks::{OtaLock, OtaLockKind};
use super::reconcile::clean_staging_files;
use super::status::{
    BlockedVersions, OtaPhase, OtaStatus, PendingHealth, STARTUP_HEALTH_TIMEOUT_SECS,
};
use super::{APPLY_ARG, OtaError, PendingManifest};

const REPLACE_MAX_RETRIES: u32 = 30;
const CLEANUP_MAX_RETRIES: u32 = 10;
const COPY_MAX_RETRIES: u32 = 10;
const BRIEF_CLEANUP_RETRIES: u32 = 5;
const APPLY_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyArgs {
    pub manifest: PathBuf,
    pub wait_pids: Vec<u32>,
    pub runtime_dir: Option<PathBuf>,
    pub relaunch: bool,
    pub health_check: bool,
}

impl ApplyArgs {
    pub fn effective_runtime_dir(&self) -> Option<PathBuf> {
        self.runtime_dir.clone().or_else(|| {
            self.manifest
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .map(|root| root.join("run"))
        })
    }
}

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
    let mut wait_pids: Vec<u32> = Vec::new();
    let mut runtime_dir: Option<PathBuf> = None;
    let mut relaunch = false;
    let mut health_check = false;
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
            Some("--runtime-dir") => {
                let v = it
                    .next()
                    .ok_or_else(|| "--runtime-dir 缺少路径参数".to_string())?;
                runtime_dir = Some(PathBuf::from(v));
            }
            Some("--wait-pid") => {
                let v = it.next().ok_or_else(|| "--wait-pid 缺少 PID".to_string())?;
                let s = v.to_string_lossy();
                let pid = s
                    .parse::<u32>()
                    .map_err(|_| format!("--wait-pid `{s}` 不是有效整数"))?;
                if pid != 0 && !wait_pids.contains(&pid) {
                    wait_pids.push(pid);
                }
            }
            Some("--wait-pids") => {
                let v = it
                    .next()
                    .ok_or_else(|| "--wait-pids 缺少 PID 列表".to_string())?;
                let s = v.to_string_lossy();
                for seg in s.split(',').filter(|p| !p.trim().is_empty()) {
                    let pid = seg
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| format!("--wait-pids `{seg}` 不是有效整数"))?;
                    if pid != 0 && !wait_pids.contains(&pid) {
                        wait_pids.push(pid);
                    }
                }
            }
            Some("--relaunch") => relaunch = true,
            Some("--health-check") => health_check = true,
            _ => {}
        }
    }
    let manifest = manifest.ok_or_else(|| format!("{APPLY_ARG} 需要 --manifest <path>"))?;
    Ok(Some(ApplyArgs {
        manifest,
        wait_pids,
        runtime_dir,
        relaunch,
        health_check,
    }))
}

pub fn run_apply_helper(args: &ApplyArgs, wait_stdin_eof: bool) -> Result<(), OtaError> {
    if wait_stdin_eof {
        let mut sink = Vec::new();
        let _ = io::stdin().read_to_end(&mut sink);
    }
    for &pid in &args.wait_pids {
        wait_for_pid_exit(pid);
    }
    let res = apply_manifest_with_options(&args.manifest, args.relaunch, args.health_check);
    record_apply_diagnostic(&args.manifest, &res);
    res
}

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

pub fn lock_path_for(target: &Path) -> PathBuf {
    suffixed(target, ".zenpie-update-lock")
}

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

pub fn apply_manifest_atomic(manifest_path: &Path, relaunch: bool) -> Result<(), OtaError> {
    apply_manifest_with_options(manifest_path, relaunch, false)
}

pub fn apply_manifest_with_options(
    manifest_path: &Path,
    relaunch: bool,
    health_check: bool,
) -> Result<(), OtaError> {
    let raw = fs::read(manifest_path)
        .map_err(|e| OtaError::Io(format!("{}: {e}", manifest_path.display())))?;
    let manifest: PendingManifest = crate::json::from_slice(&raw)
        .map_err(|e| OtaError::InvalidManifest(format!("解析清单失败：{e}")))?;
    if manifest.entries.is_empty() {
        return Err(OtaError::InvalidManifest("清单没有待替换二进制".into()));
    }
    let update_dir = manifest_path
        .parent()
        .ok_or_else(|| OtaError::InvalidManifest("清单缺少父目录".into()))?;
    let data_dir = update_dir.parent();

    let apply_lock = OtaLock::acquire_blocking(update_dir, OtaLockKind::Apply, APPLY_LOCK_TIMEOUT)?;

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

    let already_applied = manifest.entries.iter().all(|e| {
        e.target_path.is_file()
            && sha256_file(&e.target_path)
                .map(|actual| actual == e.sha256)
                .unwrap_or(false)
    });

    let mut backed_up: Vec<(PathBuf, PathBuf, bool)> = Vec::new();
    if !already_applied {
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
            restore_backups(&backed_up);
            for incoming in &incoming_paths {
                let _ = fs::remove_file(incoming);
            }
            return Err(err);
        }
    }

    if !relaunch {
        cleanup_backups(&backed_up);
        drop(lock_file);
        drop(apply_lock);
        return Ok(());
    }

    let relaunch_target = manifest
        .relaunch_target
        .clone()
        .or_else(|| manifest.entries.first().map(|e| e.target_path.clone()));
    let Some(exe) = relaunch_target else {
        cleanup_backups(&backed_up);
        drop(lock_file);
        drop(apply_lock);
        return Ok(());
    };

    let primary_args: Vec<&str> = manifest.relaunch_args.iter().map(String::as_str).collect();
    let should_verify_health = health_check && !already_applied && !backed_up.is_empty();

    if should_verify_health && let Some(data_dir) = data_dir {
        let prev_ver = OtaStatus::load(data_dir)
            .previous_version
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let pending = PendingHealth {
            target_version: manifest.version.clone(),
            previous_version: prev_ver,
            target_exe: exe.clone(),
            created_at: crate::now_unix_secs(),
        };
        let _ = pending.write(data_dir);
        drop(lock_file);
        drop(apply_lock);

        let mut child = spawn_detached_child(&exe, &primary_args)?;
        let healthy = wait_for_startup_health(&mut child, data_dir);
        if healthy {
            cleanup_backups(&backed_up);
            clean_staging_files(update_dir);
            return Ok(());
        }

        let _ = child.kill();
        let _ = child.wait();
        let reason = format!(
            "新版本 v{} 启动健康检查失败（{} 秒内未确认就绪），已自动回滚",
            manifest.version, STARTUP_HEALTH_TIMEOUT_SECS
        );
        let _rollback_lock =
            OtaLock::acquire_blocking(update_dir, OtaLockKind::Apply, APPLY_LOCK_TIMEOUT);
        restore_backups(&backed_up);
        let _ = crate::remove_if_exists(&PendingHealth::path(data_dir));
        BlockedVersions::block(data_dir, &manifest.version, &reason);
        clean_staging_files(update_dir);
        let _ = spawn_detached(&exe, &primary_args);
        return Err(OtaError::Replace(reason));
    }

    cleanup_backups(&backed_up);
    if let Some(data_dir) = data_dir {
        let mut status = OtaStatus::load(data_dir);
        status.phase = OtaPhase::UpToDate;
        let _ = status.save(data_dir);
    }
    drop(lock_file);
    drop(apply_lock);

    spawn_detached(&exe, &primary_args)?;
    Ok(())
}

fn wait_for_startup_health(child: &mut Child, data_dir: &Path) -> bool {
    let marker = PendingHealth::path(data_dir);
    let started = Instant::now();
    let timeout = Duration::from_secs(STARTUP_HEALTH_TIMEOUT_SECS);
    while started.elapsed() < timeout {
        if !marker.exists() {
            return true;
        }
        if let Ok(Some(_status)) = child.try_wait() {
            std::thread::sleep(Duration::from_millis(300));
            return !marker.exists();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !marker.exists()
}

fn restore_backups(backed_up: &[(PathBuf, PathBuf, bool)]) {
    for (target, previous, had_existing) in backed_up.iter().rev() {
        let _ = remove_file_with_retry(target, 5);
        if *had_existing && previous.exists() {
            let _ = rename_with_retry(previous, target);
        }
    }
}

fn cleanup_backups(backed_up: &[(PathBuf, PathBuf, bool)]) {
    for (_, previous, had_existing) in backed_up {
        if *had_existing {
            let _ = remove_file_with_retry(previous, CLEANUP_MAX_RETRIES);
        }
    }
}

#[derive(Debug)]
pub struct ArmedReplacer {
    pub artifact: PathBuf,
    _keep_stdin: Option<ChildStdin>,
    _child: Option<Child>,
}

impl ArmedReplacer {
    pub fn cancel(mut self) {
        if let Some(mut child) = self._child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(self._keep_stdin.take());
        let _ = remove_file_with_retry(&self.artifact, BRIEF_CLEANUP_RETRIES);
    }

    pub fn keep_until_exit(self) {
        std::mem::forget(self);
    }
}

pub fn arm_replacer(
    data_dir: &Path,
    manifest_path: &Path,
    current_exe: &Path,
    relaunch: bool,
) -> Result<ArmedReplacer, OtaError> {
    let runtime_dir = data_dir.parent().map(|root| root.join("run"));
    spawn_apply_helper(
        data_dir,
        runtime_dir.as_deref(),
        manifest_path,
        current_exe,
        &[std::process::id()],
        relaunch,
        relaunch,
    )
}

pub fn spawn_apply_helper(
    data_dir: &Path,
    runtime_dir: Option<&Path>,
    manifest_path: &Path,
    current_exe: &Path,
    wait_pids: &[u32],
    relaunch: bool,
    health_check: bool,
) -> Result<ArmedReplacer, OtaError> {
    let raw = fs::read(manifest_path)
        .map_err(|e| OtaError::Io(format!("{}: {e}", manifest_path.display())))?;
    let manifest: PendingManifest = crate::json::from_slice(&raw)
        .map_err(|e| OtaError::InvalidManifest(format!("解析清单失败：{e}")))?;
    if let Some(first) = manifest.entries.first()
        && let Some(dir) = first.target_path.parent()
    {
        ensure_target_writable(dir)?;
    }

    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", update_dir.display())))?;
    let helper_name = if cfg!(windows) {
        format!("zenpie-update-helper-{}.exe", unique_stamp())
    } else {
        format!("zenpie-update-helper-{}", unique_stamp())
    };
    let helper_path = update_dir.join(helper_name);
    copy_file_synced(current_exe, &helper_path)?;
    set_executable_if_unix(&helper_path)?;

    let pid_list: Vec<String> = wait_pids
        .iter()
        .copied()
        .filter(|&pid| pid != 0)
        .map(|pid| pid.to_string())
        .collect();
    let runtime_buf = runtime_dir.map(Path::to_path_buf);

    let mut child = crate::process::spawn_detached_with(&helper_path, |cmd| {
        cmd.arg(APPLY_ARG).arg("--manifest").arg(manifest_path);
        if let Some(rt) = runtime_buf.as_deref() {
            cmd.arg("--runtime-dir").arg(rt);
        }
        if !pid_list.is_empty() {
            cmd.arg("--wait-pids").arg(pid_list.join(","));
        }
        if relaunch {
            cmd.arg("--relaunch");
        }
        if health_check {
            cmd.arg("--health-check");
        }
        cmd.stdin(Stdio::piped());
    })
    .map_err(|e| OtaError::Replace(format!("无法启动更新助手：{e}")))?;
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
                let delay_ms = (50u64.saturating_mul(u64::from(attempt + 1))).min(250);
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("重命名重试耗尽")))
}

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

pub(crate) fn remove_file_brief_retry(path: &Path) {
    let _ = remove_file_backoff(path, BRIEF_CLEANUP_RETRIES, 50);
}

fn spawn_detached_child(exe: &Path, args: &[&str]) -> Result<Child, OtaError> {
    crate::process::spawn_detached_with(exe, |cmd| {
        cmd.args(args);
    })
    .map_err(|e| OtaError::Replace(format!("无法重新拉起 {}: {e}", exe.display())))
}

fn spawn_detached(exe: &Path, args: &[&str]) -> Result<(), OtaError> {
    spawn_detached_child(exe, args).map(|_| ())
}

#[cfg(any(windows, test))]
pub(crate) fn parse_tasklist_csv_has_pid(stdout: &str, pid: u32) -> bool {
    let want = pid.to_string();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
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
