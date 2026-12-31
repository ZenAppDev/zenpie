use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Environment variables that inject shared libraries, shell startup hooks, or runtime code into
/// spawned child processes (stdio MCP servers, unpacked bundles).
pub fn is_dangerous_child_env_var(name: &str) -> bool {
    let upper = name.trim().to_ascii_uppercase();
    if upper.starts_with("DYLD_") {
        return true;
    }
    matches!(
        upper.as_str(),
        "LD_PRELOAD"
            | "LD_AUDIT"
            | "LD_LIBRARY_PATH"
            | "LD_DEBUG"
            | "LD_DYNAMIC_WEAK"
            | "LD_ORIGIN_PATH"
            | "LD_PROFILE"
            | "GCONV_PATH"
            | "HOSTALIASES"
            | "BASH_ENV"
            | "ENV"
            | "ZDOTDIR"
            | "IFS"
            | "PROMPT_COMMAND"
            | "SHELLOPTS"
            | "BASHOPTS"
            | "NODE_OPTIONS"
            | "PYTHONSTARTUP"
            | "PERL5OPT"
            | "RUBYOPT"
            | "JAVA_TOOL_OPTIONS"
            | "_JAVA_OPTIONS"
            | "JDK_JAVA_OPTIONS"
            | "DOTNET_STARTUP_HOOKS"
            | "COR_PROFILER"
            | "CORECLR_PROFILER"
    )
}

pub fn read_unix_paths_files(paths_file: Option<&Path>, paths_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut read_file = |file: &Path| {
        let Ok(content) = std::fs::read_to_string(file) else {
            return;
        };
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('/') {
                out.push(PathBuf::from(line));
            }
        }
    };

    if let Some(file) = paths_file {
        read_file(file);
    }
    if let Some(dir) = paths_dir
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        for file in files {
            read_file(&file);
        }
    }
    out
}

fn parse_nvm_semver(name: &str) -> Option<(u64, u64, u64)> {
    let trimmed = name.strip_prefix('v').unwrap_or(name);
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let patch = parts
        .next()
        .and_then(|s| {
            s.split(['-', '+'])
                .next()
                .and_then(|n| n.parse::<u64>().ok())
        })
        .unwrap_or(0);
    Some((major, minor, patch))
}

struct NvmVersionCandidate {
    semver: Option<(u64, u64, u64)>,
    name: String,
    bin: PathBuf,
}

fn resolve_nvm_node_bin(home: &Path) -> Option<PathBuf> {
    let versions_root = home.join(".nvm").join("versions").join("node");
    let entries = std::fs::read_dir(&versions_root).ok()?;
    let mut candidates: Vec<NvmVersionCandidate> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let bin = entry.path().join("bin");
            if !bin.is_dir() {
                return None;
            }
            Some(NvmVersionCandidate {
                semver: parse_nvm_semver(&name),
                name,
                bin,
            })
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    crate::sort::sort_by(&mut candidates, |a, b| {
        b.semver.cmp(&a.semver).then_with(|| b.name.cmp(&a.name))
    });

    let default_alias = std::fs::read_to_string(home.join(".nvm").join("alias").join("default"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(alias) = default_alias {
        let normalized = alias.strip_prefix('v').unwrap_or(&alias);
        let prefix_with_dot = format!("v{normalized}.");
        let exact = format!("v{normalized}");
        if let Some(found) = candidates
            .iter()
            .find(|c| c.name == exact || c.name == alias || c.name.starts_with(&prefix_with_dot))
        {
            return Some(found.bin.clone());
        }
    }

    candidates.into_iter().next().map(|c| c.bin)
}

pub fn user_extra_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let mut out = vec![
        home.join(".local").join("bin"),
        home.join(".bun").join("bin"),
        home.join(".cargo").join("bin"),
        home.join("bin"),
        home.join(".volta").join("bin"),
        home.join(".asdf").join("shims"),
        home.join(".local").join("share").join("mise").join("shims"),
        home.join(".fnm")
            .join("aliases")
            .join("default")
            .join("bin"),
        home.join(".npm-global").join("bin"),
        home.join(".pnpm-global").join("bin"),
    ];
    if cfg!(target_os = "macos") {
        out.push(home.join("Library").join("pnpm"));
    } else if cfg!(unix) {
        out.push(home.join(".local").join("share").join("pnpm"));
    }
    if let Some(nvm_bin) = resolve_nvm_node_bin(home) {
        out.push(nvm_bin);
    }
    out
}

pub fn system_extra_bin_dirs_with(
    paths_file: Option<&Path>,
    paths_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        out.push(PathBuf::from("/opt/homebrew/bin"));
        out.push(PathBuf::from("/opt/homebrew/sbin"));
        out.push(PathBuf::from("/usr/local/bin"));
        out.push(PathBuf::from("/usr/local/sbin"));
        out.push(PathBuf::from("/opt/local/bin"));
        out.push(PathBuf::from("/opt/local/sbin"));
        out.extend(read_unix_paths_files(paths_file, paths_dir));
    } else if cfg!(unix) {
        out.push(PathBuf::from("/usr/local/bin"));
        out.push(PathBuf::from("/usr/local/sbin"));
        out.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
        out.push(PathBuf::from("/home/linuxbrew/.linuxbrew/sbin"));
        out.extend(read_unix_paths_files(paths_file, paths_dir));
    }
    out
}

pub fn system_extra_bin_dirs() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        system_extra_bin_dirs_with(
            Some(Path::new("/etc/paths")),
            Some(Path::new("/etc/paths.d")),
        )
    } else {
        system_extra_bin_dirs_with(None, None)
    }
}

fn env_derived_bin_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let var_path = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(prefix) = var_path("HOMEBREW_PREFIX") {
        out.push(prefix.join("bin"));
        out.push(prefix.join("sbin"));
    }
    if let Some(pnpm) = var_path("PNPM_HOME") {
        out.push(pnpm);
    }
    if let Some(volta) = var_path("VOLTA_HOME") {
        out.push(volta.join("bin"));
    }
    if let Some(bun) = var_path("BUN_INSTALL") {
        out.push(bun.join("bin"));
    }
    if let Some(cargo) = var_path("CARGO_HOME") {
        out.push(cargo.join("bin"));
    }
    out
}

fn normalize_path_key(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if s.len() > 1 {
        let trimmed = s.trim_end_matches(['/', '\\']);
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    p.to_path_buf()
}

pub fn augment_path_env_with(
    current_path: Option<&OsStr>,
    extra_dirs: impl IntoIterator<Item = PathBuf>,
    existing_only: bool,
) -> Option<OsString> {
    let mut merged: Vec<PathBuf> = current_path
        .map(|raw| std::env::split_paths(raw).collect())
        .unwrap_or_default();
    let mut seen: HashSet<PathBuf> = merged.iter().map(|p| normalize_path_key(p)).collect();
    let mut added = false;

    for dir in extra_dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let key = normalize_path_key(&dir);
        if seen.contains(&key) {
            continue;
        }
        if existing_only && !dir.is_dir() {
            continue;
        }
        seen.insert(key);
        merged.push(dir);
        added = true;
    }

    if !added {
        return None;
    }
    std::env::join_paths(merged).ok()
}

pub fn augment_unix_path_env_for_current_user() -> Option<OsString> {
    if !cfg!(unix) {
        return None;
    }
    let current = std::env::var_os("PATH");
    let mut extra = env_derived_bin_dirs();
    extra.extend(system_extra_bin_dirs());
    if let Some(home) = crate::dirs::home_dir() {
        extra.extend(user_extra_bin_dirs(&home));
    }
    augment_path_env_with(current.as_deref(), extra, true)
}

fn search_bin_dirs_for_current_user() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|raw| std::env::split_paths(&raw).collect())
        .unwrap_or_default();
    let mut seen: HashSet<PathBuf> = dirs.iter().map(|p| normalize_path_key(p)).collect();
    let mut extra = env_derived_bin_dirs();
    extra.extend(system_extra_bin_dirs());
    if let Some(home) = crate::dirs::home_dir() {
        extra.extend(user_extra_bin_dirs(&home));
    }
    for dir in extra {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let key = normalize_path_key(&dir);
        if seen.insert(key) {
            dirs.push(dir);
        }
    }
    dirs
}

fn expand_probe_candidate_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let mut out = crate::dirs::home_dir()?;
        for seg in rest.split(['/', '\\']).filter(|s| !s.is_empty()) {
            out.push(seg);
        }
        return Some(out);
    }
    let env_prefixes: [(&str, &str); 3] = [
        ("%LOCALAPPDATA%", "LOCALAPPDATA"),
        ("%APPDATA%", "APPDATA"),
        ("%ProgramFiles%", "ProgramFiles"),
    ];
    for (prefix, env_key) in env_prefixes {
        if trimmed.len() > prefix.len()
            && trimmed.is_char_boundary(prefix.len())
            && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix)
            && let Some(rest) = trimmed[prefix.len()..]
                .strip_prefix('/')
                .or_else(|| trimmed[prefix.len()..].strip_prefix('\\'))
        {
            if !cfg!(windows) {
                return None;
            }
            let base = std::env::var_os(env_key).filter(|v| !v.is_empty())?;
            let mut out = PathBuf::from(base);
            for seg in rest.split(['/', '\\']).filter(|s| !s.is_empty()) {
                out.push(seg);
            }
            return Some(out);
        }
    }
    Some(PathBuf::from(trimmed))
}

fn binary_found_in_dirs(binary: &str, dirs: &[PathBuf]) -> bool {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        return false;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() || trimmed.contains(['/', '\\']) {
        return expand_probe_candidate_path(trimmed).is_some_and(|cand| cand.is_file());
    }
    let exts: Vec<String> = if cfg!(windows) {
        if p.extension().is_some() {
            vec![String::new()]
        } else {
            std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".EXE;.CMD;.BAT".to_string())
                .split(';')
                .map(str::to_ascii_lowercase)
                .filter(|s| !s.is_empty())
                .collect()
        }
    } else {
        vec![String::new()]
    };
    for dir in dirs {
        for ext in &exts {
            let candidate = if ext.is_empty() {
                dir.join(trimmed)
            } else {
                dir.join(format!("{trimmed}{ext}"))
            };
            if candidate.is_file() {
                return true;
            }
        }
    }
    false
}

/// Which of these programs the current user can start.
pub fn programs_on_this_machine(names: &[&str]) -> Vec<String> {
    if names.is_empty() {
        return Vec::new();
    }
    let dirs = search_bin_dirs_for_current_user();
    names
        .iter()
        .filter(|n| binary_found_in_dirs(n, &dirs))
        .map(|n| (*n).to_string())
        .collect()
}

pub fn configure_no_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn configure_tokio_no_window(
    cmd: &mut tokio::process::Command,
) -> &mut tokio::process::Command {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows OTA helper requires clearing inherited std handles via kernel32"
)]
pub fn clear_std_handle_inheritance() {
    use std::ffi::c_void;

    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const INVALID_HANDLE_VALUE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn SetHandleInformation(h_object: *mut c_void, dw_mask: u32, dw_flags: u32) -> i32;
    }

    for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let handle = unsafe { GetStdHandle(kind) };
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

#[cfg(not(windows))]
pub fn clear_std_handle_inheritance() {}

#[inline(never)]
fn spawn_detached_dyn(
    exe: &Path,
    configure: &dyn Fn(&mut std::process::Command),
) -> std::io::Result<std::process::Child> {
    use std::process::{Command, Stdio};

    let build = || {
        let mut cmd = Command::new(exe);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure(&mut cmd);
        cmd
    };

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let spawn_with = |flags: u32| -> std::io::Result<std::process::Child> {
            let mut cmd = build();
            cmd.creation_flags(flags);
            cmd.spawn()
        };
        match spawn_with(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(child) => Ok(child),
            Err(e) if e.raw_os_error() == Some(5) => {
                spawn_with(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            }
            Err(e) => Err(e),
        }
    }
    #[cfg(not(windows))]
    {
        build().spawn()
    }
}

#[inline(always)]
pub fn spawn_detached_with(
    exe: &Path,
    configure: impl Fn(&mut std::process::Command),
) -> std::io::Result<std::process::Child> {
    spawn_detached_dyn(exe, &configure)
}

#[inline(never)]
fn spawn_detached_and_reap_dyn(
    exe: &Path,
    configure: &dyn Fn(&mut std::process::Command),
) -> std::io::Result<()> {
    let child = spawn_detached_dyn(exe, configure)?;
    #[cfg(not(windows))]
    {
        let mut child = child;
        let _ = std::thread::Builder::new()
            .name("zenpie-child-reap".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
    #[cfg(windows)]
    drop(child);
    Ok(())
}

#[inline(always)]
pub fn spawn_detached_and_reap(
    exe: &Path,
    configure: impl Fn(&mut std::process::Command),
) -> std::io::Result<()> {
    spawn_detached_and_reap_dyn(exe, &configure)
}

pub fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = spawn_detached_and_reap(Path::new("rundll32.exe"), |cmd| {
            cmd.args(["url.dll,FileProtocolHandler", trimmed]);
        });
    }
    #[cfg(target_os = "macos")]
    {
        let _ = spawn_detached_and_reap(Path::new("open"), |cmd| {
            cmd.arg(trimmed);
        });
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = spawn_detached_and_reap(Path::new("xdg-open"), |cmd| {
            cmd.arg(trimmed);
        });
    }
}

pub fn open_path_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let exe = Path::new("explorer.exe");
    #[cfg(target_os = "macos")]
    let exe = Path::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let exe = Path::new("xdg-open");
    spawn_detached_and_reap(exe, |cmd| {
        cmd.arg(path);
    })
}

pub fn force_terminate_pid(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("taskkill");
        configure_no_window(&mut cmd);
        cmd.args(["/PID", &pid.to_string(), "/F", "/T"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        cmd.status().is_ok_and(|s| s.success())
    }
    #[cfg(not(windows))]
    {
        let pid_str = pid.to_string();
        let term_ok = std::process::Command::new("kill")
            .args(["-TERM", &pid_str])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if term_ok {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if !crate::ota::replace::is_pid_alive(pid) {
                return true;
            }
        }
        std::process::Command::new("kill")
            .args(["-KILL", &pid_str])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

pub fn force_terminate_process_group(pid: u32) -> bool {
    #[cfg(windows)]
    {
        force_terminate_pid(pid)
    }
    #[cfg(not(windows))]
    {
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        let group = format!("-{pid}");
        let term_ok = std::process::Command::new("kill")
            .args(["-TERM", "--", &group])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if term_ok {
            std::thread::sleep(std::time::Duration::from_millis(200));
            let group_alive = std::process::Command::new("kill")
                .args(["-0", "--", &group])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if !group_alive {
                return true;
            }
        }
        std::process::Command::new("kill")
            .args(["-KILL", "--", &group])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dangerous_child_env_var_blocks_injection_vars_and_allows_normal_ones() {
        for bad in [
            "LD_PRELOAD",
            "ld_library_path",
            "DYLD_INSERT_LIBRARIES",
            "dyld_framework_path",
            "NODE_OPTIONS",
            "PYTHONSTARTUP",
            "BASH_ENV",
            "JAVA_TOOL_OPTIONS",
            "DOTNET_STARTUP_HOOKS",
        ] {
            assert!(
                is_dangerous_child_env_var(bad),
                "expected `{bad}` to be blocked"
            );
        }
        for ok in ["PATH", "HOME", "OPENAI_API_KEY", "RUST_LOG", "TZ"] {
            assert!(
                !is_dangerous_child_env_var(ok),
                "expected `{ok}` to be allowed"
            );
        }
    }

    #[test]
    fn programs_on_this_machine_finds_existing_and_skips_missing() {
        #[cfg(unix)]
        let known = "sh";
        #[cfg(windows)]
        let known = "cmd";
        let found = programs_on_this_machine(&[known, "__zenpie_nonexistent_binary_987654__"]);
        assert_eq!(found, vec![known.to_string()]);
    }

    #[test]
    fn expand_probe_candidate_path_handles_tilde_and_platform_vars() {
        if let Some(home) = crate::dirs::home_dir() {
            assert_eq!(
                expand_probe_candidate_path("~/.opencode/bin/opencode"),
                Some(home.join(".opencode").join("bin").join("opencode"))
            );
        }
        #[cfg(not(windows))]
        assert_eq!(
            expand_probe_candidate_path("%LOCALAPPDATA%/Programs/cursor/Cursor.exe"),
            None
        );
    }
}
