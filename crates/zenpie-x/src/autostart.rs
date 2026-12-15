//! 三平台用户级开机自启（零管理员权限、纯 Rust、零额外依赖，见 docs/architecture/02-layout.md 的「托盘与两种退出」一节）。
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
pub const DAEMON_LABEL: &str = "com.zenappdev.zenpie.gateway";
/// macOS 桌面发行包默认 `CFBundleIdentifier`（用于 LaunchAgent `AssociatedBundleIdentifiers` 归属）。
pub const MACOS_APP_BUNDLE_ID: &str = "com.zenappdev.zenpie";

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
    /// macOS `LaunchAgents` 关联的宿主 `.app` Bundle Identifier（`AssociatedBundleIdentifiers`），
    /// 让系统设置「后台 App 活动」正确展示应用名称与图标，而非回退显示代码签名作者名。
    pub associated_bundle_ids: Vec<String>,
}

/// 若 `program` 位于 `<App>.app/Contents/MacOS/<bin>` 内，尝试从同包 `Contents/Info.plist`
/// 读取 `CFBundleIdentifier`（纯文本 XML 解析，零额外依赖）。
pub fn infer_macos_bundle_id(program: &Path) -> Option<String> {
    let macos_dir = program.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension()?.to_str()? != "app" {
        return None;
    }
    let plist_text = std::fs::read_to_string(contents_dir.join("Info.plist")).ok()?;
    extract_plist_string_value(&plist_text, "CFBundleIdentifier")
}

fn extract_plist_string_value(plist_xml: &str, key: &str) -> Option<String> {
    let key_tag = format!("<key>{key}</key>");
    let after_key = plist_xml.split_once(&key_tag)?.1;
    let after_open = after_key.split_once("<string>")?.1;
    let raw = after_open.split_once("</string>")?.0.trim();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

impl AutostartConfig {
    /// 为桌面端构建默认自启配置（显式传入 `--gui`）。
    pub fn desktop(program: PathBuf) -> Self {
        let bundle_id =
            infer_macos_bundle_id(&program).unwrap_or_else(|| MACOS_APP_BUNDLE_ID.into());
        Self {
            label: DESKTOP_LABEL.into(),
            program,
            args: vec!["--gui".into()],
            description: "ZenPie Desktop".into(),
            associated_bundle_ids: vec![bundle_id],
        }
    }

    /// 为无头守护进程构建默认自启配置。
    pub fn daemon(program: PathBuf) -> Self {
        let associated_bundle_ids = infer_macos_bundle_id(&program).into_iter().collect();
        Self {
            label: DAEMON_LABEL.into(),
            program,
            args: vec!["serve".into()],
            description: "ZenPie Gateway Daemon".into(),
            associated_bundle_ids,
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
    use std::fmt::Write as _;
    for a in &cfg.args {
        let _ = writeln!(args, "        <string>{}</string>", xml_escape(a));
    }
    let associated_bundles = if cfg.associated_bundle_ids.is_empty() {
        String::new()
    } else {
        let mut items = String::new();
        for id in &cfg.associated_bundle_ids {
            if !id.is_empty() {
                let _ = writeln!(items, "        <string>{}</string>", xml_escape(id));
            }
        }
        if items.is_empty() {
            String::new()
        } else {
            format!(
                "    <key>AssociatedBundleIdentifiers</key>\n    <array>\n{items}    </array>\n"
            )
        }
    };
    let session_type = if cfg.label == DESKTOP_LABEL {
        "    <key>LimitLoadToSessionType</key>\n    <string>Aqua</string>\n"
    } else {
        ""
    };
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
{session_type}    <key>ProcessType</key>
    <string>Interactive</string>
{associated_bundles}</dict>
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

#[cfg(unix)]
fn home_dir() -> io::Result<PathBuf> {
    crate::dirs::home_dir().ok_or_else(|| io::Error::other("无法确定用户主目录"))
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
    let mut cmd = std::process::Command::new("reg.exe");
    crate::process::configure_no_window(&mut cmd);
    cmd
}

#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_config_home() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    Ok(home_dir()?.join(".config"))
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
        is_enabled_in(&xdg_config_home()?, &cfg.label)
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
        let path = enable_in(&xdg_config_home()?, cfg)?;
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
        let xdg = xdg_config_home()?;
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
            program: PathBuf::from("/Applications/ZenPie App/zenpie"),
            args: vec!["--gui".into(), "--page".into(), "overview".into()],
            description: "ZenPie Desktop".into(),
            associated_bundle_ids: vec![MACOS_APP_BUNDLE_ID.into()],
        }
    }

    #[test]
    fn renders_all_three_platform_descriptors() {
        let cfg = sample_cfg();
        let plist = render_macos_plist(&cfg);
        assert!(plist.contains("<string>com.zenappdev.zenpie.desktop</string>"));
        assert!(plist.contains("<string>/Applications/ZenPie App/zenpie</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("<key>LimitLoadToSessionType</key>"));
        assert!(plist.contains("<string>Aqua</string>"));
        assert!(plist.contains("<key>AssociatedBundleIdentifiers</key>"));
        assert!(plist.contains("<string>com.zenappdev.zenpie</string>"));

        let unit = render_linux_systemd_unit(&cfg);
        assert!(unit.contains("Description=ZenPie Desktop"));
        assert!(
            unit.contains("ExecStart=\"/Applications/ZenPie App/zenpie\" --gui --page overview")
        );
        assert!(unit.contains("WantedBy=default.target"));

        let win = render_windows_command(&cfg);
        assert_eq!(
            win,
            "\"/Applications/ZenPie App/zenpie\" --gui --page overview"
        );
    }

    #[test]
    fn infers_macos_bundle_id_from_app_info_plist() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app = dir.path().join("ZenPie.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).expect("mkdir");
        let exe = macos.join("zenpie");
        std::fs::write(&exe, b"").expect("exe");
        std::fs::write(
            app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
    <key>CFBundleName</key><string>ZenPie</string>
    <key>CFBundleIdentifier</key><string>com.zenappdev.zenpie.dev</string>
</dict></plist>"#,
        )
        .expect("plist");

        assert_eq!(
            infer_macos_bundle_id(&exe).as_deref(),
            Some("com.zenappdev.zenpie.dev")
        );
        let desktop_cfg = AutostartConfig::desktop(exe.clone());
        assert_eq!(
            desktop_cfg.associated_bundle_ids,
            vec!["com.zenappdev.zenpie.dev".to_string()]
        );
        assert_eq!(desktop_cfg.args, vec!["--gui".to_string()]);
        let daemon_cfg = AutostartConfig::daemon(macos.join("zenpie"));
        assert_eq!(
            daemon_cfg.associated_bundle_ids,
            vec!["com.zenappdev.zenpie.dev".to_string()]
        );

        let bare_desktop = AutostartConfig::desktop(PathBuf::from("/usr/local/bin/zenpie"));
        assert_eq!(
            bare_desktop.associated_bundle_ids,
            vec![MACOS_APP_BUNDLE_ID.to_string()]
        );
        let bare_daemon = AutostartConfig::daemon(PathBuf::from("/usr/local/bin/zenpie"));
        assert!(bare_daemon.associated_bundle_ids.is_empty());
    }

    #[test]
    fn xml_escapes_special_characters_in_plist() {
        let mut cfg = sample_cfg();
        cfg.program = PathBuf::from("/tmp/a&b<c>/zenpie");
        let plist = render_macos_plist(&cfg);
        assert!(plist.contains("/tmp/a&amp;b&lt;c&gt;/zenpie"));
        // Unescaping must decode &amp; last so &amp;lt; stays &lt; rather than becoming <.
        let xml = "<dict><key>K</key><string>a&amp;lt;b&lt;c&gt;</string></dict>";
        assert_eq!(
            extract_plist_string_value(xml, "K").as_deref(),
            Some("a&lt;b<c>")
        );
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
