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
    test_proxy_connectivity, test_proxy_connectivity_with_fallback, test_proxy_target_connectivity,
    try_apply_proxy_to_reqwest,
};

pub const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1,::1,.local";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("代理地址 `{url}` 不合法：{reason}")]
pub struct ProxyError {
    pub url: String,
    pub reason: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    System,
    Custom,
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProxyProfile {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<String>,
}

impl ProxyProfile {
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ProxyTarget {
    #[default]
    Inherit,
    Direct,
    System,
    Profile(String),
}

impl ProxyTarget {
    #[must_use]
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }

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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NetworkScopeRoutes {
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub ota_update: ProxyTarget,
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub git_sync: ProxyTarget,
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub plugin_registry: ProxyTarget,
    #[serde(default, skip_serializing_if = "ProxyTarget::is_inherit")]
    pub mcp_and_tools: ProxyTarget,
}

impl NetworkScopeRoutes {
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.ota_update.is_inherit()
            && self.git_sync.is_inherit()
            && self.plugin_registry.is_inherit()
            && self.mcp_and_tools.is_inherit()
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyScope<'a> {
    Default,
    OtaUpdate,
    GitSync {
        plugin_id: Option<&'a str>,
    },
    PluginRegistry,
    McpAndTools {
        plugin_id: Option<&'a str>,
    },
    Inference {
        agent_id: Option<&'a str>,
        plugin_id: &'a str,
        provider_id: Option<&'a str>,
    },
}

fn default_system_target() -> ProxyTarget {
    ProxyTarget::System
}

fn default_no_proxy() -> String {
    DEFAULT_NO_PROXY.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkConfig {
    #[serde(default = "default_system_target")]
    pub default_target: ProxyTarget,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxies: Vec<ProxyProfile>,
    #[serde(default = "default_no_proxy")]
    pub no_proxy: String,
    #[serde(default, skip_serializing_if = "NetworkScopeRoutes::is_default")]
    pub scopes: NetworkScopeRoutes,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_routes: BTreeMap<String, ProxyTarget>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_routes: BTreeMap<String, ProxyTarget>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_routes: BTreeMap<String, ProxyTarget>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            default_target: ProxyTarget::System,
            proxies: Vec::new(),
            no_proxy: default_no_proxy(),
            scopes: NetworkScopeRoutes::default(),
            provider_routes: BTreeMap::new(),
            agent_routes: BTreeMap::new(),
            plugin_routes: BTreeMap::new(),
        }
    }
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
    #[must_use]
    pub fn normalized(&self) -> Self {
        let default_target = match self.default_target.normalized() {
            ProxyTarget::Inherit => ProxyTarget::System,
            other => other,
        };
        Self {
            default_target,
            proxies: self.proxies.iter().map(ProxyProfile::normalized).collect(),
            no_proxy: self.no_proxy.trim().to_string(),
            scopes: self.scopes.normalized(),
            provider_routes: clean_route_map(&self.provider_routes),
            agent_routes: clean_route_map(&self.agent_routes),
            plugin_routes: clean_route_map(&self.plugin_routes),
        }
    }

    #[must_use]
    pub fn find_profile(&self, id: &str) -> Option<&ProxyProfile> {
        let want = id.trim();
        self.proxies.iter().find(|p| p.id.trim() == want)
    }

    pub fn validate(&self) -> Result<(), ProxyError> {
        let norm = self.normalized();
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

    #[must_use]
    pub fn resolve_target(&self, target: &ProxyTarget) -> ResolvedProxy {
        resolve_target_live(self, target, None)
    }

    #[must_use]
    pub fn resolve_for_scope(&self, scope: ProxyScope<'_>) -> ResolvedProxy {
        let target = self.select_target(scope);
        resolve_target_live(self, &target, None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct ResolvedProxy {
    pub mode: ProxyMode,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_proxy: Option<String>,
}

impl ResolvedProxy {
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

    #[must_use]
    pub fn is_direct(&self) -> bool {
        self.mode == ProxyMode::Direct
    }

    #[must_use]
    pub fn has_proxy(&self) -> bool {
        !self.is_direct() && (self.http.is_some() || self.https.is_some() || self.all.is_some())
    }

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyTestResult {
    pub test_url: String,
    pub status: u16,
    pub latency_ms: u64,
    pub mode: ProxyMode,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_proxy: Option<String>,
}

pub fn load_network_config(dirs: &Dirs) -> io::Result<NetworkConfig> {
    load_network_config_from_path(&dirs.network_config_path())
}

pub fn load_network_config_if_exists(dirs: &Dirs) -> io::Result<Option<NetworkConfig>> {
    let path = dirs.network_config_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => parse_network_toml(&path, &text).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn load_network_config_from_path(path: &Path) -> io::Result<NetworkConfig> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_network_toml(path, &text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(NetworkConfig::default()),
        Err(e) => Err(e),
    }
}

#[must_use]
pub fn load_default_network_config() -> NetworkConfig {
    Dirs::resolve(None)
        .ok()
        .and_then(|dirs| load_network_config(&dirs).ok())
        .unwrap_or_default()
}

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

#[must_use]
pub fn resolve_proxy(cfg: &NetworkConfig, fallback_single_url: Option<&str>) -> ResolvedProxy {
    resolve_target_live(cfg, &ProxyTarget::Inherit, fallback_single_url)
}

fn target_needs_system_probe(norm: &NetworkConfig, target: &ProxyTarget) -> bool {
    let effective = if target.is_inherit() {
        &norm.default_target
    } else {
        target
    };
    match effective {
        ProxyTarget::System | ProxyTarget::Inherit => true,
        ProxyTarget::Direct => false,
        ProxyTarget::Profile(id) => norm.find_profile(id).is_none(),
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
        ProxyTarget::System | ProxyTarget::Inherit => {
            resolve_system_mode(norm, fallback_single_url, env, os)
        }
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
                resolve_system_mode(norm, fallback_single_url, env, os)
            }
        }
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
