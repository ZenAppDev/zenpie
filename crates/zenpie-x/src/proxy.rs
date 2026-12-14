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

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::dirs::Dirs;
use detect::{
    ProxyEndpoints, detect_os_system_proxy, read_env_proxy_settings, url_bypassed_by_no_proxy,
};

pub use client::{
    apply_proxy_to_reqwest, test_proxy_connectivity, test_proxy_connectivity_with_fallback,
    test_proxy_target_connectivity, try_apply_proxy_to_reqwest,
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
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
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

/// 命名代理网关条目（支持 `http://`、`https://`、`socks5://`、`socks5h://` 及可选 `user:pass@` 认证）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProxyProfile {
    /// 稳定标识（仅允许 ASCII 字母、数字、`.`、`_`、`-`，如 `"corp"`、`"us-edge"`）。
    pub id: String,
    /// 人类可读展示名（如 `"公司代理网关"`、`"海外加速代理"`）。
    #[serde(default)]
    pub name: String,
    /// 代理地址（如 `http://127.0.0.1:7897` 或 `socks5h://user:pass@10.0.0.2:1080`）。
    pub url: String,
    /// 可选条目级绕过规则（与全局 `no_proxy` 合并生效）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<String>,
}

impl ProxyProfile {
    /// 规范化字段空白。
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            id: self.id.trim().to_string(),
            name: self.name.trim().to_string(),
            url: self.url.trim().to_string(),
            no_proxy: clean_opt(self.no_proxy.as_deref()),
        }
    }
}

/// 代理路由目标：继承上级、强制直连、跟随系统代理，或指向命名代理条目。
///
/// 序列化为紧凑字符串：`"inherit"` / `"direct"` / `"system"` / `"profile:<id>"`，
/// 便于在 `network.toml` 与管理面 JSON 中保持可读与稳定。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ProxyTarget {
    /// 继承上一级策略（在作用域/精细路由中回退到 `default_target`；在顶层回退到 `mode`）。
    #[default]
    Inherit,
    /// 强制直连（绕过环境变量与 OS 系统代理）。
    Direct,
    /// 跟随环境变量与 OS 系统代理。
    System,
    /// 使用 `NetworkConfig.proxies` 中对应 `id` 的代理网关。
    Profile(String),
}

impl ProxyTarget {
    /// 是否为 `Inherit`。
    #[must_use]
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }

    /// 规范化 `Profile` 标识空白；空 ID 归约为 `Inherit`。
    #[must_use]
    pub fn normalized(&self) -> Self {
        match self {
            Self::Inherit => Self::Inherit,
            Self::Direct => Self::Direct,
            Self::System => Self::System,
            Self::Profile(id) => {
                let trimmed = id.trim();
                if trimmed.is_empty() {
                    Self::Inherit
                } else {
                    Self::Profile(trimmed.to_string())
                }
            }
        }
    }

    /// 转换为持久化/传输用的字符串表达。
    #[must_use]
    pub fn to_wire_string(&self) -> String {
        match self {
            Self::Inherit => "inherit".to_string(),
            Self::Direct => "direct".to_string(),
            Self::System => "system".to_string(),
            Self::Profile(id) => format!("profile:{id}"),
        }
    }
}

impl fmt::Display for ProxyTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_wire_string())
    }
}

impl FromStr for ProxyTarget {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") {
            return Ok(Self::Inherit);
        }
        if trimmed.eq_ignore_ascii_case("direct") {
            return Ok(Self::Direct);
        }
        if trimmed.eq_ignore_ascii_case("system") {
            return Ok(Self::System);
        }
        if let Some((prefix, rest)) = trimmed.split_once(':')
            && prefix.eq_ignore_ascii_case("profile")
        {
            let id = rest.trim();
            if id.is_empty() {
                return Err("proxy target `profile:` missing profile id".to_string());
            }
            return Ok(Self::Profile(id.to_string()));
        }
        Err(format!(
            "unsupported proxy target `{trimmed}` (expected inherit|direct|system|profile:<id>)"
        ))
    }
}

impl Serialize for ProxyTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_wire_string())
    }
}

impl<'de> Deserialize<'de> for ProxyTarget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

/// 按子系统划分的代理路由策略（缺省为 `Inherit`，跟随 `NetworkConfig.default_target`）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkScopeRoutes {
    /// 单二进制 OTA 更新检查与归档下载（`zenpie-x::ota`）。
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub ota_update: ProxyTarget,
    /// 跨设备同步插件出站（`tools-git-sync` / `remote-sync`）。
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub git_sync: ProxyTarget,
    /// 插件索引同步、市场目录发现与插件包下载。
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub plugin_registry: ProxyTarget,
    /// MCP 服务、Skills、Tools 与 Observer 插件出站。
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub mcp_and_tools: ProxyTarget,
}

impl NetworkScopeRoutes {
    /// 全部作用域均为 `Inherit` 时返回 `true`（用于精简 `network.toml` 序列化）。
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.ota_update.is_inherit()
            && self.git_sync.is_inherit()
            && self.plugin_registry.is_inherit()
            && self.mcp_and_tools.is_inherit()
    }

    /// 规范化所有作用域目标。
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            ota_update: self.ota_update.normalized(),
            git_sync: self.git_sync.normalized(),
            plugin_registry: self.plugin_registry.normalized(),
            mcp_and_tools: self.mcp_and_tools.normalized(),
        }
    }
}

/// 出站请求所属的代理路由作用域（供宿主与网关解析对应代理网关）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyScope<'a> {
    /// 未细分的默认出站请求。
    Default,
    /// OTA 更新检查与安装包下载。
    OtaUpdate,
    /// 跨设备配置同步（`remote-sync` / `tools-git-sync`）。
    GitSync {
        /// 触发同步的插件 ID（可选）。
        plugin_id: Option<&'a str>,
    },
    /// 插件注册表、索引发现与插件包下载。
    PluginRegistry,
    /// MCP / Skills / Tools / Observer 出站。
    McpAndTools {
        /// 发起调用的插件 ID（可选）。
        plugin_id: Option<&'a str>,
    },
    /// 模型供应商推理、模型拉取、配额与 OAuth 出站。
    Inference {
        /// 逻辑 Agent 标识（可选，优先级最高）。
        agent_id: Option<&'a str>,
        /// 供应商插件 ID（如 `"provider-std"`）。
        plugin_id: &'a str,
        /// 具体供应商 ID（如 `"openai"`）。
        provider_id: Option<&'a str>,
    },
}

/// 单机网络与代理配置（`~/.zenpie/config/network.toml`，仅本机有效，严禁跨设备同步）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// 兼容旧版代理模式：`system` / `custom` / `direct`（当 `default_target == Inherit` 时生效）。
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
    /// 默认出站目标（`Inherit` 时回退到 `mode`；支持 `Direct` / `System` / `Profile(id)`）。
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub default_target: ProxyTarget,
    /// 命名代理网关列表（支持公司内网网关、海外代理等多条并存）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxies: Vec<ProxyProfile>,
    /// 按子系统划分的作用域路由（OTA / GitSync / PluginRegistry / McpAndTools）。
    #[serde(default, skip_serializing_if = "NetworkScopeRoutes::is_default")]
    pub scopes: NetworkScopeRoutes,
    /// 按供应商覆盖的代理目标（键为 `"plugin_id/provider_id"` 或 `"plugin_id"`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_routes: BTreeMap<String, ProxyTarget>,
    /// 按逻辑 Agent 覆盖的代理目标（键为 `"agent_id"`，推理时优先级高于 `provider_routes`）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_routes: BTreeMap<String, ProxyTarget>,
    /// 按插件 ID 覆盖的代理目标（用于 MCP / Tools / Skills / Observer / GitSync 插件细粒度分流）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_routes: BTreeMap<String, ProxyTarget>,
}

fn clean_route_map(raw: &BTreeMap<String, ProxyTarget>) -> BTreeMap<String, ProxyTarget> {
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let key = k.trim();
        let target = v.normalized();
        if !key.is_empty() && !target.is_inherit() {
            out.insert(key.to_string(), target);
        }
    }
    out
}

fn is_valid_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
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
            default_target: self.default_target.normalized(),
            proxies: self.proxies.iter().map(ProxyProfile::normalized).collect(),
            scopes: self.scopes.normalized(),
            provider_routes: clean_route_map(&self.provider_routes),
            agent_routes: clean_route_map(&self.agent_routes),
            plugin_routes: clean_route_map(&self.plugin_routes),
        }
    }

    /// 按 ID 查找命名代理配置。
    #[must_use]
    pub fn find_profile(&self, id: &str) -> Option<&ProxyProfile> {
        let want = id.trim();
        self.proxies.iter().find(|p| p.id.trim() == want)
    }

    /// 校验配置中已填写的非空代理地址、命名代理条目与所有 `Profile(id)` 引用是否合法。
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
        let mut seen_ids = BTreeSet::new();
        for profile in &norm.proxies {
            if !is_valid_profile_id(&profile.id) {
                return Err(ProxyError {
                    url: profile.id.clone(),
                    reason: "代理条目 id 必须为 1..=64 位 ASCII 字母/数字/./_/-".to_string(),
                });
            }
            if !seen_ids.insert(profile.id.clone()) {
                return Err(ProxyError {
                    url: profile.id.clone(),
                    reason: "代理条目 id 重复".to_string(),
                });
            }
            if profile.url.is_empty() {
                return Err(ProxyError {
                    url: profile.id.clone(),
                    reason: "代理条目 url 不能为空".to_string(),
                });
            }
            validate_proxy_url(&profile.url, ProxyKind::All)?;
        }
        let check_ref = |target: &ProxyTarget| -> Result<(), ProxyError> {
            if let ProxyTarget::Profile(id) = target
                && !seen_ids.contains(id)
            {
                return Err(ProxyError {
                    url: format!("profile:{id}"),
                    reason: format!("引用的代理条目 `{id}` 不存在"),
                });
            }
            Ok(())
        };
        check_ref(&norm.default_target)?;
        check_ref(&norm.scopes.ota_update)?;
        check_ref(&norm.scopes.git_sync)?;
        check_ref(&norm.scopes.plugin_registry)?;
        check_ref(&norm.scopes.mcp_and_tools)?;
        for target in norm
            .provider_routes
            .values()
            .chain(norm.agent_routes.values())
            .chain(norm.plugin_routes.values())
        {
            check_ref(target)?;
        }
        Ok(())
    }

    /// 按优先级计算指定作用域应命中的 [`ProxyTarget`]（未匹配时返回 `default_target`）。
    #[must_use]
    pub fn select_target(&self, scope: ProxyScope<'_>) -> ProxyTarget {
        let pick = |map: &BTreeMap<String, ProxyTarget>, key: &str| -> Option<ProxyTarget> {
            let trimmed = key.trim();
            if trimmed.is_empty() {
                return None;
            }
            map.get(trimmed)
                .map(ProxyTarget::normalized)
                .filter(|t| !t.is_inherit())
        };
        match scope {
            ProxyScope::Default => self.default_target.normalized(),
            ProxyScope::OtaUpdate => {
                let t = self.scopes.ota_update.normalized();
                if t.is_inherit() {
                    self.default_target.normalized()
                } else {
                    t
                }
            }
            ProxyScope::GitSync { plugin_id } => {
                if let Some(pid) = plugin_id
                    && let Some(t) = pick(&self.plugin_routes, pid)
                {
                    return t;
                }
                let t = self.scopes.git_sync.normalized();
                if t.is_inherit() {
                    self.default_target.normalized()
                } else {
                    t
                }
            }
            ProxyScope::PluginRegistry => {
                let t = self.scopes.plugin_registry.normalized();
                if t.is_inherit() {
                    self.default_target.normalized()
                } else {
                    t
                }
            }
            ProxyScope::McpAndTools { plugin_id } => {
                if let Some(pid) = plugin_id
                    && let Some(t) = pick(&self.plugin_routes, pid)
                {
                    return t;
                }
                let t = self.scopes.mcp_and_tools.normalized();
                if t.is_inherit() {
                    self.default_target.normalized()
                } else {
                    t
                }
            }
            ProxyScope::Inference {
                agent_id,
                plugin_id,
                provider_id,
            } => {
                if let Some(aid) = agent_id
                    && let Some(t) = pick(&self.agent_routes, aid)
                {
                    return t;
                }
                if let Some(prov) = provider_id.map(str::trim).filter(|s| !s.is_empty()) {
                    let composite = format!("{}/{prov}", plugin_id.trim());
                    if let Some(t) = pick(&self.provider_routes, &composite) {
                        return t;
                    }
                }
                if let Some(t) = pick(&self.provider_routes, plugin_id) {
                    return t;
                }
                if let Some(prov) = provider_id
                    && let Some(t) = pick(&self.provider_routes, prov)
                {
                    return t;
                }
                self.default_target.normalized()
            }
        }
    }

    /// 解析指定 [`ProxyTarget`] 为最终生效的 [`ResolvedProxy`]。
    #[must_use]
    pub fn resolve_target(&self, target: &ProxyTarget) -> ResolvedProxy {
        resolve_target_live(self, target, None)
    }

    /// 按作用域优先级解析最终生效的 [`ResolvedProxy`]。
    #[must_use]
    pub fn resolve_for_scope(&self, scope: ProxyScope<'_>) -> ResolvedProxy {
        let target = self.select_target(scope);
        resolve_target_live(self, &target, None)
    }
}

/// 解析后的最终生效代理配置（已按优先级收敛并规范化 `no_proxy`）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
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

/// 按统一优先级解析默认代理：
/// 1. 若 `default_target` 非 `Inherit`，优先按 `default_target` 解析（`Direct` / `System` / `Profile(id)`）；
/// 2. 否则按兼容 `mode` 解析：
///    - `ProxyMode::Direct`：强制直连，忽略自定义字段、`fallback_single_url`、环境变量与系统代理；
///    - `ProxyMode::Custom`：使用 `http_proxy` / `https_proxy` / `all_proxy`（三者皆空时回退 `fallback_single_url`）；
///    - `ProxyMode::System`：优先兼容旧 `fallback_single_url`，其次环境变量，其次 OS 系统代理（Windows WinINET / macOS `scutil`）。
#[must_use]
pub fn resolve_proxy(cfg: &NetworkConfig, fallback_single_url: Option<&str>) -> ResolvedProxy {
    resolve_target_live(cfg, &ProxyTarget::Inherit, fallback_single_url)
}

fn target_needs_system_probe(norm: &NetworkConfig, target: &ProxyTarget) -> bool {
    match target {
        ProxyTarget::System => true,
        ProxyTarget::Direct => false,
        ProxyTarget::Profile(id) => {
            norm.find_profile(id).is_none() && norm.mode == ProxyMode::System
        }
        ProxyTarget::Inherit => match &norm.default_target {
            ProxyTarget::System => true,
            ProxyTarget::Direct => false,
            ProxyTarget::Profile(id) => {
                norm.find_profile(id).is_none() && norm.mode == ProxyMode::System
            }
            ProxyTarget::Inherit => norm.mode == ProxyMode::System,
        },
    }
}

fn resolve_target_live(
    cfg: &NetworkConfig,
    target: &ProxyTarget,
    fallback_single_url: Option<&str>,
) -> ResolvedProxy {
    let norm = cfg.normalized();
    let target = target.normalized();
    let env = read_env_proxy_settings();
    let os = if target_needs_system_probe(&norm, &target)
        && clean_opt(fallback_single_url).is_none()
        && env.is_empty()
    {
        detect_os_system_proxy(env.no_proxy.as_deref())
    } else {
        None
    };
    resolve_target_with_sources(&norm, &target, fallback_single_url, &env, os.as_ref())
}

#[cfg(test)]
fn resolve_proxy_with_sources(
    cfg: &NetworkConfig,
    fallback_single_url: Option<&str>,
    env: &ProxyEndpoints,
    os: Option<&(&'static str, ProxyEndpoints)>,
) -> ResolvedProxy {
    let norm = cfg.normalized();
    resolve_target_with_sources(&norm, &ProxyTarget::Inherit, fallback_single_url, env, os)
}

fn resolve_target_with_sources(
    norm: &NetworkConfig,
    target: &ProxyTarget,
    fallback_single_url: Option<&str>,
    env: &ProxyEndpoints,
    os: Option<&(&'static str, ProxyEndpoints)>,
) -> ResolvedProxy {
    let effective = if target.is_inherit() {
        &norm.default_target
    } else {
        target
    };
    match effective {
        ProxyTarget::Direct => ResolvedProxy::direct(),
        ProxyTarget::System => resolve_system_mode(norm, fallback_single_url, env, os),
        ProxyTarget::Profile(id) => {
            if let Some(profile) = norm.find_profile(id) {
                ResolvedProxy {
                    mode: ProxyMode::Custom,
                    source: format!("profile:{}", profile.id),
                    http: None,
                    https: None,
                    all: Some(profile.url.clone()),
                    no_proxy: normalize_no_proxy(
                        profile.no_proxy.as_deref(),
                        clean_opt(Some(&norm.no_proxy)).as_deref(),
                    ),
                }
            } else {
                resolve_legacy_mode_with_sources(norm, fallback_single_url, env, os)
            }
        }
        ProxyTarget::Inherit => {
            resolve_legacy_mode_with_sources(norm, fallback_single_url, env, os)
        }
    }
}

fn resolve_legacy_mode_with_sources(
    norm: &NetworkConfig,
    fallback_single_url: Option<&str>,
    env: &ProxyEndpoints,
    os: Option<&(&'static str, ProxyEndpoints)>,
) -> ResolvedProxy {
    let fallback = clean_opt(fallback_single_url);
    match norm.mode {
        ProxyMode::Direct => ResolvedProxy::direct(),
        ProxyMode::Custom => {
            let has_custom =
                norm.http_proxy.is_some() || norm.https_proxy.is_some() || norm.all_proxy.is_some();
            let (all, source) = if has_custom {
                (norm.all_proxy.clone(), "custom")
            } else if fallback.is_some() {
                (fallback, "fallback")
            } else {
                (None, "custom")
            };
            ResolvedProxy {
                mode: ProxyMode::Custom,
                source: source.into(),
                http: norm.http_proxy.clone(),
                https: norm.https_proxy.clone(),
                all,
                no_proxy: normalize_no_proxy(clean_opt(Some(&norm.no_proxy)).as_deref(), None),
            }
        }
        ProxyMode::System => resolve_system_mode(norm, fallback_single_url, env, os),
    }
}

fn resolve_system_mode(
    norm: &NetworkConfig,
    fallback_single_url: Option<&str>,
    env: &ProxyEndpoints,
    os: Option<&(&'static str, ProxyEndpoints)>,
) -> ResolvedProxy {
    let fallback = clean_opt(fallback_single_url);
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
