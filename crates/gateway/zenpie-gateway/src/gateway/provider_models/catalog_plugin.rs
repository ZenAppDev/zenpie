use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use zenpie_api::{ModelPricing, ProviderModelItem, ProviderModelLimit};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, PluginError};
use zenpie_x::SingleFlight;
use zenpie_x::json::{Map, Value, json};

use super::reasoning::{
    clamp_model_limit, is_canonical_effort, is_pure_passthrough_protocols, normalize_effort_list,
    sanitize_item_schema,
};
use super::routes_sync::normalize_provider_models;
use crate::gateway::Shared;
use crate::gateway::tools_reflect::active_tools_plugins;

const PROBE_BUDGET: Duration = Duration::from_secs(5);
const REFRESH_BUDGET: Duration = Duration::from_secs(30);
const ENRICH_BUDGET: Duration = Duration::from_secs(15);
const PRICING_QUERY_BUDGET: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CatalogPlugin {
    pub(super) plugin_id: String,
    pub(super) source: String,
}

async fn invoke_catalog_action(
    s: &Shared,
    plugin_id: &str,
    call: Value,
    budget: Duration,
) -> Result<Value, PluginError> {
    let call_ctx = s.call_ctx_for_scope(
        budget,
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(plugin_id),
        },
    );
    crate::gateway::tools_reflect::invoke_ui_action(
        s,
        Slot::Tools,
        plugin_id,
        "default",
        call,
        &call_ctx,
    )
    .await
}

fn catalog_candidates(s: &Shared) -> Vec<String> {
    let mut ids: HashSet<String> = active_tools_plugins(s).into_iter().collect();
    ids.extend(s.bus.active_multi(Slot::Tools));
    let mut ids: Vec<String> = ids.into_iter().collect();
    zenpie_x::sort::sort_by(&mut ids, |a, b| a.cmp(b));
    ids
}

pub(super) async fn discover_catalog_plugin(s: &Shared) -> Option<CatalogPlugin> {
    let candidates = catalog_candidates(s);
    if candidates.is_empty() {
        return None;
    }
    let probe_payload = zenpie_x::json::to_vec(&json!({
        "module": "default",
        "call": { "action": "model-catalog-info" },
    }))
    .unwrap_or_default();
    for plugin_id in candidates {
        let val = if s.loader.has_slot(&plugin_id, Slot::Tools) {
            let call_ctx = CallContext::host().with_budget(PROBE_BUDGET);
            match s
                .loader
                .call_cached_metadata(
                    &plugin_id,
                    &call_ctx,
                    "ui-decl",
                    "invoke-action",
                    &probe_payload,
                )
                .await
            {
                Ok(v) => v,
                Err(_) => continue,
            }
        } else {
            match invoke_catalog_action(
                s,
                &plugin_id,
                json!({"action": "model-catalog-info"}),
                PROBE_BUDGET,
            )
            .await
            {
                Ok(v) => v,
                Err(_) => continue,
            }
        };
        if val.get("capability").and_then(Value::as_str) != Some("model-catalog") {
            continue;
        }
        let source = val
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(plugin_id.as_str())
            .to_string();
        return Some(CatalogPlugin { plugin_id, source });
    }
    None
}

pub(super) async fn refresh_catalog_if_stale(
    s: &Shared,
    flight: &SingleFlight<bool>,
    now: u64,
    force: bool,
) -> bool {
    let Some(plugin) = discover_catalog_plugin(s).await else {
        return false;
    };
    let pid_for_task = plugin.plugin_id.clone();
    flight
        .run_str("model_catalog_refresh", async move {
            let val = invoke_catalog_action(
                s,
                &pid_for_task,
                json!({
                    "action": "model-catalog-refresh",
                    "force": force,
                    "now_unix_secs": now,
                }),
                REFRESH_BUDGET,
            )
            .await
            .map_err(|e| e.message)?;
            Ok(val
                .get("refreshed")
                .and_then(Value::as_bool)
                .unwrap_or(false))
        })
        .await
        .inspect_err(|err| {
            tracing::debug!(
                plugin = %plugin.plugin_id,
                source = %plugin.source,
                error = %err,
                "model-catalog refresh skipped/failed"
            );
        })
        .unwrap_or(false)
}

pub(crate) async fn query_catalog_pricing(
    s: &Shared,
    provider_id: &str,
    model_ids: &[String],
) -> BTreeMap<String, ModelPricing> {
    if model_ids.is_empty() {
        return BTreeMap::new();
    }
    let Some(plugin) = discover_catalog_plugin(s).await else {
        return BTreeMap::new();
    };
    let val = match invoke_catalog_action(
        s,
        &plugin.plugin_id,
        json!({
            "action": "model-catalog-pricing",
            "provider_id": provider_id,
            "model_ids": model_ids,
        }),
        PRICING_QUERY_BUDGET,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!(
                plugin = %plugin.plugin_id,
                error = %e.message,
                "model-catalog pricing lookup failed"
            );
            return BTreeMap::new();
        }
    };
    let mut out = BTreeMap::new();
    if let Some(obj) = val.get("prices").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(p) = ModelPricing::from_json(v) {
                out.insert(k.clone(), p);
            }
        }
    }
    out
}

pub(super) async fn query_catalog_provider_models(
    s: &Shared,
    plugin_id: &str,
    provider_id: &str,
    default_protocols: &[String],
) -> Option<Vec<ProviderModelItem>> {
    let plugin = discover_catalog_plugin(s).await?;
    let val = invoke_catalog_action(
        s,
        &plugin.plugin_id,
        json!({
            "action": "model-catalog-provider-models",
            "plugin_id": plugin_id,
            "provider_id": provider_id,
        }),
        PRICING_QUERY_BUDGET,
    )
    .await
    .ok()?;
    let models = normalize_provider_models(&val, default_protocols);
    (!models.is_empty()).then_some(models)
}

pub(super) struct EnrichRequest<'a> {
    pub(super) plugin_id: &'a str,
    pub(super) provider_id: &'a str,
    pub(super) is_aggregator: Option<bool>,
    pub(super) default_protocols: &'a [String],
    pub(super) models: &'a mut [ProviderModelItem],
}

fn serialize_model_for_enrich(item: &ProviderModelItem) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), json!(item.id));
    if !item.name.is_empty() {
        obj.insert("name".into(), json!(item.name));
    }
    if !item.protocols.is_empty() {
        obj.insert("protocols".into(), json!(item.protocols));
    }
    if !item.supported_apis.is_empty() {
        obj.insert("supported_apis".into(), json!(item.supported_apis));
    }
    if let Some(lim) = &item.limit {
        let mut l = Map::new();
        if let Some(c) = lim.context {
            l.insert("context".into(), json!(c));
        }
        if let Some(o) = lim.output {
            l.insert("output".into(), json!(o));
        }
        if !l.is_empty() {
            obj.insert("limit".into(), Value::Object(l));
        }
    }
    if let Some(caps) = &item.capabilities {
        obj.insert("capabilities".into(), caps.clone());
    }
    if !item.reasoning_efforts.is_empty() {
        obj.insert("reasoning_efforts".into(), json!(item.reasoning_efforts));
    }
    if let Some(def) = &item.default_reasoning_effort {
        obj.insert("default_reasoning_effort".into(), json!(def));
    }
    if let Some(ws) = &item.web_search
        && let Ok(v) = zenpie_x::json::to_value(ws)
    {
        obj.insert("web_search".into(), v);
    }
    Value::Object(obj)
}

fn parse_enriched_limit(raw: Option<&Value>) -> Option<ProviderModelLimit> {
    let obj = raw?.as_object()?;
    let context = obj
        .get("context")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);
    let output = obj.get("output").and_then(Value::as_u64).filter(|&v| v > 0);
    clamp_model_limit(Some(ProviderModelLimit { context, output }))
}

fn apply_enriched_model(
    item: &mut ProviderModelItem,
    enriched: &Value,
    default_protocols: &[String],
) {
    if let Some(lim) = parse_enriched_limit(enriched.get("limit")) {
        item.limit = Some(lim);
    }
    if let Some(Value::Object(enriched_caps)) = enriched.get("capabilities") {
        match &mut item.capabilities {
            Some(Value::Object(existing)) => {
                for (k, v) in enriched_caps {
                    if k == "pricing"
                        && let Some(mut cur) = existing
                            .get("pricing")
                            .or_else(|| existing.get("cost"))
                            .and_then(zenpie_api::ModelPricing::from_json)
                        && let Some(mut fb) = zenpie_api::ModelPricing::from_json(v)
                    {
                        if fb.source.is_none() {
                            fb = fb.with_source("catalog");
                        }
                        cur.merge_fallback(&fb);
                        if let Ok(merged) = zenpie_x::json::to_value(&cur) {
                            existing.insert(k.clone(), merged);
                            continue;
                        }
                    }
                    if k == "pricing"
                        && let Some(mut cat) = zenpie_api::ModelPricing::from_json(v)
                    {
                        if cat.source.is_none() {
                            cat = cat.with_source("catalog");
                        }
                        if let Ok(cat_val) = zenpie_x::json::to_value(&cat) {
                            existing.insert(k.clone(), cat_val);
                            continue;
                        }
                    }
                    existing.insert(k.clone(), v.clone());
                }
            }
            _ => {
                let mut cloned = enriched_caps.clone();
                if let Some(raw_p) = cloned.get("pricing")
                    && let Some(mut cat) = zenpie_api::ModelPricing::from_json(raw_p)
                {
                    if cat.source.is_none() {
                        cat = cat.with_source("catalog");
                    }
                    if let Ok(cat_val) = zenpie_x::json::to_value(&cat) {
                        cloned.insert("pricing".into(), cat_val);
                    }
                }
                item.capabilities = Some(Value::Object(cloned));
            }
        }
    }

    let protos = if item.protocols.is_empty() {
        default_protocols
    } else {
        &item.protocols
    };
    if !is_pure_passthrough_protocols(protos)
        && let Some(arr) = enriched.get("reasoning_efforts").and_then(Value::as_array)
    {
        let raw_efforts: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        item.reasoning_efforts = normalize_effort_list(&raw_efforts);
        if item.reasoning_efforts.is_empty() {
            item.default_reasoning_effort = None;
        } else if let Some(def) = enriched
            .get("default_reasoning_effort")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty() && s != "default" && is_canonical_effort(s))
        {
            item.default_reasoning_effort = Some(def);
        }
    }

    sanitize_item_schema(item, default_protocols);
}

pub(super) async fn enrich_batch(s: &Shared, requests: &mut [EnrichRequest<'_>]) -> bool {
    if requests.is_empty() || requests.iter().all(|r| r.models.is_empty()) {
        return false;
    }
    let Some(plugin) = discover_catalog_plugin(s).await else {
        return false;
    };

    let req_payload: Vec<Value> = requests
        .iter()
        .map(|r| {
            let mut obj = Map::new();
            obj.insert("plugin_id".into(), json!(r.plugin_id));
            obj.insert("provider_id".into(), json!(r.provider_id));
            if let Some(is_agg) = r.is_aggregator {
                obj.insert("is_aggregator".into(), json!(is_agg));
            }
            obj.insert("default_protocols".into(), json!(r.default_protocols));
            obj.insert(
                "models".into(),
                Value::Array(r.models.iter().map(serialize_model_for_enrich).collect()),
            );
            Value::Object(obj)
        })
        .collect();

    let val = match invoke_catalog_action(
        s,
        &plugin.plugin_id,
        json!({
            "action": "model-catalog-enrich",
            "requests": req_payload,
        }),
        ENRICH_BUDGET,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::debug!(
                plugin = %plugin.plugin_id,
                error = %e.message,
                "model-catalog enrich failed, keeping normalized provider items"
            );
            return false;
        }
    };

    let has_catalog_misses = val
        .get("has_catalog_misses")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let Some(results) = val.get("results").and_then(Value::as_array) else {
        return has_catalog_misses;
    };

    for (idx, req) in requests.iter_mut().enumerate() {
        let matched = results
            .iter()
            .find(|res| {
                res.get("plugin_id").and_then(Value::as_str) == Some(req.plugin_id)
                    && res.get("provider_id").and_then(Value::as_str) == Some(req.provider_id)
            })
            .or_else(|| {
                results.get(idx).filter(|res| {
                    res.get("plugin_id").is_none() && res.get("provider_id").is_none()
                })
            });
        let Some(models_arr) = matched
            .and_then(|res| res.get("models"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let by_id: HashMap<&str, &Value> = models_arr
            .iter()
            .filter_map(|m| Some((m.get("id")?.as_str()?, m)))
            .collect();
        for item in req.models.iter_mut() {
            if let Some(enriched) = by_id.get(item.id.as_str()) {
                apply_enriched_model(item, enriched, req.default_protocols);
            }
        }
    }

    has_catalog_misses
}
