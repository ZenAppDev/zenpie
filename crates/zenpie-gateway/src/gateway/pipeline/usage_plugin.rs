//! 用量与追踪记录插件动态发现与管理面代理桥接。
//!
//! - 动态扫描全部活跃 `Slot::Observer` 插件，按声明式能力 `capability == "usage-recorder"` 发现记录插件，
//!   绝不硬编码任何具体插件 ID（严守 Core/Plugin 边界红线）；
//! - 优先经 `Loader::call_cached_metadata` 探测能力（零唤醒休眠 Wasm 实例），测试期回退 `SlotBus`；
//! - 未安装或未启用任何 `usage-recorder` 插件时，统一返回
//!   `{ "available": false, "reason": "usage_plugin_required" }` 平滑降级，宿主零 500 条历史环形缓冲；
//! - 代理 `/api/v1/usage/{status, summary, traces, traces/{id}, traces/{id}/preview, flow-metrics, clear}`
//!   及 `/api/v1/requests` 到插件 `ui-decl#invoke-action` 接口。

use std::collections::BTreeSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zenpie_api::RequestTrace;
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::unwrap_result;

use crate::gateway::Shared;

/// 能力探测超时预算。
const PROBE_BUDGET: Duration = Duration::from_secs(5);
/// 常规查询与聚合动作超时预算。
const QUERY_BUDGET: Duration = Duration::from_secs(10);
/// 清理存储等写动作超时预算。
const MUTATE_BUDGET: Duration = Duration::from_secs(10);

/// 已发现的用量记录观察者插件元信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UsagePlugin {
    pub(crate) plugin_id: String,
    pub(crate) label: String,
    pub(crate) source: String,
    #[serde(default)]
    pub(crate) capabilities: Vec<String>,
    #[serde(default)]
    pub(crate) capture_prompt_preview: bool,
}

/// `GET /api/v1/usage/traces` 查询参数。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct UsageTracesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) status_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) search: Option<String>,
}

fn local_day_start_ms(now_ms: u64) -> u64 {
    zenpie_x::local_time::local_day_start_unix_secs(now_ms / 1_000).saturating_mul(1_000)
}

/// 未安装或未启用 `usage-recorder` 插件时的标准降级响应。
pub(crate) fn unavailable_payload() -> Value {
    json!({
        "available": false,
        "reason": "usage_plugin_required",
    })
}

/// 插件调用临时异常时的结构化降级响应。
fn error_payload(plugin_id: &str, message: &str) -> Value {
    json!({
        "available": false,
        "reason": "usage_plugin_error",
        "plugin_id": plugin_id,
        "message": message,
    })
}

/// 为插件成功响应补充 `available: true` 与 `plugin_id` 字段，便于桌面端/CLI 统一消费。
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

/// 从 `usage-recorder-info` 探测响应解析插件描述符（供纯函数单测与运行时共用）。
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
    let capture_prompt_preview = val
        .get("capture_prompt_preview")
        .or_else(|| val.get("record_prompt_preview"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(UsagePlugin {
        plugin_id: plugin_id.to_string(),
        label,
        source,
        capabilities,
        capture_prompt_preview,
    })
}

/// 构造传给 `ui-decl#invoke-action` 的标准 `call` 对象。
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
    // 仅探测当前已在 pipeline.observers 中启用的观察者，避免唤醒已禁用的观察者
    let cfg = s.config();
    let enabled_ids: BTreeSet<String> = cfg
        .pipeline
        .observers
        .iter()
        .filter(|o| o.enabled)
        .map(|o| o.plugin_id.clone())
        .collect();
    if enabled_ids.is_empty() {
        return ids.into_iter().collect();
    }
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
    let payload = serde_json::to_vec(&json!({
        "module": "default",
        "call": call,
    }))
    .unwrap_or_default();

    if let Ok(plugin) = s.loader.plugin(plugin_id).await {
        let out = plugin
            .call(&call_ctx, "ui-decl", "invoke-action", payload)
            .await
            .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
        return unwrap_result(out.value.unwrap_or(Value::Null));
    }

    if s.bus
        .active_multi(Slot::Observer)
        .iter()
        .any(|id| id == plugin_id)
    {
        let raw = s
            .bus
            .invoke_multi(
                &call_ctx,
                Slot::Observer,
                plugin_id,
                "ui-decl#invoke-action",
                &payload,
            )
            .await
            .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
        let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        return unwrap_result(val);
    }

    Err(PluginError::new(
        ErrorCode::Internal,
        format!("observer 插件 `{plugin_id}` 未加载"),
    ))
}

/// 动态扫描全部活跃 `Slot::Observer` 插件，找到声明 `capability == "usage-recorder"` 的记录插件。
///
/// 优先经 `Loader::call_cached_metadata` 探测（零唤醒休眠 Wasm 实例），测试期回退 `SlotBus`。
pub(crate) async fn discover_usage_plugin(s: &Shared) -> Option<UsagePlugin> {
    let candidates = observer_candidates(s);
    if candidates.is_empty() {
        return None;
    }
    let infos = s.plugin_infos();
    let probe_payload = serde_json::to_vec(&json!({
        "module": "default",
        "call": { "action": "usage-recorder-info" },
    }))
    .unwrap_or_default();

    for plugin_id in candidates {
        let val = if s.loader.has_slot(&plugin_id, Slot::Observer) {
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
            match invoke_usage_action(
                s,
                &plugin_id,
                json!({ "action": "usage-recorder-info" }),
                PROBE_BUDGET,
            )
            .await
            {
                Ok(v) => v,
                Err(_) => continue,
            }
        };

        let manifest_name = infos
            .iter()
            .find(|i| i.id == plugin_id)
            .map(|i| i.name.as_str())
            .unwrap_or(plugin_id.as_str());
        if let Some(plugin) = parse_usage_plugin_descriptor(&plugin_id, manifest_name, &val) {
            return Some(plugin);
        }
    }
    None
}

/// 快速非阻塞判断：当前是否存在活跃观察者（供入站解析决定是否提取 `context_breakdown`）。
pub(crate) fn has_active_observer(s: &Shared) -> bool {
    !observer_candidates(s).is_empty()
}

/// 读取当前 `usage-recorder` 插件是否已开启脱敏提示词预览（受控 `include_preview` 开关）。
pub(crate) async fn should_include_prompt_preview(s: &Shared) -> bool {
    let Some(plugin) = discover_usage_plugin(s).await else {
        return false;
    };
    let settings = s.config().settings(&plugin.plugin_id, "default");
    settings
        .get("capture_prompt_preview")
        .or_else(|| settings.get("record_prompt_preview"))
        .and_then(Value::as_bool)
        .unwrap_or(plugin.capture_prompt_preview)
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

/// `GET /api/v1/usage/status`：返回用量记录插件可用状态与能力清单。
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
        "capabilities": plugin.capabilities,
        "capture_prompt_preview": capture,
    })
}

/// `GET /api/v1/usage/summary`：按时间范围与维度返回聚合用量、费用与缓存命中率。
pub(crate) async fn usage_summary(
    s: &Shared,
    range: Option<&str>,
    agent: Option<&str>,
    provider: Option<&str>,
    model: Option<&str>,
) -> Value {
    let now_ms = s.now_ms();
    proxy_action(
        s,
        "usage-summary",
        json!({
            "range": range,
            "agent": agent,
            "provider": provider,
            "model": model,
            "now_ms": now_ms,
            "day_start_ms": local_day_start_ms(now_ms),
        }),
        QUERY_BUDGET,
    )
    .await
}

/// `GET /api/v1/usage/traces`：分页筛选历史追踪列表。
pub(crate) async fn usage_list_traces(s: &Shared, mut query: UsageTracesQuery) -> Value {
    if query.status_class.is_none() {
        query.status_class = query.status.take();
    }
    let params = serde_json::to_value(query).unwrap_or_else(|_| json!({}));
    proxy_action(s, "usage-list-traces", params, QUERY_BUDGET).await
}

/// `GET /api/v1/requests`：代理至活跃 `usage-recorder` 插件返回标准 [`RequestTrace`] 列表，
/// 未启用插件时返回空列表（宿主不持有 500 条历史环形缓冲）。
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
        .filter_map(|item| serde_json::from_value::<RequestTrace>(item.clone()).ok())
        .collect()
}

/// `GET /api/v1/usage/traces/{id}`：获取单条请求的完整追踪与 8 分区 `context_breakdown`。
pub(crate) async fn usage_trace_detail(s: &Shared, request_id: &str) -> Value {
    proxy_action(
        s,
        "usage-get-trace-detail",
        json!({ "request_id": request_id }),
        QUERY_BUDGET,
    )
    .await
}

/// `GET /api/v1/usage/traces/{id}/preview`：按需拉取易失内存中的脱敏提示词预览片段。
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

/// `GET /api/v1/usage/flow-metrics`：获取实时流转图所需的近期窗口流量指标。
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

/// `POST /api/v1/usage/clear`：清空用量记录插件中存储的历史汇总与追踪记录。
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
            let body: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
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
            let bytes = serde_json::to_vec(&out).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    #[tokio::test]
    async fn usage_plugin_degrades_gracefully_and_proxies_arbitrary_observer_id() {
        let (_tmp, shared) = make_shared();

        // No usage observer active -> graceful unavailable payload & empty request traces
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

        // Activate an arbitrary third-party observer ID implementing capability == "usage-recorder"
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

        let summary = usage_summary(&shared, Some("today"), None, None, None).await;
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
