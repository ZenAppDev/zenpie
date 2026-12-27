pub(crate) use zenpie_api::{
    EFFORT_ORDER, clamp_effort, is_canonical_effort, normalize_effort_list,
};
use zenpie_api::{ProviderModelItem, ProviderModelLimit};
use zenpie_x::json::Value;
pub(super) use zenpie_x::protocol::is_pure_passthrough_protocols;

pub(crate) fn capabilities_disables_reasoning(capabilities: &Option<Value>) -> bool {
    capabilities
        .as_ref()
        .and_then(|c| c.get("reasoning"))
        .and_then(Value::as_bool)
        == Some(false)
}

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

pub(super) fn reconcile_model_protocols(
    protocols: &mut Vec<String>,
    supported_apis: &[String],
    fallback_protocols: &[String],
) {
    let derived = zenpie_x::protocol::protocols_from_supported_apis(supported_apis);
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

pub(crate) fn fallback_reasoning_efforts(
    _protocols: &[String],
    _capabilities: &Option<Value>,
) -> Vec<String> {
    Vec::new()
}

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
