//! Windows Desktop / Start Menu `.lnk` shortcut management, Settings UI install inspection,
//! and login autostart synchronization.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

use zenpie_x::dirs::Dirs;

use super::{
    GUI_ARG, MINIMIZED_ARG, SHORTCUT_DESCRIPTION, SHORTCUT_NAME, canonical_bin_dir, canonical_exe,
    is_exe_in_bin_dir, is_no_install_env_active, strip_windows_verbatim,
};

/// Specification for a single Windows `.lnk` shell shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSpec {
    /// Destination `.lnk` file path (e.g. `<Desktop>\ZenPie.lnk`).
    pub link_path: PathBuf,
    /// Target executable path (`~/.zenpie/bin\zenpie.exe`).
    pub target_path: PathBuf,
    /// Working directory (`~/.zenpie/bin`).
    pub working_dir: PathBuf,
    /// Icon resource container path (`~/.zenpie/bin\zenpie.exe`).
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
    /// Canonical unified executable path (`~/.zenpie/bin/zenpie.exe`).
    pub installed_exe: PathBuf,
    /// Path of the currently running executable, if available.
    pub current_exe: Option<PathBuf>,
    /// Whether the current executable is running from `bin_dir`.
    pub running_from_install_dir: bool,
    /// Whether `installed_exe` currently exists on disk.
    pub installed_exe_exists: bool,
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
        arguments: GUI_ARG.to_string(),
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
    let canonical = canonical_exe(dirs);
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

/// Create or recreate Windows Desktop and Start Menu shortcuts pointing to `~/.zenpie/bin\zenpie.exe`.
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
    let installed_exe = canonical_exe(dirs);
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
    let (desktop_shortcut, start_menu_shortcut) = if cfg!(windows) {
        (desktop_shortcut_path(), start_menu_shortcut_path())
    } else {
        (None, None)
    };
    windows_install_info_for(
        dirs,
        current_exe.as_deref(),
        desktop_shortcut,
        start_menu_shortcut,
        is_no_install_env_active(),
    )
}

/// Build the canonical desktop autostart configuration pointing to `installed_exe` with `--gui --minimized`.
///
/// OS login autostart launches `zenpie.exe --gui --minimized` so the local gateway starts
/// automatically while keeping the main window hidden/minimized to the system tray. Manual
/// launches from Desktop and Start Menu `.lnk` shortcuts pass `--gui` without `--minimized`.
pub fn autostart_desktop_config(installed_exe: &Path) -> zenpie_x::autostart::AutostartConfig {
    let mut cfg =
        zenpie_x::autostart::AutostartConfig::desktop(strip_windows_verbatim(installed_exe));
    cfg.args = vec![GUI_ARG.to_string(), MINIMIZED_ARG.to_string()];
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
