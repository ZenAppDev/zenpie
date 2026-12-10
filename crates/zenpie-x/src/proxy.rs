//! 跨平台统一本机代理配置与系统代理探测（零 C 依赖、零 `unsafe`）。
//!
//! 本仓库禁用 `reqwest` 默认的 `system-proxy` 特性以严格控制依赖树（ADR-0004）。
//! 本模块维护单机真源 `~/.zenpie/config/network.toml`（严禁跨设备同步），并统一供：
//! - 网关与插件出站（`zenpie_core::net`）；
//! - 双进程 OTA 与本地 Skills 自发现（[`crate::ota`]）；
//! - 跨设备 Git 同步受控子进程（[`crate::sync::git`]）；
//! - 桌面端设置页网络配置与连通性测试。
//!
//! 系统代理探测支持：
//! - 标准环境变量：`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`（含小写变体）；
//! - Windows：WinINET 注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`；
//! - macOS：`scutil --proxy`（纯 Rust 子进程解析，零 C 依赖）。

use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dirs::Dirs;

/// 建议的默认代理绕过列表（可供设置页预填）。
pub const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1,::1,.local";

/// 代理地址解析或校验错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("代理地址 `{url}` 不合法：{reason}")]
pub struct ProxyError {
    /// 原始代理地址（错误展示已脱敏）。
    pub url: String,
    /// 失败原因。
    pub reason: String,
}

/// 代理工作模式（`~/.zenpie/config/network.toml`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// 跟随环境变量与操作系统代理（默认）。
    #[default]
    System,
    /// 使用用户显式配置的自定义代理。
    Custom,
    /// 强制直连，忽略环境变量、系统代理与任何兜底代理。
    Direct,
}

/// 单机网络与代理配置（`~/.zenpie/config/network.toml`，仅本机有效，严禁跨设备同步）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// 代理模式：`system` / `custom` / `direct`。
    #[serde(default)]
    pub mode: ProxyMode,
    /// 自定义 HTTP 代理地址（如 `http://127.0.0.1:7897`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_proxy: Option<String>,
    /// 自定义 HTTPS 代理地址（如 `http://127.0.0.1:7897`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_proxy: Option<String>,
    /// 自定义全局代理地址（支持 `http://` / `https://` / `socks5://` / `socks5h://`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_proxy: Option<String>,
    /// 代理绕过规则（逗号或分号分隔，如 `localhost,127.0.0.1,::1,.local`）。
    #[serde(default)]
    pub no_proxy: String,
}

impl NetworkConfig {
    /// 去除首尾空白并将空串归约为 `None`。
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            mode: self.mode,
            http_proxy: clean_opt(self.http_proxy.as_deref()),
            https_proxy: clean_opt(self.https_proxy.as_deref()),
            all_proxy: clean_opt(self.all_proxy.as_deref()),
            no_proxy: self.no_proxy.trim().to_string(),
        }
    }

    /// 校验配置中已填写的非空代理地址是否为合法 `reqwest::Proxy` URL。
    pub fn validate(&self) -> Result<(), ProxyError> {
        let norm = self.normalized();
        if let Some(url) = &norm.http_proxy {
            validate_proxy_url(url, ProxyKind::Http)?;
        }
        if let Some(url) = &norm.https_proxy {
            validate_proxy_url(url, ProxyKind::Https)?;
        }
        if let Some(url) = &norm.all_proxy {
            validate_proxy_url(url, ProxyKind::All)?;
        }
        Ok(())
    }
}

/// 解析后的最终生效代理配置（已按优先级收敛并规范化 `no_proxy`）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResolvedProxy {
    /// 生效模式。
    pub mode: ProxyMode,
    /// 来源标识（`"direct"` / `"custom"` / `"fallback"` / `"env"` / `"windows-wininet"` / `"macos-scutil"` / `"none"`）。
    pub source: String,
    /// HTTP 目标专用代理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<String>,
    /// HTTPS 目标专用代理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<String>,
    /// 全协议兜底代理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all: Option<String>,
    /// 逗号分隔的规范 `no_proxy` 规则串。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<String>,
}

impl ResolvedProxy {
    /// 构造强制直连结果。
    #[must_use]
    pub fn direct() -> Self {
        Self {
            mode: ProxyMode::Direct,
            source: "direct".into(),
            http: None,
            https: None,
            all: None,
            no_proxy: None,
        }
    }

    /// 当前解析结果是否强制直连。
    #[must_use]
    pub fn is_direct(&self) -> bool {
        self.mode == ProxyMode::Direct
    }

    /// 是否存在至少一条生效的代理地址。
    #[must_use]
    pub fn has_proxy(&self) -> bool {
        !self.is_direct() && (self.http.is_some() || self.https.is_some() || self.all.is_some())
    }

    /// 生成脱敏后的生效代理摘要（隐藏密码，供 UI 与测试结果展示）。
    #[must_use]
    pub fn summary_redacted(&self) -> Option<String> {
        if !self.has_proxy() {
            return None;
        }
        if self.http.is_none() && self.https.is_none() {
            return self.all.as_deref().map(redact_proxy_url);
        }
        let mut parts = Vec::new();
        if let Some(u) = &self.http {
            parts.push(format!("http={}", redact_proxy_url(u)));
        }
        if let Some(u) = &self.https {
            parts.push(format!("https={}", redact_proxy_url(u)));
        }
        if let Some(u) = &self.all {
            parts.push(format!("all={}", redact_proxy_url(u)));
        }
        Some(parts.join("; "))
    }

    /// 返回针对具体目标 URL 实际命中的脱敏代理地址（已考虑协议匹配与 `no_proxy` 绕过规则；直连或绕过时返回 `None`）。
    #[must_use]
    pub fn effective_proxy_for_url(&self, target_url: &str) -> Option<String> {
        if !self.has_proxy() {
            return None;
        }
        let parsed = reqwest::Url::parse(target_url.trim()).ok()?;
        if url_bypassed_by_no_proxy(self.no_proxy.as_deref(), &parsed) {
            return None;
        }
        let raw = match parsed.scheme() {
            "http" => self.http.as_deref().or(self.all.as_deref()),
            "https" => self.https.as_deref().or(self.all.as_deref()),
            _ => None,
        }?;
        Some(redact_proxy_url(raw))
    }
}

/// 代理连通性探测结果（供桌面端设置页「测试代理」展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyTestResult {
    /// 探测目标 URL。
    pub test_url: String,
    /// HTTP 响应状态码。
    pub status: u16,
    /// 往返耗时（毫秒）。
    pub latency_ms: u64,
    /// 生效代理模式。
    pub mode: ProxyMode,
    /// 代理来源（`"direct"` / `"custom"` / `"env"` / `"windows-wininet"` / `"macos-scutil"` / `"none"`）。
    pub source: String,
    /// 生效的代理摘要（脱敏，不含密码）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_proxy: Option<String>,
}

/// 从 `<config>/network.toml` 读取网络配置；文件不存在时返回默认值（`ProxyMode::System`）。
pub fn load_network_config(dirs: &Dirs) -> io::Result<NetworkConfig> {
    load_network_config_from_path(&dirs.network_config_path())
}

/// 若 `<config>/network.toml` 存在则读取返回 `Ok(Some(cfg))`，不存在返回 `Ok(None)`。
pub fn load_network_config_if_exists(dirs: &Dirs) -> io::Result<Option<NetworkConfig>> {
    let path = dirs.network_config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => parse_network_toml(&path, &text).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 从指定路径读取 `network.toml`；不存在时返回默认配置。
pub fn load_network_config_from_path(path: &Path) -> io::Result<NetworkConfig> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_network_toml(path, &text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(NetworkConfig::default()),
        Err(e) => Err(e),
    }
}

/// 读取当前默认实例（`ZENPIE_HOME` 或 `~/.zenpie`）的 `network.toml`；失败或不存在时回退默认 `System` 配置。
#[must_use]
pub fn load_default_network_config() -> NetworkConfig {
    Dirs::resolve(None)
        .ok()
        .and_then(|dirs| load_network_config(&dirs).ok())
        .unwrap_or_default()
}

/// 原子保存 `<config>/network.toml`（Unix 权限 `0600`，保护代理 URL 中可能包含的认证凭据）。
pub fn save_network_config(dirs: &Dirs, cfg: &NetworkConfig) -> io::Result<()> {
    let normalized = cfg.normalized();
    normalized
        .validate()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let text = toml_edit::ser::to_string_pretty(&normalized).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("序列化 network.toml 失败：{e}"),
        )
    })?;
    crate::atomic_write_restricted(&dirs.network_config_path(), text.as_bytes())
}

fn parse_network_toml(path: &Path, text: &str) -> io::Result<NetworkConfig> {
    let parsed: NetworkConfig = toml_edit::de::from_str(text).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("解析 {} 失败：{e}", path.display()),
        )
    })?;
    Ok(parsed.normalized())
}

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

/// 对代理 URL 中的认证密码做脱敏（`http://user:pass@host:8080` → `http://user:***@host:8080`）。
#[must_use]
pub fn redact_proxy_url(raw: &str) -> String {
    let Some((scheme, rest)) = raw.split_once("://") else {
        return raw.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return raw.to_string();
    };
    let masked_userinfo = match userinfo.split_once(':') {
        Some((user, _)) => format!("{user}:***"),
        None => "***".to_string(),
    };
    format!("{scheme}://{masked_userinfo}@{host}{tail}")
}

#[derive(Debug, Clone, Copy)]
enum ProxyKind {
    Http,
    Https,
    All,
}

fn validate_proxy_url(url: &str, kind: ProxyKind) -> Result<reqwest::Proxy, ProxyError> {
    let res = match kind {
        ProxyKind::Http => reqwest::Proxy::http(url),
        ProxyKind::Https => reqwest::Proxy::https(url),
        ProxyKind::All => reqwest::Proxy::all(url),
    };
    res.map_err(|e| ProxyError {
        url: redact_proxy_url(url),
        reason: e.to_string(),
    })
}

fn clean_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ProxyEndpoints {
    http: Option<String>,
    https: Option<String>,
    all: Option<String>,
    no_proxy: Option<String>,
}

impl ProxyEndpoints {
    fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none() && self.all.is_none()
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn normalize_os_proxy_url(raw: &str, default_scheme: &str) -> Option<String> {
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

/// 合并并规范化 `no_proxy` 规则串（支持逗号/分号分隔、Windows `<local>` / `127.*` 与 macOS `169.254/16` 短 CIDR）。
#[must_use]
pub fn normalize_no_proxy(primary: Option<&str>, secondary: Option<&str>) -> Option<String> {
    let mut rules: Vec<String> = Vec::new();
    let mut push_unique = |s: String| {
        if !s.is_empty() && !rules.iter().any(|r| r.eq_ignore_ascii_case(&s)) {
            rules.push(s);
        }
    };
    for raw in [primary, secondary].into_iter().flatten() {
        for item in raw.split([',', ';']) {
            push_no_proxy_token(item, &mut push_unique);
        }
    }
    (!rules.is_empty()).then(|| rules.join(","))
}

fn push_no_proxy_token(raw: &str, push_unique: &mut impl FnMut(String)) {
    let token = raw.trim();
    if token.is_empty() {
        return;
    }
    if token.eq_ignore_ascii_case("<local>") {
        push_unique("localhost".into());
        push_unique("127.0.0.1".into());
        push_unique("[::1]".into());
        return;
    }
    if let Some(domain) = token.strip_prefix("*.") {
        if !domain.is_empty() {
            push_unique(format!(".{domain}"));
        }
        return;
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
            return;
        }
    }
    // 将 macOS `scutil --proxy` 常见的短 IPv4 CIDR（如 169.254/16、127/8）补全为 4 段标准 CIDR
    if let Some((ip_part, mask_part)) = token.split_once('/')
        && let Ok(mask) = mask_part.parse::<u8>()
        && mask <= 32
    {
        let octets: Vec<&str> = ip_part.split('.').collect();
        let all_u8 = !octets.is_empty()
            && octets.len() <= 3
            && octets.iter().all(|o| o.parse::<u8>().is_ok());
        if all_u8 {
            let expanded = match octets.len() {
                1 => format!("{}.0.0.0/{mask}", octets[0]),
                2 => format!("{}.{}.0.0/{mask}", octets[0], octets[1]),
                3 => format!("{}.{}.{}.0/{mask}", octets[0], octets[1], octets[2]),
                _ => unreachable!(),
            };
            push_unique(expanded);
            return;
        }
    }
    push_unique(token.to_string());
}

fn read_env_var_pair(upper: &str, lower: &str) -> Option<String> {
    std::env::var(upper)
        .ok()
        .and_then(|v| clean_opt(Some(&v)))
        .or_else(|| std::env::var(lower).ok().and_then(|v| clean_opt(Some(&v))))
}

fn read_env_proxy_settings() -> ProxyEndpoints {
    ProxyEndpoints {
        http: read_env_var_pair("HTTP_PROXY", "http_proxy"),
        https: read_env_var_pair("HTTPS_PROXY", "https_proxy"),
        all: read_env_var_pair("ALL_PROXY", "all_proxy"),
        no_proxy: normalize_no_proxy(read_env_var_pair("NO_PROXY", "no_proxy").as_deref(), None),
    }
}

/// 解析 Windows `reg.exe query "HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings"` 输出。
#[cfg(any(windows, test))]
fn parse_windows_internet_settings(
    reg_stdout: &str,
    env_no_proxy: Option<&str>,
) -> Option<ProxyEndpoints> {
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

    let mut out = ProxyEndpoints {
        http: None,
        https: None,
        all: None,
        no_proxy: normalize_no_proxy(override_raw.as_deref(), env_no_proxy),
    };
    if server.contains('=') {
        for seg in server.split(';') {
            let Some((scheme, addr)) = seg.trim().split_once('=') else {
                continue;
            };
            match scheme.trim().to_ascii_lowercase().as_str() {
                "http" => out.http = normalize_os_proxy_url(addr, "http"),
                "https" => out.https = normalize_os_proxy_url(addr, "http"),
                "socks" | "socks5" if out.all.is_none() => {
                    out.all = normalize_os_proxy_url(addr, "socks5h");
                }
                _ => {}
            }
        }
    } else {
        out.all = normalize_os_proxy_url(server, "http");
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(any(target_os = "macos", test))]
fn format_host_port_proxy(host: &str, port: Option<u16>, default_scheme: &str) -> Option<String> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    if host.contains("://") {
        return Some(host.to_string());
    }
    let formatted_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let addr = match port.filter(|&p| p > 0) {
        Some(p) => format!("{formatted_host}:{p}"),
        None => formatted_host,
    };
    normalize_os_proxy_url(&addr, default_scheme)
}

/// 解析 macOS `scutil --proxy` 输出（纯 Rust，零 C 依赖）。
#[cfg(any(target_os = "macos", test))]
fn parse_macos_scutil_proxy(
    scutil_stdout: &str,
    env_no_proxy: Option<&str>,
) -> Option<ProxyEndpoints> {
    let mut http_enable = false;
    let mut http_host: Option<String> = None;
    let mut http_port: Option<u16> = None;

    let mut https_enable = false;
    let mut https_host: Option<String> = None;
    let mut https_port: Option<u16> = None;

    let mut socks_enable = false;
    let mut socks_host: Option<String> = None;
    let mut socks_port: Option<u16> = None;

    let mut in_exceptions = false;
    let mut exceptions: Vec<String> = Vec::new();

    for line in scutil_stdout.lines() {
        let trimmed = line.trim();
        if in_exceptions {
            if trimmed == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = trimmed.split_once(':') {
                let item = val.trim();
                if !item.is_empty() {
                    exceptions.push(item.to_string());
                }
            }
            continue;
        }
        let Some((key, val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        if key == "ExceptionsList" && val.contains('{') {
            in_exceptions = true;
            continue;
        }
        match key {
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" => http_host = clean_opt(Some(val)),
            "HTTPPort" => http_port = val.parse::<u16>().ok(),
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" => https_host = clean_opt(Some(val)),
            "HTTPSPort" => https_port = val.parse::<u16>().ok(),
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" => socks_host = clean_opt(Some(val)),
            "SOCKSPort" => socks_port = val.parse::<u16>().ok(),
            _ => {}
        }
    }

    let mut out = ProxyEndpoints::default();
    if http_enable && let Some(host) = http_host.as_deref() {
        out.http = format_host_port_proxy(host, http_port, "http");
    }
    if https_enable && let Some(host) = https_host.as_deref() {
        out.https = format_host_port_proxy(host, https_port, "http");
    }
    if socks_enable && let Some(host) = socks_host.as_deref() {
        out.all = format_host_port_proxy(host, socks_port, "socks5h");
    }
    if out.is_empty() {
        return None;
    }
    let exc_joined = (!exceptions.is_empty()).then(|| exceptions.join(","));
    out.no_proxy = normalize_no_proxy(exc_joined.as_deref(), env_no_proxy);
    Some(out)
}

#[cfg(windows)]
fn detect_os_system_proxy(env_no_proxy: Option<&str>) -> Option<(&'static str, ProxyEndpoints)> {
    let mut cmd = Command::new("reg.exe");
    cmd.args([
        "query",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
    ])
    .stdin(std::process::Stdio::null());
    crate::process::configure_no_window(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_windows_internet_settings(&String::from_utf8_lossy(&out.stdout), env_no_proxy)
        .map(|s| ("windows-wininet", s))
}

#[cfg(target_os = "macos")]
fn detect_os_system_proxy(env_no_proxy: Option<&str>) -> Option<(&'static str, ProxyEndpoints)> {
    let out = Command::new("scutil")
        .arg("--proxy")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_macos_scutil_proxy(&String::from_utf8_lossy(&out.stdout), env_no_proxy)
        .map(|s| ("macos-scutil", s))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn detect_os_system_proxy(_env_no_proxy: Option<&str>) -> Option<(&'static str, ProxyEndpoints)> {
    None
}

/// 按统一优先级解析最终代理：
/// 1. `ProxyMode::Direct`：强制直连，忽略自定义字段、`fallback_single_url`、环境变量与系统代理；
/// 2. `ProxyMode::Custom`：使用 `http_proxy` / `https_proxy` / `all_proxy`（三者皆空时回退 `fallback_single_url`）；
/// 3. `ProxyMode::System`：优先兼容旧 `fallback_single_url`，其次环境变量，其次 OS 系统代理（Windows WinINET / macOS `scutil`）。
#[must_use]
pub fn resolve_proxy(cfg: &NetworkConfig, fallback_single_url: Option<&str>) -> ResolvedProxy {
    let env = read_env_proxy_settings();
    let os = if cfg.mode == ProxyMode::System
        && clean_opt(fallback_single_url).is_none()
        && env.is_empty()
    {
        detect_os_system_proxy(env.no_proxy.as_deref())
    } else {
        None
    };
    resolve_proxy_with_sources(cfg, fallback_single_url, &env, os.as_ref())
}

fn resolve_proxy_with_sources(
    cfg: &NetworkConfig,
    fallback_single_url: Option<&str>,
    env: &ProxyEndpoints,
    os: Option<&(&'static str, ProxyEndpoints)>,
) -> ResolvedProxy {
    let norm = cfg.normalized();
    let fallback = clean_opt(fallback_single_url);
    match norm.mode {
        ProxyMode::Direct => ResolvedProxy::direct(),
        ProxyMode::Custom => {
            let has_custom =
                norm.http_proxy.is_some() || norm.https_proxy.is_some() || norm.all_proxy.is_some();
            let (all, source) = if has_custom {
                (norm.all_proxy, "custom")
            } else if fallback.is_some() {
                (fallback, "fallback")
            } else {
                (None, "custom")
            };
            ResolvedProxy {
                mode: ProxyMode::Custom,
                source: source.into(),
                http: norm.http_proxy,
                https: norm.https_proxy,
                all,
                no_proxy: normalize_no_proxy(clean_opt(Some(&norm.no_proxy)).as_deref(), None),
            }
        }
        ProxyMode::System => {
            if let Some(url) = fallback {
                return ResolvedProxy {
                    mode: ProxyMode::System,
                    source: "fallback".into(),
                    http: None,
                    https: None,
                    all: Some(url),
                    no_proxy: normalize_no_proxy(
                        clean_opt(Some(&norm.no_proxy)).as_deref(),
                        env.no_proxy.as_deref(),
                    ),
                };
            }
            if !env.is_empty() {
                return ResolvedProxy {
                    mode: ProxyMode::System,
                    source: "env".into(),
                    http: env.http.clone(),
                    https: env.https.clone(),
                    all: env.all.clone(),
                    no_proxy: normalize_no_proxy(
                        env.no_proxy.as_deref(),
                        clean_opt(Some(&norm.no_proxy)).as_deref(),
                    ),
                };
            }
            if let Some((source, settings)) = os {
                return ResolvedProxy {
                    mode: ProxyMode::System,
                    source: (*source).into(),
                    http: settings.http.clone(),
                    https: settings.https.clone(),
                    all: settings.all.clone(),
                    no_proxy: normalize_no_proxy(
                        settings.no_proxy.as_deref(),
                        clean_opt(Some(&norm.no_proxy)).as_deref(),
                    ),
                };
            }
            ResolvedProxy {
                mode: ProxyMode::System,
                source: "none".into(),
                http: None,
                https: None,
                all: None,
                no_proxy: normalize_no_proxy(
                    env.no_proxy.as_deref(),
                    clean_opt(Some(&norm.no_proxy)).as_deref(),
                ),
            }
        }
    }
}

/// 将 [`ResolvedProxy`] 严格应用到 `reqwest::ClientBuilder`（遇到非法代理 URL 返回 [`ProxyError`]）。
///
/// 返回 `(builder, has_effective_proxy)`：调用方据此决定是否绕过直连 SSRF `PublicDns` 校验。
pub fn try_apply_proxy_to_reqwest(
    builder: reqwest::ClientBuilder,
    resolved: &ResolvedProxy,
) -> Result<(reqwest::ClientBuilder, bool), ProxyError> {
    // 总是先关闭 reqwest 隐式环境变量探测，确保 ResolvedProxy 是唯一生效真源。
    let mut builder = builder.no_proxy();
    if !resolved.has_proxy() {
        return Ok((builder, false));
    }
    let make_no_proxy = || {
        resolved
            .no_proxy
            .as_deref()
            .and_then(reqwest::NoProxy::from_string)
    };
    let mut applied = false;
    if let Some(url) = &resolved.http {
        let p = validate_proxy_url(url, ProxyKind::Http)?;
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if let Some(url) = &resolved.https {
        let p = validate_proxy_url(url, ProxyKind::Https)?;
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if let Some(url) = &resolved.all {
        let p = validate_proxy_url(url, ProxyKind::All)?;
        if resolved.http.is_none() || resolved.https.is_none() {
            builder = builder.proxy(p.no_proxy(make_no_proxy()));
            applied = true;
        }
    }
    Ok((builder, applied))
}

/// 将 [`ResolvedProxy`] 应用到 `reqwest::ClientBuilder`（遇到单条非法 URL 跳过而非失败）。
///
/// 返回 `(builder, has_effective_proxy)`。
pub fn apply_proxy_to_reqwest(
    builder: reqwest::ClientBuilder,
    resolved: &ResolvedProxy,
) -> (reqwest::ClientBuilder, bool) {
    let mut builder = builder.no_proxy();
    if !resolved.has_proxy() {
        return (builder, false);
    }
    let make_no_proxy = || {
        resolved
            .no_proxy
            .as_deref()
            .and_then(reqwest::NoProxy::from_string)
    };
    let mut applied = false;
    if let Some(url) = &resolved.http
        && let Ok(p) = reqwest::Proxy::http(url)
    {
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if let Some(url) = &resolved.https
        && let Ok(p) = reqwest::Proxy::https(url)
    {
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if (resolved.http.is_none() || resolved.https.is_none())
        && let Some(url) = &resolved.all
        && let Ok(p) = reqwest::Proxy::all(url)
    {
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    (builder, applied)
}

/// 将 [`ResolvedProxy`] 注入受控 `git` 子进程环境变量（含清理旧继承变量，防止串味）。
pub fn apply_proxy_to_git_cmd(cmd: &mut Command, resolved: &ResolvedProxy) {
    for k in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        cmd.env_remove(k);
    }
    if !resolved.has_proxy() {
        if resolved.mode != ProxyMode::System {
            cmd.env_remove("NO_PROXY");
            cmd.env_remove("no_proxy");
        }
        return;
    }
    if let Some(http) = resolved.http.as_deref().or(resolved.all.as_deref()) {
        cmd.env("HTTP_PROXY", http);
        cmd.env("http_proxy", http);
    }
    if let Some(https) = resolved.https.as_deref().or(resolved.all.as_deref()) {
        cmd.env("HTTPS_PROXY", https);
        cmd.env("https_proxy", https);
    }
    if let Some(all) = resolved.all.as_deref() {
        cmd.env("ALL_PROXY", all);
        cmd.env("all_proxy", all);
    }
    if let Some(np) = resolved.no_proxy.as_deref().filter(|s| !s.is_empty()) {
        cmd.env("NO_PROXY", np);
        cmd.env("no_proxy", np);
    } else {
        cmd.env_remove("NO_PROXY");
        cmd.env_remove("no_proxy");
    }
}

/// 兼容旧接口：当 Windows 进程未设置代理环境变量时，读取系统代理设置（WinINET 注册表）并挂载到 `reqwest::ClientBuilder`。
pub fn apply_windows_system_proxy_if_needed(
    builder: reqwest::ClientBuilder,
) -> (reqwest::ClientBuilder, bool) {
    #[cfg(not(windows))]
    {
        (builder, false)
    }
    #[cfg(windows)]
    {
        if has_env_proxy() {
            return (builder, false);
        }
        let env_no_proxy = read_env_var_pair("NO_PROXY", "no_proxy");
        let Some((source, settings)) = detect_os_system_proxy(env_no_proxy.as_deref()) else {
            return (builder, false);
        };
        let resolved = ResolvedProxy {
            mode: ProxyMode::System,
            source: source.into(),
            http: settings.http,
            https: settings.https,
            all: settings.all,
            no_proxy: settings.no_proxy,
        };
        apply_proxy_to_reqwest(builder, &resolved)
    }
}

/// 使用指定 [`NetworkConfig`] 探测目标 URL 连通性，返回状态码、延迟与针对该 URL 实际生效的脱敏代理摘要。
pub async fn test_proxy_connectivity(
    cfg: &NetworkConfig,
    test_url: &str,
) -> Result<ProxyTestResult, String> {
    test_proxy_connectivity_with_fallback(cfg, None, test_url).await
}

/// 使用指定 [`NetworkConfig`] 与可选兜底单代理地址探测目标 URL 连通性。
///
/// - 严格拒绝 HTTP `407`（代理鉴权失败）与 `5xx`（代理或目标网关故障），避免误报绿色连通；
/// - `Custom` 模式下若未配置任何代理、仅配置了与 `test_url` 协议不匹配的代理（例如仅配 `http_proxy` 却测试 `https://`），
///   或 `test_url` 命中 `no_proxy` 绕过规则，均直接返回明确错误说明，绝不静默直连误报成功；
/// - 返回的 `effective_proxy` 精确反映 `test_url` 协议实际命中的脱敏代理地址。
pub async fn test_proxy_connectivity_with_fallback(
    cfg: &NetworkConfig,
    fallback_single_url: Option<&str>,
    test_url: &str,
) -> Result<ProxyTestResult, String> {
    let trimmed = test_url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("测试地址必须以 http:// 或 https:// 开头".into());
    }
    let parsed_url =
        reqwest::Url::parse(trimmed).map_err(|e| format!("测试地址格式不合法：{e}"))?;
    if !parsed_url.host_str().is_some_and(|h| !h.is_empty()) {
        return Err("测试地址缺少有效主机名".into());
    }
    let resolved = resolve_proxy(cfg, fallback_single_url);
    if resolved.mode == ProxyMode::Custom {
        if !resolved.has_proxy() {
            return Err(
                "自定义代理模式下未填写任何代理地址，请配置 HTTP / HTTPS / 全局代理后再测试".into(),
            );
        }
        let scheme_matched = match parsed_url.scheme() {
            "https" => resolved.https.as_deref().or(resolved.all.as_deref()),
            "http" => resolved.http.as_deref().or(resolved.all.as_deref()),
            _ => None,
        };
        if scheme_matched.is_none() {
            if parsed_url.scheme() == "https" && resolved.http.is_some() {
                return Err(
                    "当前仅配置了 http_proxy，不会代理由 https:// 开头的测试地址；请补充 https_proxy / all_proxy，或改用 http:// 测试地址"
                        .into(),
                );
            }
            if parsed_url.scheme() == "http" && resolved.https.is_some() {
                return Err(
                    "当前仅配置了 https_proxy，不会代理由 http:// 开头的测试地址；请补充 http_proxy / all_proxy，或改用 https:// 测试地址"
                        .into(),
                );
            }
            return Err(format!(
                "当前自定义代理未覆盖 {}:// 协议，请补充对应代理或全局 all_proxy",
                parsed_url.scheme()
            ));
        }
        if url_bypassed_by_no_proxy(resolved.no_proxy.as_deref(), &parsed_url) {
            return Err(format!(
                "测试地址 {} 命中了 no_proxy 绕过规则，实际会直连而不经过自定义代理；请更换非绕过测试地址或调整 no_proxy",
                parsed_url.host_str().unwrap_or(trimmed)
            ));
        }
    }

    let tls =
        crate::tls::client_config(true, &[], false).map_err(|e| format!("TLS 初始化失败：{e}"))?;
    let builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .user_agent(format!("zenpie-net-test/{}", env!("CARGO_PKG_VERSION")));
    let (builder, _) = try_apply_proxy_to_reqwest(builder, &resolved).map_err(|e| e.to_string())?;
    let client = builder
        .build()
        .map_err(|e| format!("构造测试客户端失败：{e}"))?;

    let started = Instant::now();
    let resp = client
        .get(trimmed)
        .send()
        .await
        .map_err(|e| format!("连接测试地址失败：{e}"))?;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let status = resp.status().as_u16();
    if status == 407 {
        return Err("代理鉴权失败 (HTTP 407)，请检查代理用户名与密码".into());
    }
    if status >= 500 {
        return Err(format!("代理或目标服务异常 (HTTP {status})"));
    }
    Ok(ProxyTestResult {
        test_url: trimmed.to_string(),
        status,
        latency_ms,
        mode: resolved.mode,
        source: resolved.source.clone(),
        effective_proxy: resolved.effective_proxy_for_url(trimmed),
    })
}

fn url_bypassed_by_no_proxy(no_proxy: Option<&str>, url: &reqwest::Url) -> bool {
    let Some(no_proxy) = no_proxy.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(raw_host) = url.host_str() else {
        return false;
    };
    let host = raw_host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let port = url.port_or_known_default();
    let host_ipv4 = host.parse::<std::net::Ipv4Addr>().ok();
    let host_is_ip = host_ipv4.is_some() || host.parse::<std::net::Ipv6Addr>().is_ok();

    for item in no_proxy.split([',', ';']) {
        let rule = item.trim();
        if rule.is_empty() {
            continue;
        }
        if rule == "*" {
            return true;
        }
        if let Some((ip_str, prefix_str)) = rule.split_once('/')
            && let (Some(target_ip), Ok(net_ip), Ok(prefix_len)) = (
                host_ipv4,
                ip_str.trim().parse::<std::net::Ipv4Addr>(),
                prefix_str.trim().parse::<u32>(),
            )
            && prefix_len <= 32
        {
            let mask = if prefix_len == 0 {
                0
            } else {
                u32::MAX << (32 - prefix_len)
            };
            if (u32::from(target_ip) & mask) == (u32::from(net_ip) & mask) {
                return true;
            }
            continue;
        }

        let (rule_host_raw, rule_port) = split_no_proxy_host_port(rule);
        if let Some(rp) = rule_port
            && Some(rp) != port
        {
            continue;
        }
        let rule_host = rule_host_raw
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if rule_host.is_empty() {
            continue;
        }
        if let Some(suffix) = rule_host.strip_prefix('.') {
            if !suffix.is_empty() && (host == suffix || host.ends_with(&rule_host)) {
                return true;
            }
        } else if host == rule_host
            || (!host_is_ip
                && rule_host.parse::<std::net::IpAddr>().is_err()
                && host.ends_with(&format!(".{rule_host}")))
        {
            return true;
        }
    }
    false
}

fn split_no_proxy_host_port(rule: &str) -> (&str, Option<u16>) {
    if let Some(rest) = rule.strip_prefix('[')
        && let Some((inside, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (inside, port);
    }
    if rule.matches(':').count() == 1
        && let Some((h, p)) = rule.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return (h, Some(port));
    }
    (rule, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_config_load_save_roundtrip_and_0600_on_unix() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = Dirs::under(tmp.path());
        dirs.ensure().expect("ensure");

        // 不存在时默认 System
        let initial = load_network_config(&dirs).expect("default load");
        assert_eq!(initial.mode, ProxyMode::System);
        assert!(load_network_config_if_exists(&dirs).expect("opt").is_none());

        let cfg = NetworkConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some(" http://127.0.0.1:7897 ".into()),
            https_proxy: Some("http://user:secret@127.0.0.1:7897".into()),
            all_proxy: Some("   ".into()),
            no_proxy: "localhost, 127.0.0.1, .local".into(),
        };
        save_network_config(&dirs, &cfg).expect("save");
        let path = dirs.network_config_path();
        assert!(path.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = load_network_config(&dirs).expect("reload");
        assert_eq!(loaded.mode, ProxyMode::Custom);
        assert_eq!(loaded.http_proxy.as_deref(), Some("http://127.0.0.1:7897"));
        assert_eq!(
            loaded.https_proxy.as_deref(),
            Some("http://user:secret@127.0.0.1:7897")
        );
        assert_eq!(loaded.all_proxy, None);
        assert_eq!(loaded.no_proxy, "localhost, 127.0.0.1, .local");
        assert!(load_network_config_if_exists(&dirs).expect("opt").is_some());

        // 非法代理地址保存时报错拒绝
        let bad = NetworkConfig {
            mode: ProxyMode::Custom,
            all_proxy: Some("::not a url::".into()),
            ..NetworkConfig::default()
        };
        assert!(save_network_config(&dirs, &bad).is_err());
    }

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

    #[test]
    fn macos_scutil_proxy_parser_handles_http_https_socks_and_exceptions() {
        let scutil = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
    2 : localhost
    3 : 127.0.0.1
  }
  FTPPassive : 1
  HTTPEnable : 1
  HTTPPort : 7897
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7897
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7898
  SOCKSProxy : ::1
}
"#;
        let parsed = parse_macos_scutil_proxy(scutil, Some("corp.internal")).expect("parsed");
        assert_eq!(parsed.http.as_deref(), Some("http://127.0.0.1:7897"));
        assert_eq!(parsed.https.as_deref(), Some("http://127.0.0.1:7897"));
        assert_eq!(parsed.all.as_deref(), Some("socks5h://[::1]:7898"));
        let np = parsed.no_proxy.as_deref().expect("no_proxy");
        assert!(np.contains(".local"));
        assert!(np.contains("169.254.0.0/16"));
        assert!(np.contains("localhost"));
        assert!(np.contains("corp.internal"));
        assert!(reqwest::NoProxy::from_string(np).is_some());

        let disabled = r#"
<dictionary> {
  HTTPEnable : 0
  HTTPProxy : 127.0.0.1
  HTTPPort : 7897
}
"#;
        assert!(parse_macos_scutil_proxy(disabled, None).is_none());
    }

    #[test]
    fn precedence_direct_over_custom_over_system_and_no_proxy_rules() {
        let env = ProxyEndpoints {
            http: Some("http://env-proxy:8080".into()),
            https: Some("http://env-proxy:8080".into()),
            all: None,
            no_proxy: Some("env.local".into()),
        };
        let os = (
            "macos-scutil",
            ProxyEndpoints {
                http: None,
                https: None,
                all: Some("http://os-proxy:7897".into()),
                no_proxy: Some(".local".into()),
            },
        );

        // 1. Direct 压过 Custom 字段、fallback、env、OS
        let direct_cfg = NetworkConfig {
            mode: ProxyMode::Direct,
            http_proxy: Some("http://custom:8080".into()),
            https_proxy: None,
            all_proxy: Some("socks5h://127.0.0.1:1080".into()),
            no_proxy: "localhost".into(),
        };
        let r_direct =
            resolve_proxy_with_sources(&direct_cfg, Some("http://legacy:9000"), &env, Some(&os));
        assert!(r_direct.is_direct());
        assert!(!r_direct.has_proxy());
        assert_eq!(r_direct.source, "direct");

        // 2. Custom 压过 env / OS / fallback，且严格使用自定义 no_proxy
        let custom_cfg = NetworkConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some("http://custom-http:8080".into()),
            https_proxy: Some("http://user:pw@custom-https:8443".into()),
            all_proxy: None,
            no_proxy: "localhost;*.corp.local;10.*".into(),
        };
        let r_custom =
            resolve_proxy_with_sources(&custom_cfg, Some("http://legacy:9000"), &env, Some(&os));
        assert_eq!(r_custom.mode, ProxyMode::Custom);
        assert_eq!(r_custom.source, "custom");
        assert_eq!(r_custom.http.as_deref(), Some("http://custom-http:8080"));
        assert_eq!(
            r_custom.https.as_deref(),
            Some("http://user:pw@custom-https:8443")
        );
        assert_eq!(r_custom.all, None);
        assert_eq!(
            r_custom.no_proxy.as_deref(),
            Some("localhost,.corp.local,10.0.0.0/8")
        );
        let summary = r_custom.summary_redacted().expect("summary");
        assert!(!summary.contains("pw"), "密码必须脱敏：{summary}");
        assert!(summary.contains("user:***@custom-https:8443"));

        // 3. System：fallback 兼容旧 gateway.json，其次 env，其次 OS
        let sys_cfg = NetworkConfig {
            mode: ProxyMode::System,
            no_proxy: ".extra.local".into(),
            ..NetworkConfig::default()
        };
        let r_fb =
            resolve_proxy_with_sources(&sys_cfg, Some("http://legacy:9000"), &env, Some(&os));
        assert_eq!(r_fb.source, "fallback");
        assert_eq!(r_fb.all.as_deref(), Some("http://legacy:9000"));
        assert_eq!(r_fb.no_proxy.as_deref(), Some(".extra.local,env.local"));

        let r_env = resolve_proxy_with_sources(&sys_cfg, None, &env, Some(&os));
        assert_eq!(r_env.source, "env");
        assert_eq!(r_env.http.as_deref(), Some("http://env-proxy:8080"));
        assert_eq!(r_env.no_proxy.as_deref(), Some("env.local,.extra.local"));

        let empty_env = ProxyEndpoints::default();
        let r_os = resolve_proxy_with_sources(&sys_cfg, None, &empty_env, Some(&os));
        assert_eq!(r_os.source, "macos-scutil");
        assert_eq!(r_os.all.as_deref(), Some("http://os-proxy:7897"));
        assert_eq!(r_os.no_proxy.as_deref(), Some(".local,.extra.local"));

        let r_none = resolve_proxy_with_sources(&sys_cfg, None, &empty_env, None);
        assert_eq!(r_none.source, "none");
        assert!(!r_none.has_proxy());
    }

    #[test]
    fn git_cmd_proxy_env_injection_and_direct_clearing() {
        let mut cmd = Command::new("git");
        let resolved = ResolvedProxy {
            mode: ProxyMode::Custom,
            source: "custom".into(),
            http: Some("http://127.0.0.1:7897".into()),
            https: None,
            all: Some("socks5h://127.0.0.1:1080".into()),
            no_proxy: Some("localhost,127.0.0.1".into()),
        };
        apply_proxy_to_git_cmd(&mut cmd, &resolved);
        let envs: std::collections::BTreeMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|s| s.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert_eq!(
            envs.get("HTTP_PROXY").and_then(|v| v.as_deref()),
            Some("http://127.0.0.1:7897")
        );
        assert_eq!(
            envs.get("HTTPS_PROXY").and_then(|v| v.as_deref()),
            Some("socks5h://127.0.0.1:1080")
        );
        assert_eq!(
            envs.get("ALL_PROXY").and_then(|v| v.as_deref()),
            Some("socks5h://127.0.0.1:1080")
        );
        assert_eq!(
            envs.get("NO_PROXY").and_then(|v| v.as_deref()),
            Some("localhost,127.0.0.1")
        );

        let mut direct_cmd = Command::new("git");
        apply_proxy_to_git_cmd(&mut direct_cmd, &ResolvedProxy::direct());
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            assert!(
                direct_cmd.get_envs().any(|(k, v)| {
                    let matched = if cfg!(windows) {
                        k.to_string_lossy().eq_ignore_ascii_case(key)
                    } else {
                        k == key
                    };
                    matched && v.is_none()
                }),
                "Direct 模式必须显式移除 {key}"
            );
        }
    }

    #[tokio::test]
    async fn test_proxy_connectivity_against_local_http_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf).await;
            let _ = stream
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        });

        let cfg = NetworkConfig {
            mode: ProxyMode::Direct,
            ..NetworkConfig::default()
        };
        let res = test_proxy_connectivity(&cfg, &format!("http://{addr}/ping"))
            .await
            .expect("connectivity ok");
        assert_eq!(res.status, 204);
        assert_eq!(res.mode, ProxyMode::Direct);
        assert_eq!(res.source, "direct");
        assert_eq!(res.effective_proxy, None);
        server.await.expect("server");

        assert!(
            test_proxy_connectivity(&cfg, "ftp://example.com")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn test_proxy_connectivity_covers_proxy_pass_407_502_custom_mismatch_and_dead_proxy() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        async fn spawn_one_shot_http(status_line: &'static str) -> std::net::SocketAddr {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock proxy");
            let addr = listener.local_addr().expect("local addr");
            tokio::spawn(async move {
                if let Ok((mut stream, _)) = listener.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf).await;
                    let reply =
                        format!("{status_line}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    let _ = stream.write_all(reply.as_bytes()).await;
                }
            });
            addr
        }

        // 1. Custom 模式下经本地 HTTP 代理返回 200 → 成功，且 effective_proxy 精确匹配并脱敏密码
        let proxy_200 = spawn_one_shot_http("HTTP/1.1 200 OK").await;
        let ok_cfg = NetworkConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some(format!("http://alice:topsecret@{proxy_200}")),
            https_proxy: Some("http://127.0.0.1:9".into()),
            all_proxy: None,
            no_proxy: "localhost,127.0.0.1".into(),
        };
        let ok_res = test_proxy_connectivity(&ok_cfg, "http://probe.example.test/health")
            .await
            .expect("200 via mock proxy must pass");
        assert_eq!(ok_res.status, 200);
        assert_eq!(ok_res.mode, ProxyMode::Custom);
        assert_eq!(ok_res.source, "custom");
        assert_eq!(
            ok_res.effective_proxy,
            Some(format!("http://alice:***@{proxy_200}"))
        );

        // 2. HTTP 407 Proxy Authentication Required → 必须判定失败并提示鉴权错误
        let proxy_407 = spawn_one_shot_http("HTTP/1.1 407 Proxy Authentication Required").await;
        let cfg_407 = NetworkConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some(format!("http://{proxy_407}")),
            ..NetworkConfig::default()
        };
        let err_407 = test_proxy_connectivity(&cfg_407, "http://probe.example.test/auth")
            .await
            .expect_err("HTTP 407 must fail");
        assert!(err_407.contains("407"), "unexpected 407 msg: {err_407}");

        // 3. HTTP 502 Bad Gateway → 必须判定失败，不得误报绿色成功
        let proxy_502 = spawn_one_shot_http("HTTP/1.1 502 Bad Gateway").await;
        let cfg_502 = NetworkConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some(format!("http://{proxy_502}")),
            ..NetworkConfig::default()
        };
        let err_502 = test_proxy_connectivity(&cfg_502, "http://probe.example.test/badgw")
            .await
            .expect_err("HTTP 502 must fail");
        assert!(err_502.contains("502"), "unexpected 502 msg: {err_502}");

        // 4. Custom 模式下代理字段全空 → 明确报错，绝不静默直连
        let empty_custom = NetworkConfig {
            mode: ProxyMode::Custom,
            ..NetworkConfig::default()
        };
        let err_empty = test_proxy_connectivity(&empty_custom, "https://api.github.com")
            .await
            .expect_err("empty Custom must fail");
        assert!(
            err_empty.contains("未填写任何代理地址"),
            "unexpected empty msg: {err_empty}"
        );

        // 5. Custom 模式下仅配置 http_proxy 却测试 https:// → 明确说明协议不匹配并给出修复建议
        let http_only_custom = NetworkConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some(format!("http://{proxy_200}")),
            https_proxy: None,
            all_proxy: None,
            no_proxy: String::new(),
        };
        let err_scheme = test_proxy_connectivity(&http_only_custom, "https://api.github.com")
            .await
            .expect_err("http_proxy-only against https:// must fail");
        assert!(
            err_scheme.contains("http_proxy")
                && err_scheme.contains("https_proxy")
                && err_scheme.contains("all_proxy"),
            "unexpected scheme mismatch msg: {err_scheme}"
        );

        // 6. Custom 模式下测试地址命中 no_proxy 绕过规则 → 明确报错，绝不直连伪报成功
        let bypass_custom = NetworkConfig {
            mode: ProxyMode::Custom,
            http_proxy: Some(format!("http://{proxy_200}")),
            no_proxy: "localhost,127.0.0.1,.internal.test".into(),
            ..NetworkConfig::default()
        };
        let err_bypass = test_proxy_connectivity(&bypass_custom, "http://api.internal.test/ping")
            .await
            .expect_err("no_proxy bypassed target in Custom mode must fail");
        assert!(
            err_bypass.contains("no_proxy"),
            "unexpected bypass msg: {err_bypass}"
        );

        // 7. 死代理端口（connection refused） → 明确失败
        let closed_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral");
        let dead_addr = closed_listener.local_addr().expect("dead addr");
        drop(closed_listener);
        let dead_cfg = NetworkConfig {
            mode: ProxyMode::Custom,
            all_proxy: Some(format!("http://{dead_addr}")),
            ..NetworkConfig::default()
        };
        let err_dead = test_proxy_connectivity(&dead_cfg, "http://probe.example.test/dead")
            .await
            .expect_err("dead proxy must fail");
        assert!(
            err_dead.contains("连接测试地址失败"),
            "unexpected dead proxy msg: {err_dead}"
        );

        // 8. System 模式带 fallback_single_url → 生效并精确返回脱敏 fallback 代理
        let fallback_proxy = spawn_one_shot_http("HTTP/1.1 200 OK").await;
        let sys_cfg = NetworkConfig {
            mode: ProxyMode::System,
            ..NetworkConfig::default()
        };
        let fb_res = test_proxy_connectivity_with_fallback(
            &sys_cfg,
            Some(&format!("http://bob:pw123@{fallback_proxy}")),
            "http://probe.example.test/fb",
        )
        .await
        .expect("fallback proxy pass");
        assert_eq!(fb_res.status, 200);
        assert_eq!(fb_res.source, "fallback");
        assert_eq!(
            fb_res.effective_proxy,
            Some(format!("http://bob:***@{fallback_proxy}"))
        );
    }
}
