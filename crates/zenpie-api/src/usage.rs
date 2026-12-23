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

    pub const fn is_default(self) -> bool {
        matches!(self, Self::Chat)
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

    pub fn from_provider_plan(plan: Option<&str>, is_local_runtime: bool) -> Self {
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
        let is_local_kind = kind
            .map(str::trim)
            .is_some_and(|k| k.eq_ignore_ascii_case("local"));
        let is_ollama_kind = kind
            .map(str::trim)
            .is_some_and(|k| k.eq_ignore_ascii_case("ollama"));
        let is_local = is_local_kind
            || base_zone == Some(crate::NetworkZone::Local)
            || (is_ollama_kind && base_zone != Some(crate::NetworkZone::External));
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
pub struct InFlightRequest {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub instance_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default)]
    pub phase: RequestPhase,
    #[serde(default)]
    pub started_at_ms: u64,
    #[serde(default)]
    pub phase_since_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens_est: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdownDto {
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub counted: bool,
    #[serde(default)]
    pub held: bool,
    #[serde(default)]
    pub turns: u32,
    #[serde(default)]
    pub parts: Vec<ContextPartDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPartDto {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub items: Vec<ContextItemDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItemDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub n: u32,
    #[serde(default)]
    pub tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptPieceDto {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextPreviewSectionDto {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub item_name: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub pieces: Vec<PromptPieceDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageStatusDto {
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub capture_prompt_preview: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSummaryQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tz_offset_mins: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageTracesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tz_offset_mins: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTimePointDto {
    #[serde(default)]
    pub bucket_start_ms: u64,
    #[serde(default)]
    pub bucket_secs: u64,
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub error_requests: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub billed_cost_usd: f64,
    #[serde(default)]
    pub list_cost_usd: f64,
    #[serde(default)]
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageBucketDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub failed_requests: u64,
    #[serde(default)]
    pub mcp_calls: u64,
    #[serde(default)]
    pub tool_call_requests: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cache_write_1h_tokens: u64,
    #[serde(default)]
    pub latency_ms_sum: u64,
    #[serde(default)]
    pub ttft_ms_sum: u64,
    #[serde(default)]
    pub ttft_samples: u64,
    #[serde(default)]
    pub generation_ms_sum: u64,
    #[serde(default)]
    pub billed_cost_usd: f64,
    #[serde(default)]
    pub list_cost_usd: f64,
    #[serde(default)]
    pub cache_saved_usd: f64,
    #[serde(default)]
    pub estimated_cost_usd: f64,
    #[serde(default)]
    pub unpriced_requests: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageSummaryDto {
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub range: String,
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub today_requests: u64,
    #[serde(default)]
    pub inference_requests: u64,
    #[serde(default)]
    pub mcp_requests: u64,
    #[serde(default)]
    pub tool_call_requests: u64,
    #[serde(default)]
    pub error_requests: u64,
    #[serde(default)]
    pub has_token_data: bool,
    #[serde(default)]
    pub has_cache_data: bool,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub cache_write_1h_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_rate_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_ttft_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_thinking_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50_ttft_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p95_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_tokens_per_sec: Option<f64>,
    #[serde(default)]
    pub billed_cost_usd: f64,
    #[serde(default)]
    pub list_cost_usd: f64,
    #[serde(default)]
    pub cache_saved_usd: f64,
    #[serde(default)]
    pub estimated_cost_usd: f64,
    #[serde(default)]
    pub unpriced_requests: u64,
    #[serde(default)]
    pub lifetime_requests: u64,
    #[serde(default)]
    pub lifetime_cost_usd: f64,
    #[serde(default)]
    pub lifetime_billed_cost_usd: f64,
    #[serde(default)]
    pub lifetime_list_cost_usd: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timeseries: Vec<UsageTimePointDto>,
    #[serde(default)]
    pub by_purpose: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_billing_mode: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_agent: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_provider: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_model: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_route: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_key: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_tool: BTreeMap<String, UsageBucketDto>,
    #[serde(default)]
    pub by_context_part: BTreeMap<String, UsageBucketDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTraceSummaryDto {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub instance_id: String,
    #[serde(default)]
    pub started_at_ms: u64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub purpose: UsagePurpose,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_plugin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(default)]
    pub billing_mode: BillingMode,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_images: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_compact: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_protocol: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub translated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translation_warnings: Vec<String>,
    #[serde(default)]
    pub status: u16,
    #[serde(default)]
    pub total_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_text_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub reasoning_observed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_requests: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_offered: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<TraceToolCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<TraceHop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<RouteDecisionTrace>,
    #[serde(default)]
    pub billed_cost_usd: f64,
    #[serde(default)]
    pub list_cost_usd: f64,
    #[serde(default)]
    pub cache_saved_usd: f64,
    #[serde(default)]
    pub estimated_cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_breakdown: Option<ContextBreakdownDto>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_pricing: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TraceDetailDto {
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub found: bool,
    #[serde(default)]
    pub has_preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<UsageTraceSummaryDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TracePreviewDto {
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub item_name: String,
    #[serde(default)]
    pub sections: Vec<ContextPreviewSectionDto>,
    #[serde(default)]
    pub pieces: Vec<PromptPieceDto>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FlowNodeMetricsDto {
    #[serde(default)]
    pub today_requests: u64,
    #[serde(default)]
    pub today_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_model: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FlowMetricsDto {
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub tok_per_sec: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50_ttft_ms: Option<u64>,
    #[serde(default)]
    pub requests_last_min: u64,
    #[serde(default)]
    pub by_agent: BTreeMap<String, FlowNodeMetricsDto>,
    #[serde(default)]
    pub by_provider: BTreeMap<String, FlowNodeMetricsDto>,
    #[serde(default)]
    pub recent_edges: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetRuleStatusDto {
    #[serde(default)]
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default)]
    pub period: String,
    #[serde(default)]
    pub spent_usd: f64,
    #[serde(default)]
    pub limit_usd: f64,
    #[serde(default)]
    pub usage_percent: f64,
    #[serde(default)]
    pub alert_level: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BudgetStatusDto {
    #[serde(default)]
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub capability: String,
    #[serde(default)]
    pub include_subscription_list_cost: bool,
    #[serde(default)]
    pub today_spent_usd: f64,
    #[serde(default)]
    pub month_spent_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_limit_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_limit_usd: Option<f64>,
    #[serde(default)]
    pub alert_level: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<BudgetRuleStatusDto>,
    #[serde(default)]
    pub updated_at_ms: u64,
}
