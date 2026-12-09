//! Windows `~/.zenpie/bin/` self-install, Desktop/Start Menu shortcut management,
//! and cross-platform main-window focus/show/hide hook registry.
//!
//! This module lives inside the `#![forbid(unsafe_code)]` `desktop` library so Wave 2 UI
//! (Settings & Tray) can inspect install status, recreate shortcuts, and control the main
//! window without introducing `unsafe` into the library crate. Platform FFI backends (Win32
//! COM `IShellLinkW` + `IPersistFile`, `SHGetKnownFolderPath`, and `HWND` show/restore/focus)
//! are registered from `crates/desktop/src/main.rs` at startup.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use zenpie_x::dirs::Dirs;

/// Canonical desktop executable file name on Windows.
pub const WINDOWS_DESKTOP_EXE: &str = "zenpie-desktop.exe";
/// Canonical companion daemon executable file name on Windows.
pub const WINDOWS_DAEMON_EXE: &str = "zenpied.exe";
/// File name for Desktop and Start Menu shortcuts on Windows.
pub const SHORTCUT_NAME: &str = "ZenPie.lnk";
/// Shortcut tooltip / description string.
pub const SHORTCUT_DESCRIPTION: &str = "ZenPie Desktop";
/// Environment variable that disables automatic self-install (portable mode).
pub const NO_INSTALL_ENV: &str = "ZENPIE_NO_INSTALL";
/// Environment variable set on the relaunched installed process to prevent relaunch loops.
pub const RELAUNCHED_ENV: &str = "ZENPIE_RELAUNCHED";
/// CLI flag passed to OS login autostart so `zenpied` starts while keeping the main UI hidden/minimized.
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

/// Specification for a single Windows `.lnk` shell shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSpec {
    /// Destination `.lnk` file path (e.g. `<Desktop>\ZenPie.lnk`).
    pub link_path: PathBuf,
    /// Target executable path (`~/.zenpie/bin\zenpie-desktop.exe`).
    pub target_path: PathBuf,
    /// Working directory (`~/.zenpie/bin`).
    pub working_dir: PathBuf,
    /// Icon resource container path (`~/.zenpie/bin\zenpie-desktop.exe`).
    pub icon_path: PathBuf,
    /// Icon resource index within `icon_path` (`0` = first embedded PE icon).
    pub icon_index: i32,
    /// Shortcut description / tooltip.
    pub description: String,
    /// Optional command-line arguments.
    pub arguments: String,
}

/// Result of creating/updating Windows Desktop and Start Menu shortcuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutReport {
    /// Path of the created/updated Desktop shortcut, if resolved.
    pub desktop_shortcut: Option<PathBuf>,
    /// Path of the created/updated Start Menu Programs shortcut, if resolved.
    pub start_menu_shortcut: Option<PathBuf>,
    /// Target executable path written into the shortcuts.
    pub target_exe: PathBuf,
}

/// Snapshot of Windows self-install and shortcut state for Settings UI inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallInfo {
    /// Canonical Windows install directory (`~/.zenpie/bin`, honoring `ZENPIE_HOME`).
    pub bin_dir: PathBuf,
    /// Canonical desktop executable path (`~/.zenpie/bin/zenpie-desktop.exe`).
    pub installed_exe: PathBuf,
    /// Path of the currently running executable, if available.
    pub current_exe: Option<PathBuf>,
    /// Whether the current executable is running from `bin_dir`.
    pub running_from_install_dir: bool,
    /// Whether `installed_exe` currently exists on disk.
    pub installed_exe_exists: bool,
    /// Whether companion `zenpied.exe` currently exists inside `bin_dir`.
    pub installed_daemon_exists: bool,
    /// Expected Desktop shortcut path (`<Desktop>\ZenPie.lnk`), if resolvable.
    pub desktop_shortcut: Option<PathBuf>,
    /// Whether the Desktop shortcut currently exists on disk.
    pub desktop_shortcut_exists: bool,
    /// Expected Start Menu shortcut path (`<Programs>\ZenPie.lnk`), if resolvable.
    pub start_menu_shortcut: Option<PathBuf>,
    /// Whether the Start Menu shortcut currently exists on disk.
    pub start_menu_shortcut_exists: bool,
    /// Whether `ZENPIE_NO_INSTALL` portable override is currently active.
    pub portable_override: bool,
}

/// Function pointer for creating a `.lnk` file on Windows via pure-Rust Win32 COM.
pub type ShortcutWriter = fn(&ShortcutSpec) -> Result<(), String>;
/// Function pointer for resolving a Windows Known Folder directory (e.g. Desktop / Programs).
pub type KnownDirResolver = fn() -> Option<PathBuf>;

/// Platform shell backends registered by `main.rs` on Windows.
#[derive(Debug, Clone, Copy)]
pub struct InstallBackends {
    /// Pure-Rust Win32 COM `IShellLinkW` + `IPersistFile` shortcut writer.
    pub write_shortcut: ShortcutWriter,
    /// Known Folder resolver for the user's Desktop (`FOLDERID_Desktop`).
    pub desktop_dir: KnownDirResolver,
    /// Known Folder resolver for the user's Start Menu Programs (`FOLDERID_Programs`).
    pub programs_dir: KnownDirResolver,
}

static INSTALL_BACKENDS: RwLock<Option<InstallBackends>> = RwLock::new(None);

/// Register Windows shell backends (called once at startup from `main.rs`).
pub fn register_install_backends(backends: InstallBackends) {
    if let Ok(mut guard) = INSTALL_BACKENDS.write() {
        *guard = Some(backends);
    }
}

fn current_install_backends() -> Option<InstallBackends> {
    INSTALL_BACKENDS.read().ok().and_then(|g| *g)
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

/// Register main-window show/hide/focus hooks (called by `main.rs` during startup).
pub fn register_window_hooks(hooks: WindowHooks) {
    if let Ok(mut guard) = WINDOW_HOOKS.write() {
        *guard = Some(hooks);
    }
}

/// Dispatch a [`WindowCommand`] to the registered main-window controller.
pub fn dispatch_window_command(cmd: WindowCommand) -> bool {
    WINDOW_HOOKS
        .read()
        .ok()
        .and_then(|g| *g)
        .is_some_and(|hooks| (hooks.dispatch)(cmd))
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
    WINDOW_HOOKS
        .read()
        .ok()
        .and_then(|g| *g)
        .is_some_and(|hooks| (hooks.is_visible)())
}

// ---------------------------------------------------------------- Canonical paths & normalization

/// Canonical Windows install directory: `<dirs.root_dir()>/bin` (`%USERPROFILE%\.zenpie\bin`).
pub fn canonical_bin_dir(dirs: &Dirs) -> PathBuf {
    dirs.root_dir().join("bin")
}

/// Canonical installed desktop binary path: `~/.zenpie/bin/zenpie-desktop.exe`.
pub fn canonical_desktop_exe(dirs: &Dirs) -> PathBuf {
    canonical_bin_dir(dirs).join(WINDOWS_DESKTOP_EXE)
}

/// Canonical installed companion daemon binary path: `~/.zenpie/bin/zenpied.exe`.
pub fn canonical_daemon_exe(dirs: &Dirs) -> PathBuf {
    canonical_bin_dir(dirs).join(WINDOWS_DAEMON_EXE)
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

/// Result of installing `zenpie-desktop.exe` and optional sibling `zenpied.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallBinariesReport {
    /// Outcome for `zenpie-desktop.exe`.
    pub desktop: CopyOutcome,
    /// Outcome for sibling `zenpied.exe`, if a companion binary existed next to `current_exe`.
    pub daemon: Option<CopyOutcome>,
    /// Final target path of `zenpie-desktop.exe`.
    pub desktop_path: PathBuf,
    /// Non-fatal warning message (e.g. sibling `zenpied.exe` locked while running).
    pub warning: Option<String>,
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
    let copy_res = (|| -> io::Result<()> {
        let mut reader = File::open(src)?;
        let mut writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        io::copy(&mut reader, &mut writer)?;
        writer.sync_all()?;
        Ok(())
    })();
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    match fs::rename(&tmp_path, dst) {
        Ok(()) => Ok(CopyOutcome::Copied),
        Err(e) if is_windows_lock_error(&e) => {
            // Windows denies overwriting a mapped image, but often permits renaming it aside.
            let backup = suffixed(dst, &format!(".zenpie-previous.{}", unique_stamp()));
            match fs::rename(dst, &backup) {
                Ok(()) => match fs::rename(&tmp_path, dst) {
                    Ok(()) => {
                        let _ = fs::remove_file(&backup);
                        Ok(CopyOutcome::Copied)
                    }
                    Err(rename_err) => {
                        let _ = fs::rename(&backup, dst);
                        let _ = fs::remove_file(&tmp_path);
                        if is_windows_lock_error(&rename_err) {
                            Ok(CopyOutcome::Locked)
                        } else {
                            Err(rename_err)
                        }
                    }
                },
                Err(backup_err) if is_windows_lock_error(&backup_err) => {
                    let _ = fs::remove_file(&tmp_path);
                    Ok(CopyOutcome::Locked)
                }
                Err(backup_err) => {
                    let _ = fs::remove_file(&tmp_path);
                    Err(backup_err)
                }
            }
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

/// Install `current_exe` as `zenpie-desktop.exe` and optional sibling `zenpied.exe` into `bin_dir`.
pub fn install_binaries_into(
    current_exe: &Path,
    bin_dir: &Path,
) -> Result<InstallBinariesReport, String> {
    fs::create_dir_all(bin_dir)
        .map_err(|e| format!("failed to create {}: {e}", bin_dir.display()))?;

    let desktop_dst = bin_dir.join(WINDOWS_DESKTOP_EXE);
    let desktop_outcome = install_binary_atomic(current_exe, &desktop_dst)
        .map_err(|e| format!("failed to install {}: {e}", desktop_dst.display()))?;

    let mut daemon_outcome = None;
    let mut warning = None;
    if let Some(sibling_daemon) = current_exe.parent().map(|p| p.join(WINDOWS_DAEMON_EXE))
        && sibling_daemon.is_file()
    {
        let daemon_dst = bin_dir.join(WINDOWS_DAEMON_EXE);
        match install_binary_atomic(&sibling_daemon, &daemon_dst) {
            Ok(outcome) => {
                if outcome == CopyOutcome::Locked {
                    warning = Some(format!(
                        "companion {} is currently locked; keeping existing daemon binary",
                        daemon_dst.display()
                    ));
                }
                daemon_outcome = Some(outcome);
            }
            Err(e) => {
                warning = Some(format!(
                    "failed to copy companion {} (non-fatal): {e}",
                    daemon_dst.display()
                ));
            }
        }
    }

    Ok(InstallBinariesReport {
        desktop: desktop_outcome,
        daemon: daemon_outcome,
        desktop_path: desktop_dst,
        warning,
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

// ---------------------------------------------------------------- Shortcuts & Settings UI API

/// Resolve the user's Windows Desktop directory (Known Folder API first, fallback `%USERPROFILE%\Desktop`).
pub fn resolve_desktop_dir() -> Option<PathBuf> {
    if let Some(dir) = current_install_backends().and_then(|b| (b.desktop_dir)()) {
        return Some(strip_windows_verbatim(&dir));
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(|home| strip_windows_verbatim(&PathBuf::from(home).join("Desktop")))
}

/// Resolve the user's Windows Start Menu Programs directory
/// (Known Folder API first, fallback `%APPDATA%\Microsoft\Windows\Start Menu\Programs`).
pub fn resolve_start_menu_programs_dir() -> Option<PathBuf> {
    if let Some(dir) = current_install_backends().and_then(|b| (b.programs_dir)()) {
        return Some(strip_windows_verbatim(&dir));
    }
    std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(|appdata| {
            strip_windows_verbatim(
                &PathBuf::from(appdata)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Start Menu")
                    .join("Programs"),
            )
        })
}

/// Expected Desktop shortcut path (`<Desktop>\ZenPie.lnk`).
pub fn desktop_shortcut_path() -> Option<PathBuf> {
    resolve_desktop_dir().map(|d| d.join(SHORTCUT_NAME))
}

/// Expected Start Menu Programs shortcut path (`<Programs>\ZenPie.lnk`).
pub fn start_menu_shortcut_path() -> Option<PathBuf> {
    resolve_start_menu_programs_dir().map(|d| d.join(SHORTCUT_NAME))
}

/// Build the [`ShortcutSpec`] entries for Desktop and Start Menu pointing to `target_exe`.
pub fn shortcut_specs_for(
    target_exe: &Path,
    desktop_dir: Option<&Path>,
    programs_dir: Option<&Path>,
) -> Vec<ShortcutSpec> {
    let target = strip_windows_verbatim(target_exe);
    let working_dir = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let make = |dir: &Path| ShortcutSpec {
        link_path: strip_windows_verbatim(&dir.join(SHORTCUT_NAME)),
        target_path: target.clone(),
        working_dir: working_dir.clone(),
        icon_path: target.clone(),
        icon_index: 0,
        description: SHORTCUT_DESCRIPTION.to_string(),
        arguments: String::new(),
    };
    let mut specs = Vec::with_capacity(2);
    if let Some(d) = desktop_dir {
        specs.push(make(d));
    }
    if let Some(p) = programs_dir {
        specs.push(make(p));
    }
    specs
}

fn shortcut_target_exe(dirs: &Dirs) -> PathBuf {
    let canonical = canonical_desktop_exe(dirs);
    if canonical.is_file() {
        return canonical;
    }
    // Fallback to the running executable in dev/portable sessions when `~/.zenpie/bin` is not populated.
    if let Ok(cur) = std::env::current_exe()
        && cur.is_file()
    {
        return strip_windows_verbatim(&cur);
    }
    canonical
}

/// Create or refresh Desktop and Start Menu shortcuts using a caller-supplied writer.
///
/// Exposed for deterministic unit testing and custom shortcut targets.
pub fn ensure_windows_shortcuts_with<F>(
    target_exe: &Path,
    desktop_dir: Option<&Path>,
    programs_dir: Option<&Path>,
    mut writer: F,
) -> Result<ShortcutReport, String>
where
    F: FnMut(&ShortcutSpec) -> Result<(), String>,
{
    let specs = shortcut_specs_for(target_exe, desktop_dir, programs_dir);
    if specs.is_empty() {
        return Err("unable to resolve Windows Desktop or Start Menu directory".to_string());
    }

    let desktop_expected = desktop_dir.map(|d| strip_windows_verbatim(&d.join(SHORTCUT_NAME)));
    let programs_expected = programs_dir.map(|d| strip_windows_verbatim(&d.join(SHORTCUT_NAME)));

    let mut desktop_shortcut = None;
    let mut start_menu_shortcut = None;
    let mut errors = Vec::new();

    for spec in &specs {
        match writer(spec) {
            Ok(()) => {
                if desktop_expected.as_ref() == Some(&spec.link_path) {
                    desktop_shortcut = Some(spec.link_path.clone());
                } else if programs_expected.as_ref() == Some(&spec.link_path) {
                    start_menu_shortcut = Some(spec.link_path.clone());
                }
            }
            Err(e) => {
                errors.push(format!("{}: {e}", spec.link_path.display()));
            }
        }
    }

    if !errors.is_empty() {
        return Err(format!(
            "failed to create Windows shortcuts ({})",
            errors.join("; ")
        ));
    }

    Ok(ShortcutReport {
        desktop_shortcut,
        start_menu_shortcut,
        target_exe: strip_windows_verbatim(target_exe),
    })
}

/// Create or recreate Windows Desktop and Start Menu shortcuts pointing to `~/.zenpie/bin\zenpie-desktop.exe`.
///
/// Callable from Wave 2 Settings UI ("Recreate Desktop & Start Menu shortcuts").
pub fn ensure_windows_shortcuts(dirs: &Dirs) -> Result<ShortcutReport, String> {
    if !cfg!(windows) {
        return Err("Windows shortcuts are only supported on Windows".to_string());
    }
    let backends = current_install_backends()
        .ok_or_else(|| "Windows shortcut backend is not initialized".to_string())?;
    let target_exe = shortcut_target_exe(dirs);
    let desktop_dir = resolve_desktop_dir();
    let programs_dir = resolve_start_menu_programs_dir();
    ensure_windows_shortcuts_with(
        &target_exe,
        desktop_dir.as_deref(),
        programs_dir.as_deref(),
        backends.write_shortcut,
    )
}

/// Deterministic helper backing [`windows_install_info`] for unit tests.
pub fn windows_install_info_for(
    dirs: &Dirs,
    current_exe: Option<&Path>,
    desktop_shortcut: Option<PathBuf>,
    start_menu_shortcut: Option<PathBuf>,
    portable_override: bool,
) -> InstallInfo {
    let bin_dir = canonical_bin_dir(dirs);
    let installed_exe = canonical_desktop_exe(dirs);
    let installed_daemon = canonical_daemon_exe(dirs);
    let current_exe_clean = current_exe.map(strip_windows_verbatim);
    let running_from_install_dir = current_exe_clean
        .as_deref()
        .is_some_and(|exe| is_exe_in_bin_dir(exe, &bin_dir));
    let desktop_shortcut_exists = desktop_shortcut.as_deref().is_some_and(Path::is_file);
    let start_menu_shortcut_exists = start_menu_shortcut.as_deref().is_some_and(Path::is_file);

    InstallInfo {
        bin_dir,
        installed_exe_exists: installed_exe.is_file(),
        installed_exe,
        current_exe: current_exe_clean,
        running_from_install_dir,
        installed_daemon_exists: installed_daemon.is_file(),
        desktop_shortcut,
        desktop_shortcut_exists,
        start_menu_shortcut,
        start_menu_shortcut_exists,
        portable_override,
    }
}

/// Inspect current Windows install status and shortcut presence for Wave 2 Settings UI.
pub fn windows_install_info(dirs: &Dirs) -> InstallInfo {
    let current_exe = std::env::current_exe().ok();
    let desktop_shortcut = if cfg!(windows) {
        desktop_shortcut_path()
    } else {
        None
    };
    let start_menu_shortcut = if cfg!(windows) {
        start_menu_shortcut_path()
    } else {
        None
    };
    windows_install_info_for(
        dirs,
        current_exe.as_deref(),
        desktop_shortcut,
        start_menu_shortcut,
        is_no_install_env_active(),
    )
}

// ---------------------------------------------------------------- Autostart & relaunch

/// Build the canonical desktop autostart configuration pointing to `installed_exe` with `--minimized`.
///
/// OS login autostart launches `zenpie-desktop.exe --minimized` so `zenpied` starts automatically
/// while keeping the main window hidden/minimized to the system tray. Manual launches from Desktop
/// and Start Menu `.lnk` shortcuts intentionally omit `--minimized`.
pub fn autostart_desktop_config(installed_exe: &Path) -> zenpie_x::autostart::AutostartConfig {
    let mut cfg =
        zenpie_x::autostart::AutostartConfig::desktop(strip_windows_verbatim(installed_exe));
    cfg.args = vec![MINIMIZED_ARG.to_string()];
    cfg
}

/// If desktop autostart is currently enabled, update its target to `installed_exe --minimized`.
pub fn sync_autostart_if_enabled(installed_exe: &Path) -> Result<bool, String> {
    let cfg = autostart_desktop_config(installed_exe);
    let enabled = zenpie_x::autostart::is_enabled(&cfg)
        .map_err(|e| format!("failed to query autostart state: {e}"))?;
    if !enabled {
        return Ok(false);
    }
    zenpie_x::autostart::enable(&cfg)
        .map_err(|e| format!("failed to update autostart path: {e}"))?;
    Ok(true)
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

/// Pure decision deciding whether `maybe_self_install` should drain a running local `zenpied`
/// before replacing `~/.zenpie/bin/zenpied.exe`.
///
/// Only drains when a companion `zenpied.exe` exists next to the installer binary, differs from
/// the installed copy, and no installed `zenpie-desktop.exe` is currently running (so we never
/// disrupt an active desktop session).
pub const fn should_drain_daemon_before_install(
    sibling_daemon_exists: bool,
    daemon_identical: bool,
    desktop_locked: bool,
) -> bool {
    sibling_daemon_exists && !daemon_identical && !desktop_locked
}

/// Perform Windows self-install on release launch outside `~/.zenpie/bin/`.
///
/// `signal_existing` is invoked if `~/.zenpie/bin/zenpie-desktop.exe` is locked by a running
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

    let desktop_dst = ctx.canonical_bin_dir.join(WINDOWS_DESKTOP_EXE);
    let daemon_dst = ctx.canonical_bin_dir.join(WINDOWS_DAEMON_EXE);
    let sibling_daemon = ctx.current_exe.parent().map(|p| p.join(WINDOWS_DAEMON_EXE));
    let sibling_daemon_exists = sibling_daemon.as_deref().is_some_and(Path::is_file);
    let daemon_identical = sibling_daemon
        .as_deref()
        .is_some_and(|src| files_identical_by_sha256(src, &daemon_dst).unwrap_or(false));
    let desktop_locked = crate::daemonctl::is_windows_image_locked(&desktop_dst);
    if should_drain_daemon_before_install(sibling_daemon_exists, daemon_identical, desktop_locked) {
        let _ = crate::daemonctl::stop_local_daemon_blocking(
            &dirs.runtime,
            Some(&daemon_dst),
            std::time::Duration::from_secs(10),
        );
    }

    let report = match install_binaries_into(&ctx.current_exe, &ctx.canonical_bin_dir) {
        Ok(r) => r,
        Err(e) => return SelfInstallOutcome::FallbackInPlace(e),
    };
    if let Some(warn) = &report.warning {
        eprintln!("zenpie-desktop: {warn}");
    }

    // Best-effort shortcut creation & autostart sync (even if binary was unchanged or locked).
    if let Err(e) = ensure_windows_shortcuts(dirs) {
        eprintln!("zenpie-desktop: {e}");
    }
    if let Err(e) = sync_autostart_if_enabled(&report.desktop_path) {
        eprintln!("zenpie-desktop: {e}");
    }

    if report.desktop == CopyOutcome::Locked {
        if signal_existing(&dirs.runtime) {
            return SelfInstallOutcome::FocusedExisting {
                installed_exe: report.desktop_path,
            };
        }
        return SelfInstallOutcome::FallbackInPlace(format!(
            "{} is locked by another process and no IPC instance responded",
            report.desktop_path.display()
        ));
    }

    match spawn_installed_process(&report.desktop_path, &ctx.canonical_bin_dir, forward_args) {
        Ok(()) => SelfInstallOutcome::InstalledAndRelaunched {
            installed_exe: report.desktop_path,
        },
        Err(e) => SelfInstallOutcome::FallbackInPlace(format!(
            "failed to relaunch {}: {e}",
            report.desktop_path.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_ctx() -> InstallContext {
        InstallContext {
            is_windows: true,
            is_debug_build: false,
            demo_mode: false,
            has_exit_after: false,
            no_install_env: false,
            relaunched_env: false,
            current_exe: PathBuf::from(r"C:\Users\Alice\Downloads\zenpie-desktop.exe"),
            canonical_bin_dir: PathBuf::from(r"C:\Users\Alice\.zenpie\bin"),
        }
    }

    #[test]
    fn decision_installs_for_windows_release_outside_bin_dir() {
        assert_eq!(decide_self_install(&base_ctx()), InstallDecision::Install);
    }

    #[test]
    fn decision_honors_every_skip_condition() {
        let mut c = base_ctx();
        c.is_windows = false;
        assert_eq!(
            decide_self_install(&c),
            InstallDecision::Skip(SkipReason::NotWindows)
        );

        let mut c = base_ctx();
        c.is_debug_build = true;
        assert_eq!(
            decide_self_install(&c),
            InstallDecision::Skip(SkipReason::DebugBuild)
        );

        let mut c = base_ctx();
        c.demo_mode = true;
        assert_eq!(
            decide_self_install(&c),
            InstallDecision::Skip(SkipReason::DemoMode)
        );

        let mut c = base_ctx();
        c.has_exit_after = true;
        assert_eq!(
            decide_self_install(&c),
            InstallDecision::Skip(SkipReason::ExitAfterSmoke)
        );

        let mut c = base_ctx();
        c.no_install_env = true;
        assert_eq!(
            decide_self_install(&c),
            InstallDecision::Skip(SkipReason::DisabledByEnv)
        );

        let mut c = base_ctx();
        c.relaunched_env = true;
        assert_eq!(
            decide_self_install(&c),
            InstallDecision::Skip(SkipReason::AlreadyRelaunched)
        );

        let mut c = base_ctx();
        c.current_exe = PathBuf::from(r"c:/users/ALICE/.zenpie/BIN/zenpie-desktop.exe");
        assert_eq!(
            decide_self_install(&c),
            InstallDecision::Skip(SkipReason::AlreadyInstalled)
        );
    }

    #[test]
    fn normalizes_windows_paths_case_insensitively_and_strips_verbatim_prefixes() {
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\C:\Users\Alice\.zenpie\bin\")),
            r"c:\users\alice\.zenpie\bin"
        );
        assert_eq!(
            normalize_windows_path(Path::new(r"c:/Users/ALICE/.zenpie/foo/../bin/")),
            r"c:\users\alice\.zenpie\bin"
        );
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\UNC\Server\Share\ZenPie\bin")),
            r"\\server\share\zenpie\bin"
        );
        assert_eq!(normalize_windows_path(Path::new(r"C:\")), r"c:\");

        let bin = Path::new(r"C:\Users\Alice\.zenpie\bin");
        assert!(is_exe_in_bin_dir(
            Path::new(r"\\?\c:\users\ALICE\.zenpie\bin\zenpie-desktop.exe"),
            bin
        ));
        assert!(is_exe_in_bin_dir(
            Path::new(r"C:/Users/Alice/.zenpie/bin/zenpie-desktop.exe"),
            bin
        ));
        // Prefix boundary: `bin-old` must NOT match `bin`.
        assert!(!is_exe_in_bin_dir(
            Path::new(r"C:\Users\Alice\.zenpie\bin-old\zenpie-desktop.exe"),
            bin
        ));
        assert!(!is_exe_in_bin_dir(
            Path::new(r"C:\Users\Alice\Downloads\zenpie-desktop.exe"),
            bin
        ));
    }

    #[test]
    fn truthy_env_parsing() {
        for truthy in ["1", "true", "TRUE", " yes ", "On"] {
            assert!(
                is_truthy_env_value(Some(truthy)),
                "{truthy} should be truthy"
            );
        }
        for falsy in ["", "0", "false", "no", "off"] {
            assert!(!is_truthy_env_value(Some(falsy)), "{falsy} should be falsy");
        }
        assert!(!is_truthy_env_value(None));
    }

    #[test]
    fn installs_desktop_and_sibling_daemon_atomically_and_skips_identical_sha256() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let download_dir = tmp.path().join("downloads");
        let bin_dir = tmp.path().join("home").join("bin");
        fs::create_dir_all(&download_dir).expect("mkdir downloads");

        let src_desktop = download_dir.join(WINDOWS_DESKTOP_EXE);
        let src_daemon = download_dir.join(WINDOWS_DAEMON_EXE);
        fs::write(&src_desktop, b"desktop-binary-v1").expect("write desktop");
        fs::write(&src_daemon, b"daemon-binary-v1").expect("write daemon");

        // First install copies both binaries.
        let r1 = install_binaries_into(&src_desktop, &bin_dir).expect("first install");
        assert_eq!(r1.desktop, CopyOutcome::Copied);
        assert_eq!(r1.daemon, Some(CopyOutcome::Copied));
        assert!(r1.warning.is_none());
        assert_eq!(
            fs::read(bin_dir.join(WINDOWS_DESKTOP_EXE)).expect("read installed desktop"),
            b"desktop-binary-v1"
        );
        assert_eq!(
            fs::read(bin_dir.join(WINDOWS_DAEMON_EXE)).expect("read installed daemon"),
            b"daemon-binary-v1"
        );

        // Second install with identical contents skips overwrite.
        let r2 = install_binaries_into(&src_desktop, &bin_dir).expect("second install");
        assert_eq!(r2.desktop, CopyOutcome::Unchanged);
        assert_eq!(r2.daemon, Some(CopyOutcome::Unchanged));

        // Updated desktop binary replaces existing cleanly.
        fs::write(&src_desktop, b"desktop-binary-v2-updated").expect("write v2");
        let r3 = install_binaries_into(&src_desktop, &bin_dir).expect("third install");
        assert_eq!(r3.desktop, CopyOutcome::Copied);
        assert_eq!(r3.daemon, Some(CopyOutcome::Unchanged));
        assert_eq!(
            fs::read(bin_dir.join(WINDOWS_DESKTOP_EXE)).expect("read v2"),
            b"desktop-binary-v2-updated"
        );

        // No temporary staging files left behind.
        let leftovers: Vec<_> = fs::read_dir(&bin_dir)
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".zenpie-install-")
            })
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn cleans_up_stale_install_artifacts_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin = tmp.path();
        let keep = bin.join(WINDOWS_DESKTOP_EXE);
        let stale_tmp = bin.join(".zenpie-install-123-0.tmp");
        let stale_prev = bin.join("zenpie-desktop.exe.zenpie-previous.123-0");
        fs::write(&keep, b"ok").expect("keep");
        fs::write(&stale_tmp, b"tmp").expect("tmp");
        fs::write(&stale_prev, b"prev").expect("prev");

        cleanup_stale_install_artifacts(bin);
        assert!(keep.is_file());
        assert!(!stale_tmp.exists());
        assert!(!stale_prev.exists());
    }

    #[test]
    fn builds_shortcut_specs_and_reports_install_info() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(&tmp.path().join(".zenpie"));
        let desktop_dir = tmp.path().join("Desktop");
        let programs_dir = tmp.path().join("StartMenuPrograms");
        let bin_dir = canonical_bin_dir(&dirs);
        let target_exe = canonical_desktop_exe(&dirs);
        fs::create_dir_all(&bin_dir).expect("mkdir bin");
        fs::write(&target_exe, b"exe").expect("write exe");

        let mut recorded = Vec::new();
        let report = ensure_windows_shortcuts_with(
            &target_exe,
            Some(&desktop_dir),
            Some(&programs_dir),
            |spec| {
                recorded.push(spec.clone());
                if let Some(parent) = spec.link_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                fs::write(&spec.link_path, b"lnk").map_err(|e| e.to_string())?;
                Ok(())
            },
        )
        .expect("ensure shortcuts");

        assert_eq!(recorded.len(), 2);
        for spec in &recorded {
            assert_eq!(spec.target_path, target_exe);
            assert_eq!(spec.working_dir, bin_dir);
            assert_eq!(spec.icon_path, target_exe);
            assert_eq!(spec.icon_index, 0);
            assert_eq!(spec.description, SHORTCUT_DESCRIPTION);
        }
        assert_eq!(
            report.desktop_shortcut,
            Some(desktop_dir.join(SHORTCUT_NAME))
        );
        assert_eq!(
            report.start_menu_shortcut,
            Some(programs_dir.join(SHORTCUT_NAME))
        );

        let info = windows_install_info_for(
            &dirs,
            Some(&target_exe),
            report.desktop_shortcut.clone(),
            report.start_menu_shortcut.clone(),
            false,
        );
        assert!(info.running_from_install_dir);
        assert!(info.installed_exe_exists);
        assert!(!info.installed_daemon_exists);
        assert!(info.desktop_shortcut_exists);
        assert!(info.start_menu_shortcut_exists);
        assert!(!info.portable_override);
    }

    #[test]
    fn window_hooks_dispatch_and_report_visibility() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        static DISPATCHED: AtomicUsize = AtomicUsize::new(0);
        static VISIBLE: AtomicBool = AtomicBool::new(true);

        fn mock_dispatch(cmd: WindowCommand) -> bool {
            DISPATCHED.fetch_add(1, Ordering::SeqCst);
            match cmd {
                WindowCommand::Hide => VISIBLE.store(false, Ordering::SeqCst),
                WindowCommand::Show | WindowCommand::Focus => {
                    VISIBLE.store(true, Ordering::SeqCst);
                }
                WindowCommand::ToggleVisible => {
                    let cur = VISIBLE.load(Ordering::SeqCst);
                    VISIBLE.store(!cur, Ordering::SeqCst);
                }
            }
            true
        }

        fn mock_visible() -> bool {
            VISIBLE.load(Ordering::SeqCst)
        }

        register_window_hooks(WindowHooks {
            dispatch: mock_dispatch,
            is_visible: mock_visible,
        });

        assert!(is_main_window_visible());
        assert!(hide_main_window());
        assert!(!is_main_window_visible());
        assert!(focus_main_window());
        assert!(is_main_window_visible());
        assert!(toggle_main_window());
        assert!(!is_main_window_visible());
        assert!(show_main_window());
        assert!(is_main_window_visible());
        assert_eq!(DISPATCHED.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn autostart_config_passes_minimized_while_shortcuts_do_not() {
        let exe = Path::new(r"C:\Users\Alice\.zenpie\bin\zenpie-desktop.exe");
        let cfg = autostart_desktop_config(exe);
        assert_eq!(cfg.program, exe);
        assert_eq!(cfg.args, vec![MINIMIZED_ARG.to_string()]);
        let win_cmd = zenpie_x::autostart::render_windows_command(&cfg);
        assert!(win_cmd.ends_with(" --minimized"), "{win_cmd}");

        let specs = shortcut_specs_for(
            exe,
            Some(Path::new(r"C:\Users\Alice\Desktop")),
            Some(Path::new(
                r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs",
            )),
        );
        assert_eq!(specs.len(), 2);
        for spec in specs {
            assert!(
                spec.arguments.is_empty(),
                "manual shortcuts must not pass --minimized: {spec:?}"
            );
        }
    }

    #[test]
    fn drain_daemon_before_install_decision_matrix() {
        assert!(should_drain_daemon_before_install(true, false, false));
        assert!(!should_drain_daemon_before_install(false, false, false));
        assert!(!should_drain_daemon_before_install(true, true, false));
        assert!(!should_drain_daemon_before_install(true, false, true));
        assert!(!should_drain_daemon_before_install(true, true, true));
        assert!(!should_drain_daemon_before_install(false, true, true));
    }
}
