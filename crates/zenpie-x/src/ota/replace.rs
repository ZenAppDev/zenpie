use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
use std::process::{Child, ChildStdin, Stdio};
use std::time::{Duration, Instant};

use crate::{suffixed, unique_stamp};

#[cfg(target_os = "macos")]
use super::PendingAppBundle;
use super::archive::sha256_file;
use super::locks::{OtaLock, open_lock_file};
use super::reconcile::clean_staging_files;
use super::status::{
    BlockedVersions, OtaPhase, OtaStatus, PendingHealth, STARTUP_HEALTH_TIMEOUT_SECS,
};
use super::{
    APPLY_ARG, OtaError, PendingManifest, io_path, resolve_main_app_exe, resolve_tray_helper_exe,
};

const REPLACE_MAX_RETRIES: u32 = 30;
const CLEANUP_MAX_RETRIES: u32 = 10;
const COPY_MAX_RETRIES: u32 = 10;
const BRIEF_CLEANUP_RETRIES: u32 = 5;
const APPLY_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
const HELPER_STARTUP_CHECK_WINDOW: Duration = Duration::from_millis(150);
const HELPER_STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(15);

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
    let (mut manifest, mut runtime_dir) = (None, None);
    let mut wait_pids = Vec::new();
    let (mut relaunch, mut health_check) = (false, false);
    let mut it = list.into_iter();
    let push_pids = |list: &mut Vec<u32>, raw: &str, flag: &str| -> Result<(), String> {
        for seg in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let pid = seg
                .parse::<u32>()
                .map_err(|_| format!("{flag} `{seg}` 不是有效整数"))?;
            if pid != 0 && !list.contains(&pid) {
                list.push(pid);
            }
        }
        Ok(())
    };
    while let Some(arg) = it.next() {
        if arg.as_os_str() == apply_os {
            continue;
        }
        match arg.to_str() {
            Some("--manifest") => {
                manifest = Some(PathBuf::from(it.next().ok_or("--manifest 缺少路径参数")?));
            }
            Some("--runtime-dir") => {
                runtime_dir = Some(PathBuf::from(
                    it.next().ok_or("--runtime-dir 缺少路径参数")?,
                ));
            }
            Some(flag @ ("--wait-pid" | "--wait-pids")) => {
                let v = it.next().ok_or_else(|| format!("{flag} 缺少 PID"))?;
                push_pids(&mut wait_pids, &v.to_string_lossy(), flag)?;
            }
            Some("--relaunch") => relaunch = true,
            Some("--health-check") => health_check = true,
            _ => {}
        }
    }
    Ok(Some(ApplyArgs {
        manifest: manifest.ok_or_else(|| format!("{APPLY_ARG} 需要 --manifest <path>"))?,
        wait_pids,
        runtime_dir,
        relaunch,
        health_check,
    }))
}

pub fn run_apply_helper(args: &ApplyArgs, wait_stdin_eof: bool) -> Result<(), OtaError> {
    if wait_stdin_eof {
        let _ = io::stdin().read_to_end(&mut Vec::new());
    }
    for &pid in &args.wait_pids {
        wait_for_pid_exit(pid);
    }
    let res = apply_manifest_with_options(&args.manifest, args.relaunch, args.health_check);
    if let Some(dir) = args.manifest.parent() {
        let diag = dir.join("last-apply-error.txt");
        match &res {
            Ok(()) => {
                let _ = crate::remove_if_exists(&diag);
            }
            Err(e) => {
                let _ = crate::atomic_write(&diag, format!("{e}\n").as_bytes());
            }
        }
    }
    res
}

pub fn lock_path_for(target: &Path) -> PathBuf {
    suffixed(target, ".zenpie-update-lock")
}

pub fn ensure_target_writable(target_dir: &Path) -> Result<(), OtaError> {
    crate::tmp::TempFile::create_in(target_dir, ".zenpie-write-probe-").map_err(|e| {
        OtaError::TargetNotWritable(format!(
            "安装目录 {} 不可写（请移至可写路径或手动下载安装）：{e}",
            target_dir.display()
        ))
    })?;
    Ok(())
}

pub fn writable_target_dir_for_exe(
    current_exe: &Path,
    prefer_macos_bundle_parent: bool,
) -> Result<PathBuf, OtaError> {
    let main_exe = resolve_main_app_exe(current_exe);
    if prefer_macos_bundle_parent
        && let Some(bundle) = super::macos_app_bundle_root(&main_exe)
        && let Some(parent) = bundle.parent()
    {
        return Ok(parent.to_path_buf());
    }
    main_exe
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| OtaError::Io("无法确定当前安装目录".into()))
}

pub fn writable_target_dir_for_manifest(manifest: &PendingManifest) -> Option<PathBuf> {
    if let Some(bundle) = manifest.app_bundle.as_ref() {
        bundle.target_bundle.parent().map(Path::to_path_buf)
    } else {
        manifest
            .entries
            .first()
            .and_then(|e| e.target_path.parent())
            .map(Path::to_path_buf)
    }
}

pub fn ensure_manifest_target_writable(manifest: &PendingManifest) -> Result<(), OtaError> {
    if let Some(dir) = writable_target_dir_for_manifest(manifest) {
        ensure_target_writable(&dir)?;
    }
    Ok(())
}

fn load_manifest(path: &Path) -> Result<PendingManifest, OtaError> {
    let raw = fs::read(path).map_err(|e| io_path(path, e))?;
    crate::json::from_slice(&raw)
        .map_err(|e| OtaError::InvalidManifest(format!("解析清单失败：{e}")))
}

fn verify_sha(path: &Path, expected: &str, what: String) -> Result<(), OtaError> {
    let actual = sha256_file(path)?;
    if actual != expected {
        return Err(OtaError::ChecksumMismatch {
            what,
            expected: expected.to_string(),
            actual,
        });
    }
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
    let manifest = load_manifest(manifest_path)?;
    if manifest.entries.is_empty() {
        return Err(OtaError::InvalidManifest("清单没有待替换二进制".into()));
    }
    let update_dir = manifest_path
        .parent()
        .ok_or_else(|| OtaError::InvalidManifest("清单缺少父目录".into()))?;
    let data_dir = update_dir.parent();
    let apply_lock = OtaLock::acquire_blocking(update_dir, APPLY_LOCK_TIMEOUT)?;
    let lock_file = if manifest.app_bundle.is_some() {
        None
    } else {
        let lock_path = lock_path_for(&manifest.entries[0].target_path);
        let file = open_lock_file(&lock_path).map_err(|e| io_path(&lock_path, e))?;
        file.lock()
            .map_err(|e| OtaError::Replace(format!("无法获取更新排他锁：{e}")))?;
        Some(file)
    };

    let already_applied = manifest.entries.iter().all(|e| {
        e.target_path.is_file() && sha256_file(&e.target_path).ok().as_deref() == Some(&e.sha256)
    });
    let backed_up = if already_applied {
        Vec::new()
    } else if let Some(bundle) = manifest.app_bundle.as_ref() {
        #[cfg(target_os = "macos")]
        {
            replace_app_bundle(update_dir, &manifest, bundle)?
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bundle;
            return Err(OtaError::Replace(
                "当前平台不支持 macOS .app 应用包替换".into(),
            ));
        }
    } else {
        replace_entries(update_dir, &manifest)?
    };

    let exe = relaunch
        .then(|| {
            manifest
                .relaunch_target
                .clone()
                .or_else(|| manifest.entries.first().map(|e| e.target_path.clone()))
        })
        .flatten();
    let Some(exe) = exe else {
        cleanup_backups(&backed_up);
        return Ok(());
    };
    let primary_args: Vec<&str> = manifest.relaunch_args.iter().map(String::as_str).collect();
    let resolve_relaunch = |target: &Path| {
        if primary_args.contains(&"--tray") {
            resolve_tray_helper_exe(target)
        } else {
            resolve_main_app_exe(target)
        }
    };
    if health_check
        && !already_applied
        && !backed_up.is_empty()
        && let Some(data_dir) = data_dir
    {
        let prev_ver = OtaStatus::load(data_dir)
            .previous_version
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let _ = PendingHealth {
            target_version: manifest.version.clone(),
            previous_version: prev_ver,
            target_exe: exe.clone(),
            created_at: crate::now_unix_secs(),
        }
        .write(data_dir);
        drop((lock_file, apply_lock));
        let launch_exe = resolve_relaunch(&exe);
        let mut child = spawn_detached_child(&launch_exe, &primary_args)?;
        if wait_for_startup_health(&mut child, data_dir) {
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
        let _rollback_lock = OtaLock::acquire_blocking(update_dir, APPLY_LOCK_TIMEOUT);
        restore_backups(&backed_up);
        let _ = crate::remove_if_exists(&PendingHealth::path(data_dir));
        BlockedVersions::block(data_dir, &manifest.version, &reason);
        clean_staging_files(update_dir);
        let rollback_exe = resolve_relaunch(&exe);
        let _ = spawn_detached_child(&rollback_exe, &primary_args);
        return Err(OtaError::Replace(reason));
    }
    cleanup_backups(&backed_up);
    if let Some(data_dir) = data_dir {
        let mut status = OtaStatus::load(data_dir);
        status.phase = OtaPhase::UpToDate;
        let _ = status.save(data_dir);
    }
    drop((lock_file, apply_lock));
    let launch_exe = resolve_relaunch(&exe);
    spawn_detached_child(&launch_exe, &primary_args).map(|_| ())
}

fn replace_entries(
    update_dir: &Path,
    manifest: &PendingManifest,
) -> Result<Vec<(PathBuf, PathBuf, bool)>, OtaError> {
    let mut incoming_paths = Vec::with_capacity(manifest.entries.len());
    for entry in &manifest.entries {
        let pending = update_dir.join(&entry.pending_file);
        verify_sha(
            &pending,
            &entry.sha256,
            format!("暂存文件 {}", entry.pending_file),
        )?;
        let incoming = suffixed(&entry.target_path, ".zenpie-incoming");
        if let Some(parent) = entry.target_path.parent() {
            fs::create_dir_all(parent).map_err(|e| io_path(parent, e))?;
        }
        copy_file_synced(&pending, &incoming)?;
        if let Err(e) = verify_sha(
            &incoming,
            &entry.sha256,
            format!("同目录副本 {}", incoming.display()),
        ) {
            for p in &incoming_paths {
                let _ = fs::remove_file(p);
            }
            let _ = fs::remove_file(&incoming);
            return Err(e);
        }
        set_executable_if_unix(&incoming)?;
        incoming_paths.push(incoming);
    }
    let mut backed_up = Vec::with_capacity(manifest.entries.len());
    let swap_res = (|| -> Result<(), OtaError> {
        for (entry, incoming) in manifest.entries.iter().zip(incoming_paths.iter()) {
            let target = &entry.target_path;
            if target.is_dir() {
                return Err(OtaError::Replace(format!(
                    "目标路径 {} 是目录而非可执行文件",
                    target.display()
                )));
            }
            let default_prev = suffixed(target, ".zenpie-previous");
            let _ = remove_file_with_retry(&default_prev, 3);
            let prev = if cfg!(windows) && default_prev.exists() {
                suffixed(target, &format!(".zenpie-previous.{}", unique_stamp()))
            } else {
                default_prev
            };
            let had = target.exists();
            if had {
                rename_with_retry(target, &prev).map_err(|e| {
                    OtaError::Replace(format!("备份旧版本 {} 失败：{e}", target.display()))
                })?;
            }
            backed_up.push((target.clone(), prev, had));
            rename_with_retry(incoming, target).map_err(|e| {
                OtaError::Replace(format!("替换目标 {} 失败：{e}", target.display()))
            })?;
            verify_sha(
                target,
                &entry.sha256,
                format!("替换后目标 {}", target.display()),
            )?;
        }
        Ok(())
    })();
    if let Err(e) = swap_res {
        restore_backups(&backed_up);
        for p in &incoming_paths {
            let _ = fs::remove_file(p);
        }
        return Err(e);
    }
    Ok(backed_up)
}

fn wait_for_startup_health(child: &mut Child, data_dir: &Path) -> bool {
    let marker = PendingHealth::path(data_dir);
    let started = Instant::now();
    let timeout = Duration::from_secs(STARTUP_HEALTH_TIMEOUT_SECS);
    while started.elapsed() < timeout {
        if !marker.exists() {
            return true;
        }
        if let Ok(Some(_)) = child.try_wait() {
            std::thread::sleep(Duration::from_millis(300));
            return !marker.exists();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !marker.exists()
}

pub(crate) fn hidden_sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    if let Some(file_name) = path.file_name() {
        name.push(file_name);
    } else {
        name.push("zenpie");
    }
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(target_os = "macos")]
fn replace_app_bundle(
    update_dir: &Path,
    manifest: &PendingManifest,
    bundle: &PendingAppBundle,
) -> Result<Vec<(PathBuf, PathBuf, bool)>, OtaError> {
    let entry = manifest
        .entries
        .first()
        .ok_or_else(|| OtaError::InvalidManifest("清单缺少主二进制条目".into()))?;
    let pending_app = update_dir.join(&bundle.pending_dir);
    if !pending_app.is_dir() {
        return Err(OtaError::InvalidManifest(format!(
            "暂存应用包目录不存在：{}",
            pending_app.display()
        )));
    }
    let pending_bin = update_dir.join(&entry.pending_file);
    verify_sha(
        &pending_bin,
        &entry.sha256,
        format!("暂存应用包二进制 {}", entry.pending_file),
    )?;

    let target_bundle = &bundle.target_bundle;
    let incoming = hidden_sibling(target_bundle, ".zenpie-incoming");
    let previous = hidden_sibling(target_bundle, ".zenpie-previous");
    let _ = remove_path_with_retry(&incoming, 3);
    let _ = remove_path_with_retry(&previous, 3);

    let ditto = Command::new("ditto")
        .arg(&pending_app)
        .arg(&incoming)
        .output()
        .map_err(|e| OtaError::Replace(format!("复制暂存应用包失败：{e}")))?;
    if !ditto.status.success() {
        let _ = remove_path_with_retry(&incoming, 3);
        let stderr = String::from_utf8_lossy(&ditto.stderr);
        return Err(OtaError::Replace(format!(
            "复制暂存应用包失败：{}",
            stderr.trim()
        )));
    }

    let incoming_bin = incoming.join("Contents/MacOS/zenpie");
    if let Err(e) = verify_sha(
        &incoming_bin,
        &entry.sha256,
        format!("目标目录副本 {}", incoming_bin.display()),
    ) {
        let _ = remove_path_with_retry(&incoming, 3);
        return Err(e);
    }

    let verify = Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&incoming)
        .output()
        .map_err(|e| OtaError::Replace(format!("校验新应用包签名失败：{e}")))?;
    if !verify.status.success() {
        let _ = remove_path_with_retry(&incoming, 3);
        let stderr = String::from_utf8_lossy(&verify.stderr);
        return Err(OtaError::Replace(format!(
            "新应用包代码签名校验失败：{}",
            stderr.trim()
        )));
    }

    // Clear any inherited quarantine xattr on the notarized bundle copy so Gatekeeper
    // does not re-prompt on relaunch.
    let _ = Command::new("xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&incoming)
        .status();

    let had = target_bundle.exists();
    if had && let Err(e) = rename_with_retry(target_bundle, &previous) {
        let _ = remove_path_with_retry(&incoming, 3);
        return Err(OtaError::Replace(format!(
            "备份旧版本 {} 失败：{e}",
            target_bundle.display()
        )));
    }
    let backed_up = vec![(target_bundle.clone(), previous, had)];
    if let Err(e) = rename_with_retry(&incoming, target_bundle) {
        restore_backups(&backed_up);
        let _ = remove_path_with_retry(&incoming, 3);
        return Err(OtaError::Replace(format!(
            "替换应用包 {} 失败：{e}",
            target_bundle.display()
        )));
    }
    if let Err(e) = verify_sha(
        &entry.target_path,
        &entry.sha256,
        format!("替换后目标 {}", entry.target_path.display()),
    ) {
        restore_backups(&backed_up);
        return Err(e);
    }
    Ok(backed_up)
}

fn remove_path_with_retry(path: &Path, max_retries: u32) -> io::Result<()> {
    if path.is_dir() {
        retry_win_lock(
            max_retries,
            |_| match fs::remove_dir_all(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            },
            |_| 200,
        )
    } else {
        remove_file_with_retry(path, max_retries)
    }
}

fn restore_backups(backed_up: &[(PathBuf, PathBuf, bool)]) {
    for (target, previous, had) in backed_up.iter().rev() {
        let _ = remove_path_with_retry(target, 5);
        if *had && previous.exists() {
            let _ = rename_with_retry(previous, target);
        }
    }
}

fn cleanup_backups(backed_up: &[(PathBuf, PathBuf, bool)]) {
    for (_, previous, had) in backed_up {
        if *had {
            let _ = remove_path_with_retry(previous, CLEANUP_MAX_RETRIES);
        }
    }
}

#[derive(Debug)]
pub struct ArmedReplacer {
    pub artifact: PathBuf,
    owns_artifact: bool,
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
        if self.owns_artifact {
            let _ = remove_file_with_retry(&self.artifact, BRIEF_CLEANUP_RETRIES);
        }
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
    let manifest = load_manifest(manifest_path)?;
    ensure_manifest_target_writable(&manifest)?;
    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir).map_err(|e| io_path(&update_dir, e))?;

    // On Unix/macOS, atomic rename replaces directory entries while the running helper keeps
    // its open inode; copying a signed macOS .app executable outside its bundle breaks its
    // Info.plist/CodeResources seal and causes AMFI to SIGKILL the helper on execve.
    let (helper_path, owns_artifact) = if cfg!(windows) {
        let copy = update_dir.join(format!("zenpie-update-helper-{}.exe", unique_stamp()));
        copy_file_synced(current_exe, &copy)?;
        (copy, true)
    } else {
        (current_exe.to_path_buf(), false)
    };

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
    .map_err(|e| {
        if owns_artifact {
            let _ = remove_file_with_retry(&helper_path, BRIEF_CLEANUP_RETRIES);
        }
        OtaError::Replace(format!("无法启动更新助手：{e}"))
    })?;

    // A healthy apply helper blocks on stdin EOF until this parent exits. Verify briefly
    // that it survived execve/code-signature validation before returning control to exit.
    let started = Instant::now();
    while started.elapsed() < HELPER_STARTUP_CHECK_WINDOW {
        match child.try_wait() {
            Ok(Some(status)) => {
                if owns_artifact {
                    let _ = remove_file_with_retry(&helper_path, BRIEF_CLEANUP_RETRIES);
                }
                return Err(OtaError::Replace(format!(
                    "更新助手启动后立即异常退出（{status}）"
                )));
            }
            Ok(None) => std::thread::sleep(HELPER_STARTUP_POLL_INTERVAL),
            Err(_) => break,
        }
    }

    Ok(ArmedReplacer {
        artifact: helper_path,
        owns_artifact,
        _keep_stdin: child.stdin.take(),
        _child: Some(child),
    })
}

fn is_retryable_windows_lock(e: &io::Error) -> bool {
    cfg!(windows)
        && (e.kind() == io::ErrorKind::PermissionDenied
            || matches!(e.raw_os_error(), Some(5 | 32 | 33)))
}

fn retry_win_lock(
    max_retries: u32,
    mut op: impl FnMut(u32) -> io::Result<()>,
    delay_ms: impl Fn(u32) -> u64,
) -> io::Result<()> {
    for attempt in 0..=max_retries {
        match op(attempt) {
            Ok(()) => return Ok(()),
            Err(e) if is_retryable_windows_lock(&e) && attempt < max_retries => {
                std::thread::sleep(Duration::from_millis(delay_ms(attempt)));
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("重试耗尽"))
}

pub(crate) fn copy_file_synced(src: &Path, dst: &Path) -> Result<(), OtaError> {
    retry_win_lock(
        COPY_MAX_RETRIES,
        |_| {
            let (mut r, mut w) = (File::open(src)?, File::create(dst)?);
            io::copy(&mut r, &mut w)?;
            w.sync_all()
        },
        |_| 100,
    )
    .map_err(|e| OtaError::Io(format!("拷贝 {} -> {}: {e}", src.display(), dst.display())))
}

fn set_executable_if_unix(path: &Path) -> Result<(), OtaError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))
            .map_err(|e| io_path(path, e))?;
    }
    let _ = path;
    Ok(())
}

pub(crate) fn rename_with_retry(src: &Path, dst: &Path) -> io::Result<()> {
    retry_win_lock(
        REPLACE_MAX_RETRIES,
        |_| fs::rename(src, dst),
        |a| (50u64.saturating_mul(u64::from(a + 1))).min(250),
    )
}

fn remove_file_backoff(path: &Path, max_retries: u32, delay_ms: u64) -> io::Result<()> {
    retry_win_lock(
        max_retries,
        |attempt| match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => {
                if attempt == 0
                    && cfg!(windows)
                    && is_retryable_windows_lock(&e)
                    && let Ok(meta) = fs::metadata(path)
                {
                    crate::clear_readonly_single(path, &meta);
                }
                Err(e)
            }
            ok => ok,
        },
        |_| delay_ms,
    )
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

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => {
            return stat
                .rfind(')')
                .and_then(|i| stat.get(i + 1..))
                .and_then(|s| s.split_whitespace().next())
                .is_some_and(|state| !is_unix_zombie_state(state));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && Path::new("/proc/self").exists() => {
            return false;
        }
        Err(_) => {}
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
            let state = String::from_utf8_lossy(&out.stdout);
            return out.status.success()
                && !state.trim().is_empty()
                && !is_unix_zombie_state(&state);
        }
        Command::new("kill")
            .args(["-0", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(windows)]
    {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        #[link(name = "kernel32")]
        #[expect(unsafe_code)]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit_handle: i32, pid: u32) -> *mut std::ffi::c_void;
            fn GetExitCodeProcess(handle: *mut std::ffi::c_void, exit_code: *mut u32) -> i32;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        #[expect(unsafe_code)]
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok != 0 && code == STILL_ACTIVE
        }
    }
}
