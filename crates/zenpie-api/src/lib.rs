#![forbid(unsafe_code)]

mod discovery;
mod federation;
pub mod mcp_registry;
mod models;
mod pipeline;
mod providers;
mod telemetry;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_cost;
#[cfg(test)]
mod tests_reasoning;
mod usage;
mod workspace;
mod ws;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use discovery::*;
pub use federation::*;
pub use models::*;
pub use pipeline::*;
pub use providers::*;
pub use telemetry::*;
pub use usage::*;
pub use workspace::*;
pub use ws::*;
pub use zenpie_decl::{
    AGENT_LAUNCHERS_FILE, ActionSpec, ActionStyle, AgentLaunchSpec, AgentLauncherEntry,
    AgentLaunchersFile, Assignment, ConfigSchema, FieldKind, FieldSpec, LaunchSpecError, LoadMode,
    PluginUiDescribe, SelectOption, StatusItem, StatusTone, StatusView, Targets, VisibleWhen,
};

pub(crate) fn default_true() -> bool {
    true
}

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

pub(crate) fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

pub(crate) fn one() -> u32 {
    1
}

pub const ADMIN_HEADER: &str = "x-zenpie-admin-key";

pub const FEDERATION_PROTOCOL_VERSION: u32 = 1;

pub mod federation_headers {
    pub const VIA: &str = "x-zenpie-via";
    pub const HOPS_REMAINING: &str = "x-zenpie-hops-remaining";
    pub const REQUEST_ID: &str = "x-zenpie-request-id";
    pub const DEADLINE_MS: &str = "x-zenpie-deadline-ms";
    pub const AGENT: &str = "x-zenpie-agent";
    pub const EXHAUSTED: &str = "x-zenpie-exhausted";
    pub const SEARCHING: &str = "x-zenpie-searching";
    pub const PURPOSE: &str = "x-zenpie-purpose";
    pub const SUBAGENT: &str = "x-zenpie-subagent";
    pub const PARENT_AGENT: &str = "x-zenpie-parent-agent";
    pub const SESSION: &str = "x-zenpie-session";
}

pub const DEFAULT_INFERENCE_PORT: u16 = 3625;
pub const DEFAULT_ADMIN_PORT: u16 = 3626;

pub mod paths {
    pub const HEALTHZ: &str = "/healthz";
    pub const STATUS: &str = "/api/v1/status";
    pub const WORKSPACE_BOOTSTRAP: &str = "/api/v1/workspace/bootstrap";
    pub const WORKSPACE_MONITOR: &str = "/api/v1/workspace/monitor";
    pub const EVENTS: &str = "/api/v1/events";
    pub const WS: &str = "/api/v1/ws";
    pub const PLUGINS: &str = "/api/v1/plugins";
    pub const ADMIN_KEYS: &str = "/api/v1/admin-keys";
    pub const API_KEYS: &str = "/api/v1/api-keys";
    pub const KEYPOOLS: &str = "/api/v1/keypools";
    pub const PROVIDERS: &str = "/api/v1/providers";
    pub const PROVIDER_PROTOCOL: &str = "/api/v1/providers/protocol";
    pub const PROVIDERS_QUOTA: &str = "/api/v1/providers/quota";
    pub const PROVIDERS_MODELS: &str = "/api/v1/providers/models";
    pub const PROVIDERS_MODELS_REFRESH: &str = "/api/v1/providers/models/refresh";
    pub const PROVIDERS_MODELS_SELECTION: &str = "/api/v1/providers/models/selection";
    pub const MODELS_POLICY: &str = "/api/v1/models/policy";
    pub const NETWORK: &str = "/api/v1/network";
    pub const NETWORK_TEST: &str = "/api/v1/network/test";
    pub const MCP_SERVERS: &str = "/api/v1/mcp/servers";
    pub const MCP_TOOLS: &str = "/api/v1/mcp/tools";
    pub const WEB_SEARCH_POLICY: &str = "/api/v1/web-search/policy";
    pub const ROUTER: &str = "/api/v1/router";
    pub const SOURCES: &str = "/api/v1/plugins/sources";
    pub const PLUGIN_CATALOG: &str = "/api/v1/plugins/catalog";
    pub const PLUGIN_UPDATES: &str = "/api/v1/plugins/updates";
    pub const PLUGIN_SYNC: &str = "/api/v1/plugins/sync";
    pub const MCP_REGISTRY_SOURCES: &str = "/api/v1/mcp/registries/sources";
    pub const MCP_REGISTRY_SEARCH: &str = "/api/v1/mcp/registries/search";
    pub const MCP_REGISTRY_PREVIEW: &str = "/api/v1/mcp/registries/preview";
    pub const MCP_REGISTRY_CONFIRM: &str = "/api/v1/mcp/registries/confirm";
    pub const DISCOVER: &str = "/api/v1/plugins/discover";
    pub const CHECK_UPDATES: &str = "/api/v1/plugins/check-updates";
    pub const INSTALL: &str = "/api/v1/plugins/install";
    pub const STORAGE: &str = "/api/v1/storage";
    pub const STORAGE_CLEAR_CACHE: &str = "/api/v1/storage/clear-cache";
    pub const SHUTDOWN: &str = "/api/v1/shutdown";
    pub const LOGS: &str = "/api/v1/logs";
    pub const LOGS_FILES: &str = "/api/v1/logs/files";
    pub const LOGS_TAIL: &str = "/api/v1/logs/tail";
    pub const LOGS_CLEAR: &str = "/api/v1/logs/clear";
    pub const PEERS: &str = "/api/v1/peers";
    pub const FEDERATION_CATALOG: &str = "/v1/federation/catalog";
    pub const ZONE_PROFILES: &str = "/api/v1/zone-profiles";
    pub const REQUESTS: &str = "/api/v1/requests";
    pub const REQUESTS_INFLIGHT: &str = "/api/v1/requests/inflight";
    pub const USAGE_STATUS: &str = "/api/v1/usage/status";
    pub const USAGE_SUMMARY: &str = "/api/v1/usage/summary";
    pub const USAGE_TRACES: &str = "/api/v1/usage/traces";
    pub const USAGE_FLOW_METRICS: &str = "/api/v1/usage/flow-metrics";
    pub const USAGE_BUDGET: &str = "/api/v1/usage/budget";
    pub const USAGE_CLEAR: &str = "/api/v1/usage/clear";
    pub const PIPELINE: &str = "/api/v1/pipeline";
    pub const PROTOCOL: &str = "/api/v1/protocol";
    pub const SYNC_STATUS: &str = "/api/v1/sync/status";
    pub const SYNC_CONFIG: &str = "/api/v1/sync/config";
    pub const SYNC_TEST: &str = "/api/v1/sync/test";
    pub const SYNC_EXPORT: &str = "/api/v1/sync/export";
    pub const SYNC_IMPORT: &str = "/api/v1/sync/import";
    pub const SYNC_FETCH: &str = "/api/v1/sync/fetch";
    pub const SYNC_PULL: &str = "/api/v1/sync/pull";
    pub const SYNC_PUSH: &str = "/api/v1/sync/push";
    pub const SYNC_RESOLVE: &str = "/api/v1/sync/resolve";
    pub const AGENT_RULES: &str = "/api/v1/agent-rules";
    pub const AGENT_POLICIES: &str = "/api/v1/agent-policies";
    pub const SKILLS: &str = "/api/v1/skills";
    pub const SKILLS_ASSIGNMENTS: &str = "/api/v1/skills/assignments";
    pub const SKILLS_INSTALL: &str = "/api/v1/skills/install";
    pub const ROUTER_STATUS: &str = "/api/v1/router/status";

    pub fn skill(id: &str) -> String {
        format!("/api/v1/skills/{id}")
    }

    pub fn skill_markdown(id: &str) -> String {
        format!("/api/v1/skills/{id}/markdown")
    }

    pub fn usage_trace(id: &str) -> String {
        format!("/api/v1/usage/traces/{id}")
    }

    pub fn usage_trace_preview(id: &str) -> String {
        format!("/api/v1/usage/traces/{id}/preview")
    }

    pub fn observer_flush(id: &str) -> String {
        format!("/api/v1/observers/{id}/flush")
    }

    pub fn zone_profile(id: &str) -> String {
        format!("/api/v1/zone-profiles/{id}")
    }

    pub fn peer(id: &str) -> String {
        format!("/api/v1/peers/{id}")
    }

    pub fn peer_probe(id: &str) -> String {
        format!("/api/v1/peers/{id}/probe")
    }

    pub fn plugin(id: &str, action: &str) -> String {
        format!("/api/v1/plugins/{id}/{action}")
    }

    pub fn plugin_rebind_source(id: &str) -> String {
        plugin(id, "rebind-source")
    }

    pub fn plugin_update_staged(id: &str) -> String {
        plugin(id, "update/staged")
    }

    pub fn plugin_root(id: &str) -> String {
        format!("/api/v1/plugins/{id}")
    }

    pub fn settings(id: &str, module: &str) -> String {
        format!("/api/v1/plugins/{id}/settings/{module}")
    }

    pub fn plugin_ui(id: &str, method: &str) -> String {
        format!("/api/v1/plugins/{id}/ui/{method}")
    }

    pub fn pool_keys(plugin: &str, pool: &str) -> String {
        format!("/api/v1/keypools/{plugin}/{pool}/keys")
    }

    pub fn pool_key(plugin: &str, pool: &str, key_id: u64) -> String {
        format!("/api/v1/keypools/{plugin}/{pool}/keys/{key_id}")
    }

    pub fn pool_strategy(plugin: &str, pool: &str) -> String {
        format!("/api/v1/keypools/{plugin}/{pool}/strategy")
    }

    pub fn provider_authorize(plugin: &str, provider: &str) -> String {
        format!("/api/v1/providers/{plugin}/{provider}/authorize")
    }

    pub fn provider_finish(plugin: &str, provider: &str) -> String {
        format!("/api/v1/providers/{plugin}/{provider}/finish")
    }

    pub fn mcp_server(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}")
    }

    pub fn mcp_server_test(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/test")
    }

    pub fn mcp_server_oauth_authorize(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/oauth/authorize")
    }

    pub fn mcp_server_oauth_finish(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/oauth/finish")
    }

    pub fn mcp_server_oauth_logout(id: &str) -> String {
        format!("/api/v1/mcp/servers/{id}/oauth/logout")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NetworkZone {
    #[default]
    Local,
    Intranet,
    External,
}

impl NetworkZone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Intranet => "intranet",
            Self::External => "external",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "本机",
            Self::Intranet => "内网",
            Self::External => "远端",
        }
    }

    pub fn parse_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" => Self::Local,
            "intranet" => Self::Intranet,
            _ => Self::External,
        }
    }

    pub fn classify_host(host: &str) -> Self {
        let lower = host.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return Self::External;
        }
        if lower == "localhost" || lower.ends_with(".localhost") {
            return Self::Local;
        }
        if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
            return match ip {
                std::net::IpAddr::V4(v4) => classify_ipv4_zone(v4),
                std::net::IpAddr::V6(v6) => {
                    if v6.is_loopback() {
                        Self::Local
                    } else if let Some(mapped) = v6.to_ipv4_mapped() {
                        classify_ipv4_zone(mapped)
                    } else if (v6.segments()[0] & 0xfe00) == 0xfc00
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                    {
                        Self::Intranet
                    } else {
                        Self::External
                    }
                }
            };
        }
        if lower.ends_with(".local")
            || lower.ends_with(".internal")
            || lower.ends_with(".lan")
            || lower.ends_with(".home.arpa")
            || lower.ends_with(".ts.net")
            || !lower.contains('.')
        {
            return Self::Intranet;
        }
        Self::External
    }

    pub fn infer_from_url(url: &str) -> Self {
        let authority = url
            .trim()
            .split_once("://")
            .map_or(url.trim(), |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if host_port.starts_with('[') {
            host_port
                .trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or_default()
        } else {
            host_port.split(':').next().unwrap_or_default()
        };
        Self::classify_host(host)
    }
}

fn classify_ipv4_zone(v4: std::net::Ipv4Addr) -> NetworkZone {
    let o = v4.octets();
    if v4.is_loopback() {
        NetworkZone::Local
    } else if v4.is_private() || v4.is_link_local() || (o[0] == 100 && (64..=127).contains(&o[1])) {
        NetworkZone::Intranet
    } else {
        NetworkZone::External
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WebSearchMode {
    #[default]
    Auto,
    NativeOnly,
    Emulate,
    Off,
}

impl WebSearchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::NativeOnly => "native_only",
            Self::Emulate => "emulate",
            Self::Off => "off",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "native_only" | "native" => Some(Self::NativeOnly),
            "emulate" => Some(Self::Emulate),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub fn is_default(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WebSearchPolicyDto {
    #[serde(default)]
    pub mode: WebSearchMode,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub per_provider: BTreeMap<String, WebSearchMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelWebSearchCapability {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    #[serde(default = "default_true")]
    pub with_function_tools: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quirks: Vec<String>,
}

impl Default for ModelWebSearchCapability {
    fn default() -> Self {
        Self {
            protocols: Vec::new(),
            with_function_tools: true,
            quirks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Status {
    pub version: String,
    #[serde(default)]
    pub instance_id: String,
    #[serde(default)]
    pub zone: NetworkZone,
    #[serde(default)]
    pub federation_protocol_version: u32,
    pub inference_addr: String,
    pub admin_addr: String,
    pub uptime_secs: u64,
    pub safe_mode: bool,
    pub revision: u64,
    #[serde(default = "default_true")]
    pub mcp_enabled: bool,
    #[serde(default)]
    pub skills_enabled: bool,
    #[serde(default)]
    pub router_enabled: bool,
    #[serde(default)]
    pub web_search_mode: WebSearchMode,
    #[serde(default)]
    pub active_requests: u64,
    #[serde(default)]
    pub idle_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum PluginState {
    Active {
        instantiated: bool,
    },
    #[default]
    Inactive,
    PendingConfirmation {
        reasons: Vec<String>,
    },
    Rejected {
        reason: String,
    },
    Quarantined,
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginUi {
    pub nav_slot: String,
    pub layout: Option<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SlotInfo {
    pub slot: String,
    pub cardinality: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    pub kind: String,
    pub slots: Vec<SlotInfo>,
    pub sha256: Option<String>,
    pub source: String,
    pub enabled: bool,
    #[serde(flatten)]
    pub state: PluginState,
    pub ui: Option<PluginUi>,
    pub capabilities: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_svg: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_rollback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConfirmRequest {
    pub expected_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NewKeyRequest {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<NetworkZone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NewKeyResponse {
    pub id: String,
    pub secret: String,
}

impl std::fmt::Debug for NewKeyResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewKeyResponse")
            .field("id", &self.id)
            .field("secret", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KeySummary {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_zones: Vec<NetworkZone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_envs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ZoneProfile {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub allowed_zones: Vec<NetworkZone>,
    #[serde(default)]
    pub allowed_envs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Event {
    pub event: String,
    pub revision: u64,
    #[serde(default)]
    pub data: Value,
}

pub fn mask_secret(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        return "••••".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••{tail}")
}
