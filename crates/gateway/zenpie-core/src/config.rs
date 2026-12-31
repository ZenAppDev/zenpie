mod ops;
mod pipeline;
mod policy;

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use zenpie_x::json::Value;

use crate::crypto::CryptoError;
use crate::router::RouterConfig;
use crate::strategy::Strategy;

pub use pipeline::{
    DEFAULT_MIDDLEWARE_TIMEOUT_MS, DEFAULT_OBSERVER_EVENTS, DEFAULT_OBSERVER_FLUSH_INTERVAL_SECS,
    DEFAULT_OBSERVER_QUEUE_CAPACITY, DEFAULT_OBSERVER_TIMEOUT_MS, DEFAULT_PROTOCOL_MAX_INSTANCES,
    MAX_OBSERVER_QUEUE_CAPACITY, MAX_PROTOCOL_MAX_INSTANCES, MiddlewareConfigRecord,
    ObserverConfigRecord, PipelineConfigRecord, ProtocolConfigRecord,
};
pub use policy::{
    ModelPolicyConfig, ModelSelectionMode, ProviderModelSelection, WebSearchMode,
    model_visibility_key,
};

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

#[derive(Debug)]
#[non_exhaustive]
pub enum ConfigError {
    Io {
        path: String,
        reason: String,
    },
    Parse {
        path: String,
        reason: String,
    },
    Schema(u32),
    Crypto {
        context: String,
        source: CryptoError,
    },
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, reason } => write!(f, "读写 {path} 失败：{reason}"),
            Self::Parse { path, reason } => write!(f, "{path} 格式错误：{reason}"),
            Self::Schema(v0) => write!(f, "配置 schema_version {v0} 不受支持"),
            Self::Crypto { context, source } => write!(f, "凭据 {context} 无法解密：{source}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Crypto { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminKeyRecord {
    pub id: String,
    pub label: String,
    pub sha256: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyRecord {
    pub id: String,
    pub label: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PricingOverridesConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_multipliers: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_billing_modes: BTreeMap<String, zenpie_api::BillingMode>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_overrides: BTreeMap<String, zenpie_api::ModelPricing>,
}

fn opt_f64_bits(v: Option<f64>) -> Option<u64> {
    v.map(f64::to_bits)
}

fn tier_eq_bits(
    a: Option<&zenpie_api::ModelPricingTier>,
    b: Option<&zenpie_api::ModelPricingTier>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            opt_f64_bits(x.input) == opt_f64_bits(y.input)
                && opt_f64_bits(x.output) == opt_f64_bits(y.output)
                && opt_f64_bits(x.cache_read) == opt_f64_bits(y.cache_read)
                && opt_f64_bits(x.cache_write) == opt_f64_bits(y.cache_write)
                && opt_f64_bits(x.cache_write_1h) == opt_f64_bits(y.cache_write_1h)
                && opt_f64_bits(x.reasoning) == opt_f64_bits(y.reasoning)
        }
        _ => false,
    }
}

fn pricing_eq_bits(a: &zenpie_api::ModelPricing, b: &zenpie_api::ModelPricing) -> bool {
    opt_f64_bits(a.input) == opt_f64_bits(b.input)
        && opt_f64_bits(a.output) == opt_f64_bits(b.output)
        && opt_f64_bits(a.cache_read) == opt_f64_bits(b.cache_read)
        && opt_f64_bits(a.cache_write) == opt_f64_bits(b.cache_write)
        && opt_f64_bits(a.cache_write_1h) == opt_f64_bits(b.cache_write_1h)
        && opt_f64_bits(a.reasoning) == opt_f64_bits(b.reasoning)
        && tier_eq_bits(a.over_200k.as_deref(), b.over_200k.as_deref())
        && tier_eq_bits(a.over_272k.as_deref(), b.over_272k.as_deref())
        && a.currency == b.currency
        && a.source == b.source
}

impl PartialEq for PricingOverridesConfig {
    fn eq(&self, other: &Self) -> bool {
        if self.provider_multipliers.len() != other.provider_multipliers.len()
            || self.provider_billing_modes != other.provider_billing_modes
            || self.model_overrides.len() != other.model_overrides.len()
        {
            return false;
        }
        self.provider_multipliers.iter().all(|(k, v)| {
            other
                .provider_multipliers
                .get(k)
                .is_some_and(|ov| v.to_bits() == ov.to_bits())
        }) && self.model_overrides.iter().all(|(k, v)| {
            other
                .model_overrides
                .get(k)
                .is_some_and(|ov| pricing_eq_bits(v, ov))
        })
    }
}

impl Eq for PricingOverridesConfig {}

impl PricingOverridesConfig {
    pub fn is_empty(&self) -> bool {
        self.provider_multipliers.is_empty()
            && self.provider_billing_modes.is_empty()
            && self.model_overrides.is_empty()
    }

    pub fn provider_billing_mode(&self, provider_id: &str) -> Option<zenpie_api::BillingMode> {
        let key = provider_id.trim();
        if key.is_empty() {
            return None;
        }
        self.provider_billing_modes.get(key).copied().or_else(|| {
            self.provider_billing_modes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| *v)
        })
    }

    pub fn provider_multiplier(&self, provider_id: &str) -> f64 {
        let key = provider_id.trim();
        if key.is_empty() {
            return 1.0;
        }
        self.provider_multipliers
            .get(key)
            .copied()
            .or_else(|| {
                self.provider_multipliers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(key))
                    .map(|(_, v)| *v)
            })
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0)
    }

    pub fn model_override(
        &self,
        provider_id: Option<&str>,
        model_id: &str,
    ) -> Option<&zenpie_api::ModelPricing> {
        if self.model_overrides.is_empty() {
            return None;
        }
        let model = model_id.trim();
        if model.is_empty() {
            return None;
        }
        if let Some(prov) = provider_id.map(str::trim).filter(|s| !s.is_empty()) {
            let qualified = format!("{prov}/{model}");
            if let Some(p) = self.model_overrides.get(&qualified) {
                return Some(p);
            }
            if let Some((_, p)) = self
                .model_overrides
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&qualified))
            {
                return Some(p);
            }
        }
        self.model_overrides.get(model).or_else(|| {
            self.model_overrides
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(model))
                .map(|(_, p)| p)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneProfileRecord {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredKey {
    pub id: u64,
    #[serde(default)]
    pub label: String,
    pub secret: String,
    #[serde(default = "one")]
    pub weight: u32,
    #[serde(default)]
    pub priority: u32,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PoolSpec {
    #[serde(default)]
    pub strategy: Strategy,
    #[serde(default)]
    pub keys: Vec<StoredKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NetSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRecord {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub zone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    pub inference_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_url: Option<String>,
    pub api_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_roots: Vec<PathBuf>,
    #[serde(default)]
    pub allow_insecure_http: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

pub(super) fn default_true() -> bool {
    true
}

fn default_local_zone() -> String {
    "local".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayConfig {
    pub schema_version: u32,
    #[serde(default)]
    pub instance_id: String,
    #[serde(default = "default_local_zone")]
    pub zone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    #[serde(default)]
    pub admin_keys: Vec<AdminKeyRecord>,
    #[serde(default)]
    pub api_keys: Vec<ApiKeyRecord>,
    #[serde(default)]
    pub active_plugins: Vec<String>,
    #[serde(default)]
    pub plugin_settings: BTreeMap<String, BTreeMap<String, Value>>,
    #[serde(default)]
    pub keypools: BTreeMap<String, BTreeMap<String, PoolSpec>>,
    #[serde(default)]
    pub granted_hosts: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<PeerRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zone_profiles: Vec<ZoneProfileRecord>,
    #[serde(default, skip_serializing_if = "PipelineConfigRecord::is_empty")]
    pub pipeline: PipelineConfigRecord,
    #[serde(default, skip_serializing_if = "ProtocolConfigRecord::is_default")]
    pub protocol: ProtocolConfigRecord,
    #[serde(default, skip_serializing_if = "RouterConfig::is_empty")]
    pub router: RouterConfig,
    #[serde(default, skip_serializing_if = "WebSearchMode::is_default")]
    pub web_search_mode: WebSearchMode,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_web_search_modes: BTreeMap<String, WebSearchMode>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_protocols: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_visibility: BTreeMap<String, ProviderModelSelection>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_custom_models: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "ModelPolicyConfig::is_empty")]
    pub model_policy: ModelPolicyConfig,
    #[serde(default, skip_serializing_if = "PricingOverridesConfig::is_empty")]
    pub pricing_overrides: PricingOverridesConfig,
    #[serde(default)]
    pub net: NetSettings,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            instance_id: String::new(),
            zone: default_local_zone(),
            env: None,
            admin_keys: Vec::new(),
            api_keys: Vec::new(),
            active_plugins: Vec::new(),
            plugin_settings: BTreeMap::new(),
            keypools: BTreeMap::new(),
            granted_hosts: BTreeMap::new(),
            peers: Vec::new(),
            zone_profiles: Vec::new(),
            pipeline: PipelineConfigRecord::default(),
            protocol: ProtocolConfigRecord::default(),
            router: RouterConfig::default(),
            web_search_mode: WebSearchMode::default(),
            provider_web_search_modes: BTreeMap::new(),
            provider_protocols: BTreeMap::new(),
            model_visibility: BTreeMap::new(),
            provider_custom_models: BTreeMap::new(),
            model_policy: ModelPolicyConfig::default(),
            pricing_overrides: PricingOverridesConfig::default(),
            net: NetSettings::default(),
        }
    }
}

#[must_use]
pub fn normalize_preferred_protocol(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        return None;
    }
    Some(trimmed)
}

impl GatewayConfig {
    #[must_use]
    pub fn provider_preferred_protocol(
        &self,
        plugin_id: &str,
        provider_id: &str,
    ) -> Option<String> {
        if self.provider_protocols.is_empty() {
            return None;
        }
        let plugin = plugin_id.trim();
        let provider = provider_id.trim();
        if !plugin.is_empty() && !provider.is_empty() {
            let composite = format!("{plugin}/{provider}");
            if let Some(raw) = self.provider_protocols.get(&composite) {
                return normalize_preferred_protocol(Some(raw));
            }
        }
        if !plugin.is_empty()
            && let Some(raw) = self.provider_protocols.get(plugin)
        {
            return normalize_preferred_protocol(Some(raw));
        }
        None
    }

    pub fn set_provider_preferred_protocol(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        protocol: Option<&str>,
    ) {
        let plugin = plugin_id.trim();
        let provider = provider_id.trim();
        if plugin.is_empty() {
            return;
        }
        let key = if provider.is_empty() {
            plugin.to_string()
        } else {
            format!("{plugin}/{provider}")
        };
        match normalize_preferred_protocol(protocol) {
            Some(norm) => {
                self.provider_protocols.insert(key, norm);
            }
            None => {
                self.provider_protocols.remove(&key);
            }
        }
    }

    #[must_use]
    pub fn provider_custom_models(&self, plugin_id: &str, provider_id: &str) -> Vec<String> {
        if self.provider_custom_models.is_empty() {
            return Vec::new();
        }
        let key = model_visibility_key(plugin_id, provider_id);
        let Some(raw) = self.provider_custom_models.get(&key) else {
            return Vec::new();
        };
        policy::clean_unique_strings(raw)
    }

    pub fn set_provider_custom_models(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        models: Vec<String>,
    ) {
        let key = model_visibility_key(plugin_id, provider_id);
        let clean = policy::clean_unique_strings(&models);
        if clean.is_empty() {
            self.provider_custom_models.remove(&key);
        } else {
            self.provider_custom_models.insert(key, clean);
        }
    }
}

pub fn peer_key_context(peer_id: &str) -> String {
    format!("peers/{peer_id}/api_key")
}

pub fn peer_admin_key_context(peer_id: &str) -> String {
    format!("peers/{peer_id}/admin_key")
}

pub fn validate_peer_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    let parsed = zenpie_x::url::Url::parse(trimmed)
        .map_err(|_| format!("节点地址 `{url}` 必须以 https:// 或 http:// 开头且格式合法"))?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return Err(format!("节点地址 `{url}` 必须以 https:// 或 http:// 开头"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("节点地址不允许携带用户名或密码".into());
    }
    if parsed.fragment().is_some() {
        return Err("节点地址不能包含 `#` 片段".into());
    }
    let Some(raw_host) = parsed.host_str() else {
        return Err(format!("节点地址 `{url}` 缺少主机名"));
    };
    let unbracketed = raw_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw_host);
    if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>()
        && !crate::net::allowed_outbound_destination(ip)
    {
        return Err(format!("节点地址目标 `{ip}` 不在允许的网络范围内"));
    }
    Ok(())
}

pub fn key_context(plugin_id: &str, pool_id: &str, key_id: u64) -> String {
    format!("keypools/{plugin_id}/{pool_id}/{key_id}")
}

#[derive(Clone, Copy)]
pub struct NewPoolKey<'a> {
    pub label: &'a str,
    pub secret: &'a str,
    pub weight: u32,
    pub priority: u32,
}

impl std::fmt::Debug for NewPoolKey<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewPoolKey")
            .field("label", &self.label)
            .field("secret", &"••••")
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .finish()
    }
}

#[derive(Clone, Copy, Default)]
pub struct UpdatePoolKey<'a> {
    pub label: Option<&'a str>,
    pub secret: Option<&'a str>,
    pub weight: Option<u32>,
    pub priority: Option<u32>,
}

impl std::fmt::Debug for UpdatePoolKey<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdatePoolKey")
            .field("label", &self.label)
            .field("secret", &self.secret.map(|_| "••••"))
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PlainKey {
    pub id: u64,
    pub label: String,
    pub secret: String,
    pub weight: u32,
    pub priority: u32,
}

impl std::fmt::Debug for PlainKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlainKey")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("secret", &"••••")
            .finish()
    }
}
