mod shortcuts;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use zenpie_x::dirs::Dirs;
use zenpie_x::{strip_verbatim_prefix, suffixed, unique_stamp};

pub use self::shortcuts::{
    InstallBackends, InstallInfo, KnownDirResolver, ShortcutReport, ShortcutSpec, ShortcutWriter,
    autostart_desktop_config, desktop_shortcut_path, ensure_windows_shortcuts,
    ensure_windows_shortcuts_with, register_install_backends, resolve_desktop_dir,
    resolve_start_menu_programs_dir, shortcut_specs_for, start_menu_shortcut_path,
    sync_autostart_if_enabled, windows_install_info, windows_install_info_for,
};

pub const WINDOWS_EXE: &str = "zenpie.exe";

pub const SHORTCUT_NAME: &str = "ZenPie.lnk";

pub const SHORTCUT_DESCRIPTION: &str = "ZenPie Desktop";

pub const NO_INSTALL_ENV: &str = "ZENPIE_NO_INSTALL";

pub const RELAUNCHED_ENV: &str = "ZENPIE_RELAUNCHED";

pub const GUI_ARG: &str = "--gui";

pub fn canonical_bin_dir(dirs: &Dirs) -> PathBuf {
    dirs.root_dir().join("bin")
}

pub fn canonical_exe(dirs: &Dirs) -> PathBuf {
    canonical_bin_dir(dirs).join(WINDOWS_EXE)
}

pub fn strip_windows_verbatim(path: &Path) -> PathBuf {
    strip_verbatim_prefix(path)
}

pub fn normalize_windows_path(path: &Path) -> String {
    let clean = strip_windows_verbatim(path);
    let raw = clean.to_string_lossy().replace('/', "\\");
    let is_unc = raw.starts_with(r"\\");

    let (prefix, rest) = if is_unc {
        (r"\\".to_string(), raw.trim_start_matches('\\'))
    } else if raw.len() >= 2 && raw.as_bytes()[1] == b':' && raw.as_bytes()[0].is_ascii_alphabetic()
    {
        let drive = raw[..2].to_ascii_lowercase();
        let after = raw[2..].trim_start_matches('\\');
        (format!(r"{drive}\"), after)
    } else if raw.starts_with('\\') {
        (r"\".to_string(), raw.trim_start_matches('\\'))
    } else {
        (String::new(), raw.as_str())
    };

    let mut stack: Vec<String> = Vec::new();
    for seg in rest.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if let Some(last) = stack.last()
                && last != ".."
            {
                stack.pop();
            } else if prefix.is_empty() {
                stack.push("..".to_string());
            }
            continue;
        }
        stack.push(seg.to_lowercase());
    }

    let joined = stack.join("\\");
    if prefix.is_empty() {
        joined
    } else if joined.is_empty() {
        prefix
    } else {
        format!("{prefix}{joined}")
    }
}

pub fn is_exe_in_bin_dir(exe: &Path, bin_dir: &Path) -> bool {
    let resolved_exe = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let resolved_bin = fs::canonicalize(bin_dir).unwrap_or_else(|_| bin_dir.to_path_buf());

    let exe_norm = normalize_windows_path(&resolved_exe);
    let bin_norm = normalize_windows_path(&resolved_bin);
    if exe_norm.is_empty() || bin_norm.is_empty() {
        return false;
    }

    let prefix = if bin_norm.ends_with('\\') {
        bin_norm
    } else {
        format!("{bin_norm}\\")
    };
    exe_norm.len() > prefix.len() && exe_norm.starts_with(&prefix)
}

pub fn is_truthy_env_value(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

pub fn is_no_install_env_active() -> bool {
    is_truthy_env_value(std::env::var(NO_INSTALL_ENV).ok().as_deref())
}

pub fn is_relaunched_env_active() -> bool {
    is_truthy_env_value(std::env::var(RELAUNCHED_ENV).ok().as_deref())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallContext {
    pub is_windows: bool,

    pub is_debug_build: bool,

    pub demo_mode: bool,

    pub has_exit_after: bool,

    pub no_install_env: bool,

    pub relaunched_env: bool,

    pub current_exe: PathBuf,

    pub canonical_bin_dir: PathBuf,
}

impl InstallContext {
    pub fn from_process(dirs: &Dirs, demo_mode: bool, has_exit_after: bool) -> io::Result<Self> {
        Ok(Self {
            is_windows: cfg!(windows),
            is_debug_build: cfg!(debug_assertions),
            demo_mode,
            has_exit_after,
            no_install_env: is_no_install_env_active(),
            relaunched_env: is_relaunched_env_active(),
            current_exe: std::env::current_exe()?,
            canonical_bin_dir: canonical_bin_dir(dirs),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    NotWindows,

    DebugBuild,

    DemoMode,

    ExitAfterSmoke,

    DisabledByEnv,

    AlreadyRelaunched,

    AlreadyInstalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallDecision {
    Install,

    Skip(SkipReason),
}

pub fn decide_self_install(ctx: &InstallContext) -> InstallDecision {
    if !ctx.is_windows {
        return InstallDecision::Skip(SkipReason::NotWindows);
    }
    if ctx.is_debug_build {
        return InstallDecision::Skip(SkipReason::DebugBuild);
    }
    if ctx.demo_mode {
        return InstallDecision::Skip(SkipReason::DemoMode);
    }
    if ctx.has_exit_after {
        return InstallDecision::Skip(SkipReason::ExitAfterSmoke);
    }
    if ctx.no_install_env {
        return InstallDecision::Skip(SkipReason::DisabledByEnv);
    }
    if ctx.relaunched_env {
        return InstallDecision::Skip(SkipReason::AlreadyRelaunched);
    }
    if is_exe_in_bin_dir(&ctx.current_exe, &ctx.canonical_bin_dir) {
        return InstallDecision::Skip(SkipReason::AlreadyInstalled);
    }
    InstallDecision::Install
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    Copied,

    Unchanged,

    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallBinaryReport {
    pub outcome: CopyOutcome,

    pub exe_path: PathBuf,
}

pub fn files_identical_by_sha256(src: &Path, dst: &Path) -> io::Result<bool> {
    if !dst.is_file() {
        return Ok(false);
    }
    let src_len = fs::metadata(src)?.len();
    let dst_len = fs::metadata(dst)?.len();
    if src_len != dst_len {
        return Ok(false);
    }
    let src_hash =
        zenpie_x::ota::archive::sha256_file(src).map_err(|e| io::Error::other(e.to_string()))?;
    let dst_hash =
        zenpie_x::ota::archive::sha256_file(dst).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(src_hash == dst_hash)
}

fn is_windows_lock_error(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied
        || matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
}

fn replace_staged_binary(tmp_path: &Path, dst: &Path) -> io::Result<CopyOutcome> {
    match fs::rename(tmp_path, dst) {
        Ok(()) => Ok(CopyOutcome::Copied),
        Err(e) if is_windows_lock_error(&e) => {
            let backup = suffixed(dst, &format!(".zenpie-previous.{}", unique_stamp()));
            if let Err(backup_err) = fs::rename(dst, &backup) {
                let _ = fs::remove_file(tmp_path);
                return if is_windows_lock_error(&backup_err) {
                    Ok(CopyOutcome::Locked)
                } else {
                    Err(backup_err)
                };
            }
            match fs::rename(tmp_path, dst) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup);
                    Ok(CopyOutcome::Copied)
                }
                Err(rename_err) => {
                    let _ = fs::rename(&backup, dst);
                    let _ = fs::remove_file(tmp_path);
                    if is_windows_lock_error(&rename_err) {
                        Ok(CopyOutcome::Locked)
                    } else {
                        Err(rename_err)
                    }
                }
            }
        }
        Err(e) => {
            let _ = fs::remove_file(tmp_path);
            Err(e)
        }
    }
}

pub fn install_binary_atomic(src: &Path, dst: &Path) -> io::Result<CopyOutcome> {
    if files_identical_by_sha256(src, dst)? {
        return Ok(CopyOutcome::Unchanged);
    }

    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent"))?;
    fs::create_dir_all(parent)?;

    let tmp_path = parent.join(format!(".zenpie-install-{}.tmp", unique_stamp()));
    let stage_res = (|| -> io::Result<()> {
        let mut reader = File::open(src)?;
        let mut writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        Ok(())
    })();
    if let Err(e) = stage_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    replace_staged_binary(&tmp_path, dst)
}

pub fn install_binary_into(
    current_exe: &Path,
    bin_dir: &Path,
) -> Result<InstallBinaryReport, String> {
    fs::create_dir_all(bin_dir)
        .map_err(|e| format!("failed to create {}: {e}", bin_dir.display()))?;

    let exe_dst = bin_dir.join(WINDOWS_EXE);
    let outcome = install_binary_atomic(current_exe, &exe_dst)
        .map_err(|e| format!("failed to install {}: {e}", exe_dst.display()))?;

    Ok(InstallBinaryReport {
        outcome,
        exe_path: exe_dst,
    })
}

pub fn cleanup_stale_install_artifacts(bin_dir: &Path) {
    let Ok(entries) = fs::read_dir(bin_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(".zenpie-install-") || name_str.contains(".zenpie-previous.") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn spawn_installed_process(
    installed_exe: &Path,
    bin_dir: &Path,
    forward_args: &[OsString],
) -> io::Result<()> {
    let mut cmd = Command::new(installed_exe);
    cmd.args(forward_args)
        .current_dir(bin_dir)
        .env(RELAUNCHED_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(zenpie_x::process::CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfInstallOutcome {
    Skipped(SkipReason),

    InstalledAndRelaunched { installed_exe: PathBuf },

    FocusedExisting { installed_exe: PathBuf },

    FallbackInPlace(String),
}

fn probe_exe_semver_blocking(exe: &Path) -> Option<zenpie_x::ota::SemVer> {
    if !exe.is_file() {
        return None;
    }
    let mut cmd = Command::new(exe);
    zenpie_x::process::configure_no_window(&mut cmd);
    let output = cmd
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let parsed = crate::daemonctl::parse_daemon_version_output(&raw)?;
    zenpie_x::ota::SemVer::parse(&parsed)
}

fn should_upgrade_locked_install(current_exe: &Path, installed_exe: &Path) -> bool {
    if files_identical_by_sha256(current_exe, installed_exe).unwrap_or(false) {
        return false;
    }
    match (
        probe_exe_semver_blocking(current_exe),
        probe_exe_semver_blocking(installed_exe),
    ) {
        (Some(cur), Some(inst)) => cur >= inst,
        _ => true,
    }
}

fn quiesce_named_ipc_blocking(runtime: &Path, name: &str, timeout: std::time::Duration) {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, name);
    let sent = zenpie_x::ipc::call_blocking_ok(
        &ep,
        br#"{"cmd":"quiesce_for_update"}"#,
        std::time::Duration::from_millis(600),
    ) || zenpie_x::ipc::call_blocking_ok(
        &ep,
        br#"{"cmd":"quit"}"#,
        std::time::Duration::from_millis(600),
    );
    if !sent {
        return;
    }
    let started = std::time::Instant::now();
    while started.elapsed() < timeout {
        if !zenpie_x::ipc::call_blocking_ok(
            &ep,
            br#"{"cmd":"ping"}"#,
            std::time::Duration::from_millis(250),
        ) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn wait_for_windows_image_unmapped(exe: &Path, timeout: std::time::Duration) {
    let started = std::time::Instant::now();
    while started.elapsed() < timeout && crate::daemonctl::is_windows_image_locked(exe) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

pub fn maybe_self_install<F>(
    dirs: &Dirs,
    demo_mode: bool,
    has_exit_after: bool,
    forward_args: &[OsString],
    signal_existing: F,
) -> SelfInstallOutcome
where
    F: FnOnce(&Path) -> bool,
{
    let ctx = match InstallContext::from_process(dirs, demo_mode, has_exit_after) {
        Ok(c) => c,
        Err(e) => return SelfInstallOutcome::FallbackInPlace(format!("current_exe failed: {e}")),
    };
    match decide_self_install(&ctx) {
        InstallDecision::Skip(reason) => {
            if reason == SkipReason::AlreadyInstalled {
                cleanup_stale_install_artifacts(&ctx.canonical_bin_dir);
            }
            return SelfInstallOutcome::Skipped(reason);
        }
        InstallDecision::Install => {}
    }

    let mut report = match install_binary_into(&ctx.current_exe, &ctx.canonical_bin_dir) {
        Ok(r) => r,
        Err(e) => return SelfInstallOutcome::FallbackInPlace(e),
    };

    if report.outcome == CopyOutcome::Locked {
        let mut signal = Some(signal_existing);
        let should_upgrade = should_upgrade_locked_install(&ctx.current_exe, &report.exe_path);
        if !should_upgrade && signal.take().is_some_and(|f| f(&dirs.runtime)) {
            let _ = ensure_windows_shortcuts(dirs);
            let _ = sync_autostart_if_enabled(&report.exe_path);
            return SelfInstallOutcome::FocusedExisting {
                installed_exe: report.exe_path,
            };
        }

        quiesce_named_ipc_blocking(
            &dirs.runtime,
            "zenpie-gui",
            std::time::Duration::from_secs(5),
        );
        quiesce_named_ipc_blocking(
            &dirs.runtime,
            "zenpie-tray",
            std::time::Duration::from_secs(5),
        );
        let _ = crate::daemonctl::stop_local_daemon_blocking(
            &dirs.runtime,
            Some(&report.exe_path),
            std::time::Duration::from_secs(10),
        );
        wait_for_windows_image_unmapped(&report.exe_path, std::time::Duration::from_secs(3));
        if let Ok(retried) = install_binary_into(&ctx.current_exe, &ctx.canonical_bin_dir) {
            report = retried;
        }
        if report.outcome == CopyOutcome::Locked && signal.take().is_some_and(|f| f(&dirs.runtime))
        {
            let _ = ensure_windows_shortcuts(dirs);
            let _ = sync_autostart_if_enabled(&report.exe_path);
            return SelfInstallOutcome::FocusedExisting {
                installed_exe: report.exe_path,
            };
        }
    }

    if let Err(e) = ensure_windows_shortcuts(dirs) {
        eprintln!("zenpie: {e}");
    }
    if let Err(e) = sync_autostart_if_enabled(&report.exe_path) {
        eprintln!("zenpie: {e}");
    }

    if report.outcome == CopyOutcome::Locked {
        return SelfInstallOutcome::FallbackInPlace(format!(
            "{} is locked by another process and no IPC instance responded",
            report.exe_path.display()
        ));
    }

    match spawn_installed_process(&report.exe_path, &ctx.canonical_bin_dir, forward_args) {
        Ok(()) => SelfInstallOutcome::InstalledAndRelaunched {
            installed_exe: report.exe_path,
        },
        Err(e) => SelfInstallOutcome::FallbackInPlace(format!(
            "failed to relaunch {}: {e}",
            report.exe_path.display()
        )),
    }
}
