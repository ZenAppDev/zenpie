//! 跨平台子进程辅助原语（01-architecture.md §2.2「子进程与 PATH」）。
//!
//! Windows 上当 GUI 进程（`WINDOWS_GUI` 子系统）或无控制台进程拉起控制台子进程
//! （如 `zenpied.exe`、`git.exe`、`reg.exe`）时，如果不传 `CREATE_NO_WINDOW`，
//! 系统会为每个子进程弹出黑色控制台窗口。本模块集中封装该标志，供同步与异步
//! `Command` 统一调用，在非 Windows 平台上为空操作。

/// Win32 进程创建标志 `CREATE_NO_WINDOW`：阻止系统为控制台子进程分配新的控制台窗口。
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
}
