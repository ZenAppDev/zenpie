//! 跨平台统一本机代理配置与系统代理探测（零 C 依赖、零 `unsafe`）。
//!
//! 本仓库禁用 `reqwest` 默认的 `system-proxy` 特性以严格控制依赖树（ADR-0021，取代原 ADR-0012）。
//! 本模块维护单机真源 `~/.zenpie/config/network.toml`（严禁跨设备同步），并统一供：
//! - 网关与插件出站（`zenpie_core::net`）；
//! - 单二进制 OTA 与本地 Skills 自发现（[`crate::ota`]）；
//! - 跨设备同步（由同步插件经宿主 HTTPS 出站，不再调用系统 `git`，见 ADR-0025）；
//! - 桌面端设置页网络配置与连通性测试。
//!
//! 系统代理探测支持：
//! - 标准环境变量：`HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`（含小写变体）；
//! - Windows：WinINET 注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`；
//! - macOS：`scutil --proxy`（纯 Rust 子进程解析，零 C 依赖）。

mod client;
mod detect;
#[cfg(test)]
mod tests;

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dirs::Dirs;
use detect::{
    ProxyEndpoints, detect_os_system_proxy, read_env_proxy_settings, url_bypassed_by_no_proxy,
};

pub use client::{
    apply_proxy_to_git_cmd, apply_proxy_to_reqwest, apply_windows_system_proxy_if_needed,
    test_proxy_connectivity, test_proxy_connectivity_with_fallback, try_apply_proxy_to_reqwest,
};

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
pub(crate) enum ProxyKind {
    Http,
    Https,
    All,
}

pub(crate) fn validate_proxy_url(url: &str, kind: ProxyKind) -> Result<reqwest::Proxy, ProxyError> {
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

pub(crate) fn clean_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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
            detect::push_no_proxy_token(item, &mut push_unique);
        }
    }
    (!rules.is_empty()).then(|| rules.join(","))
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
