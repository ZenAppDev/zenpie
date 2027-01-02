use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use zenpie_api::{InFlightRequest, PeerHealth, PipelineSurface, RequestPhase, federation_headers};
use zenpie_decl::LoadMode;
use zenpie_host::Slot;
use zenpie_host::bus::PluginError;
use zenpie_x::json::{Value, json};

mod oauth_retry;
mod origin;
mod peer_services;
mod progressive;
mod telemetry;

pub(crate) use self::oauth_retry::McpCatalogCache;
use oauth_retry::{
    catalog_scoped, invoke_mcp_bus_with_oauth_retry, local_mcp_catalog_scoped,
    resolve_tool_entry_for_call, server_id_from_tool_id,
};
use origin::ToolOrigin;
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
use crate::gateway::media::rewrite_tool_media_result;
use crate::gateway::pipeline::{
    MiddlewareContext, OnRequestOutcome, PipelineRequest, PipelineResponse, fail_closed_response,
    scope_violation_response,
};
use crate::gateway::state::PeerLocality;
use crate::gateway::tools_reflect::{
    available_media_models_for_caller, invoke_tools_plugin, request_base_url,
};
use crate::gateway::trace::TraceBuilder;
use crate::gateway::{Json, Shared};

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
    // 没有 MCP 插件时，反射目录回退到全部工具。该路径未经工具分配。
    pub(super) via_mcp: bool,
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

fn text_result(v: &Value, is_error: bool) -> Value {
    let text = v.as_str().map_or_else(|| v.to_string(), str::to_string);
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn tool_err(e: &PluginError) -> String {
    format!("[{}] {}", e.code.as_wit(), e.message)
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
    schema.as_object().is_some_and(|obj| {
        obj.get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| !p.is_empty())
            || ["anyOf", "oneOf", "allOf", "$defs", "definitions"]
                .iter()
                .any(|k| obj.contains_key(*k))
    })
}

async fn resolve_tool_schemas(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    entries: &[&CatalogEntry],
) -> Vec<Value> {
    let needs_models = entries
        .iter()
        .any(|e| e.plugin_tool.is_some() && !e.schema.as_ref().is_some_and(has_populated_schema));
    let media_models = needs_models.then(|| available_media_models_for_caller(s, Some(caller)));
    futures_util::future::join_all(
        entries
            .iter()
            .map(|e| tool_schema(s, caller, agent, e, media_models.as_deref())),
    )
    .await
}

fn plugin_tool_ctx(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    precomputed: Option<&[Value]>,
    base_url: Option<&str>,
) -> Value {
    let owned;
    let models = match precomputed {
        Some(m) => m,
        None => {
            owned = available_media_models_for_caller(s, Some(caller));
            &owned
        }
    };
    let mut ctx = json!({
        "agent": agent,
        "caller_key_id": caller.key_id,
        "available_media_models": models,
        "now_unix_secs": zenpie_x::now_unix_secs(),
    });
    if let Some(u) = base_url {
        ctx["base_url"] = json!(u);
    }
    ctx
}

async fn tool_schema(
    s: &Shared,
    caller: &Caller,
    agent: Option<&str>,
    entry: &CatalogEntry,
    precomputed: Option<&[Value]>,
) -> Value {
    if let Some(schema) = &entry.schema
        && has_populated_schema(schema)
    {
        return schema.clone();
    }
    if let Some((plugin_id, tool_name)) = &entry.plugin_tool {
        let payload = json!({
            "ctx": plugin_tool_ctx(s, caller, agent, precomputed, None),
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

fn normalize_tool_result(v: Value) -> Value {
    if v.get("content").is_some_and(Value::is_array) {
        v
    } else {
        text_result(&v, false)
    }
}

async fn call_tool(
    s: &Shared,
    caller: &Caller,
    origin: &ToolOrigin,
    fed: &FederationContext,
    agent: Option<&str>,
    entry: &CatalogEntry,
    args: Value,
) -> (Value, Option<ToolTelemetry>) {
    match call_tool_inner(s, caller, origin, fed, agent, entry, args).await {
        Ok(pair) => pair,
        Err(msg) => (text_result(&json!(msg), true), None),
    }
}

async fn call_tool_inner(
    s: &Shared,
    caller: &Caller,
    origin: &ToolOrigin,
    fed: &FederationContext,
    agent: Option<&str>,
    entry: &CatalogEntry,
    args: Value,
) -> Result<(Value, Option<ToolTelemetry>), String> {
    if let Some((plugin_id, tool_name)) = &entry.plugin_tool {
        let mut ctx = plugin_tool_ctx(s, caller, agent, None, Some(&origin.base_url));
        // agent 允许由请求提示补全，local_mcp_agent 只认鉴权结果。显式 null 与旧网关缺字段区分。
        ctx["local_mcp_agent"] = if origin.direct_local && entry.via_mcp {
            json!(caller.agent)
        } else {
            Value::Null
        };
        let payload = json!({
            "ctx": ctx,
            "tool": tool_name,
            "name": tool_name,
            "arguments": args.clone(),
            "args": args,
        });
        let mut res = normalize_tool_result(
            invoke_tools_plugin(s, plugin_id, "call-tool", payload)
                .await
                .map_err(|e| tool_err(&e))?,
        );
        let telemetry = extract_and_strip_tool_telemetry(&mut res);
        rewrite_tool_media_result(s, &caller.key_id, &origin.base_url, &mut res).await;
        return Ok((res, telemetry));
    }

    if let Some((peer_id, remote_name)) = &entry.peer {
        let (rec, secret) = s
            .peer_record_and_key(peer_id)
            .map_err(|_| format!("[peer_unreachable] 远程服务器 {peer_id} 不存在"))?;
        if !rec.enabled || s.peers.runtime(peer_id).health == PeerHealth::Unreachable {
            return Err(format!(
                "[peer_unreachable] 远程服务器 {peer_id} 当前不可达"
            ));
        }
        let net_snap = s.network.load();
        let client = s
            .peers
            .get_or_build_client(&net_snap, &s.config().net, &rec)
            .map_err(|e| format!("[internal] {e}"))?;
        let via = if fed.via.is_empty() {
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
            .header(federation_headers::VIA, via)
            .header(federation_headers::HOPS_REMAINING, "0")
            .header(federation_headers::REQUEST_ID, &fed.request_id)
            .timeout(CONTROL_BUDGET);
        if let Some(ag) = agent {
            req = req.header(federation_headers::AGENT, ag);
        }
        let resp = req
            .body(zenpie_x::json::to_vec(&rpc_body).unwrap_or_default())
            .send()
            .await
            .map_err(|e| {
                s.peers
                    .record_outcome(peer_id, PeerHealth::Unreachable, None, Some(e.to_string()));
                format!("[peer_unreachable] {e}")
            })?;
        if !resp.status().is_success() {
            return Err(format!(
                "[peer_error] 对端返回 HTTP {}",
                resp.status().as_u16()
            ));
        }
        const MAX_PEER_MCP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
        let body = zenpie_x::http::read_bounded_bytes(resp, MAX_PEER_MCP_RESPONSE_BYTES)
            .await
            .map_err(|e| format!("[peer_error] 读取对端响应失败：{e}"))?;
        let v: Value = zenpie_x::json::from_slice(&body).unwrap_or(Value::Null);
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
        return Ok((out, None));
    }

    if s.bus.active(Slot::Mcp).is_some() {
        let payload = zenpie_x::json::to_vec(&json!({
            "ctx": {"agent": agent, "now_unix_secs": zenpie_x::now_unix_secs()},
            "tool-id": entry.id,
            "args": args,
        }))
        .unwrap_or_default();
        let bytes = invoke_mcp_bus_with_oauth_retry(
            s,
            "call-tool",
            &payload,
            server_id_from_tool_id(&entry.id),
        )
        .await
        .map_err(|e| tool_err(&e))?;
        let v: Value = zenpie_x::json::from_slice(&bytes).unwrap_or(Value::Null);
        return Ok((normalize_tool_result(v), None));
    }
    Err("[capability_denied] MCP 插件未激活".into())
}

fn mcp_trace(
    s: &Shared,
    caller: &Caller,
    fed: &FederationContext,
    agent: Option<&str>,
    entry: &CatalogEntry,
    result: &Value,
    meta: (Option<&ToolTelemetry>, Instant),
) -> zenpie_api::RequestTrace {
    let (telemetry, t0) = meta;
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
    tb.trace.model = Some(entry.name.clone());
    let status =
        apply_tool_telemetry_to_trace(&mut tb, entry, telemetry, is_error, detail, tool_ms);
    let mut finished = tb.finish(status, None);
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
    let inner = parse_obj(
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
    (target, inner)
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

fn extract_mcp_called_tool_name(method: &str, params: &Value) -> Option<String> {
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

fn build_mcp_completed_payload(
    started_ms: u64,
    zone: &str,
    elapsed: u64,
    middleware_trace: Vec<String>,
    tool: (String, String),
    provider: Option<String>,
    tr: zenpie_api::RequestTrace,
) -> Value {
    let (tool_id, tool_name) = tool;
    let model = tr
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
        "model": model,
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
    peer: PeerLocality,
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
    let origin = ToolOrigin {
        base_url: request_base_url(&s, &headers),
        direct_local: origin::direct_local(peer, &headers),
    };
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
                let final_resp = attach_pipeline_request_id(
                    s.pipeline.run_on_response(resp, &ctx, passed).await,
                    &fed.request_id,
                );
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
                        "status": final_resp.status.as_u16(),
                        "latency_ms": ms_since(req_t0),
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
            emit_failed(400, "invalid_request", "mcp", None);
            let resp = error(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "MCP 请求体必须是合法 JSON",
            );
            if passed_mws.is_empty() {
                return attach_request_id(resp, &fed.request_id);
            }
            let p_resp = PipelineResponse::from_axum(resp).await;
            let after = s
                .pipeline
                .run_on_response(p_resp, &mw_ctx, passed_mws)
                .await;
            return attach_pipeline_request_id(after, &fed.request_id).into_axum();
        }
    };
    let mut invoked_tool: Option<(
        String,
        String,
        zenpie_api::RequestTrace,
        telemetry::McpEventMeta,
    )> = None;
    let mut tool_call_provider: Option<String> = None;
    macro_rules! mcp_ctx_for {
        ($provider:expr) => {
            telemetry::McpEventContext {
                provider: $provider,
                session_id: fed.session_hint.as_deref(),
                parent_agent: fed.parent_agent_hint.as_deref(),
                subagent: fed.subagent_hint.as_deref(),
                zone: &cfg_zone,
            }
        };
    }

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
            input_tokens_est: None,
            output_tokens_est: None,
            input_tokens: None,
            cache_read_tokens: None,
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
                let (mut static_e, mut dynamic_e) = (Vec::new(), Vec::new());
                for e in entries.iter() {
                    if e.load_mode == LoadMode::Dynamic {
                        dynamic_e.push(e);
                    } else {
                        static_e.push(e);
                    }
                }
                let schemas = resolve_tool_schemas(&s, &caller, agent, &static_e).await;
                let mut tools: Vec<Value> = static_e
                    .into_iter()
                    .zip(schemas)
                    .map(|(e, sc)| tool_json(e, sc))
                    .collect();
                if !dynamic_e.is_empty() {
                    tools.extend(progressive_meta_tools(&s, &dynamic_e).await);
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
                        let q = args["query"].as_str().unwrap_or_default();
                        let dynamic_entries: Vec<&CatalogEntry> = raw_entries
                            .iter()
                            .filter(|e| !e.placeholder && e.load_mode == LoadMode::Dynamic)
                            .collect();
                        let plan = progressive_find(&s, q, &dynamic_entries).await;
                        let schemas = resolve_tool_schemas(&s, &caller, agent, &plan.hits).await;
                        let hits: Vec<Value> = plan
                            .hits
                            .into_iter()
                            .zip(schemas)
                            .map(|(e, sc)| tool_json(e, sc))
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
                        let browser_action = entry
                            .plugin_tool
                            .as_ref()
                            .filter(|(plugin, tool)| plugin == "tools-browser" && tool == "browser")
                            .and_then(|_| super::telemetry::browser_action(&args))
                            .map(str::to_owned);
                        let browser_label = browser_action
                            .as_ref()
                            .map(|action| format!("browser.{action}"));
                        let capture =
                            crate::gateway::pipeline::usage_plugin::context_capture_flags(&s)
                                .await
                                .1;
                        let mut sections = capture.then(|| {
                            json!([super::telemetry::mcp_section(
                                "arguments",
                                &entry.name,
                                &args
                            )])
                        });
                        let argument_tokens_est = browser_action.as_ref().map(|_| {
                            let bytes = sections
                                .as_ref()
                                .and_then(|v| v[0]["pieces"][0]["size"].as_u64())
                                .unwrap_or_else(|| args.to_string().len() as u64);
                            bytes.div_ceil(4)
                        });
                        let t0 = Instant::now();
                        if let Some(ref g) = guard {
                            if sections.is_some() || argument_tokens_est.is_some() {
                                let estimate =
                                    argument_tokens_est.map(|tokens| json!({"tokens":tokens}));
                                g.publisher().inspect(
                                    &s,
                                    &extra_secrets,
                                    estimate.as_ref(),
                                    sections.as_ref(),
                                );
                            }
                            g.set_target(None, Some(&entry.name), s.now_ms());
                            g.update_phase(crate::gateway::trace::PhaseUpdate {
                                phase: RequestPhase::ToolCalling,
                                active_tool: Some(browser_label.as_deref().unwrap_or(&entry.name)),
                                ttft_ms: None,
                                output_tokens_est: None,
                                input_tokens: None,
                                cache_read_tokens: None,
                                now_ms: s.now_ms(),
                            });
                        }
                        let (result, telemetry) =
                            call_tool(&s, &caller, &origin, &fed, agent, &entry, args).await;
                        let tool_ms = ms_since(t0);
                        let ok = !result
                            .get("isError")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let mut tr = mcp_trace(
                            &s,
                            &caller,
                            &fed,
                            agent,
                            &entry,
                            &result,
                            (telemetry.as_ref(), t0),
                        );
                        // Keep usage grouped under the original tool name across all actions.
                        if let (Some(action), Some(estimate)) =
                            (browser_action, argument_tokens_est)
                            && let Some(hop) = tr
                                .hops
                                .iter_mut()
                                .find(|h| h.plugin.as_deref() == Some("tools-browser"))
                        {
                            hop.browser_call =
                                Some(super::telemetry::browser_usage(action, estimate, &result));
                        }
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
                        let permit = guard.as_ref().map(|g| &g.preview);
                        if let Some(Value::Array(mut pieces)) = sections.take()
                            && permit.is_some_and(|p| p.active())
                        {
                            let mut output =
                                super::telemetry::mcp_section("results", &entry.name, &result);
                            if browser_label.is_some()
                                && output["pieces"].as_array().is_some_and(|pieces| {
                                    pieces.iter().any(|p| p["role"] == "image")
                                })
                                && crate::gateway::pipeline::usage_plugin::context_capture_flags(&s)
                                    .await
                                    .1
                                && permit.is_some_and(|p| p.active())
                            {
                                s.browser_images
                                    .attach(&fed.request_id, &result, &mut output);
                            }
                            pieces.push(output);
                            ev["preview_sections"] = Value::Array(pieces);
                        }
                        if let Some(tel) = telemetry.as_ref() {
                            let actual = tel.resolved_actual_model();
                            if let Some(pid) = &tel.provider_id {
                                ev["provider"] = json!(pid);
                                tool_call_provider = Some(pid.clone());
                                if let Some(ref g) = guard {
                                    g.set_target(Some(pid), actual.as_deref(), s.now_ms());
                                }
                            }
                            for (k, v) in [
                                ("actual_model", actual),
                                ("protocol", tel.protocol.clone()),
                                ("web_search_mode", tel.web_search_mode.clone()),
                                ("detail", tel.detail.clone()),
                            ] {
                                if let Some(val) = v {
                                    ev[k] = json!(val);
                                }
                            }
                            if let Some(c) = tel.web_search_requests {
                                ev["web_search_requests"] = json!(c);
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
                        telemetry::attach_mcp_meta(
                            &mut ev,
                            &tr,
                            &mcp_meta,
                            &mcp_ctx_for!(tool_call_provider.as_deref()),
                        );
                        invoked_tool = Some((entry.id.clone(), entry.name.clone(), tr, mcp_meta));
                        s.pipeline.emit_with_preview(
                            &s,
                            "mcp.tool_called",
                            ev,
                            &extra_secrets,
                            permit,
                        );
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
                started_ms,
                &cfg_zone,
                elapsed,
                mw_ctx.trace_ids,
                (tool_id, tool_name),
                tool_call_provider.clone(),
                tr.clone(),
            );
            telemetry::attach_mcp_meta(
                &mut completed,
                &tr,
                &mcp_meta,
                &mcp_ctx_for!(tool_call_provider.as_deref()),
            );
            s.pipeline
                .emit_event(&s, "request.completed", completed, &extra_secrets);
        }
    } else {
        emit_failed(status, &format!("http_{status}"), "mcp", None);
    }
    final_resp
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue};
    use zenpie_api::federation_headers;
    use zenpie_host::Slot;
    use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};
    use zenpie_x::json::{Value, json};

    use super::mcp;
    use crate::gateway::admin::{ApiKeySpec, create_api_key};
    use crate::gateway::state::PeerLocality;
    use crate::gateway::state::test_support::new_test_gateway;

    struct RecordingToolsPlugin {
        seen_ctxs: Arc<Mutex<Vec<Value>>>,
    }

    impl SlotHandler for RecordingToolsPlugin {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let method = method.to_string();
            let payload = payload.to_vec();
            let seen = Arc::clone(&self.seen_ctxs);
            Box::pin(async move {
                match method.as_str() {
                    "ui-decl#invoke-action" => Ok(zenpie_x::json::to_vec(&json!({
                        "capability": "usage-recorder",
                        "capture_prompt_preview": true
                    }))
                    .unwrap_or_default()),
                    "discover-tools" => Ok(zenpie_x::json::to_vec(&json!([
                        {
                            "name": "list_sessions",
                            "description": "test session list tool",
                            "input_schema": {"type": "object", "properties": {}}
                        }
                    ]))
                    .unwrap_or_default()),
                    "call-tool" => {
                        let req: Value =
                            zenpie_x::json::from_slice(&payload).unwrap_or(Value::Null);
                        seen.lock()
                            .expect("lock recorded ctx")
                            .push(req.get("ctx").cloned().unwrap_or(Value::Null));
                        Ok(zenpie_x::json::to_vec(&json!({
                            "content": [{"type": "text", "text": "ok"}],
                            "isError": false
                        }))
                        .unwrap_or_default())
                    }
                    other => panic!("unexpected tools method {other}"),
                }
            })
        }
    }

    struct PassThroughMcpHub;

    impl SlotHandler for PassThroughMcpHub {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let method = method.to_string();
            let payload = payload.to_vec();
            Box::pin(async move {
                match method.as_str() {
                    "discover-catalog" => {
                        let req: Value =
                            zenpie_x::json::from_slice(&payload).unwrap_or(Value::Null);
                        let items: Vec<Value> = req["ctx"]["plugin_tools"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|t| {
                                json!({
                                    "id": t["tool_id"],
                                    "name": t["name"],
                                    "description": t["description"],
                                    "load_mode": "static",
                                    "plugin_tool": {
                                        "plugin_id": t["plugin_id"],
                                        "tool": t["name"],
                                    }
                                })
                            })
                            .collect();
                        Ok(zenpie_x::json::to_vec(&json!({ "items": items })).unwrap_or_default())
                    }
                    other => panic!("unexpected mcp-hub method {other}"),
                }
            })
        }
    }

    async fn call_list_sessions(
        s: &Arc<crate::gateway::Shared>,
        peer: PeerLocality,
        api_key: &str,
        extra_headers: &[(&'static str, &'static str)],
        seen: &Arc<Mutex<Vec<Value>>>,
    ) -> Value {
        seen.lock().expect("clear recorded ctx").clear();
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {api_key}")).expect("auth header"),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert("user-agent", HeaderValue::from_static("node"));
        headers.insert("sec-fetch-mode", HeaderValue::from_static("cors"));
        for &(k, v) in extra_headers {
            headers.insert(k, HeaderValue::from_static(v));
        }
        let body = Bytes::from(
            zenpie_x::json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": "list_sessions", "arguments": {}}
            }))
            .expect("serialize rpc"),
        );
        let resp = mcp(State(Arc::clone(s)), peer, headers, body).await;
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let recorded = seen.lock().expect("read recorded ctx");
        assert_eq!(recorded.len(), 1, "expected exactly one tools call");
        recorded[0].clone()
    }

    #[tokio::test]
    async fn direct_mcp_preview_is_only_delivered_to_the_usage_recorder() {
        let gw = new_test_gateway("mcp-preview", false);
        let s = &gw.shared;
        let seen = Arc::new(Mutex::new(Vec::new()));
        for (slot, id) in [
            (Slot::Tools, "tools-sessions"),
            (Slot::Observer, "recorder"),
        ] {
            s.bus
                .activate_multi(
                    slot,
                    id,
                    Arc::new(RecordingToolsPlugin {
                        seen_ctxs: Arc::clone(&seen),
                    }),
                )
                .expect("register fixture");
        }
        let mut usage = s.pipeline.listen_for_test("recorder", "mcp.tool_called");
        let mut other = s.pipeline.listen_for_test("other", "mcp.tool_called");
        let key = create_api_key(
            s,
            ApiKeySpec {
                label: "preview".into(),
                agent: None,
                models: Vec::new(),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
            },
        )
        .expect("test key");
        call_list_sessions(s, PeerLocality::LOOPBACK, &key.secret, &[], &seen).await;
        let payload = usage();
        let sections = &payload["preview_sections"];
        assert_eq!(sections[0]["item_name"], "list_sessions");
        assert_eq!(sections[0]["pieces"][0]["text"], "{}");
        assert_eq!(sections[1]["pieces"][0]["text"], "ok");
        assert!(other()["preview_sections"].is_null());
        assert!(payload["input_tokens"].is_null());
        assert!(payload["output_tokens"].is_null());

        // Revocation must also cover a completion waiting in the observer queue.
        call_list_sessions(s, PeerLocality::LOOPBACK, &key.secret, &[], &seen).await;
        s.clear_previews();
        let queued = usage();
        assert!(queued["preview_sections"].is_null());
        assert_eq!(queued["tool"], "list_sessions");
    }

    #[tokio::test]
    async fn local_mcp_agent_requires_direct_local_mcp_assignment_and_bound_caller() {
        let gw = new_test_gateway("mcp-local-agent-ctx", false);
        let seen = Arc::new(Mutex::new(Vec::new()));
        gw.shared
            .bus
            .activate_multi(
                Slot::Tools,
                "tools-sessions",
                Arc::new(RecordingToolsPlugin {
                    seen_ctxs: Arc::clone(&seen),
                }),
            )
            .expect("register tools-sessions");

        let bound = create_api_key(
            &gw.shared,
            ApiKeySpec {
                label: "bound-codex".into(),
                agent: Some("agent-codex".into()),
                models: Vec::new(),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
            },
        )
        .expect("create bound key");
        let unbound = create_api_key(
            &gw.shared,
            ApiKeySpec {
                label: "unbound".into(),
                agent: None,
                models: Vec::new(),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
            },
        )
        .expect("create unbound key");

        // 1. 无 MCP 插件（via_mcp == false 反射回退路径）：必须显式传 null。
        let ctx_no_mcp = call_list_sessions(
            &gw.shared,
            PeerLocality::LOOPBACK,
            &bound.secret,
            &[],
            &seen,
        )
        .await;
        assert_eq!(ctx_no_mcp.get("local_mcp_agent"), Some(&Value::Null));
        assert_eq!(ctx_no_mcp["agent"], json!("agent-codex"));

        // 激活 MCP 插件后，工具目录经过 MCP 分配（via_mcp == true）。
        gw.shared
            .bus
            .activate(Slot::Mcp, "mcp-hub", Arc::new(PassThroughMcpHub))
            .expect("register mcp-hub");
        gw.shared.invalidate_mcp_catalog_cache();

        // 2. 本机直连 + MCP 分配 + 绑定 Agent 密钥：正确透传 local_mcp_agent。
        let ctx_ok = call_list_sessions(
            &gw.shared,
            PeerLocality::LOOPBACK,
            &bound.secret,
            &[],
            &seen,
        )
        .await;
        assert_eq!(ctx_ok.get("local_mcp_agent"), Some(&json!("agent-codex")));
        assert_eq!(ctx_ok["agent"], json!("agent-codex"));

        // 3. 未绑定密钥即使带 X-Zenpie-Agent 请求头，也不能伪造 local_mcp_agent。
        let ctx_spoof = call_list_sessions(
            &gw.shared,
            PeerLocality::LOOPBACK,
            &unbound.secret,
            &[(federation_headers::AGENT, "agent-codex")],
            &seen,
        )
        .await;
        assert_eq!(ctx_spoof["agent"], json!("agent-codex"));
        assert_eq!(ctx_spoof.get("local_mcp_agent"), Some(&Value::Null));

        // 4. 远端连接（PeerLocality::REMOTE）：必须显式传 null。
        let ctx_remote =
            call_list_sessions(&gw.shared, PeerLocality::REMOTE, &bound.secret, &[], &seen).await;
        assert_eq!(ctx_remote.get("local_mcp_agent"), Some(&Value::Null));

        // 5. 回环地址但带转发头或浏览器请求头：必须显式传 null。
        for header in [
            ("x-forwarded-for", "198.51.100.1"),
            ("origin", "https://web.example"),
            ("user-agent", "Mozilla/5.0"),
            (federation_headers::VIA, "peer-other"),
        ] {
            let ctx_blocked = call_list_sessions(
                &gw.shared,
                PeerLocality::LOOPBACK,
                &bound.secret,
                &[header],
                &seen,
            )
            .await;
            assert_eq!(
                ctx_blocked.get("local_mcp_agent"),
                Some(&Value::Null),
                "header {header:?} must clear local_mcp_agent"
            );
        }
    }
}
