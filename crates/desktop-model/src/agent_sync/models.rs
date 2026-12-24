use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, PoolStatus, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::AgentModelDetail;
pub use super::efforts::{
    DEFAULT_REASONING_EFFORT, REASONING_EFFORT_FIELD, default_supported_effort,
    explicit_agent_effort, highest_supported_effort, reconcile_effort_for_model,
    resolve_effective_agent_effort, resolve_sync_reasoning_effort, sync_effort_update,
};
use super::protocols::{
    collect_known_pure_passthrough_ids, extract_json_protocols,
    is_inference_model_pure_passthrough, is_provider_entry_configured,
    is_pure_passthrough_protocols, provider_item_is_pure_passthrough,
};
use crate::model_names::{agent_display_name, bare_id, disambiguate_duplicate_names};

fn sfield<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn bfield(v: &Value, k: &str, def: bool) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(def)
}

fn non_empty<'a>(s: &'a str, fb: &'a str) -> &'a str {
    if s.trim().is_empty() { fb } else { s }
}

fn push_uniq(seen: &mut BTreeSet<String>, out: &mut Vec<String>, raw: &str) {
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
    pairs.sort_unstable_by_key(|(k, _)| *k);
    pairs
}

fn routes_of(s: Option<&Value>) -> impl Iterator<Item = &Value> {
    s.and_then(|v| v.get("routes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn arr_of<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v.get(k).and_then(Value::as_array).into_iter().flatten()
}

fn entry_active(
    e: &ProviderModelsEntry,
    keypools: Option<&[PoolStatus]>,
    active_plugins: Option<&BTreeSet<String>>,
) -> bool {
    active_plugins.is_none_or(|a| a.contains(&e.plugin_id))
        && is_provider_entry_configured(e, keypools)
}

fn item_usable(e: &ProviderModelsEntry, m: &ProviderModelItem) -> bool {
    m.enabled && !m.id.trim().is_empty() && !provider_item_is_pure_passthrough(e, m)
}

fn cap_images(caps: &Option<Value>) -> Option<bool> {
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

fn min_pos(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a.filter(|&v| v > 0), b.filter(|&v| v > 0)) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

pub fn merge_gateway_models(
    live_models: &[String],
    router_settings: Option<&Value>,
) -> Vec<String> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    let pt = collect_known_pure_passthrough_ids(router_settings, None);
    let def_route = router_settings
        .and_then(|s| sfield(s, "default_route"))
        .filter(|s| !pt.contains(*s));
    let (mut rnames, mut redundant, mut fallback) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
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

fn direct_provider_models(
    pm: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
    active_plugins: Option<&BTreeSet<String>>,
) -> Vec<String> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for e in pm
        .providers
        .iter()
        .filter(|e| entry_active(e, keypools, active_plugins))
    {
        for m in e
            .models
            .iter()
            .filter(|m| item_usable(e, m) && !m.is_media_only_model())
        {
            push_uniq(
                &mut seen,
                &mut out,
                &format!("{}/{}", e.provider_id, m.id.trim()),
            );
        }
    }
    out
}

pub fn merge_live_or_fallback_models_with_plugins(
    live_models: Option<&[String]>,
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
    keypools: Option<&[PoolStatus]>,
    active_provider_plugins: Option<&BTreeSet<String>>,
) -> Vec<String> {
    let inactive = router_settings
        .map(|r| collect_inactive_route_ids(r, provider_models, keypools, active_provider_plugins))
        .unwrap_or_default();
    if let Some(live) = live_models {
        let pt = collect_known_pure_passthrough_ids(router_settings, provider_models);
        let filtered: Vec<String> = live
            .iter()
            .filter(|id| {
                let t = id.trim();
                !pt.contains(t) && !inactive.contains(t)
            })
            .cloned()
            .collect();
        return if filtered.is_empty() {
            Vec::new()
        } else {
            merge_gateway_models(&filtered, router_settings)
        };
    }
    if let Some(pm) = provider_models {
        return match router_settings {
            Some(r) => {
                available_agent_models_with_context(r, pm, keypools, active_provider_plugins).1
            }
            None => direct_provider_models(pm, keypools, active_provider_plugins),
        };
    }
    let fb = merge_gateway_models(&[], router_settings);
    if inactive.is_empty() {
        fb
    } else {
        fb.into_iter()
            .filter(|id| !inactive.contains(id.trim()))
            .collect()
    }
}

pub fn apply_agent_default_model(
    mut models: Vec<String>,
    default_model: Option<&str>,
) -> Vec<String> {
    let Some(pref) = default_model.map(str::trim).filter(|s| !s.is_empty()) else {
        return models;
    };
    if let Some(pos) = models.iter().position(|m| m == pref) {
        if pos > 0 {
            let item = models.remove(pos);
            models.insert(0, item);
        }
    } else {
        models.insert(0, pref.to_string());
    }
    models
}

pub fn available_agent_models(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
) -> (Option<String>, Vec<String>) {
    available_agent_models_with_context(router_settings, provider_models, None, None)
}

pub fn available_agent_models_with_keypools(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
) -> (Option<String>, Vec<String>) {
    available_agent_models_with_context(router_settings, provider_models, keypools, None)
}

pub fn collect_inactive_route_ids(
    router_settings: &Value,
    provider_models: Option<&ProviderModelsResponse>,
    keypools: Option<&[PoolStatus]>,
    active_provider_plugins: Option<&BTreeSet<String>>,
) -> BTreeSet<String> {
    if provider_models.is_none() && keypools.is_none() && active_provider_plugins.is_none() {
        return BTreeSet::new();
    }
    let empty = ProviderModelsResponse::default();
    evaluate_router_models(
        router_settings,
        provider_models.unwrap_or(&empty),
        keypools,
        active_provider_plugins,
    )
    .2
}

pub fn available_agent_models_with_context(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
    active_provider_plugins: Option<&BTreeSet<String>>,
) -> (Option<String>, Vec<String>) {
    let (def, models, _) = evaluate_router_models(
        router_settings,
        provider_models,
        keypools,
        active_provider_plugins,
    );
    (def, models)
}

fn evaluate_router_models(
    router_settings: &Value,
    pm: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
    active_plugins: Option<&BTreeSet<String>>,
) -> (Option<String>, Vec<String>, BTreeSet<String>) {
    let raw_def = sfield(router_settings, "default_route").map(str::to_string);
    let has_cat = !pm.providers.is_empty();
    let mut by_pair: BTreeMap<(&str, &str), &ProviderModelsEntry> = BTreeMap::new();
    let mut by_prov: BTreeMap<&str, Vec<&ProviderModelsEntry>> = BTreeMap::new();
    let mut known_on: BTreeMap<&str, bool> = BTreeMap::new();
    for e in pm
        .providers
        .iter()
        .filter(|e| active_plugins.is_none_or(|a| a.contains(&e.plugin_id)))
    {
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
        if sfield(c, "target") == Some("peer") || sfield(c, "plugin") == Some("peer") {
            return true;
        }
        let plugin = sfield(c, "plugin").unwrap_or_default();
        let Some(prov) = sfield(c, "provider") else {
            return false;
        };
        if !plugin.is_empty() && active_plugins.is_some_and(|a| !a.contains(plugin)) {
            return false;
        }
        let up = sfield(c, "model").unwrap_or(rname);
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
            let pool = sfield(c, "pool").unwrap_or(prov);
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

    let disabled: BTreeSet<&str> = arr_of(router_settings, "disabled_direct_models")
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let (mut all_r, mut on_r_set, mut off_r) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let (mut on_r, mut red_a, mut on_a) = (Vec::new(), BTreeSet::new(), Vec::new());
    if let Some(obj) = router_settings.as_object() {
        for r in routes_of(Some(router_settings)) {
            let Some(name) = sfield(r, "name") else {
                continue;
            };
            all_r.insert(name);
            let auto = bfield(r, "auto_discovered", false);
            let active = bfield(r, "enabled", true)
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
        for (alias, target) in sorted_aliases(obj) {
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
        push_uniq(&mut seen, &mut models, def);
    }
    for n in on_r.into_iter().chain(on_a) {
        push_uniq(&mut seen, &mut models, n);
    }
    for e in pm
        .providers
        .iter()
        .filter(|e| entry_active(e, keypools, active_plugins))
    {
        for m in e.models.iter().filter(|m| item_usable(e, m)) {
            let q = format!("{}/{}", e.provider_id, m.id.trim());
            if disabled.contains(q.as_str()) {
                off_r.insert(q);
            } else if !red_a.contains(q.as_str()) {
                push_uniq(&mut seen, &mut models, &q);
            }
        }
    }
    (gw_def, models, off_r)
}

pub fn cap_model_limits(
    model_policy: Option<&ModelPolicyDto>,
    agent_id: Option<&str>,
    native_ctx: Option<u64>,
    native_out: Option<u64>,
) -> (Option<u64>, Option<u64>) {
    let cap = model_policy.and_then(|p| p.effective_context_cap(agent_id));
    let ctx = native_ctx
        .filter(|&v| v > 0)
        .map(|n| cap.map_or(n, |c| n.min(c)));
    let bound = min_pos(ctx, cap);
    let out = native_out
        .filter(|&v| v > 0)
        .map(|o| bound.map_or(o, |b| o.min(b)));
    (ctx, out)
}

struct RouteOverride {
    display_name: Option<String>,
    max_context_tokens: Option<u64>,
    reasoning_efforts: Vec<String>,
}

type CatRef<'a> = (&'a str, &'a str, &'a ProviderModelItem);

pub fn build_agent_model_details(
    models: &[String],
    live_items: &[InferenceModelItem],
    provider_models: Option<&ProviderModelsResponse>,
    router_settings: Option<&Value>,
    model_policy: Option<&ModelPolicyDto>,
    agent_id: Option<&str>,
) -> Vec<AgentModelDetail> {
    let pt = collect_known_pure_passthrough_ids(router_settings, provider_models);
    let inactive = router_settings
        .map(|r| collect_inactive_route_ids(r, provider_models, None, None))
        .unwrap_or_default();
    let has_cat = provider_models.is_some_and(|pm| !pm.providers.is_empty());
    let live_map: BTreeMap<&str, &InferenceModelItem> =
        live_items.iter().map(|i| (i.id.as_str(), i)).collect();

    let mut p_labels: BTreeMap<&str, &str> = BTreeMap::new();
    let mut pm_pair: BTreeMap<(&str, &str), CatRef<'_>> = BTreeMap::new();
    let mut pm_bare: BTreeMap<&str, Vec<CatRef<'_>>> = BTreeMap::new();
    for e in provider_models
        .into_iter()
        .flat_map(|pm| &pm.providers)
        .filter(|e| e.status != ProviderModelFetchStatus::Unconfigured)
    {
        p_labels
            .entry(&e.provider_id)
            .or_insert(non_empty(&e.label, &e.provider_id));
        for m in e
            .models
            .iter()
            .filter(|m| m.enabled && !provider_item_is_pure_passthrough(e, m))
        {
            let row = (e.provider_id.as_str(), e.label.as_str(), m);
            pm_pair.insert((&e.provider_id, &m.id), row);
            pm_bare.entry(&m.id).or_default().push(row);
        }
    }

    let mut r_cands: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    let mut r_ovrs: BTreeMap<&str, RouteOverride> = BTreeMap::new();
    for r in routes_of(router_settings) {
        let Some(name) = sfield(r, "name") else {
            continue;
        };
        let display_name = sfield(r, "display_name").map(str::to_string);
        let max_context_tokens = r
            .get("max_context_tokens")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0);
        let raw_eff: Vec<String> = arr_of(r, "reasoning_efforts")
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        let reasoning_efforts = zenpie_api::normalize_effort_list(&raw_eff);
        if display_name.is_some() || max_context_tokens.is_some() || !reasoning_efforts.is_empty() {
            r_ovrs.insert(
                name,
                RouteOverride {
                    display_name,
                    max_context_tokens,
                    reasoning_efforts,
                },
            );
        }
        let cs: Vec<(&str, &str)> = arr_of(r, "candidates")
            .filter_map(|c| {
                if !bfield(c, "enabled", true) {
                    return None;
                }
                let prov = sfield(c, "provider")?;
                (!has_cat || p_labels.contains_key(prov))
                    .then(|| (prov, sfield(c, "model").unwrap_or(name)))
            })
            .collect();
        if !cs.is_empty() {
            r_cands.insert(name, cs);
        }
    }

    let mk = |id: &str,
              prov: Option<String>,
              plbl: Option<String>,
              named: Option<&ProviderModelItem>,
              ovr: Option<&RouteOverride>,
              ctx: Option<u64>,
              out: Option<u64>,
              eff: Vec<String>,
              img: Option<bool>| {
        let display_name = ovr
            .and_then(|o| o.display_name.clone())
            .or_else(|| agent_display_name(id, prov.as_deref(), plbl.as_deref(), named));
        let (max_tokens, max_output_tokens) = cap_model_limits(
            model_policy,
            agent_id,
            ovr.and_then(|o| o.max_context_tokens).or(ctx),
            out,
        );
        AgentModelDetail {
            id: id.to_string(),
            display_name,
            provider: prov,
            provider_label: plbl,
            max_tokens,
            max_output_tokens,
            reasoning_efforts: eff,
            supports_images: img,
        }
    };
    let from_cat = |id: &str, pid: &str, lbl: &str, m: &ProviderModelItem| {
        mk(
            id,
            Some(pid.into()),
            Some(non_empty(lbl, pid).into()),
            Some(m),
            None,
            m.limit.as_ref().and_then(|l| l.context),
            m.limit.as_ref().and_then(|l| l.output),
            zenpie_api::normalize_effort_list(&m.reasoning_efforts),
            cap_images(&m.capabilities),
        )
    };

    let mut details: Vec<AgentModelDetail> = models
        .iter()
        .map(|s| s.trim())
        .filter(|id| {
            !id.is_empty()
                && !inactive.contains(*id)
                && live_map.get(*id).map_or(!pt.contains(*id), |l| {
                    !is_inference_model_pure_passthrough(l, &pt)
                })
        })
        .map(|id| {
            if let Some(live) = live_map.get(id) {
                let (prov, plbl) = if !live.providers.is_empty() {
                    let lbls: Vec<&str> = live
                        .providers
                        .iter()
                        .map(|p| non_empty(&p.label, &p.provider))
                        .collect();
                    (
                        Some(live.providers[0].provider.clone()),
                        Some(lbls.join(" → ")),
                    )
                } else if let Some(peer) = live.owned_by.strip_prefix("peer:") {
                    (Some(live.owned_by.clone()), Some(format!("Peer: {peer}")))
                } else if !live.owned_by.is_empty() && live.owned_by != "zenpie" {
                    (Some(live.owned_by.clone()), Some(live.owned_by.clone()))
                } else {
                    (None, None)
                };
                let mut items: Vec<&ProviderModelItem> = live
                    .providers
                    .iter()
                    .filter_map(|p| {
                        pm_pair
                            .get(&(p.provider.as_str(), bare_id(id, &p.provider)))
                            .or_else(|| pm_pair.get(&(p.provider.as_str(), id)))
                            .map(|(_, _, m)| *m)
                    })
                    .collect();
                if items.is_empty()
                    && let Some(cs) = r_cands.get(id)
                {
                    items.extend(
                        cs.iter()
                            .filter_map(|pair| pm_pair.get(pair).map(|(_, _, m)| *m)),
                    );
                }
                if items.is_empty() {
                    if let Some(pair) = id.split_once('/') {
                        if let Some((_, _, m)) = pm_pair.get(&pair) {
                            items.push(*m);
                        }
                    } else if let Some(ms) = pm_bare.get(id) {
                        items.extend(ms.iter().map(|(_, _, m)| *m));
                    }
                }
                let (mut ctx, mut out) = (
                    live.limit.as_ref().and_then(|l| l.context),
                    live.limit.as_ref().and_then(|l| l.output),
                );
                if let Some(f) = items.first() {
                    ctx = min_pos(ctx, f.limit.as_ref().and_then(|l| l.context));
                    out = min_pos(out, f.limit.as_ref().and_then(|l| l.output));
                }
                let ovr = r_ovrs.get(id);
                let mut eff = zenpie_api::normalize_effort_list(&live.reasoning_efforts);
                if eff.is_empty()
                    && let Some(o) = ovr.filter(|o| !o.reasoning_efforts.is_empty())
                {
                    eff = o.reasoning_efforts.clone();
                }
                if eff.is_empty() {
                    let raw: Vec<String> = items
                        .iter()
                        .flat_map(|m| m.reasoning_efforts.iter().cloned())
                        .collect();
                    eff = zenpie_api::normalize_effort_list(&raw);
                }
                let named = prov
                    .as_deref()
                    .and_then(|p| pm_pair.get(&(p, bare_id(id, p))).map(|(_, _, m)| *m));
                return mk(
                    id,
                    prov,
                    plbl,
                    named,
                    ovr,
                    ctx,
                    out,
                    eff,
                    items.iter().find_map(|m| cap_images(&m.capabilities)),
                );
            }
            if let Some(pair) = id.split_once('/')
                && let Some((pid, lbl, m)) = pm_pair.get(&pair)
            {
                return from_cat(id, pid, lbl, m);
            }
            if let Some(cs) = r_cands.get(id) {
                let (mut lbls, mut raw_eff) = (Vec::new(), Vec::new());
                let (mut ctx, mut out, mut img) = (None, None, None);
                for pair in cs {
                    let lbl = p_labels.get(pair.0).copied().unwrap_or(pair.0);
                    if !lbls.contains(&lbl) {
                        lbls.push(lbl);
                    }
                    if let Some((_, _, m)) = pm_pair.get(pair) {
                        ctx = ctx.or_else(|| m.limit.as_ref().and_then(|l| l.context));
                        out = out.or_else(|| m.limit.as_ref().and_then(|l| l.output));
                        for e in &m.reasoning_efforts {
                            if !raw_eff.contains(e) {
                                raw_eff.push(e.clone());
                            }
                        }
                        match cap_images(&m.capabilities) {
                            Some(true) => img = Some(true),
                            Some(false) if img.is_none() => img = Some(false),
                            _ => {}
                        }
                    }
                }
                let ovr = r_ovrs.get(id);
                let eff = ovr
                    .filter(|o| !o.reasoning_efforts.is_empty())
                    .map(|o| o.reasoning_efforts.clone())
                    .unwrap_or_else(|| zenpie_api::normalize_effort_list(&raw_eff));
                let named = pm_pair.get(&cs[0]).map(|(_, _, m)| *m);
                return mk(
                    id,
                    Some(cs[0].0.into()),
                    Some(lbls.join(" → ")),
                    named,
                    ovr,
                    ctx,
                    out,
                    eff,
                    img,
                );
            }
            if let Some((pid, lbl, m)) = pm_bare.get(id).and_then(|ms| ms.first()) {
                return from_cat(id, pid, lbl, m);
            }
            AgentModelDetail {
                id: id.to_string(),
                ..AgentModelDetail::default()
            }
        })
        .collect();
    disambiguate_duplicate_names(&mut details);
    details
}
