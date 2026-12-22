use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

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
    candidates.sort_by(|a, b| b.semver.cmp(&a.semver).then_with(|| b.name.cmp(&a.name)));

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

pub fn spawn_detached_with(
    exe: &Path,
    configure: impl Fn(&mut std::process::Command),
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

pub fn spawn_detached_and_reap(
    exe: &Path,
    configure: impl Fn(&mut std::process::Command),
) -> std::io::Result<()> {
    let child = spawn_detached_with(exe, configure)?;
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

pub fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("rundll32.exe");
        cmd.args(["url.dll,FileProtocolHandler", trimmed]);
        configure_no_window(&mut cmd);
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(trimmed).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(trimmed).spawn();
    }
}

pub fn open_path_in_file_manager(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer.exe");
        c.arg(path);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(path);
        c
    };
    cmd.spawn().map(|_| ())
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
    fn create_no_window_matches_win32_constant() {
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
        assert!(!force_terminate_pid(0));
        assert!(!force_terminate_pid(std::process::id()));
    }

    #[test]
    fn sync_command_runs_silently_with_no_window() {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("cmd.exe");
            c.args(["/C", "echo", "zenpie-no-window"]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = std::process::Command::new("/bin/sh");
            c.args(["-c", "printf 'zenpie-no-window\\n'"]);
            c
        };
        configure_no_window(&mut cmd);
        let out = cmd.output().expect("spawn sync command");
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "zenpie-no-window"
        );
    }

    #[tokio::test]
    async fn tokio_command_runs_silently_with_no_window() {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = tokio::process::Command::new("cmd.exe");
            c.args(["/C", "echo", "zenpie-tokio-no-window"]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = tokio::process::Command::new("/bin/sh");
            c.args(["-c", "printf 'zenpie-tokio-no-window\\n'"]);
            c
        };
        configure_tokio_no_window(&mut cmd);
        let out = cmd.output().await.expect("spawn tokio command");
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "zenpie-tokio-no-window"
        );
    }

    #[test]
    fn reads_unix_paths_file_and_sorted_paths_d_ignoring_comments_and_relative() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths_file = tmp.path().join("paths");
        let paths_dir = tmp.path().join("paths.d");
        std::fs::create_dir_all(&paths_dir).expect("mkdir paths.d");

        std::fs::write(
            &paths_file,
            "# comment\n\n/usr/local/bin\n  /opt/homebrew/bin  \nrelative/bin\n",
        )
        .expect("write paths");
        std::fs::write(paths_dir.join("20-second"), "/opt/second/bin\n").expect("write 20");
        std::fs::write(paths_dir.join("10-first"), "/opt/first/bin\n# ignored\n")
            .expect("write 10");

        let parsed = read_unix_paths_files(Some(&paths_file), Some(&paths_dir));
        assert_eq!(
            parsed,
            vec![
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/opt/first/bin"),
                PathBuf::from("/opt/second/bin"),
            ]
        );
    }

    #[test]
    fn user_extra_bin_dirs_includes_version_managers_and_resolves_nvm_default_and_highest() {
        let home = tempfile::tempdir().expect("home");
        let v20 = home.path().join(".nvm/versions/node/v20.11.0/bin");
        let v22_old = home.path().join(".nvm/versions/node/v22.2.0/bin");
        let v22_new = home.path().join(".nvm/versions/node/v22.14.1/bin");
        let v24 = home.path().join(".nvm/versions/node/v24.0.0/bin");
        for d in [&v20, &v22_old, &v22_new, &v24] {
            std::fs::create_dir_all(d).expect("mkdir nvm");
        }

        let dirs_highest = user_extra_bin_dirs(home.path());
        assert!(dirs_highest.contains(&home.path().join(".volta/bin")));
        assert!(dirs_highest.contains(&home.path().join(".asdf/shims")));
        assert!(dirs_highest.contains(&home.path().join(".local/share/mise/shims")));
        assert!(dirs_highest.contains(&home.path().join(".fnm/aliases/default/bin")));
        assert!(dirs_highest.contains(&v24));

        let alias_dir = home.path().join(".nvm/alias");
        std::fs::create_dir_all(&alias_dir).expect("mkdir alias");
        std::fs::write(alias_dir.join("default"), "22\n").expect("write default alias");

        let dirs_default = user_extra_bin_dirs(home.path());
        assert!(dirs_default.contains(&v22_new));
        assert!(!dirs_default.contains(&v24));
    }

    #[test]
    fn augment_path_env_preserves_order_dedups_and_skips_missing_when_existing_only() {
        let tmp = tempfile::tempdir().expect("tmp");
        let existing_a = tmp.path().join("bin-a");
        let existing_b = tmp.path().join("bin-b");
        let missing = tmp.path().join("does-not-exist");
        std::fs::create_dir_all(&existing_a).expect("mkdir a");
        std::fs::create_dir_all(&existing_b).expect("mkdir b");

        let initial_a_with_slash = PathBuf::from(format!("{}/", existing_a.display()));
        let initial = std::env::join_paths([&initial_a_with_slash]).expect("join");

        let augmented = augment_path_env_with(
            Some(initial.as_os_str()),
            [existing_a.clone(), missing.clone(), existing_b.clone()],
            true,
        )
        .expect("should augment with existing_b");
        let parts: Vec<PathBuf> = std::env::split_paths(&augmented).collect();
        assert_eq!(parts, vec![initial_a_with_slash, existing_b.clone()]);

        let no_change = augment_path_env_with(
            Some(augmented.as_os_str()),
            [existing_a, existing_b, missing],
            true,
        );
        assert!(no_change.is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_system_extra_bin_dirs_includes_homebrew_and_usr_local() {
        let dirs = system_extra_bin_dirs_with(None, None);
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(dirs.contains(&PathBuf::from("/usr/local/bin")));
        assert!(dirs.contains(&PathBuf::from("/opt/local/bin")));
    }
}
