use std::collections::BTreeSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zenpie_api::{RequestTrace, UsageSummaryQuery, UsageTracesQuery};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, PluginError};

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
    let candidates = observer_candidates(s);
    if candidates.is_empty() {
        return (false, false);
    }
    let (_, capture) = resolve_cached_usage_plugin_with_candidates(s, candidates).await;
    (true, capture)
}

pub(crate) async fn should_include_prompt_preview(s: &Shared) -> bool {
    resolve_cached_usage_plugin(s).await.1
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
    let Some(plugin) = discover_usage_plugin(s).await else {
        return unavailable_payload();
    };
    let capture = should_include_prompt_preview(s).await;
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
    let tz_offset_mins = query
        .tz_offset_mins
        .unwrap_or_else(|| local_tz_offset_mins(now_ms));
    let mut params = zenpie_x::json::to_value(&query).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut m) = params {
        m.insert("now_ms".into(), json!(now_ms));
        m.insert("day_start_ms".into(), json!(local_day_start_ms(now_ms)));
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
    let now_ms = s.now_ms();
    let tz_offset_mins = query
        .tz_offset_mins
        .unwrap_or_else(|| local_tz_offset_mins(now_ms));
    let mut params = zenpie_x::json::to_value(query).unwrap_or_else(|_| json!({}));
    if has_range && let Value::Object(ref mut m) = params {
        m.entry("now_ms".to_string())
            .or_insert_with(|| json!(now_ms));
        m.entry("day_start_ms".to_string())
            .or_insert_with(|| json!(local_day_start_ms(now_ms)));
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
    proxy_action(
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
    .await
}

pub(crate) async fn usage_flow_metrics(s: &Shared, window_secs: Option<u64>) -> Value {
    let now_ms = s.now_ms();
    proxy_action(
        s,
        "usage-flow-metrics",
        json!({
            "window_ms": window_secs.map(|sec| sec.saturating_mul(1_000)),
            "now_ms": now_ms,
            "day_start_ms": local_day_start_ms(now_ms),
        }),
        QUERY_BUDGET,
    )
    .await
}

pub(crate) async fn usage_clear(s: &Shared) -> Value {
    proxy_action(s, "usage-clear", json!({}), MUTATE_BUDGET).await
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::{Value, json};
    use zenpie_core::config::GatewayConfig;
    use zenpie_core::crypto::MasterKey;
    use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};
    use zenpie_host::probe::CrashGuard;
    use zenpie_host::wasm::HttpPolicy;
    use zenpie_host::{HostPolicy, Slot};
    use zenpie_x::dirs::Dirs;

    use super::*;
    use crate::gateway::state::SharedInit;

    fn make_shared() -> (tempfile::TempDir, Arc<Shared>) {
        let tmp = tempfile::tempdir().expect("tmp");
        let dirs = Dirs::resolve(Some(&tmp.path().to_string_lossy())).expect("dirs");
        dirs.ensure().expect("ensure");
        let guard = Arc::new(CrashGuard::open(&dirs.state).expect("guard"));
        let shared = Shared::new(SharedInit {
            dirs,
            instance_id: "inst_usage_test".into(),
            key: MasterKey::from_bytes([11u8; 32]),
            config: GatewayConfig::default(),
            host_policy: HostPolicy::default(),
            http_policy: HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard,
            safe_mode: false,
        })
        .expect("shared");
        (tmp, shared)
    }

    struct MockUsageObserver;

    impl SlotHandler for MockUsageObserver {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let body: Value = zenpie_x::json::from_slice(payload).unwrap_or(Value::Null);
            let call = body.get("call").unwrap_or(&body);
            let action = call.get("action").and_then(Value::as_str).unwrap_or("");
            let out = if method == "ui-decl#invoke-action" {
                match action {
                    "usage-recorder-info" => json!({
                        "ok": {
                            "capability": "usage-recorder",
                            "label": "Mock Usage Recorder",
                            "capture_prompt_preview": true
                        }
                    }),
                    "usage-list-traces" => json!({
                        "ok": {
                            "total": 1,
                            "offset": 0,
                            "limit": 100,
                            "items": [{
                                "request_id": "req_plugin_1",
                                "instance_id": "inst_usage_test",
                                "started_at_ms": 1_700_000_000_000u64,
                                "kind": "inference",
                                "model": "claude-sonnet-4",
                                "status": 200,
                                "total_ms": 420
                            }]
                        }
                    }),
                    "usage-summary" => json!({
                        "ok": {
                            "range": call.get("range").and_then(Value::as_str).unwrap_or("all"),
                            "requests": 1,
                            "has_now_ms": call.get("now_ms").and_then(Value::as_u64).is_some(),
                            "has_day_start_ms": call.get("day_start_ms").and_then(Value::as_u64).is_some()
                        }
                    }),
                    "usage-flow-metrics" => json!({
                        "ok": {
                            "tok_per_sec": 35.0,
                            "window_ms": call.get("window_ms").and_then(Value::as_u64)
                        }
                    }),
                    _ => json!({"ok": {"cleared": true}}),
                }
            } else {
                json!({"err": {"code": "unsupported", "message": "unsupported"}})
            };
            let bytes = zenpie_x::json::to_vec(&out).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    #[tokio::test]
    async fn usage_plugin_degrades_gracefully_and_proxies_arbitrary_observer_id() {
        let (_tmp, shared) = make_shared();

        assert_eq!(usage_status(&shared).await["available"], json!(false));
        assert_eq!(
            usage_status(&shared).await["reason"],
            json!("usage_plugin_required")
        );
        assert!(
            usage_list_request_traces(&shared, None, 20)
                .await
                .is_empty()
        );

        shared
            .bus
            .activate_multi(
                Slot::Observer,
                "custom-telemetry-recorder",
                Arc::new(MockUsageObserver),
            )
            .expect("activate observer");

        let status = usage_status(&shared).await;
        assert_eq!(status["available"], json!(true));
        assert_eq!(status["plugin_id"], json!("custom-telemetry-recorder"));
        assert_eq!(status["capture_prompt_preview"], json!(true));

        let summary = usage_summary(
            &shared,
            UsageSummaryQuery {
                range: Some("today".into()),
                ..UsageSummaryQuery::default()
            },
        )
        .await;
        assert_eq!(summary["available"], json!(true));
        assert_eq!(summary["requests"], json!(1));
        assert_eq!(summary["has_now_ms"], json!(true));
        assert_eq!(summary["has_day_start_ms"], json!(true));

        let flow = usage_flow_metrics(&shared, Some(90)).await;
        assert_eq!(flow["window_ms"], json!(90_000));

        let traces = usage_list_request_traces(&shared, None, 20).await;
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].request_id, "req_plugin_1");
        assert_eq!(traces[0].status, 200);
    }
}
