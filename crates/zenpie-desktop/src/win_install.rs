//! Windows `~/.zenpie/bin/` self-install, Desktop/Start Menu shortcut management,
//! and cross-platform main-window focus/show/hide hook registry.
//!
//! This module lives inside the `#![forbid(unsafe_code)]` `desktop` library so Wave 2 UI
//! (Settings & Tray) can inspect install status, recreate shortcuts, and control the main
//! window without introducing `unsafe` into the library crate. Platform FFI backends (Win32
//! COM `IShellLinkW` + `IPersistFile`, `SHGetKnownFolderPath`, and `HWND` show/restore/focus)
//! are registered from `crates/zenpie/src/gui.rs` at startup.

mod shortcuts;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use zenpie_x::dirs::Dirs;

pub use self::shortcuts::{
    InstallBackends, InstallInfo, KnownDirResolver, ShortcutReport, ShortcutSpec, ShortcutWriter,
    autostart_desktop_config, desktop_shortcut_path, ensure_windows_shortcuts,
    ensure_windows_shortcuts_with, register_install_backends, resolve_desktop_dir,
    resolve_start_menu_programs_dir, shortcut_specs_for, start_menu_shortcut_path,
    sync_autostart_if_enabled, windows_install_info, windows_install_info_for,
};

/// Canonical unified executable file name on Windows.
pub const WINDOWS_EXE: &str = "zenpie.exe";
/// File name for Desktop and Start Menu shortcuts on Windows.
pub const SHORTCUT_NAME: &str = "ZenPie.lnk";
/// Shortcut tooltip / description string.
pub const SHORTCUT_DESCRIPTION: &str = "ZenPie Desktop";
/// Environment variable that disables automatic self-install (portable mode).
pub const NO_INSTALL_ENV: &str = "ZENPIE_NO_INSTALL";
/// Environment variable set on the relaunched installed process to prevent relaunch loops.
pub const RELAUNCHED_ENV: &str = "ZENPIE_RELAUNCHED";
/// CLI flag launching the desktop GUI mode of unified `zenpie`.
pub const GUI_ARG: &str = "--gui";
/// CLI flag passed to OS login autostart so the local gateway starts while keeping the main UI hidden/minimized.
pub const MINIMIZED_ARG: &str = "--minimized";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
static STARTED_MINIMIZED: AtomicBool = AtomicBool::new(false);

/// Record whether the current process was launched with `--minimized`.
pub fn set_started_minimized(minimized: bool) {
    STARTED_MINIMIZED.store(minimized, Ordering::SeqCst);
}

/// Return whether the current process was launched with `--minimized` (for Wave 2 tray lifecycle).
pub fn started_minimized() -> bool {
    STARTED_MINIMIZED.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------- Window control hooks

/// High-level commands dispatched to the running desktop main window.
///
/// Reused by single-instance IPC focus and Wave 2 system tray controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCommand {
    /// Restore (if minimized or hidden) and bring the main window to the foreground.
    Focus,
    /// Make the main window visible and activate it.
    Show,
    /// Hide the main window (e.g. minimize/close to system tray).
    Hide,
    /// Hide if currently visible and not minimized; otherwise show and focus.
    ToggleVisible,
}

/// Platform window hooks registered by `main.rs` once window control is initialized.
#[derive(Debug, Clone, Copy)]
pub struct WindowHooks {
    /// Dispatch a window command; returns `true` if a live window or wake queue accepted it.
    pub dispatch: fn(WindowCommand) -> bool,
    /// Query whether the main window is currently visible.
    pub is_visible: fn() -> bool,
}

static WINDOW_HOOKS: RwLock<Option<WindowHooks>> = RwLock::new(None);

fn current_window_hooks() -> Option<WindowHooks> {
    WINDOW_HOOKS.read().ok().and_then(|g| *g)
}

/// Register main-window show/hide/focus hooks (called by `main.rs` during startup).
pub fn register_window_hooks(hooks: WindowHooks) {
    if let Ok(mut guard) = WINDOW_HOOKS.write() {
        *guard = Some(hooks);
    }
}

/// Dispatch a [`WindowCommand`] to the registered main-window controller.
pub fn dispatch_window_command(cmd: WindowCommand) -> bool {
    current_window_hooks().is_some_and(|hooks| (hooks.dispatch)(cmd))
}

/// Restore and foreground the main desktop window.
pub fn focus_main_window() -> bool {
    dispatch_window_command(WindowCommand::Focus)
}

/// Show and activate the main desktop window.
pub fn show_main_window() -> bool {
    dispatch_window_command(WindowCommand::Show)
}

/// Hide the main desktop window (for hide-to-tray).
pub fn hide_main_window() -> bool {
    dispatch_window_command(WindowCommand::Hide)
}

/// Toggle main window visibility (hide when visible & unminimized; show & focus otherwise).
pub fn toggle_main_window() -> bool {
    dispatch_window_command(WindowCommand::ToggleVisible)
}

/// Return whether the main desktop window is currently visible.
pub fn is_main_window_visible() -> bool {
    current_window_hooks().is_some_and(|hooks| (hooks.is_visible)())
}

// ---------------------------------------------------------------- Canonical paths & normalization

/// Canonical Windows install directory: `<dirs.root_dir()>/bin` (`%USERPROFILE%\.zenpie\bin`).
pub fn canonical_bin_dir(dirs: &Dirs) -> PathBuf {
    dirs.root_dir().join("bin")
}

/// Canonical installed binary path: `~/.zenpie/bin/zenpie.exe`.
pub fn canonical_exe(dirs: &Dirs) -> PathBuf {
    canonical_bin_dir(dirs).join(WINDOWS_EXE)
}

/// Strip Windows extended-length verbatim path prefixes (`\\?\` and `\\?\UNC\`).
pub fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Normalize a path for case-insensitive Windows directory comparisons.
///
/// Handles `\\?\` / `\\?\UNC\` prefixes, forward vs back slashes, `.` and `..` segments,
/// trailing separators, and case folding.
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

/// Return `true` if `exe` resides inside `bin_dir` (case-insensitive Windows comparison).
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

// ---------------------------------------------------------------- Self-install decision

/// Parse truthy boolean environment values (`1`, `true`, `yes`, `on`, case-insensitive).
pub fn is_truthy_env_value(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Check whether `ZENPIE_NO_INSTALL` is currently set to a truthy value.
pub fn is_no_install_env_active() -> bool {
    is_truthy_env_value(std::env::var(NO_INSTALL_ENV).ok().as_deref())
}

/// Check whether `ZENPIE_RELAUNCHED` is currently set to a truthy value.
pub fn is_relaunched_env_active() -> bool {
    is_truthy_env_value(std::env::var(RELAUNCHED_ENV).ok().as_deref())
}

/// Pure inputs used to decide whether Windows self-install should run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallContext {
    /// Whether running on Windows (`cfg!(windows)`).
    pub is_windows: bool,
    /// Whether this is a debug build (`cfg!(debug_assertions)`).
    pub is_debug_build: bool,
    /// Whether `--demo` was passed.
    pub demo_mode: bool,
    /// Whether `--exit-after-ms` was passed.
    pub has_exit_after: bool,
    /// Whether `ZENPIE_NO_INSTALL` is active.
    pub no_install_env: bool,
    /// Whether `ZENPIE_RELAUNCHED` is active.
    pub relaunched_env: bool,
    /// Path of the currently running executable.
    pub current_exe: PathBuf,
    /// Canonical install bin directory (`~/.zenpie/bin`).
    pub canonical_bin_dir: PathBuf,
}

impl InstallContext {
    /// Capture process context for self-install evaluation.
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

/// Reason self-install was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// Host platform is not Windows.
    NotWindows,
    /// Debug builds (`cargo run` / `cargo test`) never self-install.
    DebugBuild,
    /// `--demo` launches never touch the install directory.
    DemoMode,
    /// `--exit-after-ms` smoke/screenshot runs never self-install.
    ExitAfterSmoke,
    /// `ZENPIE_NO_INSTALL=1` portable override was set.
    DisabledByEnv,
    /// Process was already relaunched by the self-installer (`ZENPIE_RELAUNCHED=1`).
    AlreadyRelaunched,
    /// Executable is already running from `~/.zenpie/bin/`.
    AlreadyInstalled,
}

/// Decision returned by [`decide_self_install`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallDecision {
    /// Proceed with copying into `~/.zenpie/bin/`, creating shortcuts, and relaunching.
    Install,
    /// Skip self-install for the specified reason.
    Skip(SkipReason),
}

/// Pure decision function for Windows self-install eligibility.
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

// ---------------------------------------------------------------- Atomic binary installation

/// Outcome of installing a single binary into `~/.zenpie/bin/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyOutcome {
    /// Target did not exist or differed; copied via temp file + atomic rename.
    Copied,
    /// Target already existed with identical size and SHA-256; overwrite skipped.
    Unchanged,
    /// Target is locked by a running process and could not be renamed aside.
    Locked,
}

/// Result of installing unified `zenpie.exe` into `~/.zenpie/bin/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallBinaryReport {
    /// Outcome for `zenpie.exe`.
    pub outcome: CopyOutcome,
    /// Final target path of `zenpie.exe`.
    pub exe_path: PathBuf,
}

/// Check whether `src` and `dst` have identical size and SHA-256 digest.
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

fn unique_stamp() -> String {
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = zenpie_x::now_unix_ms();
    format!("{pid}-{ms}-{seq}")
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn replace_staged_binary(tmp_path: &Path, dst: &Path) -> io::Result<CopyOutcome> {
    match fs::rename(tmp_path, dst) {
        Ok(()) => Ok(CopyOutcome::Copied),
        Err(e) if is_windows_lock_error(&e) => {
            // Windows denies overwriting a mapped image, but often permits renaming it aside.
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

/// Copy `src` to `dst` safely via a same-directory temporary file and atomic rename.
///
/// - If `dst` already has identical size and SHA-256, skips overwrite and returns
///   [`CopyOutcome::Unchanged`].
/// - If `dst` is locked on Windows, tries renaming `dst` aside to `dst.zenpie-previous.<stamp>`
///   before moving the staged file into place; if even rename-aside is denied, cleans up the
///   temp file and returns [`CopyOutcome::Locked`].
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

/// Install `current_exe` as `zenpie.exe` into `bin_dir`.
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

/// Best-effort cleanup of leftover `.zenpie-install-*` and `.zenpie-previous.*` files in `bin_dir`.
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
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn()?;
    Ok(())
}

/// Outcome of [`maybe_self_install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfInstallOutcome {
    /// Self-install did not apply; continue normal startup.
    Skipped(SkipReason),
    /// Installed into `~/.zenpie/bin/` and spawned the installed binary; caller should exit 0.
    InstalledAndRelaunched {
        /// Installed executable that was launched.
        installed_exe: PathBuf,
    },
    /// Target executable was locked by a running instance that was successfully focused; exit 0.
    FocusedExisting {
        /// Installed executable owned by the running instance.
        installed_exe: PathBuf,
    },
    /// Self-install encountered a non-fatal error; caller should continue running in place.
    FallbackInPlace(String),
}

/// Perform Windows self-install on release launch outside `~/.zenpie/bin/`.
///
/// `signal_existing` is invoked if `~/.zenpie/bin/zenpie.exe` is locked by a running
/// instance; it should signal `"focus"` over single-instance IPC and return `true` if delivered.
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
        if signal_existing(&dirs.runtime) {
            let _ = ensure_windows_shortcuts(dirs);
            let _ = sync_autostart_if_enabled(&report.exe_path);
            return SelfInstallOutcome::FocusedExisting {
                installed_exe: report.exe_path,
            };
        }
        // No GUI instance responded; a background `zenpie serve` may hold the lock. Drain and retry once.
        let _ = crate::daemonctl::stop_local_daemon_blocking(
            &dirs.runtime,
            Some(&report.exe_path),
            std::time::Duration::from_secs(10),
        );
        if let Ok(retried) = install_binary_into(&ctx.current_exe, &ctx.canonical_bin_dir) {
            report = retried;
        }
    }

    // Best-effort shortcut creation & autostart sync (even if binary was unchanged or locked).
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
