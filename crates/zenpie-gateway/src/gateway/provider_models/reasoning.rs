//! 模型推理强度（Reasoning Effort）通用归一化、协议协同与安全钳制辅助。
//!
//! 所有厂商别名映射、家族推理矩阵与 `models.dev` 目录解析均委托给活跃 `Slot::Tools` 目录插件
//! （`capability == "model-catalog"`）；宿主仅保留协议协调、通用上限钳制（`output <= context`）
//! 及无插件时的通用能力降级逻辑。

use serde_json::Value;
pub(crate) use zenpie_api::{
    EFFORT_ORDER, clamp_effort, is_canonical_effort, normalize_effort_list,
};
use zenpie_api::{ProviderModelItem, ProviderModelLimit};
pub(super) use zenpie_x::protocol::protocol_from_supported_api;

pub(crate) fn capabilities_has_reasoning(capabilities: &Option<Value>) -> bool {
    capabilities
        .as_ref()
        .and_then(|c| c.get("reasoning"))
        .and_then(Value::as_bool)
        == Some(true)
}

pub(crate) fn capabilities_disables_reasoning(capabilities: &Option<Value>) -> bool {
    capabilities
        .as_ref()
        .and_then(|c| c.get("reasoning"))
        .and_then(Value::as_bool)
        == Some(false)
}

/// 通用 Token 上限归一化与钳制（过滤 `<= 0`，并强制 `output <= context`）。
pub(super) fn clamp_model_limit(limit: Option<ProviderModelLimit>) -> Option<ProviderModelLimit> {
    let lim = limit?;
    let ctx = lim.context.filter(|&v| v > 0);
    let mut out = lim.output.filter(|&v| v > 0);
    if let (Some(c), Some(o)) = (ctx, out)
        && o > c
    {
        out = Some(c);
    }
    (ctx.is_some() || out.is_some()).then_some(ProviderModelLimit {
        context: ctx,
        output: out,
    })
}

fn derive_protocols_from_supported_apis(supported_apis: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for api in supported_apis {
        if let Some(proto) = protocol_from_supported_api(api)
            && !out.iter().any(|existing| existing == proto)
        {
            out.push(proto.to_string());
        }
    }
    out
}

pub(super) fn is_pure_passthrough_protocols(protocols: &[String]) -> bool {
    let mut has_any = false;
    for p in protocols {
        let norm = crate::gateway::protocol::normalize_protocol(p);
        if norm.is_empty() {
            continue;
        }
        if !zenpie_core::router::is_passthrough_only_protocol(&norm) {
            return false;
        }
        has_any = true;
    }
    has_any
}

/// Reconcile `protocols` with `supported_apis` (12-protocol-translation.md §2.2):
/// - If `supported_apis` recognizes >= 1 protocol and ALL belong to `PASSTHROUGH_PROTOCOLS`
///   (no `CHAT_PROTOCOLS`), replace `protocols` with ONLY those passthrough protocols (stripping
///   default `"openai"` / `"openai_chat"`).
/// - If `supported_apis` includes chat + passthrough (or chat only), keep existing `protocols`
///   (seeding from `fallback_protocols` or `["openai"]` when empty) and append any missing
///   normalized protocols (preserving `"responses"` -> `"openai_responses"` promotion).
pub(super) fn reconcile_model_protocols(
    protocols: &mut Vec<String>,
    supported_apis: &[String],
    fallback_protocols: &[String],
) {
    let derived = derive_protocols_from_supported_apis(supported_apis);
    if !derived.is_empty()
        && derived
            .iter()
            .all(|p| zenpie_core::router::is_passthrough_only_protocol(p))
    {
        *protocols = derived;
        return;
    }
    if protocols.is_empty() && !derived.is_empty() {
        *protocols = if fallback_protocols.is_empty() {
            vec!["openai".into()]
        } else {
            fallback_protocols.to_vec()
        };
    }
    for dp in derived {
        if !protocols
            .iter()
            .any(|existing| crate::gateway::protocol::normalize_protocol(existing) == dp)
        {
            protocols.push(dp);
        }
    }
}

/// 无目录插件时的通用推理强度降级推导（仅依据插件显式上报的 `capabilities.reasoning` 与非透传协议）。
pub(crate) fn fallback_reasoning_efforts(
    protocols: &[String],
    capabilities: &Option<Value>,
) -> Vec<String> {
    if capabilities_disables_reasoning(capabilities) || is_pure_passthrough_protocols(protocols) {
        return Vec::new();
    }
    if capabilities_has_reasoning(capabilities) {
        vec!["low".into(), "medium".into(), "high".into()]
    } else {
        Vec::new()
    }
}

/// 通用模型元数据规范化与钳制（读取缓存/无插件降级时保持协议、思考档位与上下文/输出上限一致性）。
pub(super) fn sanitize_item_schema(item: &mut ProviderModelItem, fallback_protocols: &[String]) {
    reconcile_model_protocols(
        &mut item.protocols,
        &item.supported_apis,
        fallback_protocols,
    );
    item.limit = clamp_model_limit(item.limit.take());
    let protos = if item.protocols.is_empty() {
        fallback_protocols
    } else {
        &item.protocols
    };
    if is_pure_passthrough_protocols(protos) || capabilities_disables_reasoning(&item.capabilities)
    {
        item.reasoning_efforts.clear();
        item.default_reasoning_effort = None;
        return;
    }
    let existing = normalize_effort_list(&item.reasoning_efforts);
    if existing.is_empty() {
        item.reasoning_efforts = fallback_reasoning_efforts(protos, &item.capabilities);
    } else {
        item.reasoning_efforts = existing;
    }
    if item.reasoning_efforts.is_empty() {
        item.default_reasoning_effort = None;
    } else {
        item.default_reasoning_effort = item
            .default_reasoning_effort
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "default" && is_canonical_effort(s));
    }
}
