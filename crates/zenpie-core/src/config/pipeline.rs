use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::default_true;

/// 默认中间件回调超时（毫秒，10-middleware-and-observer.md 的「请求处理链」一节）。
pub const DEFAULT_MIDDLEWARE_TIMEOUT_MS: u64 = 2000;
/// 默认观察者回调超时（毫秒，10-middleware-and-observer.md 的「用量统计」一节）。
pub const DEFAULT_OBSERVER_TIMEOUT_MS: u64 = 3000;
/// 默认观察者独立有界队列容量（10-middleware-and-observer.md 的「用量统计」一节）。
pub const DEFAULT_OBSERVER_QUEUE_CAPACITY: usize = 1024;
/// 观察者独立有界队列硬上限（10-middleware-and-observer.md 的「用量统计」一节）。
pub const MAX_OBSERVER_QUEUE_CAPACITY: usize = 8192;
/// 默认观察者定时刷盘周期（秒，10-middleware-and-observer.md 的「用量统计」一节）。
pub const DEFAULT_OBSERVER_FLUSH_INTERVAL_SECS: u64 = 30;

/// 默认观察者订阅的标准事件集合（10-middleware-and-observer.md 的「用量统计」一节）。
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

/// `gateway.json` 中单个中间件的编排记录（10-middleware-and-observer.md 的「请求处理链」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiddlewareConfigRecord {
    /// 插件 id。
    pub plugin_id: String,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅的入口面（`"inference"` / `"mcp"`）。
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<String>,
    /// 出错策略（`"fail_open"` / `"fail_closed"`）。
    #[serde(default = "default_on_error")]
    pub on_error: String,
    /// 单次回调超时（毫秒）。
    #[serde(default = "default_mw_timeout_ms")]
    pub timeout_ms: u64,
}

impl MiddlewareConfigRecord {
    /// 以规范默认值创建一条中间件编排记录。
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

/// `gateway.json` 中单个观察者的订阅记录（10-middleware-and-observer.md 的「请求处理链」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverConfigRecord {
    /// 插件 id。
    pub plugin_id: String,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅的事件类型白名单。
    #[serde(default = "default_obs_events")]
    pub events: Vec<String>,
    /// 独立有界队列容量（`1..=8192`）。
    #[serde(default = "default_obs_queue_capacity")]
    pub queue_capacity: usize,
    /// 定时 `flush()` 周期（秒）。
    #[serde(default = "default_obs_flush_secs")]
    pub flush_interval_secs: u64,
    /// 单次回调超时（毫秒）。
    #[serde(default = "default_obs_timeout_ms")]
    pub timeout_ms: u64,
}

impl ObserverConfigRecord {
    /// 以规范默认值创建一条观察者订阅记录。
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

/// `gateway.json` 中的 `pipeline` 节点（10-middleware-and-observer.md 的「请求处理链」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineConfigRecord {
    /// 有序中间件编排列表（外层在前，内层在后）。
    #[serde(default)]
    pub middlewares: Vec<MiddlewareConfigRecord>,
    /// 观察者订阅列表。
    #[serde(default)]
    pub observers: Vec<ObserverConfigRecord>,
}

impl PipelineConfigRecord {
    /// 是否为空（用于精简 `gateway.json` 序列化输出）。
    pub fn is_empty(&self) -> bool {
        self.middlewares.is_empty() && self.observers.is_empty()
    }

    /// 新激活的 `middleware.*` 插件未在编排中时，按默认配置追加至末尾（10-middleware-and-observer.md 的「请求处理链」一节）。
    pub fn ensure_middleware(&mut self, plugin_id: &str) -> bool {
        if self.middlewares.iter().any(|m| m.plugin_id == plugin_id) {
            return false;
        }
        self.middlewares
            .push(MiddlewareConfigRecord::with_defaults(plugin_id));
        true
    }

    /// 新激活的 `observer.*` 插件未在编排中时，按默认配置追加至末尾（10-middleware-and-observer.md 的「请求处理链」一节）。
    pub fn ensure_observer(&mut self, plugin_id: &str) -> bool {
        if self.observers.iter().any(|o| o.plugin_id == plugin_id) {
            return false;
        }
        self.observers
            .push(ObserverConfigRecord::with_defaults(plugin_id));
        true
    }

    /// 校验编排配置合法性。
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

/// `protocol` 独占槽位默认并发实例数（12-protocol-translation.md 的「一个请求怎么被转换」一节）。
pub const DEFAULT_PROTOCOL_MAX_INSTANCES: usize = 32;
/// `protocol` 独占槽位最大并发实例数硬上限。
pub const MAX_PROTOCOL_MAX_INSTANCES: usize = 128;

fn default_lossy_mode() -> String {
    "best_effort".into()
}

fn default_protocol_max_instances() -> usize {
    DEFAULT_PROTOCOL_MAX_INSTANCES
}

/// `gateway.json` 中的协议转换配置段（12-protocol-translation.md）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolConfigRecord {
    /// 不对称特性降级策略：`best_effort` / `strict`。
    #[serde(default = "default_lossy_mode")]
    pub lossy_mode: String,
    /// `best_effort` 出现告警时是否附加 `X-Zenpie-Translation-Warnings` 响应头。
    #[serde(default = "default_true")]
    pub expose_warning_header: bool,
    /// `protocol` 槽位并发实例池上限（1..=128，默认 32）。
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
    /// 是否与默认值完全一致（默认时不冗余写入 `gateway.json`）。
    pub fn is_default(&self) -> bool {
        self.lossy_mode == "best_effort"
            && self.expose_warning_header
            && self.max_instances == DEFAULT_PROTOCOL_MAX_INSTANCES
    }

    /// 校验配置合法性。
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
