use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use zenpie_abi::json::Value;

use crate::{default_true, is_false, one};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AddPoolKeyRequest {
    pub label: String,
    pub secret: String,
    #[serde(default = "one")]
    pub weight: u32,
    #[serde(default)]
    pub priority: u32,
}

impl fmt::Debug for AddPoolKeyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AddPoolKeyRequest")
            .field("label", &self.label)
            .field("secret", &"<redacted>")
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UpdatePoolKeyRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u32>,
}

impl fmt::Debug for UpdatePoolKeyRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdatePoolKeyRequest")
            .field("label", &self.label)
            .field("secret", &crate::redacted(&self.secret))
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderAuthMethod {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderDescriptorInfo {
    pub plugin_id: String,
    #[serde(default)]
    pub plugin_name: String,
    pub provider_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_supported: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_methods: Vec<ProviderAuthMethod>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_pools: Vec<KeyPoolSpec>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub supports_custom_endpoints: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_exhausted_markers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_protocol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UpdateProviderProtocolRequest {
    pub plugin_id: String,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KeyPoolSpec {
    pub pool: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default)]
    pub optional: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderCapabilityInfo {
    pub plugin_id: String,
    #[serde(default)]
    pub plugin_name: String,
    pub provider_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_supported: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub supports_custom_instances: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub supports_custom_endpoints: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_methods: Vec<ProviderAuthMethod>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_pools: Vec<KeyPoolSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_exhausted_markers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_protocol: Option<String>,
}

impl From<ProviderCapabilityInfo> for ProviderDescriptorInfo {
    fn from(info: ProviderCapabilityInfo) -> Self {
        Self {
            plugin_id: info.plugin_id,
            plugin_name: info.plugin_name,
            provider_id: info.provider_id,
            name: info.name,
            auth: info.auth,
            quota_supported: info.quota_supported,
            quota_pool: info.quota_pool,
            kind: info.kind,
            brand_label: info.brand_label,
            short_label: info.short_label,
            aliases: info.aliases,
            region: info.region,
            plan: info.plan,
            plan_label: info.plan_label,
            key_prefixes: info.key_prefixes,
            console_url: info.console_url,
            auth_methods: info.auth_methods,
            extra_pools: info.extra_pools,
            supports_custom_endpoints: info.supports_custom_endpoints,
            quota_exhausted_markers: info.quota_exhausted_markers,
            preferred_protocol: info.preferred_protocol,
        }
    }
}

fn is_true(v: &bool) -> bool {
    *v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RouterCandidateDto {
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_protocol_translation: Option<bool>,
}

impl Default for RouterCandidateDto {
    fn default() -> Self {
        Self {
            enabled: true,
            id: None,
            description: None,
            supports_images: None,
            target: None,
            plugin: None,
            provider: None,
            pool: None,
            peer_id: None,
            model: String::new(),
            protocol: None,
            protocols: Vec::new(),
            allow_protocol_translation: None,
        }
    }
}

impl RouterCandidateDto {
    pub fn is_peer(&self) -> bool {
        self.target.as_deref() == Some("peer")
    }

    pub fn resolved_peer_id(&self) -> Option<&str> {
        self.peer_id.as_deref().filter(|s| !s.trim().is_empty())
    }

    /// Lossless, idempotent structural normalization for route candidates.
    ///
    /// - Trims whitespace and converts blank optional fields to `None`.
    /// - Migrates legacy `provider: "peer:<id>"` payloads into canonical
    ///   `target: Some("peer")` + `peer_id: Some("<id>")` and strips the
    ///   redundant `<id>/` prefix from `model` once during that transition.
    /// - Normalizes `target: "peer"` / `plugin: "peer"` routing fields.
    /// - Never strips `<provider>/` or canonical `<peer_id>/` prefixes from
    ///   `model`, preserving upstream IDs such as `openrouter/free`.
    pub fn normalize(&mut self) {
        let trim_opt = |opt: &Option<String>| -> Option<String> {
            opt.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        self.model = self.model.trim().to_string();
        self.target = trim_opt(&self.target);
        self.plugin = trim_opt(&self.plugin);
        self.provider = trim_opt(&self.provider);
        self.pool = trim_opt(&self.pool);
        self.peer_id = trim_opt(&self.peer_id);

        if let Some(peer_from_provider) = self
            .provider
            .as_deref()
            .and_then(|p| p.strip_prefix("peer:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        {
            self.target = Some("peer".to_string());
            if self.peer_id.is_none() {
                self.peer_id = Some(peer_from_provider);
            }
            self.provider = None;
            self.plugin = None;
            self.pool = None;
            if let Some(peer_id) = self.peer_id.as_deref() {
                let prefix = format!("{peer_id}/");
                if let Some(stripped) = self.model.strip_prefix(&prefix) {
                    let trimmed = stripped.trim();
                    if !trimmed.is_empty() {
                        self.model = trimmed.to_string();
                    }
                }
            }
        } else if self.target.as_deref() == Some("peer") || self.plugin.as_deref() == Some("peer") {
            self.target = Some("peer".to_string());
            if self.peer_id.is_none()
                && let Some(prov) = self.provider.as_deref()
            {
                let pid = prov.strip_prefix("peer:").unwrap_or(prov).trim();
                if !pid.is_empty() {
                    self.peer_id = Some(pid.to_string());
                }
            }
            self.provider = None;
            self.plugin = None;
            self.pool = None;
        }
    }

    /// Unconditionally format the qualified direct-call / UI display ID
    /// (`{peer_id}/{model}` or `{provider}/{model}`).
    pub fn qualified_model_id(&self) -> String {
        let model = self.model.trim();
        if model.is_empty() {
            return String::new();
        }
        if self.is_peer() {
            if let Some(pid) = self.resolved_peer_id() {
                return format!("{pid}/{model}");
            }
        } else if let Some(prov) = self
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("{prov}/{model}");
        }
        model.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterRouteDto {
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    #[serde(default = "default_router_strategy")]
    pub strategy: String,
    #[serde(default = "default_true")]
    pub allow_protocol_translation: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_discovered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default)]
    pub candidates: Vec<RouterCandidateDto>,
}

fn default_router_strategy() -> String {
    "failover".to_string()
}

impl Default for RouterRouteDto {
    fn default() -> Self {
        Self {
            enabled: true,
            name: String::new(),
            display_name: None,
            max_context_tokens: None,
            strategy: default_router_strategy(),
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: None,
            reasoning_efforts: Vec::new(),
            candidates: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RouterConfigDto {
    pub routes: Vec<RouterRouteDto>,
    pub aliases: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_route: Option<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_direct_models: BTreeSet<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub auto_group_models: bool,
}

impl RouterConfigDto {
    pub fn is_direct_model_disabled(&self, id: &str) -> bool {
        let trimmed = id.trim();
        !trimmed.is_empty() && self.disabled_direct_models.contains(trimmed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProviderAuthorizeRequest {
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderFinishRequest {
    pub auth_id: String,
    #[serde(default)]
    pub input: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerAuthHeaderInfo {
    pub name: String,
    pub pool: String,
    #[serde(default)]
    pub bearer: bool,
    #[serde(default)]
    pub keys: Vec<PoolKeyStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerEnvInfo {
    pub name: String,
    pub pool: String,
    #[serde(default)]
    pub keys: Vec<PoolKeyStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct McpServerOAuthInfo {
    pub enabled: bool,
    pub signed_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub has_client_secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_scopes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub has_refresh_token: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<u64>,
    #[serde(skip_serializing_if = "is_false")]
    pub dead: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<PoolKeyStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerInfo {
    pub plugin_id: String,
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<McpServerEnvInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_pool: Option<String>,
    #[serde(default)]
    pub auth_headers: Vec<McpServerAuthHeaderInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpServerOAuthInfo>,
}

impl McpServerInfo {
    pub fn endpoint(&self) -> String {
        self.command.as_ref().map_or_else(
            || self.url.clone(),
            |command| {
                std::iter::once(command.clone())
                    .chain(self.args.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" ")
            },
        )
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpEnvInput {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl fmt::Debug for McpEnvInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpEnvInput")
            .field("name", &self.name)
            .field("pool", &self.pool)
            .field("secret", &crate::redacted(&self.secret))
            .field("label", &self.label)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpAuthHeaderInput {
    pub name: String,
    #[serde(default)]
    pub bearer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl fmt::Debug for McpAuthHeaderInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpAuthHeaderInput")
            .field("name", &self.name)
            .field("bearer", &self.bearer)
            .field("pool", &self.pool)
            .field("secret", &crate::redacted(&self.secret))
            .field("label", &self.label)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct McpOAuthAppInput {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub clear_client_secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scopes: Option<String>,
}

impl fmt::Debug for McpOAuthAppInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpOAuthAppInput")
            .field("enabled", &self.enabled)
            .field("client_id", &self.client_id)
            .field("client_secret", &crate::redacted(&self.client_secret))
            .field("clear_client_secret", &self.clear_client_secret)
            .field("callback_port", &self.callback_port)
            .field("scopes", &self.scopes)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AddMcpServerRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub label: String,
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<McpEnvInput>,
    #[serde(default)]
    pub auth_headers: Vec<McpAuthHeaderInput>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpOAuthAppInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UpdateMcpServerRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<Vec<McpEnvInput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_headers: Option<Vec<McpAuthHeaderInput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpOAuthAppInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthAuthorizeRequest {
    pub redirect_uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthAuthorizeResponse {
    pub status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plugin_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callback_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthFinishRequest {
    pub auth_id: String,
    pub callback_url: String,
}

impl fmt::Debug for McpOAuthFinishRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpOAuthFinishRequest")
            .field("auth_id", &self.auth_id)
            .field("callback_url", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct McpOAuthFinishResponse {
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub plugin_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<McpServerInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpOAuthLogoutResponse {
    pub ok: bool,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<McpServerInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerToolInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct McpServerTestResult {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<McpServerToolInfo>,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReflectedToolInfo {
    pub plugin_id: String,
    #[serde(default)]
    pub plugin_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plugin_description: String,
    pub tool_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ReflectedToolsResponse {
    pub tools: Vec<ReflectedToolInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PoolKeyStatus {
    pub id: u64,
    pub label: String,
    pub masked: String,
    pub health: String,
    pub cooldown_secs: Option<u64>,
    pub weight: u32,
    pub priority: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PoolStatus {
    pub plugin: String,
    pub pool: String,
    pub strategy: String,
    pub keys: Vec<PoolKeyStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomProviderProtocolOption {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomProviderPreset {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub protocols: Vec<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomProviderPresetsMeta {
    #[serde(default)]
    pub builtins: Vec<CustomProviderPreset>,
    #[serde(default)]
    pub templates: Vec<CustomProviderPreset>,
    #[serde(default)]
    pub presets: Vec<CustomProviderPreset>,
    #[serde(default)]
    pub protocols: Vec<CustomProviderProtocolOption>,
}

pub fn normalize_std_protocol(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        "openai".into()
    } else {
        lower
    }
}

pub fn parse_custom_provider_presets(value: &Value) -> CustomProviderPresetsMeta {
    let root = value.get("data").unwrap_or(value);
    let mut meta: CustomProviderPresetsMeta =
        zenpie_abi::json::from_value(root).unwrap_or_default();
    let clean_list = |items: &mut Vec<CustomProviderPreset>| {
        items.retain(|p| !p.id.trim().is_empty());
        for p in items {
            p.id = p.id.trim().to_string();
            p.label = if p.label.trim().is_empty() {
                p.id.clone()
            } else {
                p.label.trim().to_string()
            };
            p.kind = normalize_std_protocol(&p.kind);
            p.base_url = p.base_url.trim().to_string();
        }
    };
    clean_list(&mut meta.builtins);
    clean_list(&mut meta.templates);
    clean_list(&mut meta.presets);
    if meta.builtins.is_empty() && !meta.presets.is_empty() {
        meta.builtins = meta.presets.iter().filter(|p| p.builtin).cloned().collect();
    }
    if meta.templates.is_empty() && !meta.presets.is_empty() {
        meta.templates = meta
            .presets
            .iter()
            .filter(|p| !p.builtin)
            .cloned()
            .collect();
    }
    meta.protocols.retain(|opt| !opt.id.trim().is_empty());
    for opt in &mut meta.protocols {
        opt.id = opt.id.trim().to_ascii_lowercase();
        opt.label = if opt.label.trim().is_empty() {
            opt.id.clone()
        } else {
            opt.label.trim().to_string()
        };
    }
    meta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_candidate_dto_normalize_preserves_same_prefix_and_is_idempotent() {
        let mut openrouter_free = RouterCandidateDto {
            provider: Some("openrouter".into()),
            model: "openrouter/free".into(),
            ..Default::default()
        };
        openrouter_free.normalize();
        assert!(!openrouter_free.is_peer());
        assert_eq!(openrouter_free.provider.as_deref(), Some("openrouter"));
        assert_eq!(openrouter_free.model, "openrouter/free");
        assert_eq!(
            openrouter_free.qualified_model_id(),
            "openrouter/openrouter/free"
        );
        let snap = openrouter_free.clone();
        openrouter_free.normalize();
        assert_eq!(openrouter_free, snap);

        let mut legacy_peer = RouterCandidateDto {
            provider: Some("peer:alpha".into()),
            model: "alpha/alpha/foo".into(),
            ..Default::default()
        };
        legacy_peer.normalize();
        assert!(legacy_peer.is_peer());
        assert_eq!(legacy_peer.peer_id.as_deref(), Some("alpha"));
        assert_eq!(legacy_peer.provider, None);
        assert_eq!(legacy_peer.model, "alpha/foo");
        assert_eq!(legacy_peer.qualified_model_id(), "alpha/alpha/foo");
        let snap = legacy_peer.clone();
        legacy_peer.normalize();
        assert_eq!(legacy_peer, snap);
    }
}
