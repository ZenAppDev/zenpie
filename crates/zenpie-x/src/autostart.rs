use std::io;
use std::path::{Path, PathBuf};

pub const DESKTOP_LABEL: &str = "com.zenappdev.zenpie.desktop";
pub const DAEMON_LABEL: &str = "com.zenappdev.zenpie.gateway";
pub const MACOS_APP_BUNDLE_ID: &str = "com.zenappdev.zenpie";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutostartConfig {
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub description: String,
    pub associated_bundle_ids: Vec<String>,
}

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
    pub fn desktop(program: PathBuf) -> Self {
        let bundle_id =
            infer_macos_bundle_id(&program).unwrap_or_else(|| MACOS_APP_BUNDLE_ID.into());
        Self {
            label: DESKTOP_LABEL.into(),
            program,
            args: vec!["--tray".into()],
            description: "ZenPie Desktop".into(),
            associated_bundle_ids: vec![bundle_id],
        }
    }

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

pub fn macos_plist_path(base_home: &Path, label: &str) -> io::Result<PathBuf> {
    validate_label(label)?;
    Ok(base_home
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{label}.plist")))
}

pub fn linux_unit_path(xdg_config_home: &Path, label: &str) -> io::Result<PathBuf> {
    validate_label(label)?;
    Ok(xdg_config_home
        .join("systemd")
        .join("user")
        .join(format!("{label}.service")))
}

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

pub fn disable_in(base: &Path, label: &str) -> io::Result<()> {
    validate_label(label)?;
    let path = if cfg!(target_os = "macos") {
        macos_plist_path(base, label)?
    } else {
        linux_unit_path(base, label)?
    };
    crate::remove_if_exists(&path)
}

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

pub fn enable(cfg: &AutostartConfig) -> io::Result<PathBuf> {
    validate_label(&cfg.label)?;
    #[cfg(target_os = "macos")]
    {
        enable_in(&home_dir()?, cfg)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let path = enable_in(&xdg_config_home()?, cfg)?;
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
