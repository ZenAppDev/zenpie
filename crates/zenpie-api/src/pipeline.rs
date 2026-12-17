use serde::{Deserialize, Serialize};

use crate::default_true;

pub const DEFAULT_OBSERVER_EVENTS: &[&str] = &[
    "request.started",
    "request.completed",
    "request.failed",
    "keypool.outcome",
    "mcp.tool_called",
    "plugin.lifecycle",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MiddlewareErrorPolicy {
    #[default]
    FailOpen,
    FailClosed,
}

impl MiddlewareErrorPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FailOpen => "fail_open",
            Self::FailClosed => "fail_closed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PipelineSurface {
    #[default]
    Inference,
    Mcp,
}

impl PipelineSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inference => "inference",
            Self::Mcp => "mcp",
        }
    }
}

fn default_surfaces() -> Vec<PipelineSurface> {
    vec![PipelineSurface::Inference, PipelineSurface::Mcp]
}

fn default_middleware_timeout_ms() -> u64 {
    2000
}

fn default_observer_events() -> Vec<String> {
    DEFAULT_OBSERVER_EVENTS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_observer_queue_capacity() -> usize {
    1024
}

fn default_observer_flush_interval_secs() -> u64 {
    30
}

fn default_observer_timeout_ms() -> u64 {
    3000
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiddlewareBinding {
    pub plugin_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<PipelineSurface>,
    #[serde(default)]
    pub on_error: MiddlewareErrorPolicy,
    #[serde(default = "default_middleware_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for MiddlewareBinding {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            enabled: true,
            surfaces: default_surfaces(),
            on_error: MiddlewareErrorPolicy::FailOpen,
            timeout_ms: default_middleware_timeout_ms(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverBinding {
    pub plugin_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_observer_events")]
    pub events: Vec<String>,
    #[serde(default = "default_observer_queue_capacity")]
    pub queue_capacity: usize,
    #[serde(default = "default_observer_flush_interval_secs")]
    pub flush_interval_secs: u64,
    #[serde(default = "default_observer_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for ObserverBinding {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            enabled: true,
            events: default_observer_events(),
            queue_capacity: default_observer_queue_capacity(),
            flush_interval_secs: default_observer_flush_interval_secs(),
            timeout_ms: default_observer_timeout_ms(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineConfig {
    #[serde(default)]
    pub middlewares: Vec<MiddlewareBinding>,
    #[serde(default)]
    pub observers: Vec<ObserverBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MiddlewareRuntimeStatus {
    pub plugin_id: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<PipelineSurface>,
    #[serde(default)]
    pub on_error: MiddlewareErrorPolicy,
    #[serde(default = "default_middleware_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub requests_processed: u64,
    #[serde(default)]
    pub short_circuited: u64,
    #[serde(default)]
    pub error_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ObserverCircuitState {
    #[default]
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObserverRuntimeStatus {
    pub plugin_id: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default = "default_observer_queue_capacity")]
    pub queue_capacity: usize,
    #[serde(default = "default_observer_flush_interval_secs")]
    pub flush_interval_secs: u64,
    #[serde(default = "default_observer_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub queued: usize,
    #[serde(default)]
    pub delivered_events: u64,
    #[serde(default)]
    pub dropped_events: u64,
    #[serde(default)]
    pub error_count: u64,
    #[serde(default)]
    pub circuit_state: ObserverCircuitState,
    #[serde(default)]
    pub circuit_open_drops: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_flushed_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineStatus {
    #[serde(default)]
    pub middlewares: Vec<MiddlewareRuntimeStatus>,
    #[serde(default)]
    pub observers: Vec<ObserverRuntimeStatus>,
    #[serde(default)]
    pub live_body_handles: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObserverFlushResult {
    pub plugin_id: String,
    #[serde(default)]
    pub flushed: bool,
    #[serde(default)]
    pub delivered_events: u64,
    #[serde(default)]
    pub dropped_events: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub mod protocol_headers {
    pub const TRANSLATION_WARNINGS: &str = "x-zenpie-translation-warnings";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolLossyMode {
    #[default]
    BestEffort,
    Strict,
}

impl ProtocolLossyMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BestEffort => "best_effort",
            Self::Strict => "strict",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "best_effort" => Some(Self::BestEffort),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }
}

pub const DEFAULT_PROTOCOL_MAX_INSTANCES: usize = 32;
pub const MAX_PROTOCOL_INSTANCES: usize = 128;

fn default_protocol_max_instances() -> usize {
    DEFAULT_PROTOCOL_MAX_INSTANCES
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolConfig {
    #[serde(default)]
    pub lossy_mode: ProtocolLossyMode,
    #[serde(default = "default_true")]
    pub expose_warning_header: bool,
    #[serde(default = "default_protocol_max_instances")]
    pub max_instances: usize,
}

impl Default for ProtocolConfig {
    fn default() -> Self {
        Self {
            lossy_mode: ProtocolLossyMode::BestEffort,
            expose_warning_header: true,
            max_instances: default_protocol_max_instances(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolPair {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolEndpointSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_path: Option<String>,
    #[serde(default)]
    pub path_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_action_suffix: Option<String>,
    #[serde(default)]
    pub error_style: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_passthrough: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_api_aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_headers: Vec<String>,
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub allow_query_api_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_native_web_search_with_function_tools: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolCapabilities {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub protocols: Vec<String>,
    #[serde(default)]
    pub pairs: Vec<ProtocolPair>,
    #[serde(default)]
    pub endpoints: Vec<ProtocolEndpointSpec>,
    #[serde(default)]
    pub supports_strict: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_exhausted_markers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_search_markers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_markers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_plugin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ProtocolCapabilities>,
    #[serde(default)]
    pub config: ProtocolConfig,
    #[serde(default)]
    pub active_streams: usize,
    #[serde(default)]
    pub max_instances: usize,
    #[serde(default)]
    pub translations_ok: u64,
    #[serde(default)]
    pub translations_failed: u64,
}
