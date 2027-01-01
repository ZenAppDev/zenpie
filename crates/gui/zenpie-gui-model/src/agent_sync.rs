use std::collections::HashSet;

pub use zenpie_api::agent_sync::{
    available_agent_models_with_keypools, collect_known_pure_passthrough_ids,
    explicit_agent_effort, is_inference_model_pure_passthrough, is_provider_entry_configured,
    parse_desktop_sync_key_agent, provider_item_is_pure_passthrough, reconcile_effort_for_model,
    resolve_effective_agent_effort,
};
pub use zenpie_api::protocol::{is_pure_passthrough_protocols, normalize_protocol};
pub use zenpie_api::{
    AgentLaunchUiStatus, AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy,
    GlobalRulesSnapshot,
};
use zenpie_x::json::{Map, Value};

pub fn cap_images(caps: &Option<Value>) -> Option<bool> {
    let o = caps.as_ref()?.as_object()?;
    o.get("input")
        .and_then(|i| i.get("image"))
        .and_then(Value::as_bool)
        .or_else(|| o.get("vision").and_then(Value::as_bool))
        .or_else(|| {
            o.get("modalities")
                .and_then(|m| m.get("input"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter().any(|v| {
                        v.as_str()
                            .is_some_and(|s| s.trim().eq_ignore_ascii_case("image"))
                    })
                })
        })
}

fn sfield<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn push_uniq(seen: &mut HashSet<String>, out: &mut Vec<String>, raw: &str) {
    let t = raw.trim();
    if !t.is_empty() && !seen.contains(t) {
        seen.insert(t.to_string());
        out.push(t.to_string());
    }
}

fn sorted_aliases(obj: &Map<String, Value>) -> Vec<(&str, Option<&str>)> {
    let mut pairs: Vec<(&str, Option<&str>)> = obj
        .get("aliases")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let key = k.trim();
            (!key.is_empty()).then_some((key, v.as_str().map(str::trim)))
        })
        .collect();
    zenpie_x::sort::sort_by_key(&mut pairs, |(k, _)| *k);
    pairs
}

fn routes_of(s: Option<&Value>) -> impl Iterator<Item = &Value> {
    s.and_then(|v| v.get("routes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r.get("enabled").and_then(Value::as_bool).unwrap_or(true))
}

pub fn merge_gateway_models(
    live_models: &[String],
    router_settings: Option<&Value>,
) -> Vec<String> {
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    let pt = collect_known_pure_passthrough_ids(router_settings, None);
    let def_route = router_settings
        .and_then(|s| sfield(s, "default_route"))
        .filter(|s| !pt.contains(*s));
    let (mut rnames, mut redundant, mut fallback) = (HashSet::new(), HashSet::new(), Vec::new());
    if let Some(obj) = router_settings.and_then(Value::as_object) {
        for name in routes_of(router_settings).filter_map(|r| sfield(r, "name")) {
            rnames.insert(name);
            if !pt.contains(name) {
                fallback.push(name.to_string());
            }
        }
        for (alias, target) in sorted_aliases(obj) {
            let blocked = pt.contains(alias) || target.is_some_and(|t| pt.contains(t));
            let dup = target.is_some_and(|t| rnames.contains(t)) && def_route != Some(alias);
            if blocked || dup {
                redundant.insert(alias);
            } else {
                fallback.push(alias.to_string());
            }
        }
        fallback.extend(
            obj.get("models")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(str::trim))
                .filter(|s| !s.is_empty() && !pt.contains(*s))
                .map(str::to_string),
        );
    }
    if let Some(def) = def_route
        && ((live_models.is_empty() && (fallback.is_empty() || fallback.iter().any(|m| m == def)))
            || live_models
                .iter()
                .any(|m| m.trim() == def && !pt.contains(m.trim())))
    {
        push_uniq(&mut seen, &mut out, def);
    }
    if live_models.is_empty() {
        for m in &fallback {
            if !pt.contains(m.as_str()) {
                push_uniq(&mut seen, &mut out, m);
            }
        }
    } else {
        for m in live_models {
            let t = m.trim();
            if !redundant.contains(t) && !pt.contains(t) {
                push_uniq(&mut seen, &mut out, t);
            }
        }
    }
    out
}
