use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{RouteDecisionTrace, TraceHop, TraceToolCall, is_false};

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum UsagePurpose {
    #[default]
    Chat,
    ToolUse,
    Compaction,
    WebSearch,
    MediaGen,
    Embedding,
    Rerank,
    McpTool,
    Subagent,
    AgentSummary,
    TitleGen,
    Suggestion,
    AutoCheck,
    Other,
}

impl UsagePurpose {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::ToolUse => "tool_use",
            Self::Compaction => "compaction",
            Self::WebSearch => "web_search",
            Self::MediaGen => "media_gen",
            Self::Embedding => "embedding",
            Self::Rerank => "rerank",
            Self::McpTool => "mcp_tool",
            Self::Subagent => "subagent",
            Self::AgentSummary => "agent_summary",
            Self::TitleGen => "title_gen",
            Self::Suggestion => "suggestion",
            Self::AutoCheck => "auto_check",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "chat" | "main" | "conversation" => Some(Self::Chat),
            "tool_use" | "tool" | "tools" | "agentic" => Some(Self::ToolUse),
            "compaction" | "compact" | "summarize" => Some(Self::Compaction),
            "web_search" | "search" => Some(Self::WebSearch),
            "media_gen" | "media" | "image" | "images" | "video" | "videos" => Some(Self::MediaGen),
            "embedding" | "embeddings" | "embed" => Some(Self::Embedding),
            "rerank" | "reranking" => Some(Self::Rerank),
            "mcp_tool" | "mcp" => Some(Self::McpTool),
            "subagent" | "sub_agent" => Some(Self::Subagent),
            "agent_summary" | "summary" | "progress_summary" => Some(Self::AgentSummary),
            "title_gen" | "title" | "session_title" => Some(Self::TitleGen),
            "suggestion" | "autocomplete" | "prediction" | "input_prediction" => {
                Some(Self::Suggestion)
            }
            "auto_check" | "auto_mode" | "security_check" => Some(Self::AutoCheck),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    pub const fn is_auxiliary(self) -> bool {
        matches!(
            self,
            Self::Compaction
                | Self::AgentSummary
                | Self::TitleGen
                | Self::Suggestion
                | Self::AutoCheck
        )
    }
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BillingMode {
    #[default]
    Payg,
    Subscription,
    Free,
    Local,
}

impl BillingMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Payg => "payg",
            Self::Subscription => "subscription",
            Self::Free => "free",
            Self::Local => "local",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "payg" | "metered" | "api" => Some(Self::Payg),
            "subscription" | "coding" | "coding_plan" | "design_plan" | "token_plan"
            | "agent_plan" | "step_plan" | "builder" | "personal" | "nexus" | "plan" | "pro"
            | "plus" | "team" | "enterprise" | "oauth" => Some(Self::Subscription),
            "free" | "free_tier" => Some(Self::Free),
            "local" | "ollama" | "self_hosted" => Some(Self::Local),
            _ => None,
        }
    }

    fn from_provider_plan(plan: Option<&str>, is_local_runtime: bool) -> Self {
        if is_local_runtime {
            return Self::Local;
        }
        plan.and_then(Self::parse).unwrap_or(Self::Payg)
    }

    pub fn from_provider_descriptor(
        plan: Option<&str>,
        kind: Option<&str>,
        base_url: Option<&str>,
    ) -> Self {
        let base_zone = base_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(crate::NetworkZone::infer_from_url);
        let kind_eq = |target: &str| {
            kind.map(str::trim)
                .is_some_and(|k| k.eq_ignore_ascii_case(target))
        };
        let is_local = kind_eq("local")
            || base_zone == Some(crate::NetworkZone::Local)
            || (kind_eq("ollama") && base_zone != Some(crate::NetworkZone::External));
        Self::from_provider_plan(plan, is_local)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RequestPhase {
    #[default]
    Routing,
    Thinking,
    ToolCalling,
    Answering,
    Completed,
    Cancelled,
    Failed,
}

impl RequestPhase {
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

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct InFlightRequest {
    pub request_id: String,
    pub instance_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    pub phase: RequestPhase,
    pub started_at_ms: u64,
    pub phase_since_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    /// Context inspection, before the provider reports its own usage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens_est: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens_est: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextBreakdownDto {
    pub tokens: u64,
    pub counted: bool,
    pub held: bool,
    pub turns: u32,
    pub parts: Vec<ContextPartDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextPartDto {
    pub kind: String,
    pub tokens: u64,
    pub items: Vec<ContextItemDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextItemDto {
    pub name: String,
    pub tag: String,
    pub n: u32,
    pub tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PromptPieceDto {
    pub role: String,
    pub name: String,
    pub text: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextPreviewSectionDto {
    pub kind: String,
    pub item_name: String,
    pub tag: String,
    pub pieces: Vec<PromptPieceDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageStatusDto {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub schema_version: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    pub capture_prompt_preview: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageSummaryQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tz_offset_mins: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageTracesQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub day_start_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tz_offset_mins: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageTimePointDto {
    pub bucket_start_ms: u64,
    pub bucket_secs: u64,
    pub requests: u64,
    pub error_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub billed_cost_usd: f64,
    pub list_cost_usd: f64,
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageBucketDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub requests: u64,
    pub failed_requests: u64,
    pub mcp_calls: u64,
    pub tool_call_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub latency_ms_sum: u64,
    pub ttft_ms_sum: u64,
    pub ttft_samples: u64,
    pub generation_ms_sum: u64,
    pub billed_cost_usd: f64,
    pub list_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub estimated_cost_usd: f64,
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageSummaryDto {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub schema_version: u32,
    pub range: String,
    pub requests: u64,
    pub today_requests: u64,
    pub inference_requests: u64,
    pub mcp_requests: u64,
    pub tool_call_requests: u64,
    pub error_requests: u64,
    pub has_token_data: bool,
    pub has_cache_data: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub total_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_hit_rate_pct: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_hit_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_thinking_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p50_ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p95_latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_tokens_per_sec: Option<f64>,
    pub billed_cost_usd: f64,
    pub list_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub estimated_cost_usd: f64,
    pub unpriced_requests: u64,
    pub lifetime_requests: u64,
    pub lifetime_cost_usd: f64,
    pub lifetime_billed_cost_usd: f64,
    pub lifetime_list_cost_usd: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub timeseries: Vec<UsageTimePointDto>,
    pub by_purpose: BTreeMap<String, UsageBucketDto>,
    pub by_billing_mode: BTreeMap<String, UsageBucketDto>,
    pub by_agent: BTreeMap<String, UsageBucketDto>,
    pub by_provider: BTreeMap<String, UsageBucketDto>,
    pub by_model: BTreeMap<String, UsageBucketDto>,
    pub by_route: BTreeMap<String, UsageBucketDto>,
    pub by_key: BTreeMap<String, UsageBucketDto>,
    pub by_tool: BTreeMap<String, UsageBucketDto>,
    pub by_context_part: BTreeMap<String, UsageBucketDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageTraceSummaryDto {
    pub request_id: String,
    pub instance_id: String,
    pub started_at_ms: u64,
    pub kind: String,
    pub purpose: UsagePurpose,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purpose_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub served_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_plugin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    pub billing_mode: BillingMode,
    #[serde(skip_serializing_if = "is_false")]
    pub has_images: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub is_compact: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_protocol: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub translated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub translation_warnings: Vec<String>,
    pub status: u16,
    pub total_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_text_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(skip_serializing_if = "is_false")]
    pub reasoning_observed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_1h_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search_requests: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools_offered: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<TraceToolCall>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<TraceHop>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<RouteDecisionTrace>,
    pub billed_cost_usd: f64,
    pub list_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub estimated_cost_usd: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_breakdown: Option<ContextBreakdownDto>,
    #[serde(skip_serializing_if = "is_false")]
    pub has_preview: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_pricing: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TraceDetailDto {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub found: bool,
    pub has_preview: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace: Option<UsageTraceSummaryDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TracePreviewDto {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub request_id: String,
    pub kind: String,
    pub item_name: String,
    pub sections: Vec<ContextPreviewSectionDto>,
    pub pieces: Vec<PromptPieceDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowNodeMetricsDto {
    pub today_requests: u64,
    pub today_tokens: u64,
    pub cost_usd: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_model: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlowMetricsDto {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub tok_per_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub p50_ttft_ms: Option<u64>,
    pub requests_last_min: u64,
    pub by_agent: BTreeMap<String, FlowNodeMetricsDto>,
    pub by_provider: BTreeMap<String, FlowNodeMetricsDto>,
    pub recent_edges: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetRuleStatusDto {
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub period: String,
    pub spent_usd: f64,
    pub limit_usd: f64,
    pub usage_percent: f64,
    pub alert_level: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BudgetStatusDto {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    pub capability: String,
    pub include_subscription_list_cost: bool,
    pub today_spent_usd: f64,
    pub month_spent_usd: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_limit_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly_limit_usd: Option<f64>,
    pub alert_level: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<BudgetRuleStatusDto>,
    pub updated_at_ms: u64,
}
