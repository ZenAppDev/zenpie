use std::collections::BTreeMap;
use std::sync::Arc;

use deser::Deserialize;
use zenpie_x::json::Value;

use super::normalize_protocol;

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct JsonMatchRule {
    #[deser(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    #[deser(default)]
    pub(crate) each_at: Vec<String>,
    #[deser(default)]
    pub(crate) item_when: Vec<(String, Vec<String>)>,
    #[deser(default)]
    pub(crate) any_non_empty_str: Vec<String>,
    #[deser(default)]
    pub(crate) any_non_null: Vec<String>,
    #[deser(default)]
    pub(crate) any_non_empty_array: Vec<String>,
    #[deser(default)]
    pub(crate) any_bool_true: Vec<String>,
    #[deser(default)]
    pub(crate) any_bool_not_true: Vec<String>,
    #[deser(default)]
    pub(crate) always: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct PhaseRulesSpec {
    #[deser(default)]
    pub(crate) thinking_rules: Vec<JsonMatchRule>,
    #[deser(default)]
    pub(crate) tool_calling_rules: Vec<JsonMatchRule>,
    #[deser(default)]
    pub(crate) answering_rules: Vec<JsonMatchRule>,
}

impl PhaseRulesSpec {
    pub(crate) fn is_empty(&self) -> bool {
        self.thinking_rules.is_empty()
            && self.tool_calling_rules.is_empty()
            && self.answering_rules.is_empty()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct FinishReasonRule {
    #[deser(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    #[deser(default)]
    pub(crate) each_at: Vec<String>,
    #[deser(default)]
    pub(crate) paths: Vec<String>,
    #[deser(default)]
    pub(crate) only_if_unset: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ErrorMessageRule {
    #[deser(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    #[deser(default)]
    pub(crate) require_pointer: Option<String>,
    #[deser(default)]
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[deser(untagged)]
pub(crate) enum TokenExpr {
    Pointer(String),
    Sum { sum: Vec<String> },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[deser(rename_all = "snake_case")]
pub(crate) enum MergeMode {
    #[default]
    Max,
    Replace,
    Add,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[deser(rename_all = "snake_case")]
pub(crate) enum InputNormalization {
    #[default]
    Direct,
    AddCache,
    AddCacheIfLtCacheSum,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct UsageSpec {
    #[deser(default)]
    pub(crate) roots: Vec<String>,
    #[deser(default)]
    pub(crate) merge: MergeMode,
    #[deser(default)]
    pub(crate) input_tokens: Vec<TokenExpr>,
    #[deser(default)]
    pub(crate) output_tokens: Vec<TokenExpr>,
    #[deser(default)]
    pub(crate) reasoning_tokens: Vec<TokenExpr>,
    #[deser(default)]
    pub(crate) cache_read_tokens: Vec<TokenExpr>,
    #[deser(default)]
    pub(crate) cache_write_tokens: Vec<TokenExpr>,
    #[deser(default)]
    pub(crate) cache_write_1h_tokens: Vec<TokenExpr>,
    #[deser(default)]
    pub(crate) total_tokens: Vec<TokenExpr>,
    #[deser(default)]
    pub(crate) input_normalization: InputNormalization,
    #[deser(default)]
    pub(crate) total_tokens_fallback: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ToolCallRule {
    #[deser(default)]
    pub(crate) when: Vec<(String, Vec<String>)>,
    #[deser(default)]
    pub(crate) each_at: Vec<String>,
    #[deser(default)]
    pub(crate) object_paths: Vec<String>,
    #[deser(default)]
    pub(crate) type_pointer: Option<String>,
    #[deser(default)]
    pub(crate) allowed_types: Vec<String>,
    #[deser(default)]
    pub(crate) kind_map: BTreeMap<String, String>,
    #[deser(default = default_function_kind())]
    pub(crate) default_kind: String,
    #[deser(default)]
    pub(crate) name_paths: Vec<String>,
    #[deser(default)]
    pub(crate) dedup_group: Option<String>,
    #[deser(default)]
    pub(crate) dedup_paths: Vec<String>,
    #[deser(default)]
    pub(crate) root_dedup_paths: Vec<String>,
    #[deser(default)]
    pub(crate) include_outer_pos: bool,
    #[deser(default)]
    pub(crate) dedup_fallback_pos: bool,
}

fn default_function_kind() -> String {
    "function".to_string()
}

#[derive(Debug, Clone, Deserialize)]
#[deser(tag = "kind", rename_all = "snake_case")]
pub(crate) enum WebSearchRule {
    UsageU64 {
        usage_pointer: String,
    },
    DistinctItems {
        #[deser(default)]
        when: Vec<(String, Vec<String>)>,
        #[deser(default)]
        each_at: Vec<String>,
        #[deser(default)]
        object_path: Option<String>,
        #[deser(default)]
        item_when: Vec<(String, Vec<String>)>,
        #[deser(default)]
        id_path: Option<String>,
        #[deser(default)]
        fallback_prefix: String,
    },
    GroundingOnce {
        #[deser(default)]
        each_at: Vec<String>,
        #[deser(default)]
        object_paths: Vec<String>,
        #[deser(default)]
        query_array_paths: Vec<String>,
        #[deser(default)]
        chunk_array_paths: Vec<String>,
    },
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct ToolsOfferedSpec {
    #[deser(default)]
    pub(crate) array_path: String,
    #[deser(default)]
    pub(crate) nested_array_paths: Vec<String>,
    #[deser(default)]
    pub(crate) count_non_empty_object_fallback: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct TelemetrySpec {
    #[deser(default)]
    pub(crate) force_json: bool,
    #[deser(default)]
    pub(crate) json_chunk_ttft_markers: Vec<String>,
    #[deser(default)]
    pub(crate) tools_offered: Option<ToolsOfferedSpec>,
    #[deser(default)]
    pub(crate) ttft_rules: Vec<JsonMatchRule>,
    #[deser(default)]
    pub(crate) phase_rules: PhaseRulesSpec,
    #[deser(default)]
    pub(crate) reasoning_observed_rules: Vec<JsonMatchRule>,
    #[deser(default)]
    pub(crate) model_paths: Vec<String>,
    #[deser(default)]
    pub(crate) finish_reason_rules: Vec<FinishReasonRule>,
    #[deser(default)]
    pub(crate) error_message_rules: Vec<ErrorMessageRule>,
    #[deser(default)]
    pub(crate) usage: UsageSpec,
    #[deser(default)]
    pub(crate) tool_call_rules: Vec<ToolCallRule>,
    #[deser(default)]
    pub(crate) web_search_rules: Vec<WebSearchRule>,
    #[deser(skip)]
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

fn push_when_signal_keys(out: &mut Vec<String>, when: &[(String, Vec<String>)]) {
    for (ptr, vals) in when {
        if vals.is_empty() {
            push_pointer_signal_key(out, ptr);
        } else {
            for v in vals {
                let q = format!("\"{v}\"");
                if !out.contains(&q) {
                    out.push(q);
                }
            }
        }
    }
}

impl TelemetrySpec {
    fn compile_signal_keys(&mut self) {
        let mut keys = Vec::new();
        for r in &self.finish_reason_rules {
            push_when_signal_keys(&mut keys, &r.when);
            for p in &r.paths {
                push_pointer_signal_key(&mut keys, p);
            }
        }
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
        for r in &self.error_message_rules {
            push_when_signal_keys(&mut keys, &r.when);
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
            .chain(self.usage.cache_write_1h_tokens.iter())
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
            push_when_signal_keys(&mut keys, &r.when);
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
                    push_when_signal_keys(&mut keys, item_when);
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
            .chain(self.reasoning_observed_rules.iter())
        {
            push_when_signal_keys(&mut keys, &r.when);
            push_when_signal_keys(&mut keys, &r.item_when);
            for p in r
                .any_non_empty_str
                .iter()
                .chain(r.any_non_null.iter())
                .chain(r.any_non_empty_array.iter())
                .chain(r.any_bool_true.iter())
                .chain(r.any_bool_not_true.iter())
            {
                push_pointer_signal_key(&mut keys, p);
            }
        }
        keys.retain(|k| k != "\"type\"");
        self.post_ttft_signal_keys = keys;
    }
}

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
        if let Ok(mut parsed) = zenpie_x::json::from_value::<TelemetrySpec>(spec_val.clone()) {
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
