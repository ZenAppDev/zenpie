//! Protocol alias normalization and pure non-chat passthrough (`embeddings` / `rerank` /
//! `systemone`) model detection so coding agents only receive chat-capable models.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use zenpie_api::{
    InferenceModelItem, PoolStatus, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelsEntry, ProviderModelsResponse,
};

/// 对话生成协议规范标识（与 `zenpie_core::router::CHAT_PROTOCOLS` 保持一致）。
pub const CHAT_PROTOCOLS: &[&str] = &["openai_chat", "openai_responses", "anthropic", "gemini"];

/// 非对话同协议透传协议规范标识（与 `zenpie_core::router::PASSTHROUGH_PROTOCOLS` 保持一致）。
pub const PASSTHROUGH_PROTOCOLS: &[&str] = &["embeddings", "rerank", "systemone"];

/// 将协议名或兼容别名归一化为网关规范协议 ID（大小写不敏感，去除首尾空白，对齐规范 §2.1）。
pub fn normalize_protocol(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai_chat" | "openai-chat" | "chat" => "openai_chat".into(),
        "responses" | "openai_responses" | "openai-responses" => "openai_responses".into(),
        "anthropic" | "claude" => "anthropic".into(),
        "gemini" | "google" => "gemini".into(),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            "embeddings".into()
        }
        "rerank" | "reranking" | "openai_rerank" | "cohere_rerank" => "rerank".into(),
        "systemone" | "system_one" | "system-one" | "decisions" | "decision" | "jev" => {
            "systemone".into()
        }
        other => other.to_string(),
    }
}

/// 判断协议是否属于 4 套对话生成协议（`CHAT_PROTOCOLS`）。
pub fn is_chat_protocol(raw: &str) -> bool {
    let norm = normalize_protocol(raw);
    CHAT_PROTOCOLS.contains(&norm.as_str())
}

/// 判断协议是否属于非对话同协议透传协议（`PASSTHROUGH_PROTOCOLS`）。
pub fn is_passthrough_only_protocol(raw: &str) -> bool {
    let norm = normalize_protocol(raw);
    PASSTHROUGH_PROTOCOLS.contains(&norm.as_str())
}

/// 判断模型的协议集合是否**仅支持非对话透传协议**（有效协议非空，且不含任何 `CHAT_PROTOCOLS`）。
///
/// - 空列表（未携带协议元数据的旧自定义路由）返回 `false`（保留）；
/// - 同时含对话协议与透传协议的多能力模型返回 `false`（保留）；
/// - 仅含非对话协议（如 `["embeddings"]`、`["rerank"]`、`["systemone"]`）返回 `true`（从编程 Agent 列表中剔除）。
pub fn is_pure_passthrough_protocols<S: AsRef<str>>(protocols: &[S]) -> bool {
    let mut has_non_empty = false;
    for raw in protocols {
        let norm = normalize_protocol(raw.as_ref());
        if norm.is_empty() {
            continue;
        }
        has_non_empty = true;
        if CHAT_PROTOCOLS.contains(&norm.as_str()) {
            return false;
        }
    }
    has_non_empty
}

fn supported_api_to_protocol(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("/v1beta/")
        .or_else(|| lower.strip_prefix("v1beta/"))
        .or_else(|| lower.strip_prefix("/v1/"))
        .or_else(|| lower.strip_prefix("v1/"))
        .unwrap_or(lower.trim_start_matches('/'));
    match stripped {
        "chat.completions" | "chat_completions" | "chat/completions" | "chat" | "openai_chat"
        | "openai-chat" => Some("openai_chat"),
        "responses" | "openai_responses" | "openai-responses" => Some("openai_responses"),
        "messages" | "anthropic" => Some("anthropic"),
        "generatecontent" | "streamgeneratecontent" | "gemini" => Some("gemini"),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            Some("embeddings")
        }
        "rerank" | "reranking" | "openai_rerank" | "cohere_rerank" => Some("rerank"),
        "systemone" | "system_one" | "system-one" | "decisions" | "decision" | "jev" => {
            Some("systemone")
        }
        _ => None,
    }
}

pub(crate) fn provider_item_effective_protocols(
    entry: &ProviderModelsEntry,
    item: &ProviderModelItem,
) -> Vec<String> {
    let mut derived_from_apis = Vec::new();
    for api in &item.supported_apis {
        if let Some(proto) = supported_api_to_protocol(api)
            && !derived_from_apis.iter().any(|p| p == proto)
        {
            derived_from_apis.push(proto.to_string());
        }
    }
    if !derived_from_apis.is_empty() && is_pure_passthrough_protocols(&derived_from_apis) {
        return derived_from_apis;
    }

    let mut out = Vec::new();
    let source = if !item.protocols.is_empty() {
        &item.protocols
    } else {
        &entry.protocols
    };
    for raw in source {
        let norm = normalize_protocol(raw);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    for extra in derived_from_apis {
        if !out.contains(&extra) {
            out.push(extra);
        }
    }
    out
}

pub(crate) fn provider_item_is_pure_passthrough(
    entry: &ProviderModelsEntry,
    item: &ProviderModelItem,
) -> bool {
    let eff = provider_item_effective_protocols(entry, item);
    is_pure_passthrough_protocols(&eff)
}

pub(super) fn extract_json_protocols(obj: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = obj.get("protocols").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let norm = normalize_protocol(s);
                if !norm.is_empty() && !out.contains(&norm) {
                    out.push(norm);
                }
            }
        }
    }
    if let Some(single) = obj.get("protocol").and_then(Value::as_str) {
        let norm = normalize_protocol(single);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

/// 从 `router_settings` 与 `provider_models` 收集已知**仅支持非对话透传协议**的模型/路由/别名 ID。
pub(crate) fn collect_known_pure_passthrough_ids(
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
) -> BTreeSet<String> {
    let mut passthrough_ids = BTreeSet::new();
    let mut bare_has_chat: BTreeMap<String, bool> = BTreeMap::new();
    let mut pm_pair_passthrough: BTreeMap<(String, String), bool> = BTreeMap::new();

    if let Some(pm) = provider_models {
        for entry in &pm.providers {
            if entry.status == ProviderModelFetchStatus::Unconfigured {
                continue;
            }
            let prov_id = entry.provider_id.trim();
            for item in &entry.models {
                let mid = item.id.trim();
                if mid.is_empty() {
                    continue;
                }
                let pure_pass = provider_item_is_pure_passthrough(entry, item);
                pm_pair_passthrough.insert((prov_id.to_string(), mid.to_string()), pure_pass);
                if !item.enabled {
                    continue;
                }
                if pure_pass {
                    if !prov_id.is_empty() {
                        passthrough_ids.insert(format!("{prov_id}/{mid}"));
                    }
                    bare_has_chat.entry(mid.to_string()).or_insert(false);
                } else {
                    if !prov_id.is_empty() {
                        passthrough_ids.remove(&format!("{prov_id}/{mid}"));
                    }
                    bare_has_chat.insert(mid.to_string(), true);
                }
            }
        }
    }

    for (bare, has_chat) in &bare_has_chat {
        if !has_chat {
            passthrough_ids.insert(bare.clone());
        }
    }

    if let Some(settings) = router_settings {
        for route in settings
            .get("routes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = route
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let route_is_pure_pass = match route.get("candidates").and_then(Value::as_array) {
                Some(cands) if !cands.is_empty() => cands.iter().all(|c| {
                    let explicit = extract_json_protocols(c);
                    if !explicit.is_empty() {
                        return is_pure_passthrough_protocols(&explicit);
                    }
                    let prov = c
                        .get("provider")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default();
                    let up_model = c
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    if !prov.is_empty()
                        && let Some(&pure_pass) =
                            pm_pair_passthrough.get(&(prov.to_string(), up_model.to_string()))
                    {
                        return pure_pass;
                    }
                    false
                }),
                _ => {
                    let route_explicit = extract_json_protocols(route);
                    if !route_explicit.is_empty() {
                        is_pure_passthrough_protocols(&route_explicit)
                    } else {
                        passthrough_ids.contains(name)
                    }
                }
            };
            if route_is_pure_pass {
                passthrough_ids.insert(name.to_string());
            } else {
                passthrough_ids.remove(name);
            }
        }

        if let Some(aliases) = settings.get("aliases").and_then(Value::as_object) {
            for (raw_alias, val) in aliases {
                let alias = raw_alias.trim();
                let Some(target) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                if !alias.is_empty() && passthrough_ids.contains(target) {
                    passthrough_ids.insert(alias.to_string());
                }
            }
        }
    }

    passthrough_ids
}

/// 判断单条 `/v1/models` 条目是否仅支持非对话透传协议。
pub fn is_inference_model_pure_passthrough(
    item: &InferenceModelItem,
    known_passthrough_ids: &BTreeSet<String>,
) -> bool {
    if !item.protocols.is_empty() {
        return is_pure_passthrough_protocols(&item.protocols);
    }
    known_passthrough_ids.contains(item.id.trim())
}

/// 过滤实时 `/v1/models` 富模型列表，剔除仅支持非对话透传协议的模型。
pub(super) fn filter_chat_live_models(
    live_items: &[InferenceModelItem],
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
) -> Vec<InferenceModelItem> {
    let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, provider_models);
    live_items
        .iter()
        .filter(|item| !is_inference_model_pure_passthrough(item, &passthrough_ids))
        .cloned()
        .collect()
}

/// 判断某条 `ProviderModelsEntry` 是否属于当前已配置凭据的供应商。
///
/// - `ProviderModelFetchStatus::Unconfigured` 一律视为未配置；
/// - 若传入了实时 `keypools` 快照，则必须存在至少一把密钥的非空 KeyPool。
pub(crate) fn is_provider_entry_configured(
    entry: &ProviderModelsEntry,
    keypools: Option<&[PoolStatus]>,
) -> bool {
    if entry.status == ProviderModelFetchStatus::Unconfigured {
        return false;
    }
    let Some(pools) = keypools else {
        return true;
    };
    let eff_pool = if entry.pool.trim().is_empty() {
        entry.provider_id.as_str()
    } else {
        entry.pool.trim()
    };
    pools.iter().any(|kp| {
        kp.plugin == entry.plugin_id
            && (kp.pool == eff_pool || kp.pool == entry.provider_id)
            && !kp.keys.is_empty()
    })
}
