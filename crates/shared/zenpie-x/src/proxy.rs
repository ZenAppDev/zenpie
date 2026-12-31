#[cfg(feature = "http-client")]
mod client;
mod detect;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::dirs::Dirs;
use detect::{detect_os_system_proxy, read_env_proxy_settings, url_bypassed_by_no_proxy};

#[cfg(feature = "http-client")]
pub use client::{
    test_proxy_connectivity_with_fallback, test_proxy_target_connectivity, try_apply_proxy_to_http,
};

pub const DEFAULT_NO_PROXY: &str = "localhost,127.0.0.1,::1,.local";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyError {
    pub url: String,
    pub reason: String,
}

impl fmt::Display for ProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "代理地址 `{}` 不合法：{}", self.url, self.reason)
    }
}

impl std::error::Error for ProxyError {}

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

impl Serialize for ProxyTarget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::json::display_from_str::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for ProxyTarget {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::json::display_from_str::deserialize(deserializer)
    }
}

impl ProxyTarget {
    #[must_use]
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }

    #[must_use]
    pub fn normalized(&self) -> Self {
        match self {
            Self::Profile(id) => {
                let t = id.trim();
                if t.is_empty() {
                    Self::Inherit
                } else {
                    Self::Profile(t.to_string())
                }
            }
            other => other.clone(),
        }
    }

    #[must_use]
    pub fn to_wire_string(&self) -> String {
        match self {
            Self::Inherit => "inherit".into(),
            Self::Direct => "direct".into(),
            Self::System => "system".into(),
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
            Ok(Self::Inherit)
        } else if trimmed.eq_ignore_ascii_case("direct") {
            Ok(Self::Direct)
        } else if trimmed.eq_ignore_ascii_case("system") {
            Ok(Self::System)
        } else if let Some((prefix, rest)) = trimmed.split_once(':')
            && prefix.eq_ignore_ascii_case("profile")
        {
            let id = rest.trim();
            if id.is_empty() {
                Err("proxy target `profile:` missing profile id".into())
            } else {
                Ok(Self::Profile(id.to_string()))
            }
        } else {
            Err(format!(
                "unsupported proxy target `{trimmed}` (expected inherit|direct|system|profile:<id>)"
            ))
        }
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
        [
            &self.ota_update,
            &self.git_sync,
            &self.plugin_registry,
            &self.mcp_and_tools,
        ]
        .into_iter()
        .all(ProxyTarget::is_inherit)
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
    raw.iter()
        .filter_map(|(k, v)| {
            let (key, target) = (k.trim(), v.normalized());
            (!key.is_empty() && !target.is_inherit()).then(|| (key.to_string(), target))
        })
        .collect()
}

fn is_valid_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn pick_route(map: &BTreeMap<String, ProxyTarget>, key: &str) -> Option<ProxyTarget> {
    let trimmed = key.trim();
    (!trimmed.is_empty())
        .then(|| map.get(trimmed).map(ProxyTarget::normalized))
        .flatten()
        .filter(|t| !t.is_inherit())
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
            let bad = |reason: &str| ProxyError {
                url: profile.id.clone(),
                reason: reason.into(),
            };
            if !is_valid_profile_id(&profile.id) {
                return Err(bad("代理条目 id 必须为 1..=64 位 ASCII 字母/数字/./_/-"));
            }
            if !seen_ids.insert(profile.id.clone()) {
                return Err(bad("代理条目 id 重复"));
            }
            if profile.url.is_empty() {
                return Err(bad("代理条目 url 不能为空"));
            }
            validate_proxy_url(&profile.url, ProxyKind::All)?;
        }
        let all_refs = [
            &norm.default_target,
            &norm.scopes.ota_update,
            &norm.scopes.git_sync,
            &norm.scopes.plugin_registry,
            &norm.scopes.mcp_and_tools,
        ]
        .into_iter()
        .chain(norm.provider_routes.values())
        .chain(norm.agent_routes.values())
        .chain(norm.plugin_routes.values());
        for target in all_refs {
            if let ProxyTarget::Profile(id) = target
                && !seen_ids.contains(id)
            {
                return Err(ProxyError {
                    url: format!("profile:{id}"),
                    reason: format!("引用的代理条目 `{id}` 不存在"),
                });
            }
        }
        Ok(())
    }

    fn scope_or_default(&self, scoped: &ProxyTarget) -> ProxyTarget {
        let t = scoped.normalized();
        if t.is_inherit() {
            self.default_target.normalized()
        } else {
            t
        }
    }

    #[must_use]
    pub fn select_target(&self, scope: ProxyScope<'_>) -> ProxyTarget {
        match scope {
            ProxyScope::Default => self.default_target.normalized(),
            ProxyScope::OtaUpdate => self.scope_or_default(&self.scopes.ota_update),
            ProxyScope::PluginRegistry => self.scope_or_default(&self.scopes.plugin_registry),
            ProxyScope::GitSync { plugin_id } => plugin_id
                .and_then(|pid| pick_route(&self.plugin_routes, pid))
                .unwrap_or_else(|| self.scope_or_default(&self.scopes.git_sync)),
            ProxyScope::McpAndTools { plugin_id } => plugin_id
                .and_then(|pid| pick_route(&self.plugin_routes, pid))
                .unwrap_or_else(|| self.scope_or_default(&self.scopes.mcp_and_tools)),
            ProxyScope::Inference {
                agent_id,
                plugin_id,
                provider_id,
            } => {
                let prov = provider_id.map(str::trim).filter(|s| !s.is_empty());
                agent_id
                    .and_then(|aid| pick_route(&self.agent_routes, aid))
                    .or_else(|| {
                        prov.and_then(|p| {
                            pick_route(&self.provider_routes, &format!("{}/{p}", plugin_id.trim()))
                        })
                    })
                    .or_else(|| pick_route(&self.provider_routes, plugin_id))
                    .or_else(|| prov.and_then(|p| pick_route(&self.provider_routes, p)))
                    .unwrap_or_else(|| self.default_target.normalized())
            }
        }
    }

    #[must_use]
    pub fn resolve_target(&self, target: &ProxyTarget) -> ResolvedProxy {
        resolve_target_live(self, target, None)
    }

    #[must_use]
    pub fn resolve_for_scope(&self, scope: ProxyScope<'_>) -> ResolvedProxy {
        resolve_target_live(self, &self.select_target(scope), None)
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
            ..Self::default()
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
        let parts: Vec<String> = [
            ("http", &self.http),
            ("https", &self.https),
            ("all", &self.all),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.as_deref().map(|u| format!("{k}={}", redact_proxy_url(u))))
        .collect();
        Some(parts.join("; "))
    }

    pub(crate) fn raw_proxy_for_url(&self, target_url: &str) -> Option<&str> {
        if !self.has_proxy() {
            return None;
        }
        let parsed = crate::url::Url::parse(target_url.trim()).ok()?;
        if url_bypassed_by_no_proxy(self.no_proxy.as_deref(), &parsed) {
            return None;
        }
        match parsed.scheme() {
            "http" => self.http.as_deref().or(self.all.as_deref()),
            "https" => self.https.as_deref().or(self.all.as_deref()),
            _ => None,
        }
    }

    #[must_use]
    pub fn effective_proxy_for_url(&self, target_url: &str) -> Option<String> {
        self.raw_proxy_for_url(target_url).map(redact_proxy_url)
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

fn read_network_config_opt(path: &Path) -> io::Result<Option<NetworkConfig>> {
    match std::fs::read_to_string(path) {
        Ok(text) => crate::toml_codec::from_str::<NetworkConfig>(&text)
            .map(|p| Some(p.normalized()))
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("解析 {} 失败：{e}", path.display()),
                )
            }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn load_network_config(dirs: &Dirs) -> io::Result<NetworkConfig> {
    load_network_config_from_path(&dirs.network_config_path())
}

pub fn load_network_config_if_exists(dirs: &Dirs) -> io::Result<Option<NetworkConfig>> {
    read_network_config_opt(&dirs.network_config_path())
}

pub fn load_network_config_from_path(path: &Path) -> io::Result<NetworkConfig> {
    Ok(read_network_config_opt(path)?.unwrap_or_default())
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
    let text = crate::toml_codec::to_string_pretty(&normalized).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("序列化 network.toml 失败：{e}"),
        )
    })?;
    crate::atomic_write_restricted(&dirs.network_config_path(), text.as_bytes())
}

#[must_use]
pub fn redact_proxy_url(raw: &str) -> String {
    let Some((scheme, rest)) = raw.split_once("://") else {
        return raw.to_string();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return raw.to_string();
    };
    let masked = userinfo
        .split_once(':')
        .map_or_else(|| "***".into(), |(u, _)| format!("{u}:***"));
    format!("{scheme}://{masked}@{host}{tail}")
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ProxyKind {
    Http,
    Https,
    All,
}

pub(crate) fn validate_proxy_url(url: &str, _kind: ProxyKind) -> Result<(), ProxyError> {
    let parsed = crate::url::Url::parse(url.trim()).map_err(|e| ProxyError {
        url: redact_proxy_url(url),
        reason: e.to_string(),
    })?;
    if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
        return Err(ProxyError {
            url: redact_proxy_url(url),
            reason: format!("unsupported proxy scheme `{}`", parsed.scheme()),
        });
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(ProxyError {
            url: redact_proxy_url(url),
            reason: "proxy url missing host".into(),
        });
    }
    Ok(())
}

pub fn validate_resolved_proxy(resolved: &ResolvedProxy) -> Result<(), ProxyError> {
    if !resolved.has_proxy() {
        return Ok(());
    }
    for (url, kind) in [
        (&resolved.http, ProxyKind::Http),
        (&resolved.https, ProxyKind::Https),
        (&resolved.all, ProxyKind::All),
    ] {
        if let Some(url) = url {
            validate_proxy_url(url, kind)?;
        }
    }
    Ok(())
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

fn effective_target<'a>(norm: &'a NetworkConfig, target: &'a ProxyTarget) -> &'a ProxyTarget {
    if target.is_inherit() {
        &norm.default_target
    } else {
        target
    }
}

fn resolve_target_live(
    cfg: &NetworkConfig,
    target: &ProxyTarget,
    fallback_single_url: Option<&str>,
) -> ResolvedProxy {
    let (norm, target) = (cfg.normalized(), target.normalized());
    let env = read_env_proxy_settings();
    let needs_probe = match effective_target(&norm, &target) {
        ProxyTarget::System | ProxyTarget::Inherit => true,
        ProxyTarget::Direct => false,
        ProxyTarget::Profile(id) => norm.find_profile(id).is_none(),
    };
    let os = if needs_probe && clean_opt(fallback_single_url).is_none() && env.is_empty() {
        detect_os_system_proxy(env.no_proxy.as_deref())
    } else {
        None
    };
    let cfg_np = clean_opt(Some(&norm.no_proxy));
    let system_fallback = || {
        let make = |source: &str, http, https, all, np| ResolvedProxy {
            mode: ProxyMode::System,
            source: source.into(),
            http,
            https,
            all,
            no_proxy: np,
        };
        if let Some(url) = clean_opt(fallback_single_url) {
            return make(
                "fallback",
                None,
                None,
                Some(url),
                normalize_no_proxy(cfg_np.as_deref(), env.no_proxy.as_deref()),
            );
        }
        if !env.is_empty() {
            return make(
                "env",
                env.http.clone(),
                env.https.clone(),
                env.all.clone(),
                normalize_no_proxy(env.no_proxy.as_deref(), cfg_np.as_deref()),
            );
        }
        if let Some((source, settings)) = os.as_ref() {
            return make(
                source,
                settings.http.clone(),
                settings.https.clone(),
                settings.all.clone(),
                normalize_no_proxy(settings.no_proxy.as_deref(), cfg_np.as_deref()),
            );
        }
        make(
            "none",
            None,
            None,
            None,
            normalize_no_proxy(env.no_proxy.as_deref(), cfg_np.as_deref()),
        )
    };
    match effective_target(&norm, &target) {
        ProxyTarget::Direct => ResolvedProxy::direct(),
        ProxyTarget::Profile(id) => match norm.find_profile(id) {
            Some(p) => ResolvedProxy {
                mode: ProxyMode::Custom,
                source: format!("profile:{}", p.id),
                http: None,
                https: None,
                all: Some(p.url.clone()),
                no_proxy: normalize_no_proxy(p.no_proxy.as_deref(), cfg_np.as_deref()),
            },
            None => system_fallback(),
        },
        ProxyTarget::System | ProxyTarget::Inherit => system_fallback(),
    }
}
