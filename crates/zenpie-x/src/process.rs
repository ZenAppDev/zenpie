//! 跨平台子进程与进程环境辅助原语。
//!
//! - Windows 上当 GUI 进程（`WINDOWS_GUI` 子系统）或无控制台进程拉起控制台子进程
//!   （如 `zenpie.exe`、`reg.exe`）时，如果不传 `CREATE_NO_WINDOW`，
//!   系统会为每个子进程弹出黑色控制台窗口。本模块集中封装该标志，供同步与异步
//!   `Command` 统一调用，在非 Windows 平台上为空操作。
//! - Unix 桌面启动器（如 macOS `ZenPie.app` 经 LaunchServices 拉起）默认只提供精简的
//!   `PATH=/usr/bin:/bin:/usr/sbin:/sbin`。本模块提供零子进程、纯静态的 `PATH` 补齐构建器，
//!   用于合并 `/etc/paths`、`/etc/paths.d/*`、Homebrew 及常见用户/版本管理器可执行目录。

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// Win32 进程创建标志 `CREATE_NO_WINDOW`：阻止系统为控制台子进程分配新的控制台窗口。
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 读取类似 macOS `path_helper` 的路径清单文件与目录（`/etc/paths` 与 `/etc/paths.d/*`）。
///
/// 忽略空行、空白行、`#` 注释行及非绝对路径，目录内文件按字典序读取。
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
            let p = PathBuf::from(line);
            if p.is_absolute() {
                out.push(p);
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

/// 纯文件系统扫描 `<home>/.nvm/versions/node`，优先匹配 `alias/default` 版本前缀，否则取最高语义化版本的 `bin`。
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

/// 给定用户主目录下的常见 CLI 与版本管理器可执行目录（纯本地路径推导，不触碰宿主系统目录，便于沙箱测试隔离）。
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

/// 平台级标准包管理器与系统路径清单目录（可注入 `paths_file`/`paths_dir` 供单元测试）。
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

/// 当前操作系统的系统级包管理器与标准路径清单目录（macOS 含 Homebrew、`/usr/local/bin`、MacPorts 与 `/etc/paths*`）。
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

/// 在严格保留 `current_path` 既有条目和顺序的前提下，将缺失的候选目录追加到末尾。
///
/// - `existing_only = true` 时仅追加磁盘上真实存在的目录；
/// - 没有任何新增目录时返回 `None`，调用方无需修改进程环境。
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

/// 为当前 Unix 用户计算补齐后的静态 `PATH`（零子进程、不执行 shell）。
///
/// 非 Unix 平台或无新增目录时返回 `None`。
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

/// 为 [`std::process::Command`] 附加无控制台窗口标志。
///
/// Windows 上设置 `CREATE_NO_WINDOW`（`0x0800_0000`）；非 Windows 平台为空操作。
pub fn configure_no_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 为 [`tokio::process::Command`] 附加无控制台窗口标志。
///
/// Windows 上设置 `CREATE_NO_WINDOW`（`0x0800_0000`）；非 Windows 平台为空操作。
pub fn configure_tokio_no_window(
    cmd: &mut tokio::process::Command,
) -> &mut tokio::process::Command {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 按 PID 安全强制结束本地子进程（100% 纯安全 Rust，拒绝 `pid == 0` 或当前自身 PID）。
///
/// - Windows：`taskkill /PID <pid> /F /T`（附加 `CREATE_NO_WINDOW` 避免弹黑框）；
/// - Unix：先 `kill -TERM`，若 300ms 内仍存活再 `kill -KILL`。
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

/// 强制结束 stdio MCP 的进程树：Unix 使用独立进程组，Windows 使用 `taskkill /T`。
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
            // 检查整个进程组是否仍有存活成员（而不仅检查组长 PID，防止子孙进程逃逸）。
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

        // 无 alias/default 时选择语义化版本最高的 v24.0.0
        let dirs_highest = user_extra_bin_dirs(home.path());
        assert!(dirs_highest.contains(&home.path().join(".volta/bin")));
        assert!(dirs_highest.contains(&home.path().join(".asdf/shims")));
        assert!(dirs_highest.contains(&home.path().join(".local/share/mise/shims")));
        assert!(dirs_highest.contains(&home.path().join(".fnm/aliases/default/bin")));
        assert!(dirs_highest.contains(&v24));

        // 存在 alias/default = "22" 时优先匹配 v22 系中最高的 v22.14.1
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

        // 带尾部斜杠的已有目录应被去重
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

        // 若全部已包含，返回 None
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
