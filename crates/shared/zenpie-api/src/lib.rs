#![forbid(unsafe_code)]

pub mod agent_labels;
pub mod agent_sync;
mod agents;
mod discovery;
mod federation;
mod local_ops;
mod matrix;
pub mod mcp_registry;
pub mod model_names;
mod models;
mod ota;
pub mod pairing;
mod pipeline;
pub mod protocol;
mod providers;
mod telemetry;
mod usage;
mod workspace;
mod ws;

use std::collections::BTreeMap;

use deser::{Deserialize, Serialize};
use zenpie_abi::json::Value;

pub use agents::*;
pub use discovery::*;
pub use federation::*;
pub use local_ops::*;
pub use matrix::*;
pub use models::*;
pub use ota::*;
pub use pipeline::*;
pub use providers::*;
pub use telemetry::*;
pub use usage::*;
pub use workspace::*;
pub use ws::*;
pub use zenpie_abi::json;
pub use zenpie_decl::{
    ActionSpec, ActionStyle, AgentLaunchSpec, AgentLauncherEntry, AgentLaunchersFile, Assignment,
    ConfigSchema, FieldKind, FieldSpec, LaunchSpecError, LoadMode, PluginUiDescribe, SelectOption,
    StatusItem, StatusTone, StatusView, Targets, VisibleWhen,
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
pub(crate) fn redacted<T>(v: &Option<T>) -> Option<&'static str> {
    v.as_ref().map(|_| "<redacted>")
}

pub const ADMIN_HEADER: &str = "x-zenpie-admin-key";

pub const ADMIN_PROTOCOL_VERSION: u32 = 1;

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
    pub const WS: &str = "/api/v1/ws";
    pub const PLUGINS: &str = "/api/v1/plugins";
    pub const ADMIN_KEYS: &str = "/api/v1/admin-keys";
    pub const API_KEYS: &str = "/api/v1/api-keys";
    pub const KEYPOOLS: &str = "/api/v1/keypools";
    pub const PROVIDERS: &str = "/api/v1/providers";
    pub const PROVIDER_PROTOCOL: &str = "/api/v1/providers/protocol";
    pub const PROVIDERS_QUOTA: &str = "/api/v1/providers/quota";
    pub const PROVIDERS_QUOTA_REFRESH: &str = "/api/v1/providers/quota/refresh";
    pub const PROVIDERS_MODELS: &str = "/api/v1/providers/models";
    pub const PROVIDERS_MODELS_REFRESH: &str = "/api/v1/providers/models/refresh";
    pub const PROVIDERS_MODELS_SELECTION: &str = "/api/v1/providers/models/selection";
    pub const PROVIDERS_MODELS_CUSTOM: &str = "/api/v1/providers/models/custom";
    pub const MODELS_DETAILED: &str = "/api/v1/models/detailed";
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
    pub const MCP_REGISTRY_SEARCH: &str = "/api/v1/mcp/registries/search";
    pub const MCP_REGISTRY_PREVIEW: &str = "/api/v1/mcp/registries/preview";
    pub const MCP_REGISTRY_CONFIRM: &str = "/api/v1/mcp/registries/confirm";
    pub const INSTALL: &str = "/api/v1/plugins/install";
    pub const STORAGE: &str = "/api/v1/storage";
    pub const STORAGE_CLEAR_CACHE: &str = "/api/v1/storage/clear-cache";
    pub const SHUTDOWN: &str = "/api/v1/shutdown";
    pub const LOGS_FILES: &str = "/api/v1/logs/files";
    pub const LOGS_TAIL: &str = "/api/v1/logs/tail";
    pub const LOGS_CLEAR: &str = "/api/v1/logs/clear";
    pub const PEERS: &str = "/api/v1/peers";
    pub const FEDERATION_CATALOG: &str = "/v1/federation/catalog";
    pub const FEDERATION_QUOTA: &str = "/v1/federation/quota";
    pub const FEDERATION_QUOTA_REFRESH: &str = "/v1/federation/quota/refresh";
    pub const ZONE_PROFILES: &str = "/api/v1/zone-profiles";
    pub const REQUESTS: &str = "/api/v1/requests";
    pub const REQUESTS_INFLIGHT: &str = "/api/v1/requests/inflight";
    pub const USAGE_SUMMARY: &str = "/api/v1/usage/summary";
    pub const USAGE_TRACES: &str = "/api/v1/usage/traces";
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
    pub const AGENTS: &str = "/api/v1/agents";
    pub const AGENTS_REDETECT: &str = "/api/v1/agents/redetect";
    pub const AGENTS_LABELS: &str = "/api/v1/agents/labels";
    pub const MATRIX: &str = "/api/v1/matrix";
    pub const MATRIX_ROWS_BATCH: &str = "/api/v1/matrix/rows/batch";
    pub const SKILLS_EXTERNAL: &str = "/api/v1/skills/external";
    pub const SKILLS_EXTERNAL_ADOPT: &str = "/api/v1/skills/external/adopt";
    pub const SKILLS_EXTERNAL_CLEANUP: &str = "/api/v1/skills/external/cleanup";
    pub const SKILLS_IMPORT_FILES: &str = "/api/v1/skills/import-files";
    pub const SKILLS_SEARCH: &str = "/api/v1/skills/search";
    pub const SKILLS_DISCOVER: &str = "/api/v1/skills/discover";
    pub const SKILLS_REVIEW: &str = "/api/v1/skills/review";
    pub const SKILLS_CONFIRM: &str = "/api/v1/skills/confirm";
    pub const SKILLS_BATCH_INSTALL: &str = "/api/v1/skills/batch-install";
    pub const SKILLS_WARNINGS: &str = "/api/v1/skills/warnings";
    pub const SKILLS_SUMMARIES: &str = "/api/v1/skills/summaries";
    pub const SKILLS_UPDATE_SAFE: &str = "/api/v1/skills/update-safe";
    pub const PLUGINS_CATALOG_ICONS: &str = "/api/v1/plugins/catalog/icons";
    pub const PLUGINS_UPDATE_SAFE: &str = "/api/v1/plugins/update-safe";
    pub const PLUGINS_INSTALL_RECOMMENDED: &str = "/api/v1/plugins/install-recommended";
    pub const LOCAL_IMPORT_PROBE: &str = "/api/v1/local-import/probe";
    pub const HUB_MCP_PREPARE_ADD: &str = "/api/v1/hub/mcp/prepare-add";
    pub const HUB_MCP_PREPARE_UPDATE: &str = "/api/v1/hub/mcp/prepare-update";
    pub const HUB_PROVIDER_STD_SAVE: &str = "/api/v1/hub/provider-std/save";
    pub const HUB_PROVIDER_STD_DELETE: &str = "/api/v1/hub/provider-std/delete";
    pub const HUB_ROUTER_SAVE: &str = "/api/v1/hub/router/save";
    pub const OTA_STATUS: &str = "/api/v1/ota/status";
    pub const OTA_PREFS: &str = "/api/v1/ota/prefs";
    pub const OTA_CHECK: &str = "/api/v1/ota/check";
    pub const OTA_DOWNLOAD: &str = "/api/v1/ota/download";
    pub const OTA_APPLY: &str = "/api/v1/ota/apply";
    pub const SYSTEM_INFO: &str = "/api/v1/system/info";

    macro_rules! path_fn {
        ($name:ident($($arg:ident: $ty:ty),*) => $fmt:literal) => {
            pub fn $name($($arg: $ty),*) -> String { format!($fmt) }
        };
    }

    path_fn!(agent_policy(plugin_id: &str) => "/api/v1/agents/{plugin_id}/policy");
    path_fn!(agent_probe_pending(plugin_id: &str) => "/api/v1/agents/{plugin_id}/probe-pending");
    path_fn!(agent_preview_changes(plugin_id: &str) => "/api/v1/agents/{plugin_id}/preview-changes");
    path_fn!(agent_rollback(plugin_id: &str) => "/api/v1/agents/{plugin_id}/rollback");
    path_fn!(agent_launch_cmd(plugin_id: &str) => "/api/v1/agents/{plugin_id}/launch-cmd");
    path_fn!(agent_context_cap(agent_id: &str) => "/api/v1/agents/{agent_id}/context-cap");
    path_fn!(matrix_entry(capability: &str, entry_id: &str) => "/api/v1/matrix/{capability}/{entry_id}");
    path_fn!(plugin_curated_meta(id: &str, kind: &str) => "/api/v1/plugins/{id}/curated-meta/{kind}");
    path_fn!(provider_finish_local_import(plugin: &str, provider: &str) => "/api/v1/providers/{plugin}/{provider}/finish-local-import");
    path_fn!(skill(id: &str) => "/api/v1/skills/{id}");
    path_fn!(skill_markdown(id: &str) => "/api/v1/skills/{id}/markdown");
    path_fn!(observer_flush(id: &str) => "/api/v1/observers/{id}/flush");
    path_fn!(zone_profile(id: &str) => "/api/v1/zone-profiles/{id}");
    path_fn!(peer(id: &str) => "/api/v1/peers/{id}");
    path_fn!(peer_probe(id: &str) => "/api/v1/peers/{id}/probe");
    path_fn!(plugin(id: &str, action: &str) => "/api/v1/plugins/{id}/{action}");
    path_fn!(plugin_root(id: &str) => "/api/v1/plugins/{id}");
    path_fn!(settings(id: &str, module: &str) => "/api/v1/plugins/{id}/settings/{module}");
    path_fn!(plugin_ui(id: &str, method: &str) => "/api/v1/plugins/{id}/ui/{method}");
    path_fn!(pool_keys(plugin: &str, pool: &str) => "/api/v1/keypools/{plugin}/{pool}/keys");
    path_fn!(pool_key(plugin: &str, pool: &str, key_id: u64) => "/api/v1/keypools/{plugin}/{pool}/keys/{key_id}");
    path_fn!(pool_strategy(plugin: &str, pool: &str) => "/api/v1/keypools/{plugin}/{pool}/strategy");
    path_fn!(provider_authorize(plugin: &str, provider: &str) => "/api/v1/providers/{plugin}/{provider}/authorize");
    path_fn!(provider_finish(plugin: &str, provider: &str) => "/api/v1/providers/{plugin}/{provider}/finish");
    path_fn!(mcp_server(id: &str) => "/api/v1/mcp/servers/{id}");
    path_fn!(mcp_server_test(id: &str) => "/api/v1/mcp/servers/{id}/test");
    path_fn!(mcp_server_oauth_authorize(id: &str) => "/api/v1/mcp/servers/{id}/oauth/authorize");
    path_fn!(mcp_server_oauth_finish(id: &str) => "/api/v1/mcp/servers/{id}/oauth/finish");
    path_fn!(mcp_server_oauth_logout(id: &str) => "/api/v1/mcp/servers/{id}/oauth/logout");
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[deser(rename_all = "snake_case")]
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
        let trimmed = host.trim().trim_end_matches('.');
        let unbracketed = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(trimmed);
        let lower = unbracketed.to_ascii_lowercase();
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
                    if v6.is_loopback() || v6.is_unspecified() {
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
        let trimmed = url.trim();
        let has_scheme = trimmed.contains("://");
        let authority = trimmed
            .split_once("://")
            .map_or(trimmed, |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        if !has_scheme && host_port.parse::<std::net::IpAddr>().is_ok() {
            return Self::classify_host(host_port);
        }
        let host = if host_port.starts_with('[') {
            host_port.trim_start_matches('[').split(']').next()
        } else {
            host_port.split(':').next()
        }
        .unwrap_or_default();
        Self::classify_host(host)
    }
}

fn classify_ipv4_zone(v4: std::net::Ipv4Addr) -> NetworkZone {
    let o = v4.octets();
    if v4.is_loopback() || v4.is_unspecified() {
        NetworkZone::Local
    } else if v4.is_private() || v4.is_link_local() || (o[0] == 100 && (64..=127).contains(&o[1])) {
        NetworkZone::Intranet
    } else {
        NetworkZone::External
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[deser(rename_all = "snake_case")]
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

    pub fn is_default(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WebSearchPolicyDto {
    #[deser(default)]
    pub mode: WebSearchMode,
    #[deser(default, skip_serializing_if = BTreeMap::is_empty)]
    pub per_provider: BTreeMap<String, WebSearchMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelWebSearchCapability {
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub protocols: Vec<String>,
    #[deser(default = default_true())]
    pub with_function_tools: bool,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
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
#[deser(default)]
pub struct GatewayCapabilities {
    pub protocol_version: u32,
    pub gateway_os: String,
    pub gateway_arch: String,
    pub host_local_fs: bool,
    pub ota_supported: bool,
    pub sync_supported: bool,
    pub plugins_supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Status {
    pub version: String,
    #[deser(default)]
    pub instance_id: String,
    #[deser(default)]
    pub zone: NetworkZone,
    #[deser(default)]
    pub federation_protocol_version: u32,
    #[deser(default)]
    pub capabilities: GatewayCapabilities,
    pub inference_addr: String,
    pub admin_addr: String,
    pub uptime_secs: u64,
    pub safe_mode: bool,
    pub revision: u64,
    #[deser(default = default_true())]
    pub mcp_enabled: bool,
    #[deser(default)]
    pub skills_enabled: bool,
    #[deser(default)]
    pub router_enabled: bool,
    #[deser(default)]
    pub web_search_mode: WebSearchMode,
    #[deser(default)]
    pub active_requests: u64,
    #[deser(default)]
    pub idle_secs: u64,
    #[deser(default)]
    pub headless: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
pub enum PluginHostKind {
    #[default]
    Gateway,
    Local,
}

impl PluginHostKind {
    pub fn for_slots(slots: &[String]) -> Self {
        if slots.iter().any(|s| s == "skills" || s == "agent") {
            Self::Local
        } else {
            Self::Gateway
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Gateway => "后台服务",
            Self::Local => "本机",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(tag = "state", rename_all = "snake_case")]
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[deser(deserialize_as = deser::adapters::FromInto<PluginInfoWire>)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub kind: String,
    pub slots: Vec<SlotInfo>,
    pub sha256: Option<String>,
    pub source: String,
    pub enabled: bool,
    pub state: PluginState,
    pub ui: Option<PluginUi>,
    pub capabilities: Value,
    pub icon_svg: Option<String>,
    pub pinned: bool,
    pub can_rollback: bool,
    pub host: PluginHostKind,
    pub ui_label: Option<String>,
    pub agent_paths: Vec<String>,
}

struct PluginInfoEmitter<'a> {
    info: &'a PluginInfo,
    index: u8,
}

impl deser::ser::StructEmitter for PluginInfoEmitter<'_> {
    fn next(
        &mut self,
        _state: &mut deser::State,
    ) -> Result<Option<(std::borrow::Cow<'_, str>, deser::ser::SerializeHandle<'_>)>, deser::Error>
    {
        use std::borrow::Cow;

        use deser::ser::SerializeHandle;

        loop {
            let idx = self.index;
            self.index += 1;
            let info = self.info;
            let field: Option<(&'static str, SerializeHandle<'_>)> = match idx {
                0 => Some(("id", SerializeHandle::to(&info.id))),
                1 => Some(("name", SerializeHandle::to(&info.name))),
                2 => Some(("description", SerializeHandle::to(&info.description))),
                3 => Some(("version", SerializeHandle::to(&info.version))),
                4 => Some(("kind", SerializeHandle::to(&info.kind))),
                5 => Some(("slots", SerializeHandle::to(&info.slots))),
                6 => Some(("sha256", SerializeHandle::to(&info.sha256))),
                7 => Some(("source", SerializeHandle::to(&info.source))),
                8 => Some(("enabled", SerializeHandle::to(&info.enabled))),
                9 => {
                    let s: &'static &'static str = match &info.state {
                        PluginState::Active { .. } => &"active",
                        PluginState::Inactive => &"inactive",
                        PluginState::PendingConfirmation { .. } => &"pending_confirmation",
                        PluginState::Rejected { .. } => &"rejected",
                        PluginState::Quarantined => &"quarantined",
                        PluginState::Failed { .. } => &"failed",
                    };
                    Some(("state", SerializeHandle::to(s)))
                }
                10 => match &info.state {
                    PluginState::Active { instantiated } => {
                        Some(("instantiated", SerializeHandle::to(instantiated)))
                    }
                    _ => continue,
                },
                11 => match &info.state {
                    PluginState::PendingConfirmation { reasons } if !reasons.is_empty() => {
                        Some(("reasons", SerializeHandle::to(reasons)))
                    }
                    _ => continue,
                },
                12 => match &info.state {
                    PluginState::Rejected { reason } | PluginState::Failed { reason } => {
                        Some(("reason", SerializeHandle::to(reason)))
                    }
                    _ => continue,
                },
                13 => Some(("ui", SerializeHandle::to(&info.ui))),
                14 => Some(("capabilities", SerializeHandle::to(&info.capabilities))),
                15 => match &info.icon_svg {
                    Some(svg) => Some(("icon_svg", SerializeHandle::to(svg))),
                    None => continue,
                },
                16 => {
                    if info.pinned {
                        Some(("pinned", SerializeHandle::to(&info.pinned)))
                    } else {
                        continue;
                    }
                }
                17 => {
                    if info.can_rollback {
                        Some(("can_rollback", SerializeHandle::to(&info.can_rollback)))
                    } else {
                        continue;
                    }
                }
                18 => Some(("host", SerializeHandle::to(&info.host))),
                19 => match &info.ui_label {
                    Some(label) => Some(("ui_label", SerializeHandle::to(label))),
                    None => continue,
                },
                20 => {
                    if !info.agent_paths.is_empty() {
                        Some(("agent_paths", SerializeHandle::to(&info.agent_paths)))
                    } else {
                        continue;
                    }
                }
                _ => return Ok(None),
            };
            if let Some((k, v)) = field {
                return Ok(Some((Cow::Borrowed(k), v)));
            }
        }
    }
}

impl Serialize for PluginInfo {
    fn serialize<'a>(
        value: &'a Self,
        state: &mut deser::State,
    ) -> Result<deser::ser::Emit<'a>, deser::Error> {
        Ok(deser::ser::Emit::structure(
            PluginInfoEmitter {
                info: value,
                index: 0,
            },
            state,
        ))
    }
}

#[derive(Deserialize)]
struct PluginInfoWire {
    id: String,
    name: String,
    #[deser(default)]
    description: String,
    version: String,
    kind: String,
    slots: Vec<SlotInfo>,
    sha256: Option<String>,
    source: String,
    enabled: bool,
    #[deser(default)]
    state: String,
    #[deser(default)]
    instantiated: Option<bool>,
    #[deser(default)]
    reasons: Vec<String>,
    #[deser(default)]
    reason: Option<String>,
    ui: Option<PluginUi>,
    capabilities: Value,
    #[deser(default)]
    icon_svg: Option<String>,
    #[deser(default)]
    pinned: bool,
    #[deser(default)]
    can_rollback: bool,
    #[deser(default)]
    host: PluginHostKind,
    #[deser(default)]
    ui_label: Option<String>,
    #[deser(default)]
    agent_paths: Vec<String>,
}

impl From<PluginInfoWire> for PluginInfo {
    fn from(w: PluginInfoWire) -> Self {
        let state = match w.state.as_str() {
            "active" => PluginState::Active {
                instantiated: w.instantiated.unwrap_or(false),
            },
            "pending_confirmation" => PluginState::PendingConfirmation { reasons: w.reasons },
            "rejected" => PluginState::Rejected {
                reason: w.reason.unwrap_or_default(),
            },
            "quarantined" => PluginState::Quarantined,
            "failed" => PluginState::Failed {
                reason: w.reason.unwrap_or_default(),
            },
            _ => PluginState::Inactive,
        };
        Self {
            id: w.id,
            name: w.name,
            description: w.description,
            version: w.version,
            kind: w.kind,
            slots: w.slots,
            sha256: w.sha256,
            source: w.source,
            enabled: w.enabled,
            state,
            ui: w.ui,
            capabilities: w.capabilities,
            icon_svg: w.icon_svg,
            pinned: w.pinned,
            can_rollback: w.can_rollback,
            host: w.host,
            ui_label: w.ui_label,
            agent_paths: w.agent_paths,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConfirmRequest {
    pub expected_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NewKeyRequest {
    pub label: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub agent: Option<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub models: Vec<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub allowed_zones: Vec<NetworkZone>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub allowed_envs: Vec<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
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
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub agent: Option<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub allowed_zones: Vec<NetworkZone>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub allowed_envs: Vec<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub profile: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ZoneProfile {
    pub id: String,
    #[deser(default)]
    pub label: String,
    #[deser(default)]
    pub allowed_zones: Vec<NetworkZone>,
    #[deser(default)]
    pub allowed_envs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Event {
    pub event: String,
    pub revision: u64,
    #[deser(default)]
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
