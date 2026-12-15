//! `Slot::Tools` plugin reflection: concurrent `discover-tools`, caller-scoped media model lists,
//! and the admin endpoint `GET /api/v1/mcp/tools`.

use std::sync::Arc;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use zenpie_api::{
    NetworkZone, PluginState, ProviderModelFetchStatus, ReflectedToolInfo, ReflectedToolsResponse,
    paths,
};
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::unwrap_result;
use zenpie_host::{Cardinality, Slot};

use super::Shared;
use super::inference::{CONTROL_BUDGET, Caller};
use super::provider_models::{active_provider_plugins, effective_entry_pool};

/// A tool reflected from an active `Slot::Tools` plugin.
#[derive(Debug, Clone)]
pub(crate) struct ReflectedTool {
    pub(crate) plugin_id: String,
    pub(crate) plugin_name: String,
    pub(crate) plugin_description: String,
    pub(crate) tool_id: String,
    pub(crate) name: String,
    pub(crate) title: Option<String>,
    pub(crate) description: String,
    pub(crate) input_schema: Option<Value>,
    pub(crate) annotations: Option<Value>,
    pub(crate) category: Option<String>,
    pub(crate) category_label: Option<String>,
    pub(crate) keywords: Vec<String>,
}

impl ReflectedTool {
    /// Format for `ctx.plugin_tools` passed into `Slot::Mcp::discover-catalog`.
    pub(crate) fn to_mcp_ctx_value(&self) -> Value {
        let mut obj = json!({
            "plugin_id": self.plugin_id,
            "plugin_name": self.plugin_name,
            "plugin_description": self.plugin_description,
            "tool_id": self.tool_id,
            "name": self.name,
            "description": self.description,
        });
        if let Some(title) = &self.title {
            obj["title"] = json!(title);
        }
        if let Some(schema) = &self.input_schema {
            obj["input_schema"] = schema.clone();
        }
        if let Some(ann) = &self.annotations {
            obj["annotations"] = ann.clone();
        }
        if let Some(cat) = &self.category {
            obj["category"] = json!(cat);
        }
        if let Some(label) = &self.category_label {
            obj["category_label"] = json!(label);
        }
        if !self.keywords.is_empty() {
            obj["keywords"] = json!(self.keywords);
        }
        obj
    }

    pub(crate) fn to_api_info(
        &self,
        plugin_name: String,
        plugin_description: String,
    ) -> ReflectedToolInfo {
        ReflectedToolInfo {
            plugin_id: self.plugin_id.clone(),
            plugin_name,
            plugin_description,
            tool_id: self.tool_id.clone(),
            name: self.name.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
            category: self.category.clone(),
            category_label: self.category_label.clone(),
            keywords: self.keywords.clone(),
            annotations: self.annotations.clone(),
        }
    }
}

/// Sorted IDs of currently active plugins implementing `Slot::Tools`.
pub(crate) fn active_tools_plugins(s: &Shared) -> Vec<String> {
    let mut ids: Vec<String> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "tools")
        })
        .map(|info| info.id)
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn provider_pool_usable_for_media(s: &Shared, plugin_id: &str, pool: &str) -> bool {
    if pool.trim().is_empty() {
        return true;
    }
    s.keypools.has_available_key(plugin_id, pool)
}

/// Build the caller-scoped list of enabled media-capable (`image` / `video`, including multimodal
/// models such as `["text", "image"]`) models across active configured `Slot::Provider` plugins
/// with usable credentials in `s.keypools` for `ctx.available_media_models`.
pub(crate) fn available_media_models_for_caller(s: &Shared, caller: Option<&Caller>) -> Vec<Value> {
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    if let Some(c) = caller
        && !c.allows_zone_env(local_zone, cfg.env.as_deref())
    {
        return Vec::new();
    }
    let active_providers = active_provider_plugins(s);
    let snap = s.provider_models.snapshot_for_active_plugins(
        zenpie_x::now_unix_secs(),
        &cfg,
        &active_providers,
    );
    let mut out = Vec::new();
    for entry in &snap.providers {
        if entry.status != ProviderModelFetchStatus::Ok {
            continue;
        }
        let pool = effective_entry_pool(entry);
        if !provider_pool_usable_for_media(s, &entry.plugin_id, pool) {
            continue;
        }
        for item in &entry.models {
            if !item.enabled || item.id.trim().is_empty() || !item.supports_media_generation() {
                continue;
            }
            let qualified = format!("{}/{}", entry.provider_id, item.id);
            if let Some(c) = caller
                && !c.models.is_empty()
                && !c
                    .models
                    .iter()
                    .any(|allowed| allowed == &qualified || allowed == &item.id)
            {
                continue;
            }
            let mut mods = item.output_modalities();
            for kind in item.media_kinds() {
                if !mods.iter().any(|m| m == kind) {
                    mods.push(kind.to_string());
                }
            }
            if !mods.iter().any(|m| m == "image" || m == "video") {
                continue;
            }
            let raw_protos = if item.protocols.is_empty() {
                &entry.protocols
            } else {
                &item.protocols
            };
            let mut protocols = Vec::new();
            for p in raw_protos {
                let norm = crate::gateway::protocol::normalize_protocol(p);
                if !norm.is_empty() && !protocols.contains(&norm) {
                    protocols.push(norm);
                }
            }
            let mut obj = json!({
                "id": qualified,
                "provider_plugin_id": entry.plugin_id,
                "provider_id": entry.provider_id,
                "pool": pool,
                "upstream_model": item.id,
                "output_modalities": mods,
                "protocols": protocols,
            });
            if let Some(pref) = item
                .preferred_api
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                obj["preferred_api"] = json!(pref);
            }
            out.push(obj);
        }
    }
    out
}

fn parse_reflected_tools(
    plugin_id: &str,
    plugin_name: &str,
    plugin_description: &str,
    raw: &Value,
) -> Vec<ReflectedTool> {
    let Some(arr) = raw
        .as_array()
        .or_else(|| raw.get("tools").and_then(Value::as_array))
    else {
        return Vec::new();
    };
    let top_plugin_desc = raw
        .get("plugin_description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(plugin_description);
    let top_category_label = raw
        .get("category_label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut out = Vec::new();
    for item in arr {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let input_schema = item
            .get("input_schema")
            .or_else(|| item.get("inputSchema"))
            .cloned()
            .filter(|v| !v.is_null());
        let annotations = item.get("annotations").cloned().filter(|v| !v.is_null());
        let category = item
            .get("category")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let category_label = item
            .get("category_label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| top_category_label.clone());
        let keywords: Vec<String> = item
            .get("keywords")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let item_plugin_desc = item
            .get("plugin_description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(top_plugin_desc);
        out.push(ReflectedTool {
            plugin_id: plugin_id.to_string(),
            plugin_name: plugin_name.to_string(),
            plugin_description: item_plugin_desc.to_string(),
            tool_id: format!("tool:{plugin_id}::{name}"),
            name: name.to_string(),
            title,
            description,
            input_schema,
            annotations,
            category,
            category_label,
            keywords,
        });
    }
    out
}

/// Strip volatile timestamp fields before building the `discover-tools` metadata-cache key so
/// `MetadataCache` achieves near-100% hits across seconds without waking dormant Wasm instances.
fn strip_volatile_discovery_fields(caller_ctx: &Value) -> Value {
    match caller_ctx {
        Value::Object(map) => {
            let mut clean = map.clone();
            clean.remove("now_unix_secs");
            Value::Object(clean)
        }
        other => other.clone(),
    }
}

/// Concurrently collect `discover-tools` descriptors from every active `Slot::Tools` plugin.
pub(crate) async fn collect_plugin_tools(s: &Shared, caller_ctx: &Value) -> Vec<ReflectedTool> {
    let mut plugin_ids = active_tools_plugins(s);
    for id in s.bus.active_multi(Slot::Tools) {
        if !plugin_ids.contains(&id) {
            plugin_ids.push(id);
        }
    }
    plugin_ids.sort();
    if plugin_ids.is_empty() {
        return Vec::new();
    }
    let meta_map: std::collections::BTreeMap<String, (String, String)> = s
        .plugin_infos()
        .into_iter()
        .map(|p| (p.id, (p.name, p.description)))
        .collect();
    let stable_ctx = strip_volatile_discovery_fields(caller_ctx);
    let payload = serde_json::to_vec(&json!({ "ctx": stable_ctx })).unwrap_or_default();
    let futs = plugin_ids.into_iter().map(|plugin_id| {
        let payload = payload.clone();
        let (pname, pdesc) = meta_map
            .get(&plugin_id)
            .cloned()
            .unwrap_or_else(|| (plugin_id.clone(), String::new()));
        async move {
            let call_ctx = s.call_ctx_for_scope(
                CONTROL_BUDGET,
                zenpie_x::proxy::ProxyScope::McpAndTools {
                    plugin_id: Some(&plugin_id),
                },
            );
            // Prefer Loader metadata cache when the plugin is registered as a Wasm Slot::Tools
            // module (keeps dormant lazy tools plugins from instantiating on discovery); fall back
            // to SlotBus multi-route for mock SlotHandler registrations in tests.
            let raw_val = if s.loader.has_slot(&plugin_id, Slot::Tools) {
                match s
                    .loader
                    .call_cached_metadata(
                        &plugin_id,
                        &call_ctx,
                        "tools",
                        "discover-tools",
                        &payload,
                    )
                    .await
                {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(plugin = %plugin_id, error = %e, "Slot::Tools discover-tools call failed");
                        return Vec::new();
                    }
                }
            } else {
                match s
                    .bus
                    .invoke_multi(&call_ctx, Slot::Tools, &plugin_id, "discover-tools", &payload)
                    .await
                {
                    Ok(bytes) => serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
                    Err(e) => {
                        tracing::warn!(plugin = %plugin_id, error = %e, "Slot::Tools bus discover-tools failed");
                        return Vec::new();
                    }
                }
            };
            parse_reflected_tools(&plugin_id, &pname, &pdesc, &raw_val)
        }
    });
    futures_util::future::join_all(futs)
        .await
        .into_iter()
        .flatten()
        .collect()
}

/// Find the first active `Slot::Tools` plugin exporting a tool named `tool_name` (e.g. `"web_search"`).
pub(crate) async fn find_plugin_tool_by_name(
    s: &Shared,
    tool_name: &str,
) -> Option<(String, String)> {
    let tools = collect_plugin_tools(s, &json!({})).await;
    tools
        .into_iter()
        .find(|t| t.name == tool_name)
        .map(|t| (t.plugin_id, t.name))
}

/// Invoke `tools#<method>` on a specific `Slot::Tools` plugin (via Loader when loaded, or SlotBus
/// multi-route fallback for mock handlers).
pub(crate) async fn invoke_tools_plugin(
    s: &Shared,
    plugin_id: &str,
    method: &str,
    payload: Value,
) -> Result<Value, zenpie_host::bus::PluginError> {
    let call_ctx = s.call_ctx_for_scope(
        CONTROL_BUDGET,
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(plugin_id),
        },
    );
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    if let Ok(plugin) = s.loader.plugin(plugin_id).await {
        let out = plugin
            .call(&call_ctx, "tools", method, bytes)
            .await
            .map_err(|e| e.into_plugin_error())?;
        unwrap_result(out.value.unwrap_or(Value::Null))
    } else {
        let raw = s
            .bus
            .invoke_multi(&call_ctx, Slot::Tools, plugin_id, method, &bytes)
            .await
            .map_err(|e| e.into_plugin_error())?;
        Ok(serde_json::from_slice::<Value>(&raw).unwrap_or(Value::Null))
    }
}

/// Derive `{scheme}://{host}` for signed media / video URLs from request headers or inference addr.
pub(crate) fn request_base_url(s: &Shared, headers: &HeaderMap) -> String {
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|p| *p == "http" || *p == "https")
        .unwrap_or("http");
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get("host"))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|h| !h.is_empty() && !h.contains('/') && !h.contains(' '))
        .map(str::to_string)
        .unwrap_or_else(|| {
            let addr = super::lock(&s.inference_addr).clone();
            if addr.is_empty() {
                format!("127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT)
            } else {
                addr
            }
        });
    format!("{scheme}://{host}")
}

async fn list_reflected_tools(State(s): State<Arc<Shared>>) -> Json<ReflectedToolsResponse> {
    let available_media_models = available_media_models_for_caller(&s, None);
    let ctx = json!({
        "available_media_models": available_media_models,
    });
    let tools = collect_plugin_tools(&s, &ctx)
        .await
        .into_iter()
        .map(|t| {
            let pname = t.plugin_name.clone();
            let pdesc = t.plugin_description.clone();
            t.to_api_info(pname, pdesc)
        })
        .collect();
    Json(ReflectedToolsResponse { tools })
}

/// 统一调度指定槽位插件的 `ui-decl#invoke-action`（优先真实 Wasm loader，测试期兼容 `SlotBus` mock）。
pub(crate) async fn invoke_ui_action(
    s: &Shared,
    slot: Slot,
    plugin_id: &str,
    module: &str,
    call: Value,
    call_ctx: &CallContext,
) -> Result<Value, PluginError> {
    let payload = serde_json::to_vec(&json!({
        "module": module,
        "call": call,
    }))
    .unwrap_or_default();

    if let Ok(plugin) = s.loader.plugin(plugin_id).await {
        let out = plugin
            .call(call_ctx, "ui-decl", "invoke-action", payload)
            .await
            .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
        return unwrap_result(out.value.unwrap_or(Value::Null));
    }

    if slot.cardinality() == Cardinality::Exclusive {
        if s.bus
            .active(slot)
            .is_some_and(|active| active.plugin_id == plugin_id)
        {
            let raw = s
                .bus
                .invoke(call_ctx, slot, "ui-decl#invoke-action", &payload)
                .await
                .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
            let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
            return unwrap_result(val);
        }
    } else if s.bus.active_multi(slot).iter().any(|id| id == plugin_id) {
        let raw = s
            .bus
            .invoke_multi(call_ctx, slot, plugin_id, "ui-decl#invoke-action", &payload)
            .await
            .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
        let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        return unwrap_result(val);
    }

    Err(PluginError::new(
        ErrorCode::DeviceUnavailable,
        format!("插件 `{plugin_id}`（{}）当前不可用", slot.as_str()),
    ))
}

/// Admin routes for `Slot::Tools` reflection (`GET /api/v1/mcp/tools`).
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new().route(paths::MCP_TOOLS, get(list_reflected_tools))
}
