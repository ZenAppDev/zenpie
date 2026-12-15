//! 实时请求阶段（`InFlightRequest` / `RequestPhase`）与插件化用量/上下文构成分析 DTO
//!（`/api/v1/requests/inflight` 与 `/api/v1/usage/*`）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{RouteDecisionTrace, TraceHop, TraceToolCall, is_false};

/// 单次请求的实时执行阶段（供 `GET /api/v1/requests/inflight` 与 `request.phase` SSE）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RequestPhase {
    /// 已进入网关，正在鉴权/路由/建连上游。
    #[default]
    Routing,
    /// 上游正在输出推理/思考过程（`thinking` / `reasoning`）。
    Thinking,
    /// 上游正在发起工具调用（`tool_use` / `tool_calls` / `functionCall`）。
    ToolCalling,
    /// 上游正在输出正文回答。
    Answering,
    /// 请求已正常结束（终态，随后立即从在途表移除）。
    Completed,
    /// 请求被客户端主动取消，如按下 Esc 或断开连接（终态、非错误，HTTP 499，随后立即从在途表移除）。
    Cancelled,
    /// 请求失败（终态，随后立即从在途表移除）。
    Failed,
}

impl RequestPhase {
    /// 返回稳定线上传输名称。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Routing => "routing",
            Self::Thinking => "thinking",
            Self::ToolCalling => "tool_calling",
            Self::Answering => "answering",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    /// 是否属于终态（`completed` / `cancelled` / `failed`）。
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }
}

/// 一条在途请求的瞬态快照（`GET /api/v1/requests/inflight` 与 `request.phase` SSE）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlightRequest {
    /// 跨节点共享追踪 ID（`X-Zenpie-Request-Id`）。
    #[serde(default)]
    pub request_id: String,
    /// 本节点 `instance_id`。
    #[serde(default)]
    pub instance_id: String,
    /// `"inference"` | `"mcp"`。
    #[serde(default)]
    pub kind: String,
    /// 调用方逻辑 Agent 标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 目标供应商实例 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 请求或路由后的模型 / 工具名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 入站协议标识（如 `openai_chat`、`anthropic`、`gemini`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// 当前实时阶段。
    #[serde(default)]
    pub phase: RequestPhase,
    /// 请求进入时间（Unix 毫秒）。
    #[serde(default)]
    pub started_at_ms: u64,
    /// 进入当前阶段的时间（Unix 毫秒）。
    #[serde(default)]
    pub phase_since_ms: u64,
    /// 首字耗时 TTFT（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    /// 当前正在调用的工具名称（仅 `ToolCalling` 阶段有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    /// 流式期间估算或上游增量回报的输出 Token 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens_est: Option<u64>,
}

/// 上下文窗口 8 分区构成总览（与 `observer-usage` 返回的 `context_breakdown` 一一对应）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdownDto {
    /// 总上下文 Token 数（经上游实测校准或估算）。
    #[serde(default)]
    pub tokens: u64,
    /// 是否经上游实测 `input_tokens` 校准。
    #[serde(default)]
    pub counted: bool,
    /// 是否因窗口压力处于受控截断/保持状态。
    #[serde(default)]
    pub held: bool,
    /// 对话轮次数。
    #[serde(default)]
    pub turns: u32,
    /// 8 大语义分区明细。
    #[serde(default)]
    pub parts: Vec<ContextPartDto>,
}

/// 上下文 8 大语义分区之一。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPartDto {
    /// 分区类型标识（如 `system` / `tools` / `mcp` / `files` / `messages` / `tool_results` / `thinking` / `other`）。
    #[serde(default)]
    pub kind: String,
    /// 本分区 Token 数。
    #[serde(default)]
    pub tokens: u64,
    /// 分区内具名条目列表（列表页可能省略，详情页完整返回）。
    #[serde(default)]
    pub items: Vec<ContextItemDto>,
}

/// 分区内的单个具名条目（如 MCP 服务组、工具定义、读取文件或对话轮次）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItemDto {
    /// 条目名称。
    #[serde(default)]
    pub name: String,
    /// 辅助分类标签。
    #[serde(default)]
    pub tag: String,
    /// 条目聚合次数。
    #[serde(default)]
    pub n: u32,
    /// 本条目 Token 数。
    #[serde(default)]
    pub tokens: u64,
}

/// 单段已脱敏提示词预览文本。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptPieceDto {
    /// 角色标识（如 `system` / `user` / `assistant` / `tool`）。
    #[serde(default)]
    pub role: String,
    /// 关联条目或工具名称。
    #[serde(default)]
    pub name: String,
    /// 已脱敏预览正文。
    #[serde(default)]
    pub text: String,
    /// 原始字节或字符体积。
    #[serde(default)]
    pub size: u64,
}

/// 按 `(kind, item_name, tag)` 归组的已脱敏预览区块。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPreviewSectionDto {
    /// 所属上下文分区类型。
    #[serde(default)]
    pub kind: String,
    /// 条目名称。
    #[serde(default)]
    pub item_name: String,
    /// 辅助标签。
    #[serde(default)]
    pub tag: String,
    /// 该区块下的脱敏文本片段列表。
    #[serde(default)]
    pub pieces: Vec<PromptPieceDto>,
}

/// `GET /api/v1/usage/status` 响应 DTO。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageStatusDto {
    /// 当前是否已启用可用的 `usage-recorder` 插件。
    #[serde(default)]
    pub available: bool,
    /// 不可用时的原因码（如 `"usage_plugin_required"` / `"usage_plugin_error"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 当前提供服务的观察者插件 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 插件展示名称。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 来源标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 插件声明的扩展能力列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// 是否开启内存易失脱敏提示词预览采集。
    #[serde(default)]
    pub capture_prompt_preview: bool,
}

/// 用量聚合分桶 DTO（按 Agent / 供应商 / 模型 / 工具复用）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageBucketDto {
    /// 请求总数。
    #[serde(default)]
    pub requests: u64,
    /// 失败请求数。
    #[serde(default)]
    pub failed_requests: u64,
    /// MCP 工具调用次数。
    #[serde(default)]
    pub mcp_calls: u64,
    /// 触发模型工具调用的请求数。
    #[serde(default)]
    pub tool_call_requests: u64,
    /// 输入 Token 总数。
    #[serde(default)]
    pub input_tokens: u64,
    /// 输出 Token 总数。
    #[serde(default)]
    pub output_tokens: u64,
    /// 推理/思考 Token 总数。
    #[serde(default)]
    pub reasoning_tokens: u64,
    /// Prompt Cache 读取 Token 总数。
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// Prompt Cache 写入 Token 总数。
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// 累计端到端耗时（毫秒）。
    #[serde(default)]
    pub latency_ms_sum: u64,
    /// 累计 TTFT（毫秒）。
    #[serde(default)]
    pub ttft_ms_sum: u64,
    /// TTFT 样本数。
    #[serde(default)]
    pub ttft_samples: u64,
    /// 累计估算费用（USD）。
    #[serde(default)]
    pub estimated_cost_usd: f64,
}

/// `GET /api/v1/usage/summary` 响应 DTO。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageSummaryDto {
    /// 用量记录插件是否可用。
    #[serde(default)]
    pub available: bool,
    /// 不可用时的原因码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 观察者插件 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 查询范围（`today` / `24h` / `7d` / `30d` / `all`）。
    #[serde(default)]
    pub range: String,
    /// 范围内请求总数。
    #[serde(default)]
    pub requests: u64,
    /// 今日请求数。
    #[serde(default)]
    pub today_requests: u64,
    /// 推理请求数。
    #[serde(default)]
    pub inference_requests: u64,
    /// MCP 请求数。
    #[serde(default)]
    pub mcp_requests: u64,
    /// 触发工具调用的请求数。
    #[serde(default)]
    pub tool_call_requests: u64,
    /// 失败请求数。
    #[serde(default)]
    pub error_requests: u64,
    /// 是否有有效 Token 数据。
    #[serde(default)]
    pub has_token_data: bool,
    /// 是否有有效缓存数据。
    #[serde(default)]
    pub has_cache_data: bool,
    /// 输入 Token 总数。
    #[serde(default)]
    pub input_tokens: u64,
    /// 输出 Token 总数。
    #[serde(default)]
    pub output_tokens: u64,
    /// 推理 Token 总数。
    #[serde(default)]
    pub reasoning_tokens: u64,
    /// 缓存读取 Token 总数。
    #[serde(default)]
    pub cache_read_tokens: u64,
    /// 缓存写入 Token 总数。
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// 缓存命中率（百分比 `0.0..=100.0`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_rate_pct: Option<f64>,
    /// 平均 TTFT（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_ttft_ms: Option<u64>,
    /// P50 TTFT（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50_ttft_ms: Option<u64>,
    /// 平均端到端延迟（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<u64>,
    /// 有效输出速度（tokens/sec）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tps: Option<f64>,
    /// 范围内估算费用（USD）。
    #[serde(default)]
    pub estimated_cost_usd: f64,
    /// 历史累计请求总数。
    #[serde(default)]
    pub lifetime_requests: u64,
    /// 历史累计估算费用（USD）。
    #[serde(default)]
    pub lifetime_cost_usd: f64,
    /// 按 Agent 分桶统计。
    #[serde(default)]
    pub by_agent: BTreeMap<String, UsageBucketDto>,
    /// 按供应商分桶统计。
    #[serde(default)]
    pub by_provider: BTreeMap<String, UsageBucketDto>,
    /// 按模型分桶统计。
    #[serde(default)]
    pub by_model: BTreeMap<String, UsageBucketDto>,
    /// 按工具分桶统计。
    #[serde(default)]
    pub by_tool: BTreeMap<String, UsageBucketDto>,
}

/// 单条由用量插件返回的请求追踪摘要 / 详情 DTO。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTraceSummaryDto {
    /// 跨节点共享追踪 ID。
    #[serde(default)]
    pub request_id: String,
    /// 节点 `instance_id`。
    #[serde(default)]
    pub instance_id: String,
    /// 开始时间（Unix 毫秒）。
    #[serde(default)]
    pub started_at_ms: u64,
    /// `"inference"` | `"mcp"`。
    #[serde(default)]
    pub kind: String,
    /// 调用方逻辑 Agent 标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 调用方 API Key ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    /// 请求模型或工具名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 实际路由到的模型名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_model: Option<String>,
    /// 上游回报的服务模型名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_model: Option<String>,
    /// 承接请求的供应商实例 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 入站协议标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// 上游目标协议标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_protocol: Option<String>,
    /// 是否触发跨协议转译。
    #[serde(default, skip_serializing_if = "is_false")]
    pub translated: bool,
    /// 跨协议转译警告列表。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translation_warnings: Vec<String>,
    /// HTTP 状态码。
    #[serde(default)]
    pub status: u16,
    /// 总耗时（毫秒）。
    #[serde(default)]
    pub total_ms: u64,
    /// 首字耗时 TTFT（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    /// 输入 Token 总数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// 输出 Token 总数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// 思考/推理 Token 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// 是否观测到推理内容块。
    #[serde(default, skip_serializing_if = "is_false")]
    pub reasoning_observed: bool,
    /// 缓存读取 Token 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// 缓存写入 Token 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// 生效的思考强度。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// 上游结束原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// 已脱敏错误摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    /// 联网搜索执行次数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_requests: Option<u32>,
    /// 联网搜索生效模式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_mode: Option<String>,
    /// 请求声明的可用工具数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_offered: Option<u32>,
    /// 响应中实际调用的工具汇总。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<TraceToolCall>,
    /// 依次尝试的各跳记录。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<TraceHop>,
    /// 动态路由决策详情。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<RouteDecisionTrace>,
    /// 估算费用（USD）。
    #[serde(default)]
    pub estimated_cost_usd: f64,
    /// 8 分区上下文窗口构成（列表页省略 items，详情页完整返回）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_breakdown: Option<ContextBreakdownDto>,
    /// 内存中是否存在按需脱敏提示词预览。
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_preview: bool,
}

/// `GET /api/v1/usage/traces` 分页响应 DTO。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTracesPageDto {
    /// 用量记录插件是否可用。
    #[serde(default)]
    pub available: bool,
    /// 不可用时的原因码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 观察者插件 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 命中筛选条件的总条数。
    #[serde(default)]
    pub total: usize,
    /// 当前分页偏移量。
    #[serde(default)]
    pub offset: usize,
    /// 当前分页上限。
    #[serde(default)]
    pub limit: usize,
    /// 当前页追踪摘要列表。
    #[serde(default)]
    pub items: Vec<UsageTraceSummaryDto>,
}

/// `GET /api/v1/usage/traces/{id}` 单条详情响应 DTO。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TraceDetailDto {
    /// 用量记录插件是否可用。
    #[serde(default)]
    pub available: bool,
    /// 不可用时的原因码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 观察者插件 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 是否找到该 `request_id`。
    #[serde(default)]
    pub found: bool,
    /// 内存中是否存在脱敏提示词预览。
    #[serde(default)]
    pub has_preview: bool,
    /// 完整追踪记录（含 8 分区所有 items）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<UsageTraceSummaryDto>,
}

/// `GET /api/v1/usage/traces/{id}/preview` 按需脱敏预览响应 DTO。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TracePreviewDto {
    /// 预览内容是否可用。
    #[serde(default)]
    pub available: bool,
    /// 不可用时的原因码（如 `"hidden"` / `"evicted"` / `"usage_plugin_required"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 观察者插件 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 请求 ID。
    #[serde(default)]
    pub request_id: String,
    /// 过滤的分区类型。
    #[serde(default)]
    pub kind: String,
    /// 过滤的条目名称。
    #[serde(default)]
    pub item_name: String,
    /// 命中的预览区块列表。
    #[serde(default)]
    pub sections: Vec<ContextPreviewSectionDto>,
    /// 扁平化预览片段列表。
    #[serde(default)]
    pub pieces: Vec<PromptPieceDto>,
}

/// 实时流转图单个 Agent 或供应商节点的今日累计统计。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FlowNodeMetricsDto {
    /// 今日累计请求数。
    #[serde(default)]
    pub today_requests: u64,
    /// 今日累计 Token 数（输入 + 输出）。
    #[serde(default)]
    pub today_tokens: u64,
    /// 今日累计估算费用（USD）。
    #[serde(default)]
    pub cost_usd: f64,
    /// 最近承接的模型 ID（供应商节点有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_model: Option<String>,
}

/// `GET /api/v1/usage/flow-metrics` 实时流转图窗口指标响应 DTO。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FlowMetricsDto {
    /// 用量记录插件是否可用。
    #[serde(default)]
    pub available: bool,
    /// 不可用时的原因码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 观察者插件 ID。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    /// 近期窗口平均输出速度（tokens/sec）。
    #[serde(default)]
    pub tok_per_sec: f64,
    /// 近期请求 P50 TTFT（毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50_ttft_ms: Option<u64>,
    /// 最近 60 秒请求数（RPM）。
    #[serde(default)]
    pub requests_last_min: u64,
    /// 各 Agent 节点今日累计。
    #[serde(default)]
    pub by_agent: BTreeMap<String, FlowNodeMetricsDto>,
    /// 各供应商节点今日累计。
    #[serde(default)]
    pub by_provider: BTreeMap<String, FlowNodeMetricsDto>,
    /// 最近活跃的 `(agent, provider)` 连线对。
    #[serde(default)]
    pub recent_edges: Vec<(String, String)>,
}
