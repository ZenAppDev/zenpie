#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use zenpie_api::{CliInstallInfoDto, CliInstallStatusDto};

pub const GATEWAY_CLI_NAME: &str = "zenpie";

pub fn inspect(bin_name: &str, target_exe: Option<&Path>) -> CliInstallInfoDto {
    #[cfg(target_os = "windows")]
    {
        let _ = bin_name;
        inspect_windows(target_exe)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let candidates = default_unix_candidate_dirs(crate::dirs::home_dir().as_deref());
        let path_env = std::env::var_os("PATH");
        inspect_unix_with(
            bin_name,
            target_exe,
            &candidates,
            path_env.as_deref(),
            cfg!(target_os = "macos"),
        )
    }
}

pub fn install(bin_name: &str, target_exe: &Path) -> Result<CliInstallInfoDto, String> {
    #[cfg(target_os = "windows")]
    {
        let _ = bin_name;
        install_windows(target_exe)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let candidates = default_unix_candidate_dirs(crate::dirs::home_dir().as_deref());
        let path_env = std::env::var_os("PATH");
        install_unix_with(
            bin_name,
            target_exe,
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

pub fn uninstall(bin_name: &str, target_exe: Option<&Path>) -> Result<CliInstallInfoDto, String> {
    #[cfg(target_os = "windows")]
    {
        let _ = bin_name;
        uninstall_windows(target_exe)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let candidates = default_unix_candidate_dirs(crate::dirs::home_dir().as_deref());
        let path_env = std::env::var_os("PATH");
        uninstall_unix_with(
            bin_name,
            target_exe,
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

#[cfg(unix)]
fn default_unix_candidate_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/usr/local/bin")];
    if let Some(h) = home {
        dirs.push(h.join(".local").join("bin"));
    }
    dirs
}

#[cfg(unix)]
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
fn unix_dir_in_path(dir: &Path, path_env: Option<&OsStr>) -> bool {
    let Some(raw) = path_env else {
        return false;
    };
    let target = normalize_unix_dir(dir);
    std::env::split_paths(raw).any(|entry| normalize_unix_dir(&entry) == target)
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

#[cfg(unix)]
fn unix_dir_likely_user_writable(dir: &Path) -> bool {
    let Ok(meta) = fs::metadata(dir) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let mode = meta.mode();
    if (mode & 0o002) != 0 {
        return true;
    }
    meta.uid() != 0 && (mode & 0o200) != 0
}

#[cfg(unix)]
fn pick_preferred_unix_install_dir(candidates: &[PathBuf], is_macos: bool) -> Option<PathBuf> {
    if is_macos {
        candidates
            .iter()
            .find(|d| d.as_path() == Path::new("/usr/local/bin"))
            .or_else(|| candidates.first())
            .cloned()
    } else {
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

#[cfg(unix)]
fn is_standard_macos_path(dir: &Path, is_macos: bool) -> bool {
    is_macos && dir == Path::new("/usr/local/bin")
}

#[cfg(unix)]
fn inspect_unix_with(
    bin_name: &str,
    current_exe: Option<&Path>,
    candidates: &[PathBuf],
    path_env: Option<&OsStr>,
    is_macos: bool,
) -> CliInstallInfoDto {
    let exe_buf = current_exe.map(Path::to_path_buf);
    let mut needs_update: Option<(PathBuf, PathBuf)> = None;
    let mut conflict: Option<PathBuf> = None;

    for dir in candidates {
        let link_path = dir.join(bin_name);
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
                return CliInstallInfoDto {
                    status: CliInstallStatusDto::Installed,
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
            return CliInstallInfoDto {
                status: CliInstallStatusDto::Installed,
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
        return CliInstallInfoDto {
            status: CliInstallStatusDto::NeedsUpdate,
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
        let preferred_link = preferred_dir.as_ref().map(|d| d.join(bin_name));
        if preferred_link.as_ref() == Some(&conflict_path) || preferred_dir.is_none() {
            let dir = conflict_path.parent().unwrap_or_else(|| Path::new("/"));
            return CliInstallInfoDto {
                status: CliInstallStatusDto::Conflict,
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

    let install_path = preferred_dir.as_ref().map(|d| d.join(bin_name));
    let dir_in_path = preferred_dir
        .as_deref()
        .is_some_and(|d| unix_dir_in_path(d, path_env) || is_standard_macos_path(d, is_macos));
    let requires_elevation = is_macos
        && preferred_dir
            .as_deref()
            .is_some_and(|d| !unix_dir_likely_user_writable(d));

    CliInstallInfoDto {
        status: CliInstallStatusDto::NotInstalled,
        executable_path: exe_buf,
        install_path,
        existing_target: None,
        dir_in_path,
        can_uninstall: false,
        requires_elevation,
    }
}

#[cfg(unix)]
fn install_unix_with(
    bin_name: &str,
    current_exe: &Path,
    candidates: &[PathBuf],
    path_env: Option<&OsStr>,
    is_macos: bool,
    elevated_shell: fn(&str) -> Result<(), String>,
) -> Result<CliInstallInfoDto, String> {
    if !current_exe.is_file() {
        return Err(format!("当前可执行文件不存在：{}", current_exe.display()));
    }
    let info = inspect_unix_with(bin_name, Some(current_exe), candidates, path_env, is_macos);
    match info.status {
        CliInstallStatusDto::Installed => return Ok(info),
        CliInstallStatusDto::Conflict => {
            let p = info
                .install_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| bin_name.to_string());
            return Err(format!(
                "目标路径 {p} 已存在非软链文件，为避免覆盖其它程序请手动移除后重试"
            ));
        }
        CliInstallStatusDto::NeedsUpdate | CliInstallStatusDto::NotInstalled => {}
    }
    let target_link = info
        .install_path
        .ok_or_else(|| "无法确定命令行工具安装目录".to_string())?;
    let target_dir = target_link
        .parent()
        .ok_or_else(|| format!("无效的安装路径：{}", target_link.display()))?;
    match write_unix_symlink_direct(current_exe, target_dir, &target_link) {
        Ok(()) => Ok(inspect_unix_with(
            bin_name,
            Some(current_exe),
            candidates,
            path_env,
            is_macos,
        )),
        Err(err) if is_macos && err.kind() == std::io::ErrorKind::PermissionDenied => {
            let script = build_privileged_install_script(current_exe, target_dir, &target_link)?;
            elevated_shell(&script)?;
            Ok(inspect_unix_with(
                bin_name,
                Some(current_exe),
                candidates,
                path_env,
                is_macos,
            ))
        }
        Err(err) => Err(format!("无法在 {} 创建软链：{err}", target_link.display())),
    }
}

#[cfg(unix)]
fn uninstall_unix_with(
    bin_name: &str,
    current_exe: Option<&Path>,
    candidates: &[PathBuf],
    path_env: Option<&OsStr>,
    is_macos: bool,
    elevated_shell: fn(&str) -> Result<(), String>,
) -> Result<CliInstallInfoDto, String> {
    let info = inspect_unix_with(bin_name, current_exe, candidates, path_env, is_macos);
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
            bin_name,
            current_exe,
            candidates,
            path_env,
            is_macos,
        )),
        Err(err) if is_macos && err.kind() == std::io::ErrorKind::PermissionDenied => {
            let script = build_privileged_uninstall_script(&link_path)?;
            elevated_shell(&script)?;
            Ok(inspect_unix_with(
                bin_name,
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

#[cfg(unix)]
fn posix_shell_quote(value: &str) -> Result<String, String> {
    if value.contains('\0') {
        return Err("路径包含非法空字节".to_string());
    }
    Ok(format!("'{}'", value.replace('\'', r"'\''")))
}

#[cfg(target_os = "macos")]
fn applescript_double_quote(value: &str) -> String {
    let escaped = value.replace('\\', r"\\").replace('"', r#"\""#);
    format!("\"{escaped}\"")
}

#[cfg(unix)]
fn build_privileged_install_script(
    exe: &Path,
    target_dir: &Path,
    target_link: &Path,
) -> Result<String, String> {
    let exe_q = posix_shell_quote(&exe.to_string_lossy())?;
    let dir_q = posix_shell_quote(&target_dir.to_string_lossy())?;
    let link_q = posix_shell_quote(&target_link.to_string_lossy())?;
    Ok(format!(
        "mkdir -p {dir_q} && {{ [ ! -e {link_q} ] || [ -L {link_q} ]; }} && ln -sf {exe_q} {link_q}"
    ))
}

#[cfg(unix)]
fn build_privileged_uninstall_script(target_link: &Path) -> Result<String, String> {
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

#[cfg(target_os = "windows")]
fn windows_path_contains(raw_path: &str, dir: &Path) -> bool {
    let needle = crate::normalize_windows_path(dir);
    if needle.is_empty() {
        return false;
    }
    raw_path.split(';').any(|entry| {
        let trimmed = entry.trim().trim_matches('"');
        !trimmed.is_empty() && crate::normalize_windows_path(Path::new(trimmed)) == needle
    })
}

#[cfg(target_os = "windows")]
fn windows_path_append(raw_path: &str, dir: &Path) -> String {
    if windows_path_contains(raw_path, dir) {
        return raw_path.to_string();
    }
    let clean_dir = crate::strip_verbatim_prefix(dir);
    let dir_str = clean_dir.to_string_lossy();
    let trimmed = raw_path.trim().trim_end_matches(';');
    if trimmed.is_empty() {
        dir_str.into_owned()
    } else {
        format!("{trimmed};{dir_str}")
    }
}

#[cfg(target_os = "windows")]
fn windows_path_remove(raw_path: &str, dir: &Path) -> String {
    let needle = crate::normalize_windows_path(dir);
    let kept: Vec<&str> = raw_path
        .split(';')
        .map(str::trim)
        .filter(|entry| {
            let unquoted = entry.trim_matches('"');
            !unquoted.is_empty() && crate::normalize_windows_path(Path::new(unquoted)) != needle
        })
        .collect();
    kept.join(";")
}

#[cfg(target_os = "windows")]
const WIN_ENV_SUBKEY: &str = "Environment";

#[cfg(target_os = "windows")]
fn windows_target_bin_dir(target_exe: Option<&Path>) -> (Option<PathBuf>, Option<PathBuf>) {
    let exe = target_exe.map(crate::strip_verbatim_prefix);
    let dir = exe.as_deref().and_then(Path::parent).map(Path::to_path_buf);
    (exe, dir)
}

#[cfg(target_os = "windows")]
fn read_windows_user_path() -> Result<String, String> {
    crate::win_reg::read_hkcu_string(WIN_ENV_SUBKEY, "Path")
        .map(Option::unwrap_or_default)
        .map_err(|e| format!("无法查询用户 PATH：{e}"))
}

#[cfg(target_os = "windows")]
fn write_windows_user_path(new_path: &str) -> Result<(), String> {
    crate::win_reg::write_hkcu_expand_string(WIN_ENV_SUBKEY, "Path", new_path)
        .map_err(|e| format!("无法写入用户 PATH：{e}"))?;
    crate::win_reg::broadcast_environment_change();
    Ok(())
}

#[cfg(target_os = "windows")]
fn inspect_windows(target_exe: Option<&Path>) -> CliInstallInfoDto {
    let (exe, bin_dir) = windows_target_bin_dir(target_exe);
    let user_path = read_windows_user_path().unwrap_or_default();
    let in_user_path = bin_dir
        .as_deref()
        .is_some_and(|d| windows_path_contains(&user_path, d));
    let proc_path = std::env::var("PATH").unwrap_or_default();
    let in_proc_path = bin_dir
        .as_deref()
        .is_some_and(|d| windows_path_contains(&proc_path, d));

    CliInstallInfoDto {
        status: if in_user_path || in_proc_path {
            CliInstallStatusDto::Installed
        } else {
            CliInstallStatusDto::NotInstalled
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
fn install_windows(target_exe: &Path) -> Result<CliInstallInfoDto, String> {
    let (_, bin_dir) = windows_target_bin_dir(Some(target_exe));
    let dir = bin_dir.ok_or_else(|| "无法定位可执行文件所在目录".to_string())?;
    let current = read_windows_user_path()?;
    let updated = windows_path_append(&current, &dir);
    if updated != current {
        write_windows_user_path(&updated)?;
    }
    Ok(inspect_windows(Some(target_exe)))
}

#[cfg(target_os = "windows")]
fn uninstall_windows(target_exe: Option<&Path>) -> Result<CliInstallInfoDto, String> {
    let (_, bin_dir) = windows_target_bin_dir(target_exe);
    let dir = bin_dir.ok_or_else(|| "无法定位可执行文件所在目录".to_string())?;
    let current = read_windows_user_path()?;
    let updated = windows_path_remove(&current, &dir);
    if updated != current {
        write_windows_user_path(&updated)?;
    }
    Ok(inspect_windows(target_exe))
}
