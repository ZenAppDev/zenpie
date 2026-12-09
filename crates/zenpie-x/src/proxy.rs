//! 跨平台代理探测与 Windows WinINET 系统代理读取（零 C 依赖、零 `unsafe`）。
//!
//! 本仓库禁用 `reqwest` 默认的 `system-proxy` 特性以严格控制依赖树（ADR-0004）。
//! 在 Windows 上从资源管理器 / 开始菜单双击启动桌面端时，进程通常没有 `HTTP_PROXY` /
//! `HTTPS_PROXY` 环境变量，代理配置保存在 WinINET 注册表
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`。
//! 本模块统一供 OTA（[`crate::ota`]）与网关出站客户端（`zenpie_core::net`）复用。

/// 当前进程环境变量是否已显式配置代理（`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` 及其小写变体）。
pub fn has_env_proxy() -> bool {
    [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ]
    .iter()
    .any(|k| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty()))
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct WindowsProxySettings {
    http: Option<String>,
    https: Option<String>,
    all: Option<String>,
    no_proxy: Option<String>,
}

#[cfg(any(windows, test))]
fn normalize_proxy_url(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        Some(trimmed.to_string())
    } else {
        Some(format!("{default_scheme}://{trimmed}"))
    }
}

/// 把 Windows `ProxyOverride`（如 `localhost;127.*;*.local;<local>`）转成 `reqwest::NoProxy` 规则串，
/// 并合并进程 `NO_PROXY`/`no_proxy` 环境变量。
#[cfg(any(windows, test))]
fn windows_override_to_no_proxy(
    override_raw: Option<&str>,
    env_no_proxy: Option<&str>,
) -> Option<String> {
    let mut rules: Vec<String> = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !rules.iter().any(|r| r.eq_ignore_ascii_case(&s)) {
            rules.push(s);
        }
    };
    if let Some(raw) = override_raw {
        for item in raw.split(';') {
            let token = item.trim();
            if token.is_empty() {
                continue;
            }
            if token.eq_ignore_ascii_case("<local>") {
                push_unique("localhost".into());
                push_unique("127.0.0.1".into());
                push_unique("[::1]".into());
                continue;
            }
            if let Some(domain) = token.strip_prefix("*.") {
                push_unique(format!(".{domain}"));
                continue;
            }
            // 将 Windows 常见的 IPv4 通配前缀（127.* / 192.168.* / 172.16.1.*）转成标准 CIDR
            if let Some(prefix) = token.strip_suffix(".*") {
                let octets: Vec<&str> = prefix.split('.').collect();
                let all_u8 = !octets.is_empty()
                    && octets.len() <= 3
                    && octets.iter().all(|o| o.parse::<u8>().is_ok());
                if all_u8 {
                    let cidr = match octets.len() {
                        1 => format!("{}.0.0.0/8", octets[0]),
                        2 => format!("{}.{}.0.0/16", octets[0], octets[1]),
                        3 => format!("{}.{}.{}.0/24", octets[0], octets[1], octets[2]),
                        _ => unreachable!(),
                    };
                    push_unique(cidr);
                    continue;
                }
            }
            push_unique(token.to_string());
        }
    }
    if let Some(env_raw) = env_no_proxy {
        for item in env_raw.split([',', ';']) {
            let token = item.trim();
            if !token.is_empty() {
                push_unique(token.to_string());
            }
        }
    }
    (!rules.is_empty()).then(|| rules.join(","))
}

/// 解析 `reg.exe query "HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings"` 输出。
#[cfg(any(windows, test))]
fn parse_windows_internet_settings(
    reg_stdout: &str,
    env_no_proxy: Option<&str>,
) -> Option<WindowsProxySettings> {
    let mut enabled = false;
    let mut server: Option<String> = None;
    let mut override_raw: Option<String> = None;

    for line in reg_stdout.lines() {
        let trimmed = line.trim();
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let name = tokens[0];
        let val_type = tokens[1];
        if !val_type.starts_with("REG_") {
            continue;
        }
        let value = tokens[2..].join(" ");
        if name.eq_ignore_ascii_case("ProxyEnable") {
            let parsed = value
                .strip_prefix("0x")
                .or_else(|| value.strip_prefix("0X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| value.parse::<u32>().ok())
                .unwrap_or(0);
            enabled = parsed != 0;
        } else if name.eq_ignore_ascii_case("ProxyServer") {
            server = Some(value);
        } else if name.eq_ignore_ascii_case("ProxyOverride") {
            override_raw = Some(value);
        }
    }

    if !enabled {
        return None;
    }
    let server = server?;
    let server = server.trim();
    if server.is_empty() {
        return None;
    }

    let mut out = WindowsProxySettings {
        http: None,
        https: None,
        all: None,
        no_proxy: windows_override_to_no_proxy(override_raw.as_deref(), env_no_proxy),
    };
    if server.contains('=') {
        for seg in server.split(';') {
            let Some((scheme, addr)) = seg.trim().split_once('=') else {
                continue;
            };
            match scheme.trim().to_ascii_lowercase().as_str() {
                "http" => out.http = normalize_proxy_url(addr, "http"),
                "https" => out.https = normalize_proxy_url(addr, "http"),
                "socks" | "socks5" if out.all.is_none() => {
                    out.all = normalize_proxy_url(addr, "socks5h");
                }
                _ => {}
            }
        }
    } else {
        out.all = normalize_proxy_url(server, "http");
    }
    if out.http.is_none() && out.https.is_none() && out.all.is_none() {
        None
    } else {
        Some(out)
    }
}

/// 当 Windows 进程未设置代理环境变量时，读取系统代理设置（WinINET 注册表）并挂载到 `reqwest::ClientBuilder`。
///
/// 返回 `(builder, applied)`：`applied` 为 `true` 表示已注入至少一条 Windows 系统代理规则；
/// 非 Windows 平台为空操作，直接返回 `(builder, false)`。
pub fn apply_windows_system_proxy_if_needed(
    builder: reqwest::ClientBuilder,
) -> (reqwest::ClientBuilder, bool) {
    #[cfg(not(windows))]
    {
        (builder, false)
    }
    #[cfg(windows)]
    {
        let mut builder = builder;
        if has_env_proxy() {
            return (builder, false);
        }

        let mut cmd = std::process::Command::new("reg.exe");
        cmd.args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ])
        .stdin(std::process::Stdio::null());
        crate::process::configure_no_window(&mut cmd);
        let Ok(out) = cmd.output() else {
            return (builder, false);
        };
        if !out.status.success() {
            return (builder, false);
        }
        let env_no_proxy = std::env::var("NO_PROXY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                std::env::var("no_proxy")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
            });
        let Some(settings) = parse_windows_internet_settings(
            &String::from_utf8_lossy(&out.stdout),
            env_no_proxy.as_deref(),
        ) else {
            return (builder, false);
        };
        let make_no_proxy = || {
            settings
                .no_proxy
                .as_deref()
                .and_then(reqwest::NoProxy::from_string)
        };
        let mut applied = false;
        if let Some(url) = &settings.http
            && let Ok(p) = reqwest::Proxy::http(url)
        {
            builder = builder.proxy(p.no_proxy(make_no_proxy()));
            applied = true;
        }
        if let Some(url) = &settings.https
            && let Ok(p) = reqwest::Proxy::https(url)
        {
            builder = builder.proxy(p.no_proxy(make_no_proxy()));
            applied = true;
        }
        if settings.http.is_none()
            && settings.https.is_none()
            && let Some(url) = &settings.all
            && let Ok(p) = reqwest::Proxy::all(url)
        {
            builder = builder.proxy(p.no_proxy(make_no_proxy()));
            applied = true;
        }
        (builder, applied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_proxy_registry_parsing_handles_single_per_scheme_and_override() {
        let reg_single = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    127.0.0.1:7897
    ProxyOverride    REG_SZ    localhost;127.*;192.168.*;*.local;<local>
"#;
        let s = parse_windows_internet_settings(reg_single, None).expect("enabled");
        assert_eq!(s.all.as_deref(), Some("http://127.0.0.1:7897"));
        let np = s.no_proxy.as_deref().expect("no_proxy");
        assert!(np.contains("localhost"));
        assert!(np.contains("127.0.0.0/8"));
        assert!(np.contains("192.168.0.0/16"));
        assert!(np.contains(".local"));
        assert!(np.contains("127.0.0.1"));
        assert!(reqwest::NoProxy::from_string(np).is_some());

        let reg_split = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080
"#;
        let s2 =
            parse_windows_internet_settings(reg_split, Some("example.internal")).expect("split");
        assert_eq!(s2.http.as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(s2.https.as_deref(), Some("http://127.0.0.1:8443"));
        assert_eq!(s2.all.as_deref(), Some("socks5h://127.0.0.1:1080"));
        assert_eq!(s2.no_proxy.as_deref(), Some("example.internal"));

        let reg_off = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x0
    ProxyServer    REG_SZ    127.0.0.1:7897
"#;
        assert!(parse_windows_internet_settings(reg_off, None).is_none());
    }
}
