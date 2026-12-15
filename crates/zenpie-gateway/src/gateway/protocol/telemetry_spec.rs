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
    /// 守卫条件：列出的所有指针都必须不为布尔值 `true` 才允许命中（例如排除 Gemini `thought: true`）。
    #[serde(default)]
    pub(crate) any_bool_not_true: Vec<String>,
    /// 若前置 `when` / `item_when` 均已满足则直接命中。
    #[serde(default)]
    pub(crate) always: bool,
}

/// 声明式实时流式阶段判定规则（按 `tool_calling` > `thinking` > `answering` 优先级求值）。
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct PhaseRulesSpec {
    #[serde(default)]
    pub(crate) thinking_rules: Vec<JsonMatchRule>,
    #[serde(default)]
    pub(crate) tool_calling_rules: Vec<JsonMatchRule>,
    #[serde(default)]
    pub(crate) answering_rules: Vec<JsonMatchRule>,
}

impl PhaseRulesSpec {
    pub(crate) fn is_empty(&self) -> bool {
        self.thinking_rules.is_empty()
            && self.tool_calling_rules.is_empty()
            && self.answering_rules.is_empty()
    }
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
    pub(crate) phase_rules: PhaseRulesSpec,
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
    /// 宿主加载 `TelemetrySpec` 时从声明式规则预编译的后 TTFT 信号键名（形如 `"\"usage\""`），
    /// 用于流式 SSE 热路径快筛纯文本增量块，避免逐块全量 JSON DOM 解析。
    #[serde(skip)]
    pub(crate) post_ttft_signal_keys: Vec<String>,
}

fn push_pointer_signal_key(out: &mut Vec<String>, ptr: &str) {
    let Some(last) = ptr.rsplit('/').next().filter(|s| !s.is_empty()) else {
        return;
    };
    let quoted = format!("\"{last}\"");
    if !out.contains(&quoted) {
        out.push(quoted);
    }
}

impl TelemetrySpec {
    fn compile_signal_keys(&mut self) {
        let mut keys = Vec::new();
        for r in &self.finish_reason_rules {
            for p in &r.paths {
                push_pointer_signal_key(&mut keys, p);
            }
        }
        // Ensure explicit SSE terminal event markers never get bypassed by the post-TTFT
        // fast-path skip even when a custom spec omits `"type"` from its signal keys.
        if !keys.iter().any(|k| k == "\"type\"") {
            for marker in [
                "\"message_stop\"",
                "\"response.completed\"",
                "\"response.incomplete\"",
                "\"response.done\"",
                "\"response.failed\"",
            ] {
                if !keys.iter().any(|k| k == marker) {
                    keys.push(marker.to_string());
                }
            }
        }
        for r in &self.error_message_rules {
            for p in &r.paths {
                push_pointer_signal_key(&mut keys, p);
            }
            if let Some(req) = &r.require_pointer {
                push_pointer_signal_key(&mut keys, req);
            }
        }
        for root in &self.usage.roots {
            push_pointer_signal_key(&mut keys, root);
        }
        for expr in self
            .usage
            .input_tokens
            .iter()
            .chain(self.usage.output_tokens.iter())
            .chain(self.usage.reasoning_tokens.iter())
            .chain(self.usage.cache_read_tokens.iter())
            .chain(self.usage.cache_write_tokens.iter())
            .chain(self.usage.total_tokens.iter())
        {
            match expr {
                TokenExpr::Pointer(p) => push_pointer_signal_key(&mut keys, p),
                TokenExpr::Sum { sum } => {
                    for p in sum {
                        push_pointer_signal_key(&mut keys, p);
                    }
                }
            }
        }
        for r in &self.tool_call_rules {
            for p in &r.object_paths {
                push_pointer_signal_key(&mut keys, p);
            }
            for p in &r.name_paths {
                push_pointer_signal_key(&mut keys, p);
            }
            for (ptr, _) in &r.when {
                push_pointer_signal_key(&mut keys, ptr);
            }
            if let Some(tp) = &r.type_pointer {
                push_pointer_signal_key(&mut keys, tp);
            }
            for t in &r.allowed_types {
                let q = format!("\"{t}\"");
                if !keys.contains(&q) {
                    keys.push(q);
                }
            }
        }
        for r in &self.web_search_rules {
            match r {
                WebSearchRule::UsageU64 { usage_pointer } => {
                    push_pointer_signal_key(&mut keys, usage_pointer);
                }
                WebSearchRule::DistinctItems {
                    object_path,
                    item_when,
                    ..
                } => {
                    if let Some(p) = object_path {
                        push_pointer_signal_key(&mut keys, p);
                    }
                    for (ptr, vals) in item_when {
                        push_pointer_signal_key(&mut keys, ptr);
                        for v in vals {
                            let q = format!("\"{v}\"");
                            if !keys.contains(&q) {
                                keys.push(q);
                            }
                        }
                    }
                }
                WebSearchRule::GroundingOnce {
                    object_paths,
                    query_array_paths,
                    chunk_array_paths,
                    ..
                } => {
                    for p in object_paths
                        .iter()
                        .chain(query_array_paths.iter())
                        .chain(chunk_array_paths.iter())
                    {
                        push_pointer_signal_key(&mut keys, p);
                    }
                }
            }
        }
        for r in self
            .phase_rules
            .thinking_rules
            .iter()
            .chain(self.phase_rules.tool_calling_rules.iter())
        {
            for (ptr, vals) in r.when.iter().chain(r.item_when.iter()) {
                push_pointer_signal_key(&mut keys, ptr);
                for v in vals {
                    let q = format!("\"{v}\"");
                    if !keys.contains(&q) {
                        keys.push(q);
                    }
                }
            }
            for p in r
                .any_non_empty_str
                .iter()
                .chain(r.any_non_null.iter())
                .chain(r.any_non_empty_array.iter())
                .chain(r.any_bool_true.iter())
            {
                push_pointer_signal_key(&mut keys, p);
            }
        }
        self.post_ttft_signal_keys = keys;
    }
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
        if let Ok(mut parsed) = serde_json::from_value::<TelemetrySpec>(spec_val.clone()) {
            // Normalize Gemini-style camelCase finishReason rules to also recognize snake_case
            // ProtoJSON proxies without requiring a plugin rebuild.
            for rule in &mut parsed.finish_reason_rules {
                if rule.paths.iter().any(|p| p == "/finishReason")
                    && !rule.paths.iter().any(|p| p == "/finish_reason")
                {
                    rule.paths.push("/finish_reason".to_string());
                }
            }
            parsed.compile_signal_keys();
            out.insert(id, Arc::new(parsed));
        }
    }
    out
}
