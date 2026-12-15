//! `/mcp` Streamable HTTP JSON-RPC 聚合路由（本机 `Slot::Mcp` 总控与联邦单跳 Peer 工具转发）。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use zenpie_api::{
    InFlightRequest, NetworkZone, PeerHealth, PipelineSurface, RequestPhase, federation_headers,
};
use zenpie_decl::LoadMode;
use zenpie_host::Slot;
use zenpie_host::bus::PluginError;

mod oauth_retry;
mod progressive;
mod telemetry;
#[cfg(test)]
mod tests;

use oauth_retry::{invoke_mcp_bus_with_oauth_retry, server_id_from_tool_id};

#[cfg(test)]
pub(super) use progressive::matches_find_tools_query;
use progressive::{
    progressive_find, progressive_instructions, progressive_meta_tools, progressive_resolve,
};
use telemetry::{ToolTelemetry, apply_tool_telemetry_to_trace, extract_and_strip_tool_telemetry};

use super::CONTROL_BUDGET;
use super::auth::{
    Caller, FederationContext, attach_request_id, authenticate, check_federation_headers, error,
    presented_api_key,
};
use super::catalog::attach_pipeline_request_id;
use super::route_resolve::{ms_since, peer_hop};
use crate::gateway::Shared;
use crate::gateway::media::rewrite_tool_media_result;
use crate::gateway::pipeline::{
    MiddlewareContext, OnRequestOutcome, PipelineRequest, PipelineResponse, fail_closed_response,
    scope_violation_response,
};
use crate::gateway::tools_reflect::{
    ReflectedTool, available_media_models_for_caller, collect_plugin_tools, invoke_tools_plugin,
    request_base_url,
};
use crate::gateway::trace::TraceBuilder;

// ------------------------------------------------------------------ /mcp

/// 目录中的一个工具（本机自有、`Slot::Tools` 插件反射或单跳对等节点镜像）。
#[derive(Debug, Clone)]
pub(super) struct CatalogEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) title: Option<String>,
    pub(super) description: String,
    pub(super) load_mode: LoadMode,
    pub(super) schema: Option<Value>,
    pub(super) annotations: Option<Value>,
    /// `Slot::Mcp` 插件对尚未展开的动态服务返回的占位（只表示「有可检索的工具」）。
    pub(super) placeholder: bool,
    /// 若来自本机 `Slot::Tools` 插件，记录 `(plugin_id, tool_name)`；否则为 `None`。
    pub(super) plugin_tool: Option<(String, String)>,
    /// 若来自对等节点，记录 `(peer_id, remote_tool_name)`；本机自有为 `None`。
    pub(super) peer: Option<(String, String)>,
}

fn rpc_ok(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_err(id: &Value, code: i64, message: impl Into<String>) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}}))
        .into_response()
}

/// 解析 `tool:<plugin_id>::<tool_name>` 格式的工具标识。
fn parse_plugin_tool_id(id: &str) -> Option<(String, String)> {
    let rest = id.strip_prefix("tool:")?;
    let (plugin_id, tool_name) = rest.split_once("::")?;
    if plugin_id.is_empty() || tool_name.is_empty() {
        return None;
    }
    Some((plugin_id.to_string(), tool_name.to_string()))
}

/// 收集本机活跃 `Slot::Tools` 插件工具，并在独占 `Slot::Mcp` 插件激活时经 `discover-catalog`
/// 做三维矩阵编排与联邦 Peer 合并；若 `Slot::Mcp` 未激活，直接干净反射全部 `Slot::Tools` 工具。
pub(super) async fn local_mcp_catalog(
    s: &Shared,
    caller: Option<&Caller>,
    agent: Option<&str>,
    include_dynamic: bool,
    peers: Value,
) -> Result<Vec<CatalogEntry>, PluginError> {
    let available_media_models = available_media_models_for_caller(s, caller);
    let tools_ctx = json!({
        "agent": agent,
        "caller_key_id": caller.map(|c| c.key_id.as_str()),
        "available_media_models": available_media_models,
    });
    let reflected = collect_plugin_tools(s, &tools_ctx).await;
    let reflected_index: BTreeMap<(String, String), ReflectedTool> = reflected
        .iter()
        .map(|t| ((t.plugin_id.clone(), t.name.clone()), t.clone()))
        .collect();

    if s.bus.active(Slot::Mcp).is_none() {
        return Ok(reflected
            .into_iter()
            .map(|t| CatalogEntry {
                id: t.tool_id,
                name: t.name.clone(),
                title: t.title,
                description: t.description,
                load_mode: LoadMode::Static,
                schema: t.input_schema,
                annotations: t.annotations,
                placeholder: false,
                plugin_tool: Some((t.plugin_id, t.name)),
                peer: None,
            })
            .collect());
    }

    let plugin_tools_json: Vec<Value> = reflected
        .iter()
        .map(ReflectedTool::to_mcp_ctx_value)
        .collect();
    let payload = serde_json::to_vec(&json!({
        "ctx": {
            "agent": agent,
            "include_dynamic": include_dynamic,
            "peers": peers,
            "plugin_tools": plugin_tools_json,
            "available_media_models": available_media_models,
            "now_unix_secs": zenpie_x::now_unix_secs(),
        }
    }))
    .unwrap_or_default();
    let v = invoke_mcp_bus_with_oauth_retry(s, "discover-catalog", &payload, None).await?;
    let items: Value = serde_json::from_slice(&v).unwrap_or(Value::Null);
    let raw_items = items.as_array().cloned().unwrap_or_default();

    let mut out = Vec::new();
    for t in raw_items {
        let Some(id) = t.get("id").and_then(Value::as_str) else {
            continue;
        };
        let declared_plugin_tool = t
            .get("plugin_tool")
            .and_then(|p| {
                Some((
                    p.get("plugin_id")?.as_str()?.to_string(),
                    p.get("tool")?.as_str()?.to_string(),
                ))
            })
            .or_else(|| parse_plugin_tool_id(id));
        let verified_reflected = match &declared_plugin_tool {
            Some(key) => match reflected_index.get(key) {
                Some(meta) => Some(meta),
                None => {
                    tracing::warn!(
                        plugin = %key.0,
                        tool = %key.1,
                        "mcp 插件回传了未下发的 Slot::Tools 工具，已丢弃"
                    );
                    continue;
                }
            },
            None => None,
        };
        let title = t["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| verified_reflected.and_then(|r| r.title.clone()));
        let annotations = t
            .get("annotations")
            .filter(|v| !v.is_null())
            .cloned()
            .or_else(|| verified_reflected.and_then(|r| r.annotations.clone()));
        let schema = t
            .get("input_schema")
            .filter(|v| !v.is_null())
            .cloned()
            .or_else(|| verified_reflected.and_then(|r| r.input_schema.clone()));
        out.push(CatalogEntry {
            id: id.to_string(),
            name: t["name"].as_str().unwrap_or(id).to_string(),
            title,
            description: t
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            load_mode: serde_json::from_value(t.get("load_mode").cloned().unwrap_or(Value::Null))
                .unwrap_or_default(),
            schema,
            annotations,
            placeholder: t
                .get("placeholder")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            plugin_tool: declared_plugin_tool,
            peer: t.get("peer").and_then(|p| {
                Some((
                    p.get("id")?.as_str()?.to_string(),
                    p.get("tool")?.as_str()?.to_string(),
                ))
            }),
        });
    }
    Ok(out)
}

/// Peer 工具下发表：`(peer_id, 对端工具名) → 对端 Schema`，用于校验插件回传的 Peer 条目与补全动态条目 Schema。
type PeerToolIndex = BTreeMap<(String, String), Option<Value>>;

/// 组装 `ctx.peers`：只含已启用、在线（非 Unreachable）、且调用方安全域允许的对等节点的自有工具。
fn peer_ctx(s: &Shared, caller: &Caller) -> (Value, PeerToolIndex) {
    let cfg = s.config();
    let catalogs = s.peers.catalogs();
    let mut list = Vec::new();
    let mut index = PeerToolIndex::new();
    for peer in cfg.peers.iter().filter(|p| p.enabled) {
        let pzone = NetworkZone::parse_lossy(&peer.zone);
        if !caller.allows_zone_env(pzone, peer.env.as_deref()) {
            continue;
        }
        let Some((health, cat)) = catalogs.get(&peer.id) else {
            continue;
        };
        // 单节点离线隔离：不可达节点的工具整体不下发，不阻塞其他节点
        if *health == PeerHealth::Unreachable || cat.mcp_tools.is_empty() {
            continue;
        }
        let tools: Vec<Value> = cat
            .mcp_tools
            .iter()
            .map(|t| {
                index.insert((peer.id.clone(), t.name.clone()), t.input_schema.clone());
                json!({
                    "name": t.name,
                    "description": t.description,
                    "suggested_load_mode": t.suggested_load_mode,
                    "input_schema": t.input_schema,
                })
            })
            .collect();
        list.push(json!({
            "id": peer.id,
            "name": if peer.name.is_empty() { &peer.id } else { &peer.name },
            "zone": pzone.as_str(),
            "env": peer.env,
            "tools": tools,
        }));
    }
    (Value::Array(list), index)
}

/// 聚合目录：本机自有工具 +（允许单跳联邦时）经 `mcp` 插件三维矩阵放行的对等节点工具（06-multi-instance-federation.md）。
///
/// 宿主只负责下发与转发：哪些 Peer 工具对哪个 Agent 可见、静态还是动态、叫什么名字都由插件决定；
/// 插件回传的 Peer 条目必须能在下发表里找到，否则丢弃（插件无法借此让宿主转发到任意节点或工具）。
async fn catalog(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    include_dynamic: bool,
    include_peers: bool,
) -> Result<Vec<CatalogEntry>, PluginError> {
    let cfg = s.config();
    let local_zone = NetworkZone::parse_lossy(&cfg.zone);
    let local_ok = caller.allows_zone_env(local_zone, cfg.env.as_deref());
    let (peers, index) = if include_peers {
        peer_ctx(s, caller)
    } else {
        (json!([]), PeerToolIndex::new())
    };
    if !local_ok && index.is_empty() {
        return Ok(Vec::new());
    }
    let entries = local_mcp_catalog(s, Some(caller), agent, include_dynamic, peers).await?;
    Ok(entries
        .into_iter()
        .filter_map(|mut e| match e.peer.clone() {
            None => local_ok.then_some(e),
            Some(key) => match index.get(&key) {
                Some(schema) => {
                    if e.schema.is_none() {
                        e.schema = schema.clone().or_else(|| Some(json!({"type": "object"})));
                    }
                    Some(e)
                }
                None => {
                    tracing::warn!(peer = %key.0, tool = %key.1, "mcp 插件回传了未下发的对等节点工具，已丢弃");
                    None
                }
            },
        })
        .collect())
}

async fn tool_schema(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    entry: &CatalogEntry,
) -> Value {
    if let Some((plugin_id, tool_name)) = &entry.plugin_tool {
        let available_media_models = available_media_models_for_caller(s, Some(caller));
        let payload = json!({
            "ctx": {
                "agent": agent,
                "caller_key_id": caller.key_id,
                "available_media_models": available_media_models,
                "now_unix_secs": zenpie_x::now_unix_secs(),
            },
            "tool": tool_name,
            "name": tool_name,
        });
        if let Ok(desc) = invoke_tools_plugin(s, plugin_id, "load-tool-schema", payload).await
            && !desc.is_null()
        {
            return desc
                .get("input_schema")
                .or_else(|| desc.get("inputSchema"))
                .cloned()
                .filter(|v| !v.is_null())
                .unwrap_or(desc);
        }
        return entry
            .schema
            .clone()
            .unwrap_or_else(|| json!({"type": "object"}));
    }
    if let Some(schema) = &entry.schema {
        return schema.clone();
    }
    if s.bus.active(Slot::Mcp).is_some() {
        let payload = serde_json::to_vec(&json!({
            "ctx": {"agent": agent, "now_unix_secs": zenpie_x::now_unix_secs()},
            "tool-id": entry.id,
        }))
        .unwrap_or_default();
        return invoke_mcp_bus_with_oauth_retry(
            s,
            "load-tool-schema",
            &payload,
            server_id_from_tool_id(&entry.id),
        )
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({"type": "object"}));
    }
    json!({"type": "object"})
}

fn tool_json(entry: &CatalogEntry, schema: Value) -> Value {
    let mut obj = json!({
        "name": entry.name,
        "description": entry.description,
        "inputSchema": schema,
    });
    if let Some(title) = &entry.title {
        obj["title"] = json!(title);
    }
    if let Some(ann) = &entry.annotations {
        obj["annotations"] = ann.clone();
    }
    obj
}

fn text_result(v: &Value, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": if let Some(s) = v.as_str() { s.to_string() } else { v.to_string() }}], "isError": is_error})
}

async fn call_tool(
    s: &Shared,
    caller: &Caller,
    base_url: &str,
    fed: &FederationContext,
    agent: Option<&str>,
    entry: &CatalogEntry,
    args: Value,
) -> (Value, Option<ToolTelemetry>) {
    if let Some((plugin_id, tool_name)) = &entry.plugin_tool {
        let available_media_models = available_media_models_for_caller(s, Some(caller));
        let payload = json!({
            "ctx": {
                "agent": agent,
                "caller_key_id": caller.key_id,
                "base_url": base_url,
                "available_media_models": available_media_models,
                "now_unix_secs": zenpie_x::now_unix_secs(),
            },
            "tool": tool_name,
            "name": tool_name,
            "arguments": args.clone(),
            "args": args,
        });
        return match invoke_tools_plugin(s, plugin_id, "call-tool", payload).await {
            Ok(v) => {
                let mut res = if v.get("content").is_some_and(Value::is_array) {
                    v
                } else {
                    text_result(&v, false)
                };
                let telemetry = extract_and_strip_tool_telemetry(&mut res);
                rewrite_tool_media_result(s, &caller.key_id, base_url, &mut res);
                (res, telemetry)
            }
            Err(e) => (
                text_result(&json!(format!("[{}] {}", e.code.as_wit(), e.message)), true),
                None,
            ),
        };
    }

    if let Some((peer_id, remote_name)) = &entry.peer {
        let Ok((rec, secret)) = s.peer_record_and_key(peer_id) else {
            return (
                text_result(
                    &json!(format!("[peer_unreachable] 远程服务器 {peer_id} 不存在")),
                    true,
                ),
                None,
            );
        };
        if !rec.enabled || s.peers.runtime(peer_id).health == PeerHealth::Unreachable {
            return (
                text_result(
                    &json!(format!(
                        "[peer_unreachable] 远程服务器 {peer_id} 当前不可达"
                    )),
                    true,
                ),
                None,
            );
        }
        let client = match s.peers.get_or_build_client(&s.dirs, &s.config().net, &rec) {
            Ok(c) => c,
            Err(e) => return (text_result(&json!(format!("[internal] {e}")), true), None),
        };
        let via_val = if fed.via.is_empty() {
            s.instance_id().to_string()
        } else {
            format!("{},{}", fed.via.join(","), s.instance_id())
        };
        let rpc_body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": remote_name, "arguments": args},
        });
        let mut req = client
            .post(format!("{}/mcp", rec.inference_url.trim_end_matches('/')))
            .header("authorization", format!("Bearer {secret}"))
            .header("content-type", "application/json")
            .header(federation_headers::VIA, via_val)
            .header(federation_headers::HOPS_REMAINING, "0")
            .header(federation_headers::REQUEST_ID, &fed.request_id)
            .timeout(CONTROL_BUDGET);
        if let Some(ag) = agent {
            req = req.header(federation_headers::AGENT, ag);
        }
        return match req
            .body(serde_json::to_vec(&rpc_body).unwrap_or_default())
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let bytes = resp.bytes().await.unwrap_or_default();
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                let out = if let Some(res) = v.get("result") {
                    res.clone()
                } else if let Some(err) = v.get("error") {
                    text_result(
                        &json!(
                            err.get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("对端调用失败")
                        ),
                        true,
                    )
                } else {
                    text_result(&v, false)
                };
                (out, None)
            }
            Ok(resp) => (
                text_result(
                    &json!(format!(
                        "[peer_error] 对端返回 HTTP {}",
                        resp.status().as_u16()
                    )),
                    true,
                ),
                None,
            ),
            Err(e) => {
                s.peers
                    .record_outcome(peer_id, PeerHealth::Unreachable, None, Some(e.to_string()));
                (
                    text_result(&json!(format!("[peer_unreachable] {e}")), true),
                    None,
                )
            }
        };
    }

    if s.bus.active(Slot::Mcp).is_some() {
        let payload = serde_json::to_vec(&json!({
            "ctx": {"agent": agent, "now_unix_secs": zenpie_x::now_unix_secs()},
            "tool-id": entry.id,
            "args": args,
        }))
        .unwrap_or_default();
        return match invoke_mcp_bus_with_oauth_retry(
            s,
            "call-tool",
            &payload,
            server_id_from_tool_id(&entry.id),
        )
        .await
        {
            Ok(bytes) => {
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                // 插件已按 MCP `CallToolResult` 形态回包（`content` 为内容块数组，可带 `isError`）时原样透传；
                // 其余 JSON（如 `fetch` 结果里字符串形态的 `content` 正文）一律包成文本内容块
                let out = if v.get("content").is_some_and(Value::is_array) {
                    v
                } else {
                    text_result(&v, false)
                };
                (out, None)
            }
            Err(e) => (
                text_result(&json!(format!("[{}] {}", e.code.as_wit(), e.message)), true),
                None,
            ),
        };
    }

    (
        text_result(&json!("[capability_denied] MCP 插件未激活"), true),
        None,
    )
}

struct McpCallRecord<'a> {
    exposed: &'a str,
    entry: &'a CatalogEntry,
    result: &'a Value,
    telemetry: Option<&'a ToolTelemetry>,
    t0: Instant,
}

/// 一次 MCP 工具调用的追踪记录（本机 MCP 总控、`Slot::Tools` 插件或单跳 Peer）。
fn mcp_trace(
    s: &Shared,
    caller: &Caller,
    fed: &FederationContext,
    agent: Option<&str>,
    rec: McpCallRecord<'_>,
) -> zenpie_api::RequestTrace {
    let McpCallRecord {
        exposed,
        entry,
        result,
        telemetry,
        t0,
    } = rec;
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let detail = is_error
        .then(|| {
            result["content"][0]["text"]
                .as_str()
                .map(|t| t.chars().take(160).collect())
        })
        .flatten();
    let tool_ms = ms_since(t0);
    let mut tb = TraceBuilder::new(s.instance_id(), "mcp");
    tb.trace.request_id = fed.request_id.clone();
    tb.trace.via = fed.via.clone();
    tb.trace.agent = agent.map(str::to_string);
    tb.trace.key_id = Some(caller.key_id.clone());
    tb.trace.model = Some(exposed.to_string());
    let trace_status =
        apply_tool_telemetry_to_trace(&mut tb, entry, telemetry, is_error, detail, tool_ms);
    let mut finished = tb.finish(trace_status, None);
    finished.total_ms = finished.total_ms.max(tool_ms);
    finished
}

fn unwrap_mcp_tool_call(name: &str, args: Value) -> (String, Value) {
    if name != "zenpie_call_tool" {
        return (name.to_string(), args);
    }
    let parse_obj = |v: Value| match v {
        Value::String(ref raw) => serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object)
            .unwrap_or(v),
        other => other,
    };
    let outer = parse_obj(args);
    let inner_args = parse_obj(outer.get("arguments").cloned().unwrap_or_else(|| json!({})));
    let target = outer
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    (target, inner_args)
}

fn is_mcp_noise_target(raw: &str) -> bool {
    let t = raw.trim();
    matches!(
        t,
        "" | "—"
            | "–"
            | "-"
            | "tools/call"
            | "zenpie_find_tools"
            | "initialize"
            | "ping"
            | "tools/list"
            | "resources/list"
            | "resources/templates/list"
            | "prompts/list"
            | "roots/list"
            | "logging/setLevel"
            | "completion/complete"
    ) || t.starts_with("notifications/")
}

/// 从 `tools/call` 参数提取真实目标工具名（过滤空白/占位/控制方法与 `zenpie_find_tools`，并剥离 `tool:<plugin>::` 前缀）。
pub(super) fn extract_mcp_called_tool_name(method: &str, params: &Value) -> Option<String> {
    if method != "tools/call" {
        return None;
    }
    let raw_name = params.get("name").and_then(Value::as_str)?.trim();
    if is_mcp_noise_target(raw_name) {
        return None;
    }
    let (unwrapped, _) = unwrap_mcp_tool_call(
        raw_name,
        params.get("arguments").cloned().unwrap_or(Value::Null),
    );
    let clean = unwrapped
        .strip_prefix("tool:")
        .and_then(|r| r.split_once("::"))
        .map_or(unwrapped.as_str(), |(_, n)| n)
        .trim();
    (!is_mcp_noise_target(clean)).then(|| clean.to_string())
}

pub(super) fn build_mcp_completed_payload(
    (started_ms, zone, elapsed, middleware_trace): (u64, &str, u64, Vec<String>),
    (tool_id, tool_name, provider): (String, String, Option<String>),
    tr: zenpie_api::RequestTrace,
) -> Value {
    let model_name = tr
        .model
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| format!("tool:{tool_name}"));
    let mut completed = json!({
        "request_id": tr.request_id,
        "instance_id": tr.instance_id,
        "started_at_ms": started_ms,
        "surface": "mcp",
        "agent_id": tr.agent,
        "key_id": tr.key_id,
        "target_type": "mcp",
        "target_id": tool_name,
        "tool_id": tool_id,
        "tool": tool_name,
        "model": model_name,
        "zone": zone,
        "cross_zone_fallback": false,
        "status": tr.status,
        "latency_ms": elapsed,
        "middleware_trace": middleware_trace,
        "hops": tr.hops,
    });
    if let Value::Object(ref mut m) = completed {
        for (k, v) in [
            ("actual_model", tr.actual_model),
            ("served_model", tr.served_model),
            ("protocol", tr.protocol),
            ("provider", provider),
            ("stop_reason", tr.stop_reason),
            ("error_summary", tr.error_summary),
        ] {
            if let Some(val) = v {
                m.insert(k.into(), Value::String(val));
            }
        }
        for (k, v) in [
            ("input_tokens", tr.input_tokens),
            ("output_tokens", tr.output_tokens),
        ] {
            if let Some(n) = v {
                m.insert(k.into(), json!(n));
            }
        }
    }
    completed
}

pub(super) async fn mcp(
    State(s): State<Arc<Shared>>,
    headers: HeaderMap,
    mut body: Bytes,
) -> Response {
    let caller = match authenticate(&s, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let req_t0 = Instant::now();
    let presented_key = presented_api_key(&headers).map(str::to_string);
    let extra_secrets: Vec<&str> = presented_key.iter().map(String::as_str).collect();
    let fed = match check_federation_headers(&s, &headers) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let agent = caller.agent.as_deref().or(fed.agent_hint.as_deref());
    let base_url = request_base_url(&s, &headers);
    let cfg_zone = s.config().zone.clone();
    let started_ms = s.now_ms();
    let emit_failed = |status: u16, code: &str, stage: &str, plugin_err: Option<(&str, &str)>| {
        let mut ev = json!({
            "request_id": fed.request_id,
            "instance_id": s.instance_id(),
            "started_at_ms": started_ms,
            "surface": "mcp",
            "agent_id": agent,
            "key_id": caller.key_id,
            "status": status,
            "error_code": code,
            "stage": stage,
            "latency_ms": ms_since(req_t0),
        });
        if let (Some((pid, msg)), Value::Object(m)) = (plugin_err, &mut ev) {
            m.insert("plugin_id".into(), Value::String(pid.into()));
            m.insert("error_summary".into(), Value::String(msg.into()));
        }
        s.pipeline
            .emit_event(&s, "request.failed", ev, &extra_secrets);
    };

    let mut mw_ctx = MiddlewareContext {
        request_id: fed.request_id.clone(),
        surface: PipelineSurface::Mcp,
        protocol: Some("mcp".into()),
        model_in_path: false,
        agent_id: agent.map(str::to_string),
        model: None,
        target_zone: Some(cfg_zone.clone()),
        short_circuited_by: None,
        middleware_meta: BTreeMap::new(),
        trace_ids: Vec::new(),
    };
    let mut passed_mws = Vec::new();
    if s.pipeline.has_active_middlewares(&s, PipelineSurface::Mcp) {
        let p_req = PipelineRequest {
            method: "POST".into(),
            url: "/mcp".into(),
            headers,
            body,
        };
        match s.pipeline.run_on_request(&s, p_req, mw_ctx).await {
            OnRequestOutcome::Continue { req, ctx, passed } => {
                body = req.body;
                mw_ctx = ctx;
                passed_mws = passed;
            }
            OnRequestOutcome::ShortCircuit {
                resp,
                ctx,
                passed,
                by,
            } => {
                let final_resp = s.pipeline.run_on_response(resp, &ctx, passed).await;
                let final_resp = attach_pipeline_request_id(final_resp, &fed.request_id);
                let status = final_resp.status.as_u16();
                let elapsed = ms_since(req_t0);
                s.pipeline.emit_event(
                    &s,
                    "request.completed",
                    json!({
                        "request_id": fed.request_id,
                        "instance_id": s.instance_id(),
                        "started_at_ms": started_ms,
                        "surface": "mcp",
                        "agent_id": agent,
                        "key_id": caller.key_id,
                        "target_type": "short_circuit",
                        "target_id": by,
                        "zone": cfg_zone,
                        "status": status,
                        "latency_ms": elapsed,
                        "middleware_trace": ctx.trace_ids,
                    }),
                    &extra_secrets,
                );
                return final_resp.into_axum();
            }
            OnRequestOutcome::FailClosed { plugin_id, message } => {
                let err_resp = fail_closed_response(&plugin_id, &message);
                emit_failed(
                    err_resp.status.as_u16(),
                    "middleware_failed",
                    "middleware.on_request",
                    Some((&plugin_id, &message)),
                );
                return attach_pipeline_request_id(err_resp, &fed.request_id).into_axum();
            }
            OnRequestOutcome::ScopeViolation { plugin_id, message } => {
                let err_resp = scope_violation_response(&plugin_id, &message);
                emit_failed(
                    err_resp.status.as_u16(),
                    "scope_violation",
                    "middleware.on_request",
                    Some((&plugin_id, &message)),
                );
                return attach_pipeline_request_id(err_resp, &fed.request_id).into_axum();
            }
        }
    }

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            let err_resp = error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "MCP 请求体必须是合法 JSON",
            );
            emit_failed(400, "invalid_request", "mcp", None);
            return attach_request_id(err_resp, &fed.request_id);
        }
    };
    let mut invoked_tool: Option<(String, String, zenpie_api::RequestTrace)> = None;
    let mut tool_call_provider: Option<String> = None;

    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req["method"].as_str().unwrap_or_default();
    let params = req.get("params").cloned().unwrap_or(Value::Null);
    let guard = extract_mcp_called_tool_name(method, &params).map(|tool_name| {
        s.pipeline.emit_event(
            &s,
            "request.started",
            json!({
                "request_id": fed.request_id,
                "surface": "mcp",
                "agent_id": agent,
                "model": tool_name,
                "tool": tool_name,
            }),
            &extra_secrets,
        );
        s.inflight.register(InFlightRequest {
            request_id: fed.request_id.clone(),
            instance_id: s.instance_id().to_string(),
            kind: "mcp".into(),
            agent: agent.map(str::to_string),
            provider: None,
            model: Some(tool_name.clone()),
            protocol: Some("mcp".into()),
            phase: RequestPhase::ToolCalling,
            started_at_ms: started_ms,
            phase_since_ms: started_ms,
            ttft_ms: None,
            active_tool: Some(tool_name),
            output_tokens_est: None,
        })
    });
    let resp = match method {
        "initialize" => {
            let entries = catalog(&s, &caller, agent, false, !fed.no_peer_forward)
                .await
                .unwrap_or_default();
            let mut init_res = json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "zenpie", "version": env!("CARGO_PKG_VERSION")},
            });
            if let Some(instructions) = progressive_instructions(&s, &entries).await {
                init_res["instructions"] = json!(instructions);
            }
            rpc_ok(&id, init_res)
        }
        m if m.starts_with("notifications/") => StatusCode::ACCEPTED.into_response(),
        "ping" => rpc_ok(&id, json!({})),
        "tools/list" => match catalog(&s, &caller, agent, false, !fed.no_peer_forward).await {
            Ok(entries) => {
                let mut tools = Vec::new();
                let mut dynamic_entries: Vec<&CatalogEntry> = Vec::new();
                for e in &entries {
                    match e.load_mode {
                        LoadMode::Dynamic => dynamic_entries.push(e),
                        _ => tools.push(tool_json(e, tool_schema(&s, &caller, agent, e).await)),
                    }
                }
                if !dynamic_entries.is_empty() {
                    tools.extend(progressive_meta_tools(&s, &dynamic_entries).await);
                }
                rpc_ok(&id, json!({"tools": tools}))
            }
            Err(e) => rpc_err(&id, -32603, e.to_string()),
        },
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default().to_string();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            // 检索与调用才展开动态服务（会连接其上游）；占位条目本身不可调用
            match catalog(&s, &caller, agent, true, !fed.no_peer_forward).await {
                Err(e) => rpc_err(&id, -32603, e.to_string()),
                Ok(raw_entries) => {
                    let entries: Vec<CatalogEntry> =
                        raw_entries.into_iter().filter(|e| !e.placeholder).collect();
                    if name == "zenpie_find_tools" {
                        let q = args["query"].as_str().unwrap_or_default();
                        let dynamic_entries: Vec<&CatalogEntry> = entries
                            .iter()
                            .filter(|e| e.load_mode == LoadMode::Dynamic)
                            .collect();
                        let plan = progressive_find(&s, q, &dynamic_entries).await;
                        let mut hits = Vec::with_capacity(plan.hits.len());
                        for e in plan.hits {
                            hits.push(tool_json(e, tool_schema(&s, &caller, agent, e).await));
                        }

                        let mut payload = json!({"tools": hits});
                        if !plan.more.is_empty() {
                            payload["more"] = Value::Array(plan.more);
                        }
                        if !plan.available_catalog.is_empty() {
                            payload["available_catalog"] = Value::Array(plan.available_catalog);
                        }
                        if let Some(hint) = plan.hint {
                            payload["hint"] = json!(hint);
                        }
                        rpc_ok(&id, text_result(&payload, false))
                    } else {
                        let (target, args) = unwrap_mcp_tool_call(&name, args);
                        match progressive_resolve(&s, &entries, &target).await {
                            Some(entry) => {
                                let t0 = Instant::now();
                                if let Some(ref g) = guard {
                                    g.set_target(None, Some(&entry.name), s.now_ms());
                                    g.update_phase(
                                        RequestPhase::ToolCalling,
                                        Some(&entry.name),
                                        None,
                                        None,
                                        s.now_ms(),
                                    );
                                }
                                let (result, telemetry) =
                                    call_tool(&s, &caller, &base_url, &fed, agent, entry, args)
                                        .await;
                                let tool_ms = ms_since(t0);
                                let ok = !result
                                    .get("isError")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let tr = mcp_trace(
                                    &s,
                                    &caller,
                                    &fed,
                                    agent,
                                    McpCallRecord {
                                        exposed: &entry.name,
                                        entry,
                                        result: &result,
                                        telemetry: telemetry.as_ref(),
                                        t0,
                                    },
                                );
                                let source = match (&entry.peer, &entry.plugin_tool) {
                                    (Some((pid, _)), _) => format!("peer:{pid}"),
                                    (None, Some((plugin_id, _))) => format!("tool:{plugin_id}"),
                                    (None, None) => "local".to_string(),
                                };
                                let mut ev = json!({
                                    "request_id": fed.request_id,
                                    "instance_id": s.instance_id(),
                                    "started_at_ms": tr.started_at_ms,
                                    "surface": "mcp",
                                    "agent_id": agent,
                                    "key_id": caller.key_id,
                                    "tool_id": entry.id,
                                    "tool": entry.name,
                                    "model": tr.model,
                                    "source": source,
                                    "load_mode": format!("{:?}", entry.load_mode).to_lowercase(),
                                    "status": tr.status,
                                    "latency_ms": tool_ms,
                                    "ok": ok,
                                    "error_summary": tr.error_summary,
                                    "hops": tr.hops,
                                });
                                if let Some(tel) = telemetry.as_ref() {
                                    let actual = tel.resolved_actual_model();
                                    if let Some(pid) = &tel.provider_id {
                                        ev["provider"] = json!(pid);
                                        tool_call_provider = Some(pid.clone());
                                        if let Some(ref g) = guard {
                                            g.set_target(Some(pid), actual.as_deref(), s.now_ms());
                                        }
                                    }
                                    if let Some(model) = actual {
                                        ev["actual_model"] = json!(model);
                                    }
                                    if let Some(proto) = &tel.protocol {
                                        ev["protocol"] = json!(proto);
                                    }
                                }
                                invoked_tool = Some((entry.id.clone(), entry.name.clone(), tr));
                                s.pipeline
                                    .emit_event(&s, "mcp.tool_called", ev, &extra_secrets);
                                rpc_ok(&id, result)
                            }
                            // 不可见与不存在不区分，避免向未授权 Agent 泄露工具是否存在
                            None => rpc_err(&id, -32602, format!("未知工具 {target}")),
                        }
                    }
                }
            }
        }
        other => rpc_err(&id, -32601, format!("不支持的方法 {other}")),
    };

    let final_resp = if passed_mws.is_empty() {
        attach_request_id(resp, &fed.request_id)
    } else {
        let p_resp = PipelineResponse::from_axum(resp).await;
        let after = s
            .pipeline
            .run_on_response(p_resp, &mw_ctx, passed_mws)
            .await;
        attach_pipeline_request_id(after, &fed.request_id).into_axum()
    };

    let status = final_resp.status().as_u16();
    let elapsed = ms_since(req_t0);
    if let Some(g) = guard {
        let ok = status < 400
            && invoked_tool
                .as_ref()
                .is_some_and(|(_, _, tr)| tr.status < 400 && tr.error_summary.is_none());
        let done_status = if status >= 400 {
            status
        } else {
            invoked_tool.as_ref().map_or(404, |(_, _, tr)| tr.status)
        };
        g.complete(ok, done_status, elapsed, s.now_ms());
    }
    if status < 400 {
        // 仅在实际调用了具体工具（tools/call）时记录业务请求完成事件；握手/心跳/目录发现不产生噪音记录。
        if let Some((tool_id, tool_name, tr)) = invoked_tool {
            let completed = build_mcp_completed_payload(
                (started_ms, &cfg_zone, elapsed, mw_ctx.trace_ids),
                (tool_id, tool_name, tool_call_provider),
                tr,
            );
            s.pipeline
                .emit_event(&s, "request.completed", completed, &extra_secrets);
        }
    } else {
        emit_failed(status, &format!("http_{status}"), "mcp", None);
    }
    final_resp
}
