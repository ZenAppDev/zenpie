use std::collections::BTreeSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zenpie_api::{RequestTrace, UsageSummaryQuery, UsageTracesQuery};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, PluginError};
use zenpie_x::json::{Map, Value, json};

use crate::gateway::Shared;

const PROBE_BUDGET: Duration = Duration::from_secs(5);
const QUERY_BUDGET: Duration = Duration::from_secs(10);
const MUTATE_BUDGET: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UsagePlugin {
    pub(crate) plugin_id: String,
    pub(crate) label: String,
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) schema_version: u32,
    #[serde(default)]
    pub(crate) capabilities: Vec<String>,
    #[serde(default)]
    pub(crate) capture_prompt_preview: bool,
}

fn local_day_start_ms(now_ms: u64) -> u64 {
    zenpie_x::local_time::local_day_start_unix_secs(now_ms / 1_000).saturating_mul(1_000)
}

fn local_tz_offset_mins(now_ms: u64) -> i32 {
    let secs = i64::try_from(now_ms / 1_000).unwrap_or(0);
    zenpie_x::local_time::local_utc_offset_secs(secs) / 60
}

/// An explicit offset describes the caller's calendar, even on a remote gateway.
fn usage_clock(now_ms: u64, requested: Option<i32>) -> (u64, i32) {
    let Some(offset) = requested else {
        return (local_day_start_ms(now_ms), local_tz_offset_mins(now_ms));
    };
    let offset = offset.clamp(-840, 840);
    let elapsed = (i128::from(now_ms) + i128::from(offset) * 60_000).rem_euclid(86_400_000);
    (now_ms.saturating_sub(elapsed as u64), offset)
}

fn budget_unavailable_payload() -> Value {
    json!({
        "available": false,
        "reason": "budget_plugin_required",
    })
}

pub(crate) fn unavailable_payload() -> Value {
    json!({
        "available": false,
        "reason": "usage_plugin_required",
    })
}

fn error_payload(plugin_id: &str, message: &str) -> Value {
    json!({
        "available": false,
        "reason": "usage_plugin_error",
        "plugin_id": plugin_id,
        "message": message,
    })
}

fn attach_available(mut val: Value, plugin_id: &str) -> Value {
    if let Value::Object(ref mut map) = val {
        map.entry("available".to_string())
            .or_insert(Value::Bool(true));
        map.entry("plugin_id".to_string())
            .or_insert_with(|| Value::String(plugin_id.to_string()));
        return val;
    }
    json!({
        "available": true,
        "plugin_id": plugin_id,
        "data": val,
    })
}

pub(crate) fn parse_usage_plugin_descriptor(
    plugin_id: &str,
    manifest_name: &str,
    val: &Value,
) -> Option<UsagePlugin> {
    if val.get("capability").and_then(Value::as_str) != Some("usage-recorder") {
        return None;
    }
    let label = val
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(manifest_name)
        .to_string();
    let source = val
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(plugin_id)
        .to_string();
    let capabilities = val
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let schema_version = val
        .get("schema_version")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
        .unwrap_or(1);
    let capture_prompt_preview = val
        .get("capture_prompt_preview")
        .or_else(|| val.get("record_prompt_preview"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(UsagePlugin {
        plugin_id: plugin_id.to_string(),
        label,
        source,
        schema_version,
        capabilities,
        capture_prompt_preview,
    })
}

pub(crate) fn build_action_call(action: &str, params: Value) -> Value {
    let mut call = Map::new();
    call.insert("action".into(), Value::String(action.to_string()));
    if let Value::Object(obj) = params {
        for (k, v) in obj {
            if !v.is_null() {
                call.insert(k, v);
            }
        }
    }
    Value::Object(call)
}

fn observer_candidates(s: &Shared) -> Vec<String> {
    let mut ids: BTreeSet<String> = s
        .loader
        .loaded_for_slot(Slot::Observer)
        .into_iter()
        .collect();
    ids.extend(s.bus.active_multi(Slot::Observer));
    let cfg = s.config();
    if cfg.pipeline.observers.is_empty() {
        return ids.into_iter().collect();
    }
    if cfg.pipeline.observers.len() <= 8 {
        return ids
            .into_iter()
            .filter(|id| {
                cfg.pipeline
                    .observers
                    .iter()
                    .any(|o| o.enabled && o.plugin_id == *id)
            })
            .collect();
    }
    let enabled_ids: BTreeSet<String> = cfg
        .pipeline
        .observers
        .iter()
        .filter(|o| o.enabled)
        .map(|o| o.plugin_id.clone())
        .collect();
    ids.into_iter()
        .filter(|id| enabled_ids.contains(id))
        .collect()
}

async fn invoke_usage_action(
    s: &Shared,
    plugin_id: &str,
    call: Value,
    budget: Duration,
) -> Result<Value, PluginError> {
    let call_ctx = CallContext::host().with_budget(budget);
    crate::gateway::tools_reflect::invoke_ui_action(
        s,
        Slot::Observer,
        plugin_id,
        "default",
        call,
        &call_ctx,
    )
    .await
}

async fn resolve_cached_usage_plugin(s: &Shared) -> (Option<UsagePlugin>, bool) {
    let candidates = observer_candidates(s);
    resolve_cached_usage_plugin_with_candidates(s, candidates).await
}

async fn resolve_cached_usage_plugin_with_candidates(
    s: &Shared,
    candidates: Vec<String>,
) -> (Option<UsagePlugin>, bool) {
    use std::sync::atomic::Ordering;
    if candidates.is_empty() {
        s.browser_images.clear();
        return (None, false);
    }
    let rev = s.revision.load(Ordering::Acquire);
    let gen_id = s.discovery_generation.load(Ordering::Acquire);
    {
        let cache = s
            .usage_plugin_cache
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((cached_rev, cached_gen, ref cached_cands, ref plugin, capture)) = *cache
            && cached_rev == rev
            && cached_gen == gen_id
            && *cached_cands == candidates
        {
            return (plugin.clone(), capture);
        }
    }
    let mut found: Option<UsagePlugin> = None;
    let probe_payload = zenpie_x::json::to_vec(&json!({
        "module": "default",
        "call": { "action": "usage-recorder-info" },
    }))
    .unwrap_or_default();

    for plugin_id in &candidates {
        let val = if s.loader.has_slot(plugin_id, Slot::Observer) {
            let call_ctx = CallContext::host().with_budget(PROBE_BUDGET);
            match s
                .loader
                .call_cached_metadata(
                    plugin_id,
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
            match invoke_usage_action(
                s,
                plugin_id,
                json!({ "action": "usage-recorder-info" }),
                PROBE_BUDGET,
            )
            .await
            {
                Ok(v) => v,
                Err(_) => continue,
            }
        };

        let manifest_name = s
            .plugin_name(plugin_id)
            .unwrap_or_else(|| plugin_id.clone());
        if let Some(plugin) = parse_usage_plugin_descriptor(plugin_id, &manifest_name, &val) {
            found = Some(plugin);
            break;
        }
    }
    let capture = found.as_ref().is_some_and(|plugin| {
        let settings = s.config().settings(&plugin.plugin_id, "default");
        settings
            .get("capture_prompt_preview")
            .or_else(|| settings.get("record_prompt_preview"))
            .and_then(Value::as_bool)
            .unwrap_or(plugin.capture_prompt_preview)
    });
    if !capture {
        s.browser_images.clear();
    }
    if s.revision.load(Ordering::Acquire) == rev
        && s.discovery_generation.load(Ordering::Acquire) == gen_id
    {
        *s.usage_plugin_cache
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((rev, gen_id, candidates, found.clone(), capture));
    }
    (found, capture)
}

pub(crate) async fn discover_usage_plugin(s: &Shared) -> Option<UsagePlugin> {
    resolve_cached_usage_plugin(s).await.0
}

pub(crate) async fn context_capture_flags(s: &Shared) -> (bool, bool) {
    let (found, capture) = resolve_cached_usage_plugin(s).await;
    (found.is_some(), capture)
}

async fn proxy_action(s: &Shared, action: &str, params: Value, budget: Duration) -> Value {
    let Some(plugin) = discover_usage_plugin(s).await else {
        return unavailable_payload();
    };
    let call = build_action_call(action, params);
    match invoke_usage_action(s, &plugin.plugin_id, call, budget).await {
        Ok(val) => attach_available(val, &plugin.plugin_id),
        Err(err) => error_payload(&plugin.plugin_id, &err.message),
    }
}

pub(crate) async fn usage_status(s: &Shared) -> Value {
    let (Some(plugin), capture) = resolve_cached_usage_plugin(s).await else {
        return unavailable_payload();
    };
    json!({
        "available": true,
        "plugin_id": plugin.plugin_id,
        "label": plugin.label,
        "source": plugin.source,
        "schema_version": plugin.schema_version,
        "capabilities": plugin.capabilities,
        "capture_prompt_preview": capture,
    })
}

pub(crate) async fn usage_summary(s: &Shared, query: UsageSummaryQuery) -> Value {
    let now_ms = s.now_ms();
    let (day_start_ms, tz_offset_mins) = usage_clock(now_ms, query.tz_offset_mins);
    let mut params = zenpie_x::json::to_value(&query).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut m) = params {
        m.insert("now_ms".into(), json!(now_ms));
        m.insert("day_start_ms".into(), json!(day_start_ms));
        m.insert("tz_offset_mins".into(), json!(tz_offset_mins));
    }
    proxy_action(s, "usage-summary", params, QUERY_BUDGET).await
}

pub(crate) async fn usage_budget(s: &Shared, tz_offset_mins: Option<i32>) -> Value {
    let candidates = observer_candidates(s);
    if candidates.is_empty() {
        return budget_unavailable_payload();
    }
    let now_ms = s.now_ms();
    let tz = tz_offset_mins.unwrap_or_else(|| local_tz_offset_mins(now_ms));
    let call = json!({
        "action": "budget-status",
        "now_ms": now_ms,
        "tz_offset_mins": tz,
    });
    for plugin_id in candidates {
        match invoke_usage_action(s, &plugin_id, call.clone(), QUERY_BUDGET).await {
            Ok(val) if val.get("capability").and_then(Value::as_str) == Some("budget-tracker") => {
                return attach_available(val, &plugin_id);
            }
            Ok(_) | Err(_) => continue,
        }
    }
    budget_unavailable_payload()
}

pub(crate) async fn usage_list_traces(s: &Shared, mut query: UsageTracesQuery) -> Value {
    if query.status_class.is_none() {
        query.status_class = query.status.take();
    }
    let has_range = query
        .range
        .as_deref()
        .map(str::trim)
        .is_some_and(|r| !r.is_empty());
    let now_ms = query.now_ms.unwrap_or_else(|| s.now_ms());
    let (day_start_ms, tz_offset_mins) = usage_clock(now_ms, query.tz_offset_mins);
    let mut params = zenpie_x::json::to_value(query).unwrap_or_else(|_| json!({}));
    if has_range && let Value::Object(ref mut m) = params {
        m.entry("now_ms".to_string())
            .or_insert_with(|| json!(now_ms));
        m.entry("day_start_ms".to_string())
            .or_insert_with(|| json!(day_start_ms));
        m.entry("tz_offset_mins".to_string())
            .or_insert_with(|| json!(tz_offset_mins));
    }
    proxy_action(s, "usage-list-traces", params, QUERY_BUDGET).await
}

pub(crate) async fn usage_list_request_traces(
    s: &Shared,
    request_id: Option<&str>,
    limit: usize,
) -> Vec<RequestTrace> {
    let resp = usage_list_traces(
        s,
        UsageTracesQuery {
            request_id: request_id.map(str::to_string),
            limit: Some(limit.clamp(1, 500)),
            ..UsageTracesQuery::default()
        },
    )
    .await;
    let Some(items) = resp.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| zenpie_x::json::from_value::<RequestTrace>(item.clone()).ok())
        .collect()
}

pub(crate) async fn usage_trace_detail(s: &Shared, request_id: &str) -> Value {
    let capture = context_capture_flags(s).await.1;
    if let Some(detail) = s.inflight.live_detail(request_id) {
        return detail.summary(request_id, capture);
    }
    proxy_action(
        s,
        "usage-get-trace-detail",
        json!({ "request_id": request_id }),
        QUERY_BUDGET,
    )
    .await
}

pub(crate) async fn usage_trace_preview(
    s: &Shared,
    request_id: &str,
    kind: Option<&str>,
    item_name: Option<&str>,
    tag: Option<&str>,
) -> Value {
    let permit = s.inflight.preview_permit();
    if !context_capture_flags(s).await.1 || !permit.active() {
        return json!({"available":false,"reason":"hidden","pieces":[]});
    }
    if kind == Some("browser_image") {
        let Some(key) =
            item_name.filter(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            return json!({"available":false,"reason":"invalid_image"});
        };
        let preview = proxy_action(
            s,
            "usage-get-prompt-text",
            json!({"request_id":request_id, "kind":"results"}),
            QUERY_BUDGET,
        )
        .await;
        return s.browser_images.reply(request_id, key, &preview);
    }
    if let Some(detail) = s.inflight.live_detail(request_id) {
        return detail.preview(request_id, kind, item_name, tag);
    }
    let preview = proxy_action(
        s,
        "usage-get-prompt-text",
        json!({
            "request_id": request_id,
            "kind": kind,
            "item_name": item_name,
            "tag": tag,
        }),
        QUERY_BUDGET,
    )
    .await;
    if permit.active() {
        preview
    } else {
        json!({"available":false,"reason":"hidden","pieces":[]})
    }
}

pub(crate) async fn usage_flow_metrics(
    s: &Shared,
    window_secs: Option<u64>,
    offset: Option<i32>,
) -> Value {
    let now_ms = s.now_ms();
    let (day_start_ms, tz_offset_mins) = usage_clock(now_ms, offset);
    proxy_action(
        s,
        "usage-flow-metrics",
        json!({
            "window_ms": window_secs.map(|sec| sec.saturating_mul(1_000)),
            "now_ms": now_ms,
            "day_start_ms": day_start_ms,
            "tz_offset_mins": tz_offset_mins,
        }),
        QUERY_BUDGET,
    )
    .await
}

pub(crate) async fn usage_clear(s: &Shared) -> Value {
    let result = proxy_action(s, "usage-clear", json!({}), MUTATE_BUDGET).await;
    s.clear_previews();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_midnight_is_in_the_callers_calendar() {
        let utc = 20_000 * 86_400_000u64;
        let hour = 3_600_000;
        let now = utc + 4 * hour;
        assert_eq!(usage_clock(now, Some(480)), (utc - 8 * hour, 480));
        assert_eq!(usage_clock(now, Some(-300)), (utc - 19 * hour, -300));
        assert_eq!(usage_clock(now, Some(330)), (utc - 330 * 60_000, 330));
        assert_eq!(usage_clock(now, Some(0)), (utc, 0));
        assert_eq!(usage_clock(now, None).0, local_day_start_ms(now));
    }
}
