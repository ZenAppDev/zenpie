//! 网关变体 `router` 与 `mcp-hub` 总线链式调用导出。

use serde_json::Value;
#[cfg(target_arch = "wasm32")]
use serde_json::json;
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::{PluginError, result};

#[cfg(target_arch = "wasm32")]
use super::b64;
#[cfg(target_arch = "wasm32")]
use crate::str_of;
use crate::unsupported;
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::guest::host;

zenpie_plugin::export!("router", "select-candidates", select_candidates);
zenpie_plugin::export!("router", "on-outcome", on_outcome);
zenpie_plugin::export!("mcp-hub", "discover-catalog", forward);
zenpie_plugin::export!("mcp-hub", "load-tool-schema", unsupported);

fn on_outcome(_: Value) -> Option<Value> {
    None
}

#[cfg(target_arch = "wasm32")]
fn norm_router_proto(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai_chat" | "chat" => "openai_chat".into(),
        "responses" | "openai_responses" => "openai_responses".into(),
        "anthropic" | "claude" | "messages" => "anthropic".into(),
        "gemini" | "google" => "gemini".into(),
        "embeddings" | "embedding" | "openai_embeddings" => "embeddings".into(),
        "rerank" | "reranking" | "openai_rerank" | "cohere_rerank" => "rerank".into(),
        "systemone" | "system_one" | "decisions" | "decision" | "jev" => "systemone".into(),
        "images" | "image" => "images".into(),
        "videos" | "video" => "videos".into(),
        other => other.to_string(),
    }
}

#[cfg(target_arch = "wasm32")]
fn is_chat_proto(proto: &str) -> bool {
    matches!(
        proto,
        "openai_chat" | "openai_responses" | "anthropic" | "gemini"
    )
}

#[cfg(target_arch = "wasm32")]
fn candidate_protos(c: &Value, is_peer: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = c.get("protocols").and_then(Value::as_array) {
        for raw in arr.iter().filter_map(Value::as_str) {
            let norm = norm_router_proto(raw);
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    if let Some(raw) = c.get("protocol").and_then(Value::as_str) {
        let norm = norm_router_proto(raw);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    if out.is_empty() && !is_peer {
        out.push("openai_chat".into());
    }
    out
}

#[cfg(target_arch = "wasm32")]
fn resolve_fixture_route(
    cfg: &Value,
    routes: &[Value],
    model: &str,
    inbound: &str,
    exact_only: bool,
    default_only: bool,
) -> Option<Value> {
    let find = |name: &str| {
        routes
            .iter()
            .find(|r| r.get("name").and_then(Value::as_str) == Some(name))
            .cloned()
    };
    if default_only {
        if !is_chat_proto(inbound) {
            return None;
        }
        return cfg
            .get("default_route")
            .and_then(Value::as_str)
            .and_then(find);
    }
    if let Some(route) = find(model) {
        return Some(route);
    }
    if let Some(target) = cfg
        .get("aliases")
        .and_then(Value::as_object)
        .and_then(|m| m.get(model))
        .and_then(Value::as_str)
    {
        if let Some(mut route) = find(target) {
            route["name"] = json!(model);
            return Some(route);
        }
        if let Some((peer, remote)) = target.split_once('/')
            && !peer.is_empty()
            && !remote.is_empty()
        {
            return Some(json!({
                "name": model,
                "strategy": "failover",
                "candidates": [{"target": "peer", "peer_id": peer, "model": remote}],
            }));
        }
    }
    if !exact_only && is_chat_proto(inbound) {
        return cfg
            .get("default_route")
            .and_then(Value::as_str)
            .and_then(find);
    }
    None
}

/// `route-ctx.next = {slot, method, payload}` 时经总线转发；设置 `router_mode = "decision_fixture"`
/// 时支撑切片 1 宿主契约 E2E；若 settings 配置了显式 `candidates` 则直接返回候选；
/// 若 settings 配置了 `routes`（含宿主由 `cfg.router` 合成的路由表）则执行两档（同协议优先 + 可转换异协议次选）
/// 选路与 `list-models`；否则返回默认候选。
#[cfg(target_arch = "wasm32")]
fn select_candidates(args: Value) -> Option<Value> {
    let ctx = &args["route-ctx"];
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    if cfg.get("router_mode").and_then(Value::as_str) == Some("decision_fixture") {
        return result(decision_fixture_route(&cfg, ctx));
    }
    if let Some(cands) = cfg.get("candidates").filter(|v| v.is_array()) {
        return result(Ok(cands.clone()));
    }
    if let Some(routes) = cfg.get("routes").and_then(Value::as_array) {
        if str_of(ctx, "op") == "list-models" {
            let mut items = Vec::new();
            for r in routes {
                let Some(name) = r.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let mut protos: Vec<String> = Vec::new();
                for c in r
                    .get("candidates")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let is_peer = str_of(c, "target") == "peer";
                    for p in candidate_protos(c, is_peer) {
                        if !protos.contains(&p) {
                            protos.push(p);
                        }
                    }
                }
                let mut item = json!({"id": name, "protocols": protos});
                if r.get("allow_protocol_translation").and_then(Value::as_bool) == Some(false) {
                    item["allow_protocol_translation"] = Value::Bool(false);
                }
                items.push(item);
            }
            return result(Ok(Value::Array(items)));
        }
        let model = str_of(ctx, "model");
        let inbound = norm_router_proto(
            ctx.get("canonical_protocol")
                .and_then(Value::as_str)
                .or_else(|| ctx.get("protocol").and_then(Value::as_str))
                .unwrap_or("openai_chat"),
        );
        let exact_only = ctx
            .get("exact_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let default_only = ctx
            .get("default_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let translatable: Vec<String> = ctx
            .get("translatable_protocols")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(norm_router_proto)
                    .collect()
            })
            .unwrap_or_default();
        let Some(route) =
            resolve_fixture_route(&cfg, routes, model, &inbound, exact_only, default_only)
        else {
            return result(Ok(json!([])));
        };
        let route_allow_tx = route
            .get("allow_protocol_translation")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let route_allow_cz = route
            .get("allow_cross_zone_fallback")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut tier1 = Vec::new();
        let mut tier2 = Vec::new();
        for c in route
            .get("candidates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let is_peer = str_of(c, "target") == "peer";
            let protos = candidate_protos(c, is_peer);
            let cand_allow_tx = c
                .get("allow_protocol_translation")
                .and_then(Value::as_bool)
                .unwrap_or(route_allow_tx);
            let mut emitted = c.clone();
            if is_peer && emitted.get("allow_cross_zone_fallback").is_none() {
                emitted["allow_cross_zone_fallback"] = Value::Bool(route_allow_cz);
            }
            if !cand_allow_tx {
                emitted["allow_protocol_translation"] = Value::Bool(false);
            }
            if is_peer && protos.is_empty() {
                tier1.push(emitted);
                continue;
            }
            if protos.iter().any(|p| p == &inbound) {
                emitted["protocol"] = Value::String(inbound.clone());
                tier1.push(emitted);
            } else if cand_allow_tx
                && let Some(tx_proto) = protos.iter().find(|p| translatable.iter().any(|t| t == *p))
            {
                emitted["protocol"] = Value::String(tx_proto.clone());
                tier2.push(emitted);
            }
        }
        tier1.extend(tier2);
        return result(Ok(Value::Array(tier1)));
    }
    forward(json!({"ctx": ctx}))
}

#[cfg(target_arch = "wasm32")]
fn read_mem_u64(key: &str) -> u64 {
    host::storage_read(key)
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(target_arch = "wasm32")]
fn decision_fixture_route(cfg: &Value, ctx: &Value) -> Result<Value, PluginError> {
    let op = str_of(ctx, "op");
    let now_ms = ctx.get("now_ms").and_then(Value::as_u64).unwrap_or(0);
    if op == "status" {
        let digest_calls = read_mem_u64("mem.fixture_digest_calls");
        let last_now = read_mem_u64("mem.fixture_last_now_ms");
        return Ok(json!({
            "groups": [{
                "name": "two-step-decision",
                "sample_count": digest_calls,
                "p50_ms": if digest_calls > 0 { Value::from(last_now) } else { Value::Null },
                "p90_ms": Value::Null,
                "effective_timeout_ms": 800,
                "breaker_state": "closed",
                "cooldown_remaining_ms": 0
            }],
            "affinity": {
                "entries": digest_calls,
                "capacity": 10000,
                "hits": 0,
                "created": digest_calls,
                "broken": 0,
                "hit_rate": 0.0
            }
        }));
    }
    if op == "list-models" {
        return Ok(json!([
            {"id": "static-route"},
            {"id": "single-decision"},
            {"id": "two-step-decision"},
            {"id": "ungranted-decision"}
        ]));
    }
    let _ = host::storage_write("mem.fixture_last_now_ms", now_ms.to_string().as_bytes());
    let provider_plugin = str_of(cfg, "provider_plugin");
    let cand_a = json!({
        "id": "cand-a",
        "target": "provider",
        "plugin": provider_plugin,
        "provider": "passthrough",
        "model": "upstream-a"
    });
    let cand_b = json!({
        "id": "cand-b",
        "target": "provider",
        "plugin": provider_plugin,
        "provider": "passthrough",
        "model": "upstream-b"
    });
    match str_of(ctx, "model") {
        "static-route" => Ok(json!([cand_a])),
        "single-decision" => Ok(json!({
            "candidates": [cand_a],
            "decision": {
                "status": "single_candidate",
                "affinity": "created",
                "chosen_candidate": "cand-a",
                "latency_ms": 0
            }
        })),
        "two-step-decision" | "ungranted-decision" => {
            if ctx.get("prompt_digest").is_none_or(Value::is_null) {
                return Ok(json!({"need_prompt_digest": true}));
            }
            let next_count = read_mem_u64("mem.fixture_digest_calls") + 1;
            let _ = host::storage_write(
                "mem.fixture_digest_calls",
                next_count.to_string().as_bytes(),
            );
            let url = if str_of(ctx, "model") == "ungranted-decision" {
                str_of(cfg, "ungranted_decision_url")
            } else {
                str_of(cfg, "decision_url")
            };
            let body = serde_json::to_vec(&json!({
                "session_key": ctx["session_key"],
                "first_user_hash": ctx["first_user_hash"],
                "has_images": ctx["has_images"],
                "is_compact": ctx["is_compact"],
                "prompt_digest": ctx["prompt_digest"],
            }))
            .unwrap_or_default();
            let req = json!({
                "method": "POST",
                "url": url,
                "headers": [{"name": "content-type", "value": b64("application/json")}],
                "body": host::body_from_bytes(&body),
                "timeout-ms": 800,
            });
            match host::http_send(&req) {
                Ok(resp) => {
                    let bh = resp["body"].as_u64().unwrap_or(0) as u32;
                    let _ = host::body_read_all(bh);
                    let elapsed = resp.get("elapsed-ms").and_then(Value::as_u64).unwrap_or(0);
                    Ok(json!({
                        "candidates": [cand_b, cand_a],
                        "decision": {
                            "status": "selected",
                            "affinity": "created",
                            "chosen_candidate": "cand-b",
                            "confidence": 0.91,
                            "effective_timeout_ms": 800,
                            "latency_ms": elapsed
                        }
                    }))
                }
                Err(e) => {
                    let reason = if e.code == "capability-denied" {
                        "host_not_granted"
                    } else {
                        "http_error"
                    };
                    Ok(json!({
                        "candidates": [cand_a, cand_b],
                        "decision": {
                            "status": "fallback",
                            "affinity": "created",
                            "chosen_candidate": "cand-a",
                            "effective_timeout_ms": 800,
                            "latency_ms": 0,
                            "fallback_reason": reason
                        }
                    }))
                }
            }
        }
        _ => Ok(json!([])),
    }
}

#[cfg(target_arch = "wasm32")]
fn forward(args: Value) -> Option<Value> {
    let next = &args["ctx"]["next"];
    if next.is_null() {
        return result(Ok(json!(["default"])));
    }
    result(host::bus_invoke(
        str_of(next, "slot"),
        str_of(next, "method"),
        &next["payload"],
    ))
}

#[cfg(not(target_arch = "wasm32"))]
fn select_candidates(_: Value) -> Option<Value> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn forward(_: Value) -> Option<Value> {
    None
}
