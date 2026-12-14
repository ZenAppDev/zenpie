//! 模型目录插件动态发现与批量能力富化桥接（动态发现声明 `capability == "model-catalog"` 的活跃 `Slot::Tools` 插件）。
//!
//! - 不硬编码任何具体插件 ID（严守 Core/Plugin 边界红线）；
//! - 未安装或未激活目录插件时，零网络请求平滑降级为供应商原生上报字段；
//! - 通过 `ui-decl#invoke-action` 调度 `model-catalog-info`、`model-catalog-refresh` 与 `model-catalog-enrich`。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};
use zenpie_api::{ProviderModelItem, ProviderModelLimit};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::unwrap_result;
use zenpie_x::SingleFlight;

use super::reasoning::{
    clamp_model_limit, is_canonical_effort, is_pure_passthrough_protocols, normalize_effort_list,
    sanitize_item_schema,
};
use crate::gateway::Shared;
use crate::gateway::tools_reflect::active_tools_plugins;

const PROBE_BUDGET: Duration = Duration::from_secs(5);
const REFRESH_BUDGET: Duration = Duration::from_secs(30);
const ENRICH_BUDGET: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CatalogPlugin {
    pub(super) plugin_id: String,
    pub(super) label: String,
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
        .active_multi(Slot::Tools)
        .iter()
        .any(|id| id == plugin_id)
    {
        let raw = s
            .bus
            .invoke_multi(
                &call_ctx,
                Slot::Tools,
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
        format!("tools 插件 `{plugin_id}` 未加载"),
    ))
}

fn catalog_candidates(s: &Shared) -> Vec<String> {
    let mut ids: BTreeSet<String> = active_tools_plugins(s).into_iter().collect();
    ids.extend(s.bus.active_multi(Slot::Tools));
    ids.into_iter().collect()
}

/// 动态扫描全部活跃 `Slot::Tools` 插件，找到声明 `capability == "model-catalog"` 的目录插件。
///
/// 优先经 `Loader::call_cached_metadata` 探测（零唤醒休眠 Wasm 实例），仅对测试期 mock `SlotBus` 回退直调。
pub(super) async fn discover_catalog_plugin(s: &Shared) -> Option<CatalogPlugin> {
    let candidates = catalog_candidates(s);
    if candidates.is_empty() {
        return None;
    }
    let infos = s.plugin_infos();
    let probe_payload = serde_json::to_vec(&json!({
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
        let manifest_name = infos
            .iter()
            .find(|i| i.id == plugin_id)
            .map(|i| i.name.clone())
            .unwrap_or_else(|| plugin_id.clone());
        let label = val
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
            .unwrap_or(manifest_name);
        let source = val
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(plugin_id.as_str())
            .to_string();
        return Some(CatalogPlugin {
            plugin_id,
            label,
            source,
        });
    }
    None
}

/// 若存在声明 `model-catalog` 能力的活跃插件，则委托其执行目录增量刷新（TTL / ETag 由插件内部控制）。
///
/// 返回本次是否实际更新了远端目录；未安装插件时直接返回 `false`，绝不发出任何网络请求。
pub(super) async fn refresh_catalog_if_stale(
    s: &Shared,
    flight: &SingleFlight<()>,
    now: u64,
    force: bool,
) -> bool {
    let Some(plugin) = discover_catalog_plugin(s).await else {
        return false;
    };
    let refreshed_flag = Arc::new(AtomicBool::new(false));
    let flag_clone = Arc::clone(&refreshed_flag);
    let pid_for_task = plugin.plugin_id.clone();
    let _ = flight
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
            if val
                .get("refreshed")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                flag_clone.store(true, Ordering::Relaxed);
            }
            Ok(())
        })
        .await
        .inspect_err(|err| {
            tracing::debug!(
                plugin = %plugin.plugin_id,
                source = %plugin.source,
                error = %err,
                "model-catalog refresh skipped/failed"
            );
        });
    refreshed_flag.load(Ordering::Relaxed)
}

/// 一次待富化的供应商模型批量请求项。
pub(super) struct EnrichRequest<'a> {
    pub(super) plugin_id: &'a str,
    pub(super) provider_id: &'a str,
    pub(super) is_aggregator: bool,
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
        && let Ok(v) = serde_json::to_value(ws)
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
                    existing.insert(k.clone(), v.clone());
                }
            }
            _ => {
                item.capabilities = Some(Value::Object(enriched_caps.clone()));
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

/// 通过活跃 `model-catalog` 插件批量富化供应商模型列表（无插件时直接跳过）。
///
/// 返回插件是否上报了 `has_catalog_misses == true`（存在未精确命中目录索引的模型），
/// 供网关在尚未刷新目录时触发一次受冷却保护的条件 ETag 检查。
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
            json!({
                "plugin_id": r.plugin_id,
                "provider_id": r.provider_id,
                "is_aggregator": r.is_aggregator,
                "default_protocols": r.default_protocols,
                "models": r.models.iter().map(serialize_model_for_enrich).collect::<Vec<_>>(),
            })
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
            .or_else(|| results.get(idx));
        let Some(models_arr) = matched
            .and_then(|res| res.get("models"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        let by_id: BTreeMap<&str, &Value> = models_arr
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
