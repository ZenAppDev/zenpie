//! Cross-platform `zenpie` CLI PATH installation and uninstallation for Settings -> General.
//!
//! - **macOS**: symlinks `zenpie` to `/usr/local/bin/zenpie` (the standard macOS `/etc/paths`
//!   location, never polluting Homebrew's `/opt/homebrew/bin`). Creates the symlink directly when
//!   writable, falling back to macOS native administrator authorization (`osascript`) only when
//!   direct creation hits `PermissionDenied`.
//! - **Linux**: symlinks `zenpie` into `/usr/local/bin` if already writable, otherwise
//!   `~/.local/bin/zenpie` (creating `~/.local/bin` on demand without root).
//! - **Windows**: adds or removes ZenPie's executable directory (`~/.zenpie/bin` or the running
//!   executable's parent) in `HKCU\Environment\Path` via silent `reg.exe` (avoiding `setx`'s
//!   1024-character truncation limit).
//!
//! All inspection paths are strictly read-only (no filesystem probes during status checks), and
//! non-symlink binaries at target paths are never overwritten or deleted automatically.

#[cfg(test)]
mod tests;

#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::fs;
use std::path::{Path, PathBuf};

use zenpie_x::dirs::Dirs;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// Canonical CLI command name on Unix.
pub const UNIX_CLI_NAME: &str = "zenpie";

/// Installation status of the `zenpie` command in `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliInstallStatus {
    /// `zenpie` is installed in `PATH` and points to the current executable.
    Installed,
    /// A `zenpie` symlink exists in a standard `PATH` directory, but points elsewhere.
    NeedsUpdate,
    /// Not installed in standard `PATH` locations.
    NotInstalled,
    /// A non-symlink file already exists at the target path; refuse automatic overwrite.
    Conflict,
}

/// Snapshot of the `zenpie` CLI PATH installation state for Settings UI rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliInstallInfo {
    /// Current installation state.
    pub status: CliInstallStatus,
    /// Path to the currently running `zenpie` executable, if resolvable.
    pub executable_path: Option<PathBuf>,
    /// Target symlink path on Unix (e.g. `/opt/homebrew/bin/zenpie`) or `PATH` directory on Windows.
    pub install_path: Option<PathBuf>,
    /// Existing symlink target when `status == NeedsUpdate`.
    pub existing_target: Option<PathBuf>,
    /// Whether the target directory appears in the current `PATH` environment.
    pub dir_in_path: bool,
    /// Whether this installation can be safely removed by ZenPie (true for managed symlinks / HKCU PATH).
    pub can_uninstall: bool,
    /// Whether installing/uninstalling at `install_path` is expected to require macOS admin approval.
    pub requires_elevation: bool,
}

impl Default for CliInstallInfo {
    fn default() -> Self {
        Self {
            status: CliInstallStatus::NotInstalled,
            executable_path: None,
            install_path: None,
            existing_target: None,
            dir_in_path: false,
            can_uninstall: false,
            requires_elevation: false,
        }
    }
}

/// Inspect the current `zenpie` CLI PATH installation state (strictly read-only).
pub fn inspect(dirs: &Dirs) -> CliInstallInfo {
    #[cfg(target_os = "windows")]
    {
        inspect_windows(dirs)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = dirs;
        let current_exe = std::env::current_exe().ok();
        let candidates = default_unix_candidate_dirs(zenpie_x::dirs::home_dir().as_deref());
        let path_env = std::env::var_os("PATH");
        inspect_unix_with(
            current_exe.as_deref(),
            &candidates,
            path_env.as_deref(),
            cfg!(target_os = "macos"),
        )
    }
}

/// Install or update the `zenpie` CLI entry in `PATH`, returning the refreshed state.
pub fn install(dirs: &Dirs) -> Result<CliInstallInfo, String> {
    #[cfg(target_os = "windows")]
    {
        install_windows(dirs)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = dirs;
        let current_exe =
            std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
        let candidates = default_unix_candidate_dirs(zenpie_x::dirs::home_dir().as_deref());
        let path_env = std::env::var_os("PATH");
        install_unix_with(
            &current_exe,
            &candidates,
            path_env.as_deref(),
            cfg!(target_os = "macos"),
            #[cfg(target_os = "macos")]
            run_macos_privileged_shell,
            #[cfg(not(target_os = "macos"))]
            no_elevation_runner,
        )
    }
}

/// Remove the managed `zenpie` CLI entry from `PATH`, returning the refreshed state.
pub fn uninstall(dirs: &Dirs) -> Result<CliInstallInfo, String> {
    #[cfg(target_os = "windows")]
    {
        uninstall_windows(dirs)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = dirs;
        let current_exe = std::env::current_exe().ok();
        let candidates = default_unix_candidate_dirs(zenpie_x::dirs::home_dir().as_deref());
        let path_env = std::env::var_os("PATH");
        uninstall_unix_with(
            current_exe.as_deref(),
            &candidates,
            path_env.as_deref(),
            cfg!(target_os = "macos"),
            #[cfg(target_os = "macos")]
            run_macos_privileged_shell,
            #[cfg(not(target_os = "macos"))]
            no_elevation_runner,
        )
    }
}

// ------------------------------------------------------------------ Unix implementation

#[cfg(unix)]
pub(crate) fn default_unix_candidate_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/usr/local/bin")];
    if let Some(h) = home {
        dirs.push(h.join(".local").join("bin"));
    }
    dirs
}

#[cfg(any(unix, test))]
pub(crate) fn unix_dir_in_path(dir: &Path, path_env: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = path_env else {
        return false;
    };
    let target = normalize_unix_dir(dir);
    std::env::split_paths(raw).any(|entry| normalize_unix_dir(&entry) == target)
}

#[cfg(any(unix, test))]
fn normalize_unix_dir(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if s.len() > 1 {
        let trimmed = s.trim_end_matches('/');
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    p.to_path_buf()
}

#[cfg(unix)]
fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

#[cfg(unix)]
fn resolve_symlink_target(link_path: &Path, raw_target: PathBuf) -> PathBuf {
    if raw_target.is_absolute() {
        raw_target
    } else if let Some(parent) = link_path.parent() {
        parent.join(raw_target)
    } else {
        raw_target
    }
}

/// Heuristic read-only check whether a directory is likely writable without root elevation.
/// Never touches the filesystem; actual write operations still handle `PermissionDenied`.
#[cfg(unix)]
fn unix_dir_likely_user_writable(dir: &Path) -> bool {
    let Ok(meta) = fs::metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let mode = meta.mode();
    // World-writable directory (e.g. tmpdir) or owned by a non-root user with owner-write bit.
    if (mode & 0o002) != 0 {
        return true;
    }
    meta.uid() != 0 && (mode & 0o200) != 0
}

#[cfg(unix)]
fn pick_preferred_unix_install_dir(candidates: &[PathBuf], is_macos: bool) -> Option<PathBuf> {
    if is_macos {
        // On macOS, always target `/usr/local/bin` (standard `/etc/paths` location; never write into
        // Homebrew's managed `/opt/homebrew/bin` prefix). Falls back to the first candidate in tests.
        candidates
            .iter()
            .find(|d| d.as_path() == Path::new("/usr/local/bin"))
            .or_else(|| candidates.first())
            .cloned()
    } else {
        // On Linux, prefer `/usr/local/bin` only if already user-writable; otherwise prefer `~/.local/bin`.
        for dir in candidates {
            if dir.as_path() == Path::new("/usr/local/bin") && unix_dir_likely_user_writable(dir) {
                return Some(dir.clone());
            }
        }
        candidates
            .iter()
            .find(|d| d.ends_with(Path::new(".local/bin")))
            .or_else(|| candidates.first())
            .cloned()
    }
}

/// Deterministic Unix inspection helper for unit testing.
#[cfg(unix)]
pub(crate) fn inspect_unix_with(
    current_exe: Option<&Path>,
    candidates: &[PathBuf],
    path_env: Option<&OsStr>,
    is_macos: bool,
) -> CliInstallInfo {
    let exe_buf = current_exe.map(Path::to_path_buf);
    let mut needs_update: Option<(PathBuf, PathBuf)> = None;
    let mut conflict: Option<PathBuf> = None;

    for dir in candidates {
        let link_path = dir.join(UNIX_CLI_NAME);
        let Ok(meta) = fs::symlink_metadata(&link_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            let target = fs::read_link(&link_path)
                .map(|raw| resolve_symlink_target(&link_path, raw))
                .unwrap_or_default();
            if let Some(exe) = current_exe
                && paths_refer_to_same_file(&target, exe)
            {
                return CliInstallInfo {
                    status: CliInstallStatus::Installed,
                    executable_path: exe_buf,
                    install_path: Some(link_path),
                    existing_target: Some(target),
                    dir_in_path: unix_dir_in_path(dir, path_env)
                        || is_standard_macos_path(dir, is_macos),
                    can_uninstall: true,
                    requires_elevation: is_macos && !unix_dir_likely_user_writable(dir),
                };
            }
            if needs_update.is_none() {
                needs_update = Some((link_path, target));
            }
        } else if let Some(exe) = current_exe
            && paths_refer_to_same_file(&link_path, exe)
        {
            // Running directly from a binary already located in PATH; never offer to delete self.
            return CliInstallInfo {
                status: CliInstallStatus::Installed,
                executable_path: exe_buf,
                install_path: Some(link_path),
                existing_target: None,
                dir_in_path: unix_dir_in_path(dir, path_env)
                    || is_standard_macos_path(dir, is_macos),
                can_uninstall: false,
                requires_elevation: false,
            };
        } else if conflict.is_none() {
            conflict = Some(link_path);
        }
    }

    if let Some((link_path, target)) = needs_update {
        let dir = link_path.parent().unwrap_or_else(|| Path::new("/"));
        return CliInstallInfo {
            status: CliInstallStatus::NeedsUpdate,
            executable_path: exe_buf,
            install_path: Some(link_path.clone()),
            existing_target: Some(target),
            dir_in_path: unix_dir_in_path(dir, path_env) || is_standard_macos_path(dir, is_macos),
            can_uninstall: true,
            requires_elevation: is_macos && !unix_dir_likely_user_writable(dir),
        };
    }

    let preferred_dir = pick_preferred_unix_install_dir(candidates, is_macos);
    if let Some(conflict_path) = conflict {
        // Only treat a regular file as a blocking conflict if it occupies our preferred target path
        // or if we have no alternative preferred directory.
        let preferred_link = preferred_dir.as_ref().map(|d| d.join(UNIX_CLI_NAME));
        if preferred_link.as_ref() == Some(&conflict_path) || preferred_dir.is_none() {
            let dir = conflict_path.parent().unwrap_or_else(|| Path::new("/"));
            return CliInstallInfo {
                status: CliInstallStatus::Conflict,
                executable_path: exe_buf,
                install_path: Some(conflict_path.clone()),
                existing_target: None,
                dir_in_path: unix_dir_in_path(dir, path_env)
                    || is_standard_macos_path(dir, is_macos),
                can_uninstall: false,
                requires_elevation: false,
            };
        }
    }

    let install_path = preferred_dir.as_ref().map(|d| d.join(UNIX_CLI_NAME));
    let dir_in_path = preferred_dir
        .as_deref()
        .is_some_and(|d| unix_dir_in_path(d, path_env) || is_standard_macos_path(d, is_macos));
    let requires_elevation = is_macos
        && preferred_dir
            .as_deref()
            .is_some_and(|d| !unix_dir_likely_user_writable(d));

    CliInstallInfo {
        status: CliInstallStatus::NotInstalled,
        executable_path: exe_buf,
        install_path,
        existing_target: None,
        dir_in_path,
        can_uninstall: false,
        requires_elevation,
    }
}

#[cfg(unix)]
fn is_standard_macos_path(dir: &Path, is_macos: bool) -> bool {
    // LaunchServices GUI apps may inherit a minimal PATH even though `/usr/local/bin` is always
    // included via `/etc/paths` for user terminal shells.
    is_macos && dir == Path::new("/usr/local/bin")
}

/// Deterministic Unix install helper with injectable elevated shell runner for testing.
#[cfg(unix)]
pub(crate) fn install_unix_with<F>(
    current_exe: &Path,
    candidates: &[PathBuf],
    path_env: Option<&OsStr>,
    is_macos: bool,
    elevated_shell: F,
) -> Result<CliInstallInfo, String>
where
    F: Fn(&str) -> Result<(), String>,
{
    if !current_exe.is_file() {
        return Err(format!("当前可执行文件不存在：{}", current_exe.display()));
    }

    let info = inspect_unix_with(Some(current_exe), candidates, path_env, is_macos);
    match info.status {
        CliInstallStatus::Installed => return Ok(info),
        CliInstallStatus::Conflict => {
            let p = info
                .install_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| UNIX_CLI_NAME.to_string());
            return Err(format!(
                "目标路径 {p} 已存在非软链文件，为避免覆盖其它程序请手动移除后重试"
            ));
        }
        CliInstallStatus::NeedsUpdate | CliInstallStatus::NotInstalled => {}
    }

    let target_link = info
        .install_path
        .ok_or_else(|| "无法确定命令行工具安装目录".to_string())?;
    let target_dir = target_link
        .parent()
        .ok_or_else(|| format!("无效的安装路径：{}", target_link.display()))?;

    match write_unix_symlink_direct(current_exe, target_dir, &target_link) {
        Ok(()) => Ok(inspect_unix_with(
            Some(current_exe),
            candidates,
            path_env,
            is_macos,
        )),
        Err(err) if is_macos && err.kind() == std::io::ErrorKind::PermissionDenied => {
            let script = build_privileged_install_script(current_exe, target_dir, &target_link)?;
            elevated_shell(&script)?;
            Ok(inspect_unix_with(
                Some(current_exe),
                candidates,
                path_env,
                is_macos,
            ))
        }
        Err(err) => Err(format!("无法在 {} 创建软链：{err}", target_link.display())),
    }
}

/// Deterministic Unix uninstall helper with injectable elevated shell runner for testing.
#[cfg(unix)]
pub(crate) fn uninstall_unix_with<F>(
    current_exe: Option<&Path>,
    candidates: &[PathBuf],
    path_env: Option<&OsStr>,
    is_macos: bool,
    elevated_shell: F,
) -> Result<CliInstallInfo, String>
where
    F: Fn(&str) -> Result<(), String>,
{
    let info = inspect_unix_with(current_exe, candidates, path_env, is_macos);
    if !info.can_uninstall {
        return Err("当前未发现可由 ZenPie 卸载的命令行软链".to_string());
    }
    let Some(link_path) = info.install_path else {
        return Err("未找到已安装的命令行软链路径".to_string());
    };

    let meta = fs::symlink_metadata(&link_path)
        .map_err(|e| format!("无法读取 {}：{e}", link_path.display()))?;
    if !meta.file_type().is_symlink() {
        return Err(format!(
            "{} 不是软链文件，拒绝自动删除",
            link_path.display()
        ));
    }

    match fs::remove_file(&link_path) {
        Ok(()) => Ok(inspect_unix_with(
            current_exe,
            candidates,
            path_env,
            is_macos,
        )),
        Err(err) if is_macos && err.kind() == std::io::ErrorKind::PermissionDenied => {
            let script = build_privileged_uninstall_script(&link_path)?;
            elevated_shell(&script)?;
            Ok(inspect_unix_with(
                current_exe,
                candidates,
                path_env,
                is_macos,
            ))
        }
        Err(err) => Err(format!("无法移除 {}：{err}", link_path.display())),
    }
}

#[cfg(unix)]
fn write_unix_symlink_direct(
    exe: &Path,
    target_dir: &Path,
    target_link: &Path,
) -> std::io::Result<()> {
    fs::create_dir_all(target_dir)?;
    if let Ok(meta) = fs::symlink_metadata(target_link) {
        if !meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "target exists and is not a symlink",
            ));
        }
        fs::remove_file(target_link)?;
    }
    std::os::unix::fs::symlink(exe, target_link)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn no_elevation_runner(_script: &str) -> Result<(), String> {
    Err("当前目录没有写权限，请手动创建软链或改用 ~/.local/bin".to_string())
}

#[cfg(any(unix, test))]
pub(crate) fn posix_shell_quote(value: &str) -> Result<String, String> {
    if value.contains('\0') {
        return Err("路径包含非法空字节".to_string());
    }
    Ok(format!("'{}'", value.replace('\'', r"'\''")))
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn applescript_double_quote(value: &str) -> String {
    let escaped = value.replace('\\', r"\\").replace('"', r#"\""#);
    format!("\"{escaped}\"")
}

#[cfg(any(unix, test))]
pub(crate) fn build_privileged_install_script(
    exe: &Path,
    target_dir: &Path,
    target_link: &Path,
) -> Result<String, String> {
    let exe_q = posix_shell_quote(&exe.to_string_lossy())?;
    let dir_q = posix_shell_quote(&target_dir.to_string_lossy())?;
    let link_q = posix_shell_quote(&target_link.to_string_lossy())?;
    // Guard against replacing a non-symlink regular file even under elevated privileges.
    Ok(format!(
        "mkdir -p {dir_q} && {{ [ ! -e {link_q} ] || [ -L {link_q} ]; }} && ln -sf {exe_q} {link_q}"
    ))
}

#[cfg(any(unix, test))]
pub(crate) fn build_privileged_uninstall_script(target_link: &Path) -> Result<String, String> {
    let link_q = posix_shell_quote(&target_link.to_string_lossy())?;
    Ok(format!("[ -L {link_q} ] && rm -f {link_q}"))
}

#[cfg(target_os = "macos")]
fn run_macos_privileged_shell(script: &str) -> Result<(), String> {
    let apple_script = format!(
        "do shell script {} with administrator privileges",
        applescript_double_quote(script)
    );
    let output = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(apple_script)
        .output()
        .map_err(|e| format!("无法唤起系统管理员授权：{e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.contains("User canceled") || stderr.contains("(-128)") {
        return Err("已取消管理员授权".to_string());
    }
    if stderr.is_empty() {
        Err("管理员授权执行失败".to_string())
    } else {
        Err(format!("管理员授权执行失败：{stderr}"))
    }
}

// ------------------------------------------------------------------ Windows implementation

/// Pure helper: parse `reg.exe query "HKCU\Environment" /v Path` output into the raw `Path` value.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_windows_reg_path_output(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        let Some(prefix) = trimmed.get(..4) else {
            continue;
        };
        if !prefix.eq_ignore_ascii_case("path") {
            continue;
        }
        let rest = &trimmed[4..];
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let after_name = rest.trim_start();
        let Some(after_type) = after_name
            .strip_prefix("REG_EXPAND_SZ")
            .or_else(|| after_name.strip_prefix("REG_SZ"))
        else {
            continue;
        };
        if !after_type.starts_with(char::is_whitespace) && !after_type.is_empty() {
            continue;
        }
        return Some(after_type.trim_start().to_string());
    }
    None
}

/// Pure helper: check whether `dir` is already present in a `;`-delimited Windows `PATH` string.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_path_contains(raw_path: &str, dir: &Path) -> bool {
    let needle = crate::win_install::normalize_windows_path(dir);
    if needle.is_empty() {
        return false;
    }
    raw_path.split(';').any(|entry| {
        let trimmed = entry.trim().trim_matches('"');
        !trimmed.is_empty()
            && crate::win_install::normalize_windows_path(Path::new(trimmed)) == needle
    })
}

/// Pure helper: append `dir` to a Windows `PATH` string if not already present.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_path_append(raw_path: &str, dir: &Path) -> String {
    if windows_path_contains(raw_path, dir) {
        return raw_path.to_string();
    }
    let clean_dir = crate::win_install::strip_windows_verbatim(dir);
    let dir_str = clean_dir.to_string_lossy();
    let trimmed = raw_path.trim().trim_end_matches(';');
    if trimmed.is_empty() {
        dir_str.into_owned()
    } else {
        format!("{trimmed};{dir_str}")
    }
}

/// Pure helper: remove all case-insensitive normalized occurrences of `dir` from a Windows `PATH` string.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_path_remove(raw_path: &str, dir: &Path) -> String {
    let needle = crate::win_install::normalize_windows_path(dir);
    let kept: Vec<&str> = raw_path
        .split(';')
        .map(str::trim)
        .filter(|entry| {
            let unquoted = entry.trim_matches('"');
            !unquoted.is_empty()
                && crate::win_install::normalize_windows_path(Path::new(unquoted)) != needle
        })
        .collect();
    kept.join(";")
}

#[cfg(target_os = "windows")]
const WIN_ENV_KEY: &str = r"HKCU\Environment";

#[cfg(target_os = "windows")]
fn windows_target_bin_dir(dirs: &Dirs) -> (Option<PathBuf>, Option<PathBuf>) {
    let canonical_exe = crate::win_install::canonical_exe(dirs);
    if canonical_exe.is_file() {
        let dir = crate::win_install::canonical_bin_dir(dirs);
        return (Some(canonical_exe), Some(dir));
    }
    let current = std::env::current_exe()
        .ok()
        .map(|p| crate::win_install::strip_windows_verbatim(&p));
    let dir = current
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    (current, dir)
}

#[cfg(target_os = "windows")]
fn read_windows_user_path() -> Result<String, String> {
    let mut cmd = std::process::Command::new("reg.exe");
    zenpie_x::process::configure_no_window(&mut cmd);
    let output = cmd
        .args(["query", WIN_ENV_KEY, "/v", "Path"])
        .output()
        .map_err(|e| format!("无法查询用户 PATH：{e}"))?;
    if !output.status.success() {
        // Missing `Path` value under HKCU\Environment is treated as empty.
        return Ok(String::new());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_windows_reg_path_output(&stdout).unwrap_or_default())
}

#[cfg(target_os = "windows")]
fn write_windows_user_path(new_path: &str) -> Result<(), String> {
    let mut cmd = std::process::Command::new("reg.exe");
    zenpie_x::process::configure_no_window(&mut cmd);
    let output = cmd
        .args([
            "add",
            WIN_ENV_KEY,
            "/v",
            "Path",
            "/t",
            "REG_EXPAND_SZ",
            "/d",
            new_path,
            "/f",
        ])
        .output()
        .map_err(|e| format!("无法写入用户 PATH：{e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            "更新用户 PATH 失败".to_string()
        } else {
            format!("更新用户 PATH 失败：{stderr}")
        })
    }
}

#[cfg(target_os = "windows")]
fn inspect_windows(dirs: &Dirs) -> CliInstallInfo {
    let (exe, bin_dir) = windows_target_bin_dir(dirs);
    let user_path = read_windows_user_path().unwrap_or_default();
    let in_user_path = bin_dir
        .as_deref()
        .is_some_and(|d| windows_path_contains(&user_path, d));
    let proc_path = std::env::var("PATH").unwrap_or_default();
    let in_proc_path = bin_dir
        .as_deref()
        .is_some_and(|d| windows_path_contains(&proc_path, d));

    CliInstallInfo {
        status: if in_user_path || in_proc_path {
            CliInstallStatus::Installed
        } else {
            CliInstallStatus::NotInstalled
        },
        executable_path: exe,
        install_path: bin_dir,
        existing_target: None,
        dir_in_path: in_user_path || in_proc_path,
        can_uninstall: in_user_path,
        requires_elevation: false,
    }
}

#[cfg(target_os = "windows")]
fn install_windows(dirs: &Dirs) -> Result<CliInstallInfo, String> {
    let (_, bin_dir) = windows_target_bin_dir(dirs);
    let dir = bin_dir.ok_or_else(|| "无法定位 zenpie.exe 所在目录".to_string())?;
    let current = read_windows_user_path()?;
    let updated = windows_path_append(&current, &dir);
    if updated != current {
        write_windows_user_path(&updated)?;
    }
    Ok(inspect_windows(dirs))
}

#[cfg(target_os = "windows")]
fn uninstall_windows(dirs: &Dirs) -> Result<CliInstallInfo, String> {
    let (_, bin_dir) = windows_target_bin_dir(dirs);
    let dir = bin_dir.ok_or_else(|| "无法定位 zenpie.exe 所在目录".to_string())?;
    let current = read_windows_user_path()?;
    let updated = windows_path_remove(&current, &dir);
    if updated != current {
        write_windows_user_path(&updated)?;
    }
    Ok(inspect_windows(dirs))
}
