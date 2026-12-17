use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::default_true;

pub const DEFAULT_MIDDLEWARE_TIMEOUT_MS: u64 = 2000;
pub const DEFAULT_OBSERVER_TIMEOUT_MS: u64 = 3000;
pub const DEFAULT_OBSERVER_QUEUE_CAPACITY: usize = 1024;
pub const MAX_OBSERVER_QUEUE_CAPACITY: usize = 8192;
pub const DEFAULT_OBSERVER_FLUSH_INTERVAL_SECS: u64 = 30;

pub const DEFAULT_OBSERVER_EVENTS: &[&str] = &[
    "request.started",
    "request.completed",
    "request.failed",
    "keypool.outcome",
    "mcp.tool_called",
    "plugin.lifecycle",
];

fn default_surfaces() -> Vec<String> {
    vec!["inference".into(), "mcp".into()]
}

fn default_on_error() -> String {
    "fail_open".into()
}

fn default_mw_timeout_ms() -> u64 {
    DEFAULT_MIDDLEWARE_TIMEOUT_MS
}

fn default_obs_events() -> Vec<String> {
    DEFAULT_OBSERVER_EVENTS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

fn default_obs_queue_capacity() -> usize {
    DEFAULT_OBSERVER_QUEUE_CAPACITY
}

fn default_obs_flush_secs() -> u64 {
    DEFAULT_OBSERVER_FLUSH_INTERVAL_SECS
}

fn default_obs_timeout_ms() -> u64 {
    DEFAULT_OBSERVER_TIMEOUT_MS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiddlewareConfigRecord {
    pub plugin_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<String>,
    #[serde(default = "default_on_error")]
    pub on_error: String,
    #[serde(default = "default_mw_timeout_ms")]
    pub timeout_ms: u64,
}

impl MiddlewareConfigRecord {
    pub fn with_defaults(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            enabled: true,
            surfaces: default_surfaces(),
            on_error: default_on_error(),
            timeout_ms: default_mw_timeout_ms(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverConfigRecord {
    pub plugin_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_obs_events")]
    pub events: Vec<String>,
    #[serde(default = "default_obs_queue_capacity")]
    pub queue_capacity: usize,
    #[serde(default = "default_obs_flush_secs")]
    pub flush_interval_secs: u64,
    #[serde(default = "default_obs_timeout_ms")]
    pub timeout_ms: u64,
}

impl ObserverConfigRecord {
    pub fn with_defaults(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            enabled: true,
            events: default_obs_events(),
            queue_capacity: default_obs_queue_capacity(),
            flush_interval_secs: default_obs_flush_secs(),
            timeout_ms: default_obs_timeout_ms(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineConfigRecord {
    #[serde(default)]
    pub middlewares: Vec<MiddlewareConfigRecord>,
    #[serde(default)]
    pub observers: Vec<ObserverConfigRecord>,
}

impl PipelineConfigRecord {
    pub fn is_empty(&self) -> bool {
        self.middlewares.is_empty() && self.observers.is_empty()
    }

    pub fn ensure_middleware(&mut self, plugin_id: &str) -> bool {
        if self.middlewares.iter().any(|m| m.plugin_id == plugin_id) {
            return false;
        }
        self.middlewares
            .push(MiddlewareConfigRecord::with_defaults(plugin_id));
        true
    }

    pub fn ensure_observer(&mut self, plugin_id: &str) -> bool {
        if self.observers.iter().any(|o| o.plugin_id == plugin_id) {
            return false;
        }
        self.observers
            .push(ObserverConfigRecord::with_defaults(plugin_id));
        true
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut mw_ids = BTreeSet::new();
        for m in &self.middlewares {
            let id = m.plugin_id.trim();
            if id.is_empty() {
                return Err("中间件 plugin_id 不能为空".into());
            }
            if !mw_ids.insert(id) {
                return Err(format!("中间件 {id} 在编排列表中重复出现"));
            }
            if m.timeout_ms == 0 {
                return Err(format!("中间件 {id} 的 timeout_ms 必须大于 0"));
            }
            if !matches!(m.on_error.as_str(), "fail_open" | "fail_closed") {
                return Err(format!(
                    "中间件 {id} 的 on_error 仅支持 fail_open / fail_closed，收到 `{}`",
                    m.on_error
                ));
            }
            for s in &m.surfaces {
                if !matches!(s.as_str(), "inference" | "mcp") {
                    return Err(format!(
                        "中间件 {id} 的 surface `{s}` 不受支持（仅支持 inference / mcp）"
                    ));
                }
            }
        }
        let mut obs_ids = BTreeSet::new();
        for o in &self.observers {
            let id = o.plugin_id.trim();
            if id.is_empty() {
                return Err("观察者 plugin_id 不能为空".into());
            }
            if !obs_ids.insert(id) {
                return Err(format!("观察者 {id} 在编排列表中重复出现"));
            }
            if o.timeout_ms == 0 {
                return Err(format!("观察者 {id} 的 timeout_ms 必须大于 0"));
            }
            if o.queue_capacity == 0 || o.queue_capacity > MAX_OBSERVER_QUEUE_CAPACITY {
                return Err(format!(
                    "观察者 {id} 的 queue_capacity 须在 1..={MAX_OBSERVER_QUEUE_CAPACITY} 之间"
                ));
            }
        }
        Ok(())
    }
}

pub const DEFAULT_PROTOCOL_MAX_INSTANCES: usize = 32;
pub const MAX_PROTOCOL_MAX_INSTANCES: usize = 128;

fn default_lossy_mode() -> String {
    "best_effort".into()
}

fn default_protocol_max_instances() -> usize {
    DEFAULT_PROTOCOL_MAX_INSTANCES
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolConfigRecord {
    #[serde(default = "default_lossy_mode")]
    pub lossy_mode: String,
    #[serde(default = "default_true")]
    pub expose_warning_header: bool,
    #[serde(default = "default_protocol_max_instances")]
    pub max_instances: usize,
}

impl Default for ProtocolConfigRecord {
    fn default() -> Self {
        Self {
            lossy_mode: default_lossy_mode(),
            expose_warning_header: true,
            max_instances: default_protocol_max_instances(),
        }
    }
}

impl ProtocolConfigRecord {
    pub fn is_default(&self) -> bool {
        self.lossy_mode == "best_effort"
            && self.expose_warning_header
            && self.max_instances == DEFAULT_PROTOCOL_MAX_INSTANCES
    }

    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.lossy_mode.as_str(), "best_effort" | "strict") {
            return Err(format!(
                "无效的 protocol.lossy_mode `{}`，仅支持 best_effort 或 strict",
                self.lossy_mode
            ));
        }
        if self.max_instances == 0 || self.max_instances > MAX_PROTOCOL_MAX_INSTANCES {
            return Err(format!(
                "protocol.max_instances 必须在 1..={MAX_PROTOCOL_MAX_INSTANCES} 之间，当前为 {}",
                self.max_instances
            ));
        }
        Ok(())
    }
}
