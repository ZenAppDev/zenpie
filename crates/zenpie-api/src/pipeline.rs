use serde::{Deserialize, Serialize};

use crate::default_true;

// ------------------------------------------------------------------ 中间件与观察者管线契约（10-middleware-and-observer.md）

/// 默认观察者订阅的标准事件集合（10-middleware-and-observer.md 的「用量统计」一节）。
pub const DEFAULT_OBSERVER_EVENTS: &[&str] = &[
    "request.started",
    "request.completed",
    "request.failed",
    "keypool.outcome",
    "mcp.tool_called",
    "plugin.lifecycle",
];

/// 中间件出错时的故障策略（10-middleware-and-observer.md 的「请求处理链」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum MiddlewareErrorPolicy {
    /// 放行降级：记录错误并跳过当前中间件，继续执行后续管线（默认）。
    #[default]
    FailOpen,
    /// 阻断终止：立即中止请求，向调用方返回 `503 Service Unavailable`（`middleware_failed`）。
    FailClosed,
}

impl MiddlewareErrorPolicy {
    /// 线上传输名。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FailOpen => "fail_open",
            Self::FailClosed => "fail_closed",
        }
    }
}

/// 中间件订阅的入口面（10-middleware-and-observer.md 的「请求处理链」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PipelineSurface {
    /// 推理面（`/v1/chat/completions`、`/v1/messages`）。
    #[default]
    Inference,
    /// MCP 总控面（`/mcp`）。
    Mcp,
}

impl PipelineSurface {
    /// 线上传输名。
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

/// 单个中间件的编排绑定（`PUT /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiddlewareBinding {
    /// 中间件插件 id。
    pub plugin_id: String,
    /// 是否参与执行。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅入口面（默认同时覆盖 `inference` 与 `mcp`）。
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<PipelineSurface>,
    /// 出错时的故障隔离策略（默认 `fail_open`）。
    #[serde(default)]
    pub on_error: MiddlewareErrorPolicy,
    /// 单次回调超时预算（毫秒，默认 `2000`）。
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

/// 单个观察者的编排绑定（`PUT /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverBinding {
    /// 观察者插件 id。
    pub plugin_id: String,
    /// 是否接收事件。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅的事件类型白名单（空集合表示不接收任何事件；默认全部 6 类标准事件）。
    #[serde(default = "default_observer_events")]
    pub events: Vec<String>,
    /// 独立有界队列容量（默认 `1024`，硬上限 `8192`）。
    #[serde(default = "default_observer_queue_capacity")]
    pub queue_capacity: usize,
    /// 定时 `flush()` 周期（秒，默认 `30`）。
    #[serde(default = "default_observer_flush_interval_secs")]
    pub flush_interval_secs: u64,
    /// 单次 `on-event` / `flush` 超时预算（毫秒，默认 `3000`）。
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

/// `PUT /api/v1/pipeline` 请求载荷（列表顺序即为中间件洋葱执行顺序）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineConfig {
    /// 有序中间件编排列表（外层在前，内层在后）。
    #[serde(default)]
    pub middlewares: Vec<MiddlewareBinding>,
    /// 观察者订阅配置列表。
    #[serde(default)]
    pub observers: Vec<ObserverBinding>,
}

/// 单个中间件的配置与实时运行状态（`GET /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MiddlewareRuntimeStatus {
    /// 插件 id。
    pub plugin_id: String,
    /// 插件当前是否处于已激活状态。
    #[serde(default)]
    pub active: bool,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅入口面。
    #[serde(default = "default_surfaces")]
    pub surfaces: Vec<PipelineSurface>,
    /// 故障策略。
    #[serde(default)]
    pub on_error: MiddlewareErrorPolicy,
    /// 超时预算（毫秒）。
    #[serde(default = "default_middleware_timeout_ms")]
    pub timeout_ms: u64,
    /// 累计处理请求数。
    #[serde(default)]
    pub requests_processed: u64,
    /// 累计短路次数。
    #[serde(default)]
    pub short_circuited: u64,
    /// 累计失败/超时/Trap 次数。
    #[serde(default)]
    pub error_count: u64,
    /// 最近一次错误说明（已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// 观察者熔断器状态（10-middleware-and-observer.md 的「用量统计」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ObserverCircuitState {
    /// 正常闭合。
    #[default]
    Closed,
    /// 连续失败达阈值已熔断，丢弃新事件直至冷却结束。
    Open,
    /// 冷却结束后允许单条探测事件试探恢复。
    HalfOpen,
}

/// 单个观察者的配置与实时健康度（`GET /api/v1/pipeline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObserverRuntimeStatus {
    /// 插件 id。
    pub plugin_id: String,
    /// 插件当前是否处于已激活状态。
    #[serde(default)]
    pub active: bool,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 订阅的事件类型列表。
    #[serde(default)]
    pub events: Vec<String>,
    /// 独立有界队列容量。
    #[serde(default = "default_observer_queue_capacity")]
    pub queue_capacity: usize,
    /// 定时刷盘周期（秒）。
    #[serde(default = "default_observer_flush_interval_secs")]
    pub flush_interval_secs: u64,
    /// 单次回调超时（毫秒）。
    #[serde(default = "default_observer_timeout_ms")]
    pub timeout_ms: u64,
    /// 当前队列积压条数。
    #[serde(default)]
    pub queued: usize,
    /// 累计成功送达事件数。
    #[serde(default)]
    pub delivered_events: u64,
    /// 累计队列满丢弃事件数（`drop_newest`）。
    #[serde(default)]
    pub dropped_events: u64,
    /// 累计投递或刷盘错误数。
    #[serde(default)]
    pub error_count: u64,
    /// 熔断器状态。
    #[serde(default)]
    pub circuit_state: ObserverCircuitState,
    /// 熔断期间丢弃的事件数。
    #[serde(default)]
    pub circuit_open_drops: u64,
    /// 最近一次错误说明（已脱敏）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// 最近一次成功 `flush()` 的 Unix 毫秒时间戳。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_flushed_ms: Option<u64>,
}

/// `GET /api/v1/pipeline` 响应：返回当前有序中间件链与观察者健康度。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PipelineStatus {
    /// 有序中间件状态列表。
    #[serde(default)]
    pub middlewares: Vec<MiddlewareRuntimeStatus>,
    /// 观察者状态列表。
    #[serde(default)]
    pub observers: Vec<ObserverRuntimeStatus>,
    /// 网关当前尚未回收的活跃 `BodyHandle` 数量（流结束后应归零，用于诊断泄漏）。
    #[serde(default)]
    pub live_body_handles: usize,
}

/// `POST /api/v1/observers/{id}/flush` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ObserverFlushResult {
    /// 观察者插件 id。
    pub plugin_id: String,
    /// 本次刷盘是否成功。
    #[serde(default)]
    pub flushed: bool,
    /// 截至刷盘完成的累计送达事件数。
    #[serde(default)]
    pub delivered_events: u64,
    /// 截至刷盘完成的累计丢弃事件数。
    #[serde(default)]
    pub dropped_events: u64,
    /// 失败原因（成功时为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ------------------------------------------------------------------ 协议转换契约（12-protocol-translation.md）

/// 协议转换诊断响应头常量。
pub mod protocol_headers {
    /// `best_effort` 模式下向客户端暴露的有损降级警告摘要头（逗号分隔短码，上限 1 KiB）。
    pub const TRANSLATION_WARNINGS: &str = "x-zenpie-translation-warnings";
}

/// 跨协议不对称特性的降级模式（12-protocol-translation.md 的「降级与出错」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolLossyMode {
    /// 尽力映射核心语义，无法表达的高级字段安全丢弃并记录警告（默认）。
    #[default]
    BestEffort,
    /// 遇到不可无损表达的关键特性时返回 `400 (unsupported_feature)` 明确拒绝。
    Strict,
}

impl ProtocolLossyMode {
    /// 规范字符串标识。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BestEffort => "best_effort",
            Self::Strict => "strict",
        }
    }

    /// 解析字符串（大小写不敏感）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "best_effort" => Some(Self::BestEffort),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }
}

/// 默认 `protocol` 槽位并发实例池上限。
pub const DEFAULT_PROTOCOL_MAX_INSTANCES: usize = 32;
/// `protocol` 槽位并发实例池最大允许值。
pub const MAX_PROTOCOL_INSTANCES: usize = 128;

fn default_protocol_max_instances() -> usize {
    DEFAULT_PROTOCOL_MAX_INSTANCES
}

/// 协议转换配置（`PUT /api/v1/protocol`，对应 `gateway.json` `protocol` 段）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolConfig {
    /// 不对称特性的降级策略（默认 `best_effort`）。
    #[serde(default)]
    pub lossy_mode: ProtocolLossyMode,
    /// 是否在 `best_effort` 产生告警时附加 `X-Zenpie-Translation-Warnings` 响应头（默认 `true`）。
    #[serde(default = "default_true")]
    pub expose_warning_header: bool,
    /// `protocol` 槽位并发实例池上限（默认 32，范围 1..=128）。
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

/// 一条有向协议转换能力声明。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolPair {
    /// 入站源协议（如 `openai_chat`）。
    pub from: String,
    /// 出站目标协议（如 `anthropic`）。
    pub to: String,
    /// 是否支持流式 SSE 增量转换。
    #[serde(default)]
    pub streaming: bool,
}

/// 独占 `protocol` 插件或供应商插件声明的一条入站协议端点描述（用于网关动态路由与 UI 展示）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolEndpointSpec {
    /// 规范化协议 ID（如 `openai_chat`、`anthropic`、`gemini`）。
    pub id: String,
    /// 可选人类可读展示标签（如 `"OpenAI Chat"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 该协议支持的别名列表。
    #[serde(default)]
    pub aliases: Vec<String>,
    /// HTTP 方法（默认 `"POST"`）。
    #[serde(default)]
    pub method: String,
    /// 非流式 / 主入口 HTTP 路径（如 `"/v1/chat/completions"`）。
    #[serde(default)]
    pub path: String,
    /// 流式独立 HTTP 路径（若有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_path: Option<String>,
    /// 动态动作前缀路由（如 `"/v1beta/models/"`）。
    #[serde(default)]
    pub path_prefixes: Vec<String>,
    /// 动态动作路径上的流式后缀（如 `":streamGenerateContent"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_action_suffix: Option<String>,
    /// 错误体封装风格（`"openai"` | `"google_rpc"`）。
    #[serde(default)]
    pub error_style: String,
    /// 是否属于同协议透传端点（不参与跨协议转换；`None` 表示对话协议）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_passthrough: Option<bool>,
    /// 模型目录 `supported_apis` 映射到本协议的别名路径列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_api_aliases: Vec<String>,
    /// 协议专属鉴权请求头名称（小写，如 `["x-goog-api-key"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_headers: Vec<String>,
    /// 是否允许通过查询参数 `?key=` 传入推理面 API Key。
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub allow_query_api_key: bool,
    /// 当请求同时携带 function tools 时，该协议原生是否允许并存原生 `web_search`（省略时默认 `true`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_native_web_search_with_function_tools: Option<bool>,
}

/// 独占 `protocol` 插件通过 `capabilities()` 声明的转换矩阵。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolCapabilities {
    /// 能力载荷 schema 版本（当前为 1）。
    #[serde(default)]
    pub schema_version: u32,
    /// 支持的协议列表。
    #[serde(default)]
    pub protocols: Vec<String>,
    /// 支持的有向转换对。
    #[serde(default)]
    pub pairs: Vec<ProtocolPair>,
    /// 插件声明的入站端点与协议元信息。
    #[serde(default)]
    pub endpoints: Vec<ProtocolEndpointSpec>,
    /// 是否支持 `strict` 降级模式。
    #[serde(default)]
    pub supports_strict: bool,
    /// HTTP 429 上游响应体中用于确认配额/额度耗尽的特征短语（大小写不敏感子串）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quota_exhausted_markers: Vec<String>,
    /// 入站请求体预扫描标记：命中其一时才调用 `Slot::Protocol` 检测原生 `web_search`。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_search_markers: Vec<String>,
    /// 入站请求体预扫描标记：命中其一时才调用 `Slot::Protocol` 检测推理强度参数。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_markers: Vec<String>,
}

/// `GET /api/v1/protocol` 响应：返回当前激活的独占协议转换插件、能力矩阵、配置与实时运行指标。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolStatus {
    /// 当前激活的独占 `protocol` 插件 id（未装或未激活时为 `None`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_plugin: Option<String>,
    /// 当前激活代版本号。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// 已缓存的插件转换能力矩阵。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ProtocolCapabilities>,
    /// 当前生效的网关协议转换配置。
    #[serde(default)]
    pub config: ProtocolConfig,
    /// 当前在途的跨协议转换并发调用数。
    #[serde(default)]
    pub active_streams: usize,
    /// 生效的实例池并发上限。
    #[serde(default)]
    pub max_instances: usize,
    /// 累计成功转换次数。
    #[serde(default)]
    pub translations_ok: u64,
    /// 累计转换失败次数。
    #[serde(default)]
    pub translations_failed: u64,
}
