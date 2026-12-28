use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use deser::{Deserialize, Serialize};

use crate::{is_false, one};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceToolCall {
    pub name: String,
    #[deser(default, skip_serializing_if = String::is_empty)]
    pub kind: String,
    #[deser(default = one())]
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TraceHop {
    pub target: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub plugin: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub provider: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub peer_id: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub model: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub status: Option<u16>,
    #[deser(default)]
    pub latency_ms: u64,
    pub outcome: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub detail: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub upstream_protocol: Option<String>,
    #[deser(default, skip_serializing_if = is_false)]
    pub translated: bool,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub translation_warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct RouteDecisionTrace {
    pub status: String,
    #[deser(skip_serializing_if = Option::is_none)]
    pub affinity: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub affinity_break_reason: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub chosen_candidate: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub confidence: Option<f64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub effective_timeout_ms: Option<u64>,
    pub latency_ms: u64,
    #[deser(skip_serializing_if = Option::is_none)]
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct RouterStatus {
    #[deser(skip_serializing_if = Option::is_none)]
    pub plugin_id: Option<String>,
    pub groups: Vec<RouterGroupStatus>,
    pub affinity: AffinityStats,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct RouterGroupStatus {
    pub name: String,
    pub sample_count: usize,
    #[deser(skip_serializing_if = Option::is_none)]
    pub p50_ms: Option<u64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub p90_ms: Option<u64>,
    pub effective_timeout_ms: u64,
    pub breaker_state: String,
    pub cooldown_remaining_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct AffinityStats {
    pub entries: usize,
    pub capacity: usize,
    pub hits: u64,
    pub created: u64,
    pub broken: u64,
    pub hit_rate: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RequestTrace {
    pub request_id: String,
    pub instance_id: String,
    pub started_at_ms: u64,
    pub kind: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub agent: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub key_id: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub model: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub protocol: Option<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub via: Vec<String>,
    pub status: u16,
    pub total_ms: u64,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub ttft_ms: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub input_tokens: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub output_tokens: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub cache_read_tokens: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub cache_write_tokens: Option<u64>,
    #[deser(default)]
    pub cross_zone_fallback: bool,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub actual_model: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub served_model: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub reasoning_effort: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub reasoning_tokens: Option<u64>,
    #[deser(default, skip_serializing_if = is_false)]
    pub reasoning_observed: bool,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub stop_reason: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub error_summary: Option<String>,
    #[deser(default)]
    pub hops: Vec<TraceHop>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub decision: Option<RouteDecisionTrace>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub web_search_requests: Option<u32>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub web_search_mode: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub tools_offered: Option<u32>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub tool_calls: Vec<TraceToolCall>,
    #[deser(default, skip_serializing_if = crate::is_zero_f64)]
    pub billed_cost_usd: f64,
    #[deser(default, skip_serializing_if = crate::is_zero_f64)]
    pub list_cost_usd: f64,
    #[deser(default, skip_serializing_if = crate::is_zero_f64)]
    pub cache_saved_usd: f64,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub has_pricing: Option<bool>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub purpose: Option<crate::UsagePurpose>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub purpose_tag: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub billing_mode: Option<crate::BillingMode>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub route_name: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub provider: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub key_label: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub cache_write_1h_tokens: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub first_text_ms: Option<u64>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub generation_ms: Option<u64>,
}

fn default_proxy_target_system() -> ProxyTargetDto {
    ProxyTargetDto::System
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProxyProfileDto {
    pub id: String,
    #[deser(default)]
    pub name: String,
    pub url: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub no_proxy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[deser(as = deser::adapters::DisplayFromStr)]
pub enum ProxyTargetDto {
    #[default]
    Inherit,
    Direct,
    System,
    Profile(String),
}

impl ProxyTargetDto {
    #[must_use]
    pub fn is_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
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

impl fmt::Display for ProxyTargetDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_wire_string())
    }
}

impl FromStr for ProxyTargetDto {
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[deser(default)]
pub struct NetworkScopeRoutesDto {
    #[deser(skip_serializing_if = ProxyTargetDto::is_inherit)]
    pub ota_update: ProxyTargetDto,
    #[deser(skip_serializing_if = ProxyTargetDto::is_inherit)]
    pub git_sync: ProxyTargetDto,
    #[deser(skip_serializing_if = ProxyTargetDto::is_inherit)]
    pub plugin_registry: ProxyTargetDto,
    #[deser(skip_serializing_if = ProxyTargetDto::is_inherit)]
    pub mcp_and_tools: ProxyTargetDto,
}

impl NetworkScopeRoutesDto {
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.ota_update.is_inherit()
            && self.git_sync.is_inherit()
            && self.plugin_registry.is_inherit()
            && self.mcp_and_tools.is_inherit()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[deser(default)]
pub struct NetworkConfigDto {
    #[deser(default = default_proxy_target_system())]
    pub default_target: ProxyTargetDto,
    #[deser(skip_serializing_if = Vec::is_empty)]
    pub proxies: Vec<ProxyProfileDto>,
    pub no_proxy: String,
    #[deser(skip_serializing_if = NetworkScopeRoutesDto::is_default)]
    pub scopes: NetworkScopeRoutesDto,
    #[deser(skip_serializing_if = BTreeMap::is_empty)]
    pub provider_routes: BTreeMap<String, ProxyTargetDto>,
    #[deser(skip_serializing_if = BTreeMap::is_empty)]
    pub agent_routes: BTreeMap<String, ProxyTargetDto>,
    #[deser(skip_serializing_if = BTreeMap::is_empty)]
    pub plugin_routes: BTreeMap<String, ProxyTargetDto>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub effective_source: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub effective_proxy: Option<String>,
}

impl Default for NetworkConfigDto {
    fn default() -> Self {
        Self {
            default_target: ProxyTargetDto::System,
            proxies: Vec::new(),
            no_proxy: String::new(),
            scopes: NetworkScopeRoutesDto::default(),
            provider_routes: BTreeMap::new(),
            agent_routes: BTreeMap::new(),
            plugin_routes: BTreeMap::new(),
            effective_source: None,
            effective_proxy: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct NetworkTestRequest {
    #[deser(skip_serializing_if = Option::is_none)]
    pub config: Option<NetworkConfigDto>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub test_url: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub target: Option<ProxyTargetDto>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct NetworkTestResultDto {
    pub test_url: String,
    pub status: u16,
    pub latency_ms: u64,
    pub mode: String,
    pub source: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub effective_proxy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogFileInfo {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub modified_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogTailResponse {
    pub name: String,
    pub lines: usize,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct ClearLogsResult {
    pub freed_bytes: u64,
    pub removed_files: usize,
    pub truncated_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogEntry {
    #[deser(default)]
    pub ts: u64,
    pub plugin: String,
    pub level: String,
    #[deser(default)]
    pub target: String,
    pub message: String,
}
