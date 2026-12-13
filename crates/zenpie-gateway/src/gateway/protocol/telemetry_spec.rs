//! 声明式响应遥测规格定义（由 `Slot::Protocol::capabilities()` 下发并按插件代际缓存在宿主内存）。

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use super::normalize_protocol;

/// 针对单个 JSON 对象的声明式匹配规则（用于 TTFT 首字与推理可见性判定）。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct JsonMatchRule {
    /// 根节点键值匹配：`[(pointer, allowed_values)]`（全部满足才继续）。
    #[serde(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    /// 逐层遍历数组路径（如 `["/choices"]` 或 `["/candidates", "/content/parts"]`）。
    #[serde(default)]
    pub(crate) each_at: Vec<String>,
    /// 最内层元素上的键值匹配：`[(pointer, allowed_values)]`。
    #[serde(default)]
    pub(crate) item_when: Vec<(String, Vec<String>)>,
    /// 任一指针为非空字符串则命中。
    #[serde(default)]
    pub(crate) any_non_empty_str: Vec<String>,
    /// 任一指针存在且非 null 则命中。
    #[serde(default)]
    pub(crate) any_non_null: Vec<String>,
    /// 任一指针为非空数组则命中。
    #[serde(default)]
    pub(crate) any_non_empty_array: Vec<String>,
    /// 任一指针为布尔值 `true` 则命中。
    #[serde(default)]
    pub(crate) any_bool_true: Vec<String>,
    /// 若前置 `when` / `item_when` 均已满足则直接命中。
    #[serde(default)]
    pub(crate) always: bool,
}

/// 终止原因（`stop_reason` / `finish_reason`）提取规则。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct FinishReasonRule {
    #[serde(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    #[serde(default)]
    pub(crate) each_at: Vec<String>,
    #[serde(default)]
    pub(crate) paths: Vec<String>,
    #[serde(default)]
    pub(crate) only_if_unset: bool,
}

/// 错误消息提取规则。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ErrorMessageRule {
    #[serde(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    #[serde(default)]
    pub(crate) require_pointer: Option<String>,
    #[serde(default)]
    pub(crate) paths: Vec<String>,
}

/// 数值字段读取表达式：单 JSON 指针，或多指针求和（任一存在即求和）。
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum TokenExpr {
    Pointer(String),
    Sum { sum: Vec<String> },
}

/// 多块流式累积模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MergeMode {
    #[default]
    Max,
    Replace,
    Add,
}

/// 总输入 Token 归一化模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InputNormalization {
    #[default]
    Direct,
    AddCache,
    AddCacheIfLtCacheSum,
}

/// 用量字段提取规则。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct UsageSpec {
    #[serde(default)]
    pub(crate) roots: Vec<String>,
    #[serde(default)]
    pub(crate) merge: MergeMode,
    #[serde(default)]
    pub(crate) input_tokens: Vec<TokenExpr>,
    #[serde(default)]
    pub(crate) output_tokens: Vec<TokenExpr>,
    #[serde(default)]
    pub(crate) reasoning_tokens: Vec<TokenExpr>,
    #[serde(default)]
    pub(crate) cache_read_tokens: Vec<TokenExpr>,
    #[serde(default)]
    pub(crate) cache_write_tokens: Vec<TokenExpr>,
    #[serde(default)]
    pub(crate) total_tokens: Vec<TokenExpr>,
    #[serde(default)]
    pub(crate) input_normalization: InputNormalization,
    #[serde(default)]
    pub(crate) total_tokens_fallback: bool,
}

/// 响应内工具调用提取规则。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ToolCallRule {
    #[serde(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    #[serde(default)]
    pub(crate) each_at: Vec<String>,
    #[serde(default)]
    pub(crate) object_paths: Vec<String>,
    #[serde(default)]
    pub(crate) type_pointer: Option<String>,
    #[serde(default)]
    pub(crate) allowed_types: Vec<String>,
    #[serde(default)]
    pub(crate) kind_map: BTreeMap<String, String>,
    #[serde(default = "default_function_kind")]
    pub(crate) default_kind: String,
    #[serde(default)]
    pub(crate) name_paths: Vec<String>,
    #[serde(default)]
    pub(crate) dedup_group: Option<String>,
    #[serde(default)]
    pub(crate) dedup_paths: Vec<String>,
    #[serde(default)]
    pub(crate) root_dedup_paths: Vec<String>,
    #[serde(default)]
    pub(crate) include_outer_pos: bool,
    #[serde(default)]
    pub(crate) dedup_fallback_pos: bool,
}

fn default_function_kind() -> String {
    "function".to_string()
}

/// 原生 WebSearch 调用计数规则。
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum WebSearchRule {
    UsageU64 {
        usage_pointer: String,
    },
    DistinctItems {
        #[serde(default)]
        when: Vec<(String, Vec<String>)>,
        #[serde(default)]
        each_at: Vec<String>,
        #[serde(default)]
        object_path: Option<String>,
        #[serde(default)]
        item_when: Vec<(String, Vec<String>)>,
        #[serde(default)]
        id_path: Option<String>,
        #[serde(default)]
        fallback_prefix: String,
    },
    GroundingOnce {
        #[serde(default)]
        each_at: Vec<String>,
        #[serde(default)]
        object_paths: Vec<String>,
        #[serde(default)]
        query_array_paths: Vec<String>,
        #[serde(default)]
        chunk_array_paths: Vec<String>,
    },
}

/// 入站请求可用工具计数规则。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ToolsOfferedSpec {
    #[serde(default)]
    pub(crate) array_path: String,
    #[serde(default)]
    pub(crate) nested_array_paths: Vec<String>,
    #[serde(default)]
    pub(crate) count_non_empty_object_fallback: bool,
}

/// 单协议完整声明式遥测规格。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct TelemetrySpec {
    #[serde(default)]
    pub(crate) force_json: bool,
    #[serde(default)]
    pub(crate) json_chunk_ttft_markers: Vec<String>,
    #[serde(default)]
    pub(crate) tools_offered: Option<ToolsOfferedSpec>,
    #[serde(default)]
    pub(crate) ttft_rules: Vec<JsonMatchRule>,
    #[serde(default)]
    pub(crate) reasoning_observed_rules: Vec<JsonMatchRule>,
    #[serde(default)]
    pub(crate) model_paths: Vec<String>,
    #[serde(default)]
    pub(crate) finish_reason_rules: Vec<FinishReasonRule>,
    #[serde(default)]
    pub(crate) error_message_rules: Vec<ErrorMessageRule>,
    #[serde(default)]
    pub(crate) usage: UsageSpec,
    #[serde(default)]
    pub(crate) tool_call_rules: Vec<ToolCallRule>,
    #[serde(default)]
    pub(crate) web_search_rules: Vec<WebSearchRule>,
}

/// 从 `protocol.capabilities()` JSON 中解析并归一化 `telemetry_specs` 映射表。
pub(crate) fn parse_telemetry_specs(caps_val: &Value) -> BTreeMap<String, Arc<TelemetrySpec>> {
    let mut out = BTreeMap::new();
    let Some(obj) = caps_val.get("telemetry_specs").and_then(Value::as_object) else {
        return out;
    };
    for (raw_id, spec_val) in obj {
        let id = normalize_protocol(raw_id);
        if id.is_empty() {
            continue;
        }
        if let Ok(parsed) = serde_json::from_value::<TelemetrySpec>(spec_val.clone()) {
            out.insert(id, Arc::new(parsed));
        }
    }
    out
}
