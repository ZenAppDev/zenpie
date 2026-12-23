use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use crate::gateway::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use zenpie_api::{InFlightRequest, PeerHealth, PipelineSurface, RequestPhase, federation_headers};
use zenpie_decl::LoadMode;
use zenpie_host::Slot;
use zenpie_host::bus::PluginError;

mod oauth_retry;
mod peer_services;
mod progressive;
mod telemetry;
#[cfg(test)]
mod tests;

pub(crate) use self::oauth_retry::McpCatalogCache;
use oauth_retry::{
    catalog_scoped, invoke_mcp_bus_with_oauth_retry, local_mcp_catalog_scoped,
    resolve_tool_entry_for_call, server_id_from_tool_id,
};

#[cfg(test)]
pub(super) use progressive::matches_find_tools_query;
use progressive::{progressive_find, progressive_instructions, progressive_meta_tools};
use telemetry::apply_tool_telemetry_to_trace;
pub(super) use telemetry::{ToolTelemetry, extract_and_strip_tool_telemetry};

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
    available_media_models_for_caller, invoke_tools_plugin, request_base_url,
};
use crate::gateway::trace::TraceBuilder;

#[derive(Debug, Clone)]
pub(super) struct CatalogEntry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) title: Option<String>,
    pub(super) description: String,
    pub(super) load_mode: LoadMode,
    pub(super) schema: Option<Value>,
    pub(super) annotations: Option<Value>,
    pub(super) keywords: Vec<String>,
    pub(super) placeholder: bool,
    pub(super) plugin_tool: Option<(String, String)>,
    pub(super) peer: Option<(String, String)>,
}

fn rpc_ok(id: &Value, result: Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_err(id: &Value, code: i64, message: impl Into<String>) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message.into()}}))
        .into_response()
}

pub(super) async fn local_mcp_catalog(
    s: &Shared,
    caller: Option<&Caller>,
    agent: Option<&str>,
    include_dynamic: bool,
    peers: Value,
) -> Result<Vec<CatalogEntry>, PluginError> {
    local_mcp_catalog_scoped(s, caller, agent, include_dynamic, peers, None, false).await
}

async fn catalog(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    include_dynamic: bool,
    include_peers: bool,
) -> Result<Arc<Vec<CatalogEntry>>, PluginError> {
    catalog_scoped(
        s,
        caller,
        agent,
        include_dynamic,
        include_peers,
        None,
        false,
    )
    .await
}

pub(super) fn has_populated_schema(schema: &Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return false;
    };
    obj.get("properties")
        .and_then(Value::as_object)
        .is_some_and(|p| !p.is_empty())
        || ["anyOf", "oneOf", "allOf", "$defs", "definitions"]
            .iter()
            .any(|k| obj.contains_key(*k))
}

async fn resolve_tool_schemas(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    entries: &[&CatalogEntry],
) -> Vec<Value> {
    let needs_media_models = entries.iter().any(|entry| {
        entry.plugin_tool.is_some() && !entry.schema.as_ref().is_some_and(has_populated_schema)
    });
    let media_models =
        needs_media_models.then(|| available_media_models_for_caller(s, Some(caller)));
    let media_ref = media_models.as_deref();
    futures_util::future::join_all(
        entries
            .iter()
            .map(|entry| tool_schema(s, caller, agent, entry, media_ref)),
    )
    .await
}

async fn tool_schema(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    entry: &CatalogEntry,
    precomputed_media_models: Option<&[Value]>,
) -> Value {
    if let Some(schema) = &entry.schema
        && has_populated_schema(schema)
    {
        return schema.clone();
    }
    if let Some((plugin_id, tool_name)) = &entry.plugin_tool {
        let owned_models;
        let available_media_models = match precomputed_media_models {
            Some(models) => models,
            None => {
                owned_models = available_media_models_for_caller(s, Some(caller));
                &owned_models
            }
        };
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
        let payload = zenpie_x::json::to_vec(&json!({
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
        .and_then(|b| zenpie_x::json::from_slice(&b).ok())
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
            .body(zenpie_x::json::to_vec(&rpc_body).unwrap_or_default())
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                let bytes = resp.bytes().await.unwrap_or_default();
                let v: Value = zenpie_x::json::from_slice(&bytes).unwrap_or(Value::Null);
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
        let payload = zenpie_x::json::to_vec(&json!({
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
                let v: Value = zenpie_x::json::from_slice(&bytes).unwrap_or(Value::Null);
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
    let normalized = if args.is_null() { json!({}) } else { args };
    if name != "zenpie_call_tool" {
        return (name.to_string(), normalized);
    }
    let parse_obj = |v: Value| match v {
        Value::String(ref raw) => zenpie_x::json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object)
            .unwrap_or(v),
        Value::Null => json!({}),
        other => other,
    };
    let outer = parse_obj(normalized);
    let inner_args = parse_obj(
        outer
            .get("arguments")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!({})),
    );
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
            ("web_search_mode", tr.web_search_mode),
        ] {
            if let Some(val) = v {
                m.insert(k.into(), Value::String(val));
            }
        }
        for (k, v) in [
            ("input_tokens", tr.input_tokens),
            ("output_tokens", tr.output_tokens),
            ("web_search_requests", tr.web_search_requests.map(u64::from)),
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

    let req: Value = match zenpie_x::json::from_slice(&body) {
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
    let mut invoked_tool: Option<(
        String,
        String,
        zenpie_api::RequestTrace,
        telemetry::McpEventMeta,
    )> = None;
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
                let mut static_entries: Vec<&CatalogEntry> = Vec::new();
                let mut dynamic_entries: Vec<&CatalogEntry> = Vec::new();
                for e in entries.iter() {
                    match e.load_mode {
                        LoadMode::Dynamic => dynamic_entries.push(e),
                        _ => static_entries.push(e),
                    }
                }
                let schemas = resolve_tool_schemas(&s, &caller, agent, &static_entries).await;
                let mut tools: Vec<Value> = static_entries
                    .into_iter()
                    .zip(schemas)
                    .map(|(e, schema)| tool_json(e, schema))
                    .collect();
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
                .filter(|v| !v.is_null())
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name == "zenpie_find_tools" {
                match catalog(&s, &caller, agent, true, !fed.no_peer_forward).await {
                    Err(e) => rpc_err(&id, -32603, e.to_string()),
                    Ok(raw_entries) => {
                        let filtered: Vec<CatalogEntry>;
                        let entries: &[CatalogEntry] = if raw_entries.iter().all(|e| !e.placeholder)
                        {
                            &raw_entries
                        } else {
                            filtered = raw_entries
                                .iter()
                                .filter(|e| !e.placeholder)
                                .cloned()
                                .collect();
                            &filtered
                        };
                        let q = args["query"].as_str().unwrap_or_default();
                        let dynamic_entries: Vec<&CatalogEntry> = entries
                            .iter()
                            .filter(|e| e.load_mode == LoadMode::Dynamic)
                            .collect();
                        let plan = progressive_find(&s, q, &dynamic_entries).await;
                        let schemas = resolve_tool_schemas(&s, &caller, agent, &plan.hits).await;
                        let hits: Vec<Value> = plan
                            .hits
                            .into_iter()
                            .zip(schemas)
                            .map(|(e, schema)| tool_json(e, schema))
                            .collect();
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
                    }
                }
            } else {
                let (target, args) = unwrap_mcp_tool_call(&name, args);
                match resolve_tool_entry_for_call(&s, &caller, agent, !fed.no_peer_forward, &target)
                    .await
                {
                    Err(e) => rpc_err(&id, -32603, e.to_string()),
                    Ok(Some(entry)) => {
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
                            call_tool(&s, &caller, &base_url, &fed, agent, &entry, args).await;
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
                                entry: &entry,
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
                            if let Some(mode) = &tel.web_search_mode {
                                ev["web_search_mode"] = json!(mode);
                            }
                            if let Some(count) = tel.web_search_requests {
                                ev["web_search_requests"] = json!(count);
                            }
                            if let Some(detail) = &tel.detail {
                                ev["detail"] = json!(detail);
                            }
                        }
                        let mcp_meta = telemetry::build_mcp_event_meta(
                            &s,
                            &caller.key_id,
                            &entry.name,
                            fed.purpose_hint.as_deref(),
                            telemetry.as_ref(),
                        )
                        .await;
                        let mcp_ctx = telemetry::McpEventContext {
                            provider: tool_call_provider.as_deref(),
                            session_id: fed.session_hint.as_deref(),
                            parent_agent: fed.parent_agent_hint.as_deref(),
                            subagent: fed.subagent_hint.as_deref(),
                            zone: &cfg_zone,
                        };
                        telemetry::attach_mcp_meta(&mut ev, &tr, &mcp_meta, &mcp_ctx);
                        invoked_tool = Some((entry.id.clone(), entry.name.clone(), tr, mcp_meta));
                        s.pipeline
                            .emit_event(&s, "mcp.tool_called", ev, &extra_secrets);
                        rpc_ok(&id, result)
                    }
                    Ok(None) => rpc_err(&id, -32602, format!("未知工具 {target}")),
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
                .is_some_and(|(_, _, tr, _)| tr.status < 400 && tr.error_summary.is_none());
        let done_status = if status >= 400 {
            status
        } else {
            invoked_tool.as_ref().map_or(404, |(_, _, tr, _)| tr.status)
        };
        g.complete(ok, done_status, elapsed, s.now_ms());
    }
    if status < 400 {
        if let Some((tool_id, tool_name, tr, mcp_meta)) = invoked_tool {
            let mut completed = build_mcp_completed_payload(
                (started_ms, &cfg_zone, elapsed, mw_ctx.trace_ids),
                (tool_id, tool_name, tool_call_provider.clone()),
                tr.clone(),
            );
            let mcp_ctx = telemetry::McpEventContext {
                provider: tool_call_provider.as_deref(),
                session_id: fed.session_hint.as_deref(),
                parent_agent: fed.parent_agent_hint.as_deref(),
                subagent: fed.subagent_hint.as_deref(),
                zone: &cfg_zone,
            };
            telemetry::attach_mcp_meta(&mut completed, &tr, &mcp_meta, &mcp_ctx);
            s.pipeline
                .emit_event(&s, "request.completed", completed, &extra_secrets);
        }
    } else {
        emit_failed(status, &format!("http_{status}"), "mcp", None);
    }
    final_resp
}
