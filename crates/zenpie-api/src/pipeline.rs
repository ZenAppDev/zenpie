use deser::{Deserialize, Serialize};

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
#[deser(rename_all = "snake_case")]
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
#[deser(rename_all = "snake_case")]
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
    #[deser(default = default_true())]
    pub enabled: bool,
    #[deser(default = default_surfaces())]
    pub surfaces: Vec<PipelineSurface>,
    #[deser(default)]
    pub on_error: MiddlewareErrorPolicy,
    #[deser(default = default_middleware_timeout_ms())]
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
    #[deser(default = default_true())]
    pub enabled: bool,
    #[deser(default = default_observer_events())]
    pub events: Vec<String>,
    #[deser(default = default_observer_queue_capacity())]
    pub queue_capacity: usize,
    #[deser(default = default_observer_flush_interval_secs())]
    pub flush_interval_secs: u64,
    #[deser(default = default_observer_timeout_ms())]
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
#[deser(default)]
pub struct PipelineConfig {
    pub middlewares: Vec<MiddlewareBinding>,
    pub observers: Vec<ObserverBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MiddlewareRuntimeStatus {
    pub plugin_id: String,
    #[deser(default)]
    pub active: bool,
    #[deser(default = default_true())]
    pub enabled: bool,
    #[deser(default = default_surfaces())]
    pub surfaces: Vec<PipelineSurface>,
    #[deser(default)]
    pub on_error: MiddlewareErrorPolicy,
    #[deser(default = default_middleware_timeout_ms())]
    pub timeout_ms: u64,
    #[deser(default)]
    pub requests_processed: u64,
    #[deser(default)]
    pub short_circuited: u64,
    #[deser(default)]
    pub error_count: u64,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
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
    #[deser(default)]
    pub active: bool,
    #[deser(default = default_true())]
    pub enabled: bool,
    #[deser(default)]
    pub events: Vec<String>,
    #[deser(default = default_observer_queue_capacity())]
    pub queue_capacity: usize,
    #[deser(default = default_observer_flush_interval_secs())]
    pub flush_interval_secs: u64,
    #[deser(default = default_observer_timeout_ms())]
    pub timeout_ms: u64,
    #[deser(default)]
    pub queued: usize,
    #[deser(default)]
    pub delivered_events: u64,
    #[deser(default)]
    pub dropped_events: u64,
    #[deser(default)]
    pub error_count: u64,
    #[deser(default)]
    pub circuit_state: ObserverCircuitState,
    #[deser(default)]
    pub circuit_open_drops: u64,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub last_error: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub last_flushed_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct PipelineStatus {
    pub middlewares: Vec<MiddlewareRuntimeStatus>,
    pub observers: Vec<ObserverRuntimeStatus>,
    pub live_body_handles: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObserverFlushResult {
    pub plugin_id: String,
    #[deser(default)]
    pub flushed: bool,
    #[deser(default)]
    pub delivered_events: u64,
    #[deser(default)]
    pub dropped_events: u64,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub error: Option<String>,
}

pub mod protocol_headers {
    pub const TRANSLATION_WARNINGS: &str = "x-zenpie-translation-warnings";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[deser(rename_all = "snake_case")]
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
#[deser(default)]
pub struct ProtocolConfig {
    pub lossy_mode: ProtocolLossyMode,
    #[deser(default = default_true())]
    pub expose_warning_header: bool,
    #[deser(default = default_protocol_max_instances())]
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
    #[deser(default)]
    pub streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolEndpointSpec {
    pub id: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub label: Option<String>,
    #[deser(default)]
    pub aliases: Vec<String>,
    #[deser(default)]
    pub method: String,
    #[deser(default)]
    pub path: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub stream_path: Option<String>,
    #[deser(default)]
    pub path_prefixes: Vec<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub stream_action_suffix: Option<String>,
    #[deser(default)]
    pub error_style: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub is_passthrough: Option<bool>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub supported_api_aliases: Vec<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub auth_headers: Vec<String>,
    #[deser(default, skip_serializing_if = crate::is_false)]
    pub allow_query_api_key: bool,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub supports_native_web_search_with_function_tools: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[deser(default)]
pub struct ProtocolCapabilities {
    pub schema_version: u32,
    pub protocols: Vec<String>,
    pub pairs: Vec<ProtocolPair>,
    pub endpoints: Vec<ProtocolEndpointSpec>,
    pub supports_strict: bool,
    #[deser(skip_serializing_if = Vec::is_empty)]
    pub quota_exhausted_markers: Vec<String>,
    #[deser(skip_serializing_if = Vec::is_empty)]
    pub web_search_markers: Vec<String>,
    #[deser(skip_serializing_if = Vec::is_empty)]
    pub reasoning_markers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[deser(default)]
pub struct ProtocolStatus {
    #[deser(skip_serializing_if = Option::is_none)]
    pub active_plugin: Option<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub generation: Option<u64>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub capabilities: Option<ProtocolCapabilities>,
    pub config: ProtocolConfig,
    pub active_streams: usize,
    pub max_instances: usize,
    pub translations_ok: u64,
    pub translations_failed: u64,
}
