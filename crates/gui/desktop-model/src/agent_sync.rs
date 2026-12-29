use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
pub use zenpie_api::{
    AgentLaunchUiStatus, AgentModelDetail, AgentOwnershipMode, AgentPrivateState,
    AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use zenpie_api::{
    InferenceModelItem, PoolStatus, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelsEntry, ProviderModelsResponse,
};

pub fn is_provider_entry_configured(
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
pub use zenpie_x::protocol::{is_pure_passthrough_protocols, normalize_protocol};

pub const DEFAULT_REASONING_EFFORT: &str = "high";
const DESKTOP_SYNC_LABEL_PREFIX: &str = "ZenPie Desktop (";

pub fn parse_desktop_sync_key_agent(label: &str) -> Option<&str> {
    label
        .trim()
        .strip_prefix(DESKTOP_SYNC_LABEL_PREFIX)?
        .strip_suffix(')')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn clean_effort(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .map(str::to_string)
}

pub fn highest_supported_effort(efforts: &[String]) -> Option<&str> {
    const RANKED: [&str; 6] = ["max", "xhigh", "high", "medium", "low", "minimal"];
    for target in RANKED {
        if let Some(found) = efforts
            .iter()
            .find(|e| e.trim().eq_ignore_ascii_case(target))
        {
            return Some(found.trim());
        }
    }
    efforts.iter().rev().map(|e| e.trim()).find(|e| {
        !e.is_empty()
            && !e.eq_ignore_ascii_case("off")
            && !e.eq_ignore_ascii_case("none")
            && !e.eq_ignore_ascii_case("default")
    })
}

pub fn default_supported_effort(efforts: &[String]) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    zenpie_api::clamp_effort(DEFAULT_REASONING_EFFORT, efforts)
        .or_else(|| highest_supported_effort(efforts).map(ToString::to_string))
}

pub fn explicit_agent_effort(
    policy_effort: Option<&str>,
    gateway_effort: Option<&str>,
    efforts: &[String],
) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    [policy_effort, gateway_effort]
        .into_iter()
        .find_map(|candidate| {
            clean_effort(candidate).and_then(|cur| zenpie_api::clamp_effort(&cur, efforts))
        })
}

pub fn resolve_effective_agent_effort(
    policy_effort: Option<&str>,
    gateway_effort: Option<&str>,
    efforts: &[String],
) -> Option<String> {
    explicit_agent_effort(policy_effort, gateway_effort, efforts)
        .or_else(|| default_supported_effort(efforts))
}

pub fn reconcile_effort_for_model(current: Option<&str>, efforts: &[String]) -> Option<String> {
    resolve_effective_agent_effort(current, None, efforts)
}

pub fn provider_item_effective_protocols(
    entry: &ProviderModelsEntry,
    item: &ProviderModelItem,
) -> Vec<String> {
    let derived_from_apis = zenpie_x::protocol::protocols_from_supported_apis(&item.supported_apis);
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

pub fn provider_item_is_pure_passthrough(
    entry: &ProviderModelsEntry,
    item: &ProviderModelItem,
) -> bool {
    is_pure_passthrough_protocols(&provider_item_effective_protocols(entry, item))
}

pub fn is_inference_model_pure_passthrough(
    item: &InferenceModelItem,
    passthrough_ids: &BTreeSet<String>,
) -> bool {
    if is_pure_passthrough_protocols(&item.protocols) {
        return true;
    }
    let id = item.id.trim();
    passthrough_ids.contains(id)
        || id
            .split_once('/')
            .is_some_and(|(_, bare)| passthrough_ids.contains(bare))
}

fn extract_json_protocols(obj: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = obj.get("protocols").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str() {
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

pub fn collect_known_pure_passthrough_ids(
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
                        bare_has_chat.get(name).is_some_and(|has_chat| !has_chat)
                    }
                }
            };
            if route_is_pure_pass {
                passthrough_ids.insert(name.to_string());
            }
        }
    }
    passthrough_ids
}

fn non_empty_trimmed<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn push_unique_model(seen: &mut BTreeSet<String>, out: &mut Vec<String>, raw: &str) {
    let t = raw.trim();
    if !t.is_empty() && seen.insert(t.to_string()) {
        out.push(t.to_string());
    }
}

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

pub fn merge_gateway_models(
    live_models: &[String],
    router_settings: Option<&Value>,
) -> Vec<String> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    let pt = collect_known_pure_passthrough_ids(router_settings, None);
    let def_route = router_settings
        .and_then(|s| non_empty_trimmed(s, "default_route"))
        .filter(|s| !pt.contains(*s));
    let (mut rnames, mut redundant, mut fallback) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    if let Some(obj) = router_settings.and_then(Value::as_object) {
        for name in obj
            .get("routes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| non_empty_trimmed(r, "name"))
        {
            rnames.insert(name);
            if !pt.contains(name) {
                fallback.push(name.to_string());
            }
        }
        let mut aliases: Vec<(&str, Option<&str>)> = obj
            .get("aliases")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| {
                let key = k.trim();
                (!key.is_empty()).then_some((key, v.as_str().map(str::trim)))
            })
            .collect();
        aliases.sort_unstable_by_key(|(k, _)| *k);
        for (alias, target) in aliases {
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
        push_unique_model(&mut seen, &mut out, def);
    }
    if live_models.is_empty() {
        for m in &fallback {
            if !pt.contains(m.as_str()) {
                push_unique_model(&mut seen, &mut out, m);
            }
        }
    } else {
        for m in live_models {
            let t = m.trim();
            if !redundant.contains(t) && !pt.contains(t) {
                push_unique_model(&mut seen, &mut out, t);
            }
        }
    }
    out
}

pub fn available_agent_models_with_keypools(
    router_settings: &Value,
    pm: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
) -> (Option<String>, Vec<String>) {
    let raw_def = non_empty_trimmed(router_settings, "default_route").map(str::to_string);
    let has_cat = !pm.providers.is_empty();
    let mut by_pair: BTreeMap<(&str, &str), &ProviderModelsEntry> = BTreeMap::new();
    let mut by_prov: BTreeMap<&str, Vec<&ProviderModelsEntry>> = BTreeMap::new();
    let mut known_on: BTreeMap<&str, bool> = BTreeMap::new();
    let item_usable = |e: &ProviderModelsEntry, m: &ProviderModelItem| {
        m.enabled && !m.id.trim().is_empty() && !provider_item_is_pure_passthrough(e, m)
    };
    for e in &pm.providers {
        by_pair.insert((&e.plugin_id, &e.provider_id), e);
        by_prov.entry(&e.provider_id).or_default().push(e);
        let cfg = is_provider_entry_configured(e, keypools);
        for m in &e.models {
            let id = m.id.trim();
            if !id.is_empty() {
                *known_on.entry(id).or_insert(false) |= cfg && item_usable(e, m);
            }
        }
    }
    let prefixed_on = |target: &str| -> Option<bool> {
        let (p, rest) = target.split_once('/')?;
        Some(by_prov.get(p)?.iter().any(|e| {
            is_provider_entry_configured(e, keypools)
                && e.models
                    .iter()
                    .any(|m| m.id.trim() == rest && item_usable(e, m))
        }))
    };
    let cand_on = |c: &Value, rname: &str, auto: bool| -> bool {
        let protos = extract_json_protocols(c);
        if is_pure_passthrough_protocols(&protos) {
            return false;
        }
        if non_empty_trimmed(c, "target") == Some("peer")
            || non_empty_trimmed(c, "plugin") == Some("peer")
        {
            return true;
        }
        let plugin = non_empty_trimmed(c, "plugin").unwrap_or_default();
        let Some(prov) = non_empty_trimmed(c, "provider") else {
            return false;
        };
        let up = non_empty_trimmed(c, "model").unwrap_or(rname);
        let matched = if !plugin.is_empty() {
            by_pair.get(&(plugin, prov)).copied()
        } else {
            by_prov.get(prov).and_then(|l| l.first().copied())
        };
        if let Some(e) = matched {
            if !is_provider_entry_configured(e, keypools) {
                return false;
            }
            if let Some(m) = e.models.iter().find(|m| m.id.trim() == up) {
                return m.enabled
                    && !(protos.is_empty() && provider_item_is_pure_passthrough(e, m));
            }
            return !e.selection_mode.eq_ignore_ascii_case("allowlist")
                && !(auto && e.status == ProviderModelFetchStatus::Ok && !e.models.is_empty())
                && !(protos.is_empty() && is_pure_passthrough_protocols(&e.protocols));
        }
        if has_cat {
            return false;
        }
        if let Some(pools) = keypools
            && !plugin.is_empty()
        {
            let pool = non_empty_trimmed(c, "pool").unwrap_or(prov);
            if let Some(kp) = pools
                .iter()
                .find(|k| k.plugin == plugin && (k.pool == pool || k.pool == prov))
            {
                return !kp.keys.is_empty();
            }
            if !pools.is_empty() || auto {
                return false;
            }
        }
        !(auto && !plugin.is_empty())
    };
    let disabled: BTreeSet<&str> = router_settings
        .get("disabled_direct_models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let (mut all_r, mut on_r_set, mut off_r) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let (mut on_r, mut red_a, mut on_a) = (Vec::new(), BTreeSet::new(), Vec::new());
    for r in router_settings
        .get("routes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = non_empty_trimmed(r, "name") else {
            continue;
        };
        all_r.insert(name);
        let auto = r
            .get("auto_discovered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let active = r.get("enabled").and_then(Value::as_bool).unwrap_or(true)
            && match r.get("candidates").and_then(Value::as_array) {
                Some(cs) if !cs.is_empty() => cs.iter().any(|c| cand_on(c, name, auto)),
                _ => {
                    !is_pure_passthrough_protocols(&extract_json_protocols(r))
                        && known_on.get(name).copied().unwrap_or(true)
                }
            };
        if active {
            on_r_set.insert(name);
            on_r.push(name);
        } else {
            off_r.insert(name.to_string());
        }
    }
    let mut alias_pairs: Vec<(&str, Option<&str>)> = router_settings
        .get("aliases")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let key = k.trim();
            (!key.is_empty()).then_some((key, v.as_str().map(str::trim)))
        })
        .collect();
    alias_pairs.sort_unstable_by_key(|(k, _)| *k);
    for (alias, target) in alias_pairs {
        if target.is_some_and(|t| all_r.contains(t)) {
            if target.is_some_and(|t| off_r.contains(t)) {
                off_r.insert(alias.to_string());
            }
            red_a.insert(alias);
        } else if target.is_some_and(|t| {
            known_on
                .get(t)
                .map_or_else(|| prefixed_on(t) == Some(false), |&e| !e)
        }) {
            off_r.insert(alias.to_string());
            red_a.insert(alias);
        } else {
            on_a.push(alias);
        }
    }
    let gw_def = raw_def.filter(|d| {
        if disabled.contains(d.as_str()) {
            return false;
        }
        if all_r.contains(d.as_str()) {
            return on_r_set.contains(d.as_str());
        }
        if let Some(&e) = known_on.get(d.as_str()) {
            return e;
        }
        if let Some(a) = prefixed_on(d) {
            return a;
        }
        !has_cat || on_a.contains(&d.as_str())
    });
    let (mut seen, mut models) = (BTreeSet::new(), Vec::new());
    if let Some(def) = gw_def.as_deref() {
        push_unique_model(&mut seen, &mut models, def);
    }
    for n in on_r.into_iter().chain(on_a) {
        push_unique_model(&mut seen, &mut models, n);
    }
    for e in pm
        .providers
        .iter()
        .filter(|e| is_provider_entry_configured(e, keypools))
    {
        for m in e.models.iter().filter(|m| item_usable(e, m)) {
            let q = format!("{}/{}", e.provider_id, m.id.trim());
            if !disabled.contains(q.as_str()) && !red_a.contains(q.as_str()) {
                push_unique_model(&mut seen, &mut models, &q);
            }
        }
    }
    (gw_def, models)
}
