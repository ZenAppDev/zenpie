//! 三平台用户级开机自启（零管理员权限、纯 Rust、零额外依赖，01-architecture.md §2.2）。
//!
//! - **macOS**：`~/Library/LaunchAgents/<label>.plist`
//! - **Linux**：`$XDG_CONFIG_HOME/systemd/user/<unit>.service`（缺省 `~/.config/systemd/user/`）
//! - **Windows**：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（经 `reg.exe` 静默读写）
//!
//! 所有文件型平台均提供 `*_in(base, cfg)` 入口，便于三平台无副作用单元测试。

use std::io;
use std::path::{Path, PathBuf};

/// 默认桌面端自启标识。
pub const DESKTOP_LABEL: &str = "com.zenappdev.zenpie.desktop";
/// 默认守护进程自启标识。
pub const DAEMON_LABEL: &str = "com.zenappdev.zenpied";

/// 开机自启配置项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartConfig {
    /// 唯一标识（macOS LaunchAgent Label / Linux unit 基名 / Windows Run 注册表值名）。
    pub label: String,
    /// 可执行文件绝对路径。
    pub program: PathBuf,
    /// 启动参数。
    pub args: Vec<String>,
    /// 简短描述（写入 systemd Unit 的 `Description`）。
    pub description: String,
}

impl AutostartConfig {
    /// 为桌面端构建默认自启配置。
    pub fn desktop(program: PathBuf) -> Self {
        Self {
            label: DESKTOP_LABEL.into(),
            program,
            args: Vec::new(),
            description: "ZenPie Desktop".into(),
        }
    }

    /// 为无头守护进程构建默认自启配置。
    pub fn daemon(program: PathBuf) -> Self {
        Self {
            label: DAEMON_LABEL.into(),
            program,
            args: vec!["serve".into()],
            description: "ZenPie Gateway Daemon".into(),
        }
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// 渲染 macOS `LaunchAgents` plist XML。
pub fn render_macos_plist(cfg: &AutostartConfig) -> String {
    let mut args = String::new();
    args.push_str(&format!(
        "        <string>{}</string>\n",
        xml_escape(&cfg.program.to_string_lossy())
    ));
    for a in &cfg.args {
        args.push_str(&format!("        <string>{}</string>\n", xml_escape(a)));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
{args}    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
        label = xml_escape(&cfg.label),
    )
}

fn quote_systemd_arg(arg: &str) -> String {
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '%'))
    {
        let escaped = arg
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%");
        format!("\"{escaped}\"")
    } else {
        arg.to_string()
    }
}

/// 渲染 Linux `systemd --user` unit 文件。
pub fn render_linux_systemd_unit(cfg: &AutostartConfig) -> String {
    let mut exec = vec![quote_systemd_arg(&cfg.program.to_string_lossy())];
    for a in &cfg.args {
        exec.push(quote_systemd_arg(a));
    }
    format!(
        "[Unit]\nDescription={desc}\nAfter=graphical-session.target\n\n[Service]\nType=simple\nExecStart={exec}\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n",
        desc = cfg.description.replace(['\r', '\n'], " "),
        exec = exec.join(" "),
    )
}

/// 渲染 Windows `HKCU\...\Run` 命令行字符串。
pub fn render_windows_command(cfg: &AutostartConfig) -> String {
    let quote = |s: &str| {
        if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c == '"') {
            format!("\"{}\"", s.replace('"', "\\\""))
        } else {
            s.to_string()
        }
    };
    let mut parts = vec![quote(&cfg.program.to_string_lossy())];
    for a in &cfg.args {
        parts.push(quote(a));
    }
    parts.join(" ")
}

fn validate_label(label: &str) -> io::Result<()> {
    if label.is_empty()
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("自启标识 `{label}` 不合法"),
        ));
    }
    Ok(())
}

fn home_dir() -> io::Result<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("无法确定用户主目录"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("无法确定用户主目录"))
    }
}

/// macOS `LaunchAgents` 目标路径。
pub fn macos_plist_path(base_home: &Path, label: &str) -> io::Result<PathBuf> {
    validate_label(label)?;
    Ok(base_home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{label}.plist")))
}

/// Linux `systemd --user` unit 目标路径。
pub fn linux_unit_path(xdg_config_home: &Path, label: &str) -> io::Result<PathBuf> {
    validate_label(label)?;
    Ok(xdg_config_home
        .join("systemd")
        .join("user")
        .join(format!("{label}.service")))
}

/// 在指定根目录写入自启描述文件（macOS 为 `HOME`，Linux 为 `XDG_CONFIG_HOME`）。
pub fn enable_in(base: &Path, cfg: &AutostartConfig) -> io::Result<PathBuf> {
    validate_label(&cfg.label)?;
    if cfg!(target_os = "macos") {
        let path = macos_plist_path(base, &cfg.label)?;
        crate::atomic_write(&path, render_macos_plist(cfg).as_bytes())?;
        Ok(path)
    } else {
        let path = linux_unit_path(base, &cfg.label)?;
        crate::atomic_write(&path, render_linux_systemd_unit(cfg).as_bytes())?;
        Ok(path)
    }
}

/// 在指定根目录移除自启描述文件。
pub fn disable_in(base: &Path, label: &str) -> io::Result<()> {
    validate_label(label)?;
    let path = if cfg!(target_os = "macos") {
        macos_plist_path(base, label)?
    } else {
        linux_unit_path(base, label)?
    };
    crate::remove_if_exists(&path)
}

/// 检查指定根目录下是否已启用自启。
pub fn is_enabled_in(base: &Path, label: &str) -> io::Result<bool> {
    validate_label(label)?;
    let path = if cfg!(target_os = "macos") {
        macos_plist_path(base, label)?
    } else {
        linux_unit_path(base, label)?
    };
    Ok(path.is_file())
}

#[cfg(windows)]
const WIN_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

#[cfg(windows)]
fn reg_command() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("reg.exe");
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 查询当前用户是否已启用该自启项。
pub fn is_enabled(cfg: &AutostartConfig) -> io::Result<bool> {
    validate_label(&cfg.label)?;
    #[cfg(target_os = "macos")]
    {
        is_enabled_in(&home_dir()?, &cfg.label)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or(home_dir()?.join(".config"));
        is_enabled_in(&xdg, &cfg.label)
    }
    #[cfg(windows)]
    {
        let out = reg_command()
            .args(["query", WIN_RUN_KEY, "/v", &cfg.label])
            .output()?;
        Ok(out.status.success())
    }
}

/// 为当前用户启用开机自启。返回写入的描述文件路径（Windows 返回注册表键说明路径）。
pub fn enable(cfg: &AutostartConfig) -> io::Result<PathBuf> {
    validate_label(&cfg.label)?;
    #[cfg(target_os = "macos")]
    {
        enable_in(&home_dir()?, cfg)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or(home_dir()?.join(".config"));
        let path = enable_in(&xdg, cfg)?;
        // 尽量同步告知 systemd --user（在无 systemd 的容器/桌面环境下失败也不阻断落盘）
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "enable", &format!("{}.service", cfg.label)])
            .status();
        Ok(path)
    }
    #[cfg(windows)]
    {
        let value = render_windows_command(cfg);
        let out = reg_command()
            .args([
                "add",
                WIN_RUN_KEY,
                "/v",
                &cfg.label,
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ])
            .output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "写入开机自启注册表失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(PathBuf::from(format!(r"{WIN_RUN_KEY}\{}", cfg.label)))
    }
}

/// 为当前用户禁用开机自启。
pub fn disable(cfg: &AutostartConfig) -> io::Result<()> {
    validate_label(&cfg.label)?;
    #[cfg(target_os = "macos")]
    {
        disable_in(&home_dir()?, &cfg.label)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or(home_dir()?.join(".config"));
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "disable", &format!("{}.service", cfg.label)])
            .status();
        disable_in(&xdg, &cfg.label)
    }
    #[cfg(windows)]
    {
        let out = reg_command()
            .args(["delete", WIN_RUN_KEY, "/v", &cfg.label, "/f"])
            .output()?;
        // 键不存在时 reg.exe 返回 1，视为已禁用
        if out.status.success() || !is_enabled(cfg).unwrap_or(false) {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "删除开机自启注册表失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cfg() -> AutostartConfig {
        AutostartConfig {
            label: "com.zenappdev.zenpie.desktop".into(),
            program: PathBuf::from("/Applications/ZenPie App/zenpie-desktop"),
            args: vec!["--page".into(), "overview".into()],
            description: "ZenPie Desktop".into(),
        }
    }

    #[test]
    fn renders_all_three_platform_descriptors() {
        let cfg = sample_cfg();
        let plist = render_macos_plist(&cfg);
        assert!(plist.contains("<string>com.zenappdev.zenpie.desktop</string>"));
        assert!(plist.contains("<string>/Applications/ZenPie App/zenpie-desktop</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));

        let unit = render_linux_systemd_unit(&cfg);
        assert!(unit.contains("Description=ZenPie Desktop"));
        assert!(unit.contains("ExecStart=\"/Applications/ZenPie App/zenpie-desktop\" --page overview"));
        assert!(unit.contains("WantedBy=default.target"));

        let win = render_windows_command(&cfg);
        assert_eq!(
            win,
            "\"/Applications/ZenPie App/zenpie-desktop\" --page overview"
        );
    }

    #[test]
    fn xml_escapes_special_characters_in_plist() {
        let mut cfg = sample_cfg();
        cfg.program = PathBuf::from("/tmp/a&b<c>/zenpie");
        let plist = render_macos_plist(&cfg);
        assert!(plist.contains("/tmp/a&amp;b&lt;c&gt;/zenpie"));
    }

    #[test]
    fn enable_query_and_disable_in_temp_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg = sample_cfg();
        assert!(!is_enabled_in(dir.path(), &cfg.label).expect("check"));
        let path = enable_in(dir.path(), &cfg).expect("enable");
        assert!(path.is_file());
        assert!(is_enabled_in(dir.path(), &cfg.label).expect("check after enable"));
        disable_in(dir.path(), &cfg.label).expect("disable");
        assert!(!is_enabled_in(dir.path(), &cfg.label).expect("check after disable"));
    }

    #[test]
    fn rejects_invalid_labels() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut cfg = sample_cfg();
        cfg.label = "../escape".into();
        assert!(enable_in(dir.path(), &cfg).is_err());
    }
}
