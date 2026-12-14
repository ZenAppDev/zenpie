//! 网关变体夹具（ABI `1.0`）：observer、mcp-hub.call-tool 与 middleware，并挂载 provider 与 router 子模块。

use serde_json::Value;
#[cfg(target_arch = "wasm32")]
use serde_json::json;
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::PluginError;
use zenpie_plugin::result;

#[cfg(target_arch = "wasm32")]
use crate::{b64_encode, str_of};
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::guest::host;

mod provider;
mod router;

zenpie_plugin::abi_section!(
    "provider-plugin",
    "router-plugin",
    "mcp-hub-plugin",
    "middleware-plugin",
    "observer-plugin",
    "tools-plugin"
);

#[cfg(target_arch = "wasm32")]
pub(super) fn b64(s: &str) -> String {
    b64_encode(s.as_bytes())
}

/// 最小 Base64 解码（避免为夹具引入额外依赖）。
#[cfg(target_arch = "wasm32")]
fn b64_decode(s: &str) -> Vec<u8> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in s.bytes() {
        if b == b'=' {
            break;
        }
        let Some(v) = val(b) else {
            continue;
        };
        buf = (buf << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    out
}

#[cfg(target_arch = "wasm32")]
pub(super) fn header_str(headers: &Value, name: &str) -> Option<String> {
    let arr = headers.as_array()?;
    for h in arr {
        if str_of(h, "name").eq_ignore_ascii_case(name) {
            let raw = b64_decode(str_of(h, "value"));
            return Some(String::from_utf8_lossy(&raw).into_owned());
        }
    }
    None
}

#[cfg(target_arch = "wasm32")]
pub(super) fn upsert_header(headers: &mut Vec<Value>, name: &str, value: &str) {
    headers.retain(|h| !str_of(h, "name").eq_ignore_ascii_case(name));
    headers.push(json!({"name": name, "value": b64(value)}));
}

// ------------------------------------------------------------ observer：行为开关 + 管线标准事件

zenpie_plugin::export!("observer", "on-event", on_event);
zenpie_plugin::export!("observer", "flush", flush);

#[cfg(target_arch = "wasm32")]
fn flush(_: Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    if str_of(&cfg, "mode") == "ledger" {
        let count = host::storage_read("flush_count")
            .ok()
            .flatten()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
            + 1;
        let _ = host::storage_write("flush_count", count.to_string().as_bytes());
        let events_len = host::storage_read("events.ndjson")
            .ok()
            .flatten()
            .map(|b| String::from_utf8_lossy(&b).lines().count())
            .unwrap_or(0);
        let summary = json!({"flush_count": count, "events": events_len});
        let _ = host::storage_write("flush.json", summary.to_string().as_bytes());
    }
    result(Ok(Value::Null))
}

#[cfg(not(target_arch = "wasm32"))]
fn flush(_: Value) -> Option<Value> {
    result(Ok(Value::Null))
}

#[cfg(target_arch = "wasm32")]
fn handle_standard_observer_event(event_type: &str, payload: &Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    match str_of(&cfg, "mode") {
        "ledger" => {
            let mut existing = host::storage_read("events.ndjson")
                .ok()
                .flatten()
                .unwrap_or_default();
            let line = json!({"event_type": event_type, "payload": payload}).to_string();
            existing.extend_from_slice(line.as_bytes());
            existing.push(b'\n');
            result(host::storage_write("events.ndjson", &existing).map(|()| Value::Null))
        }
        "usage_recorder" => {
            if !matches!(
                event_type,
                "request.completed" | "request.failed" | "mcp.tool_called"
            ) {
                return result(Ok(Value::Null));
            }
            let mut list: Vec<Value> = host::storage_read("usage_traces.json")
                .ok()
                .flatten()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            let usage = payload.get("usage").unwrap_or(&Value::Null);
            let surface = str_of(payload, "surface");
            let kind = if event_type == "mcp.tool_called" || surface == "mcp" {
                "mcp"
            } else {
                "inference"
            };
            let req_id = payload
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let rec = json!({
                "request_id": req_id,
                "instance_id": payload.get("instance_id").and_then(Value::as_str).unwrap_or_default(),
                "started_at_ms": payload.get("started_at_ms").and_then(Value::as_u64).unwrap_or(0),
                "kind": kind,
                "agent": payload.get("agent_id").or_else(|| payload.get("agent")),
                "key_id": payload.get("key_id"),
                "model": payload.get("model").or_else(|| payload.get("tool")),
                "actual_model": payload.get("actual_model"),
                "served_model": payload.get("served_model"),
                "protocol": payload.get("inbound_protocol").or_else(|| payload.get("protocol")),
                "status": payload.get("status").and_then(Value::as_u64).unwrap_or(if event_type == "request.failed" { 500 } else { 200 }),
                "total_ms": payload.get("latency_ms").or_else(|| payload.get("total_ms")).and_then(Value::as_u64).unwrap_or(0),
                "ttft_ms": payload.get("ttft_ms"),
                "input_tokens": usage.get("input_tokens").or_else(|| payload.get("input_tokens")),
                "output_tokens": usage.get("output_tokens").or_else(|| payload.get("output_tokens")),
                "cache_read_tokens": usage.get("cache_read_tokens").or_else(|| payload.get("cache_read_tokens")),
                "cache_write_tokens": usage.get("cache_write_tokens").or_else(|| payload.get("cache_write_tokens")),
                "reasoning_effort": payload.get("reasoning_effort"),
                "reasoning_tokens": usage.get("reasoning_tokens").or_else(|| payload.get("reasoning_tokens")),
                "reasoning_observed": payload.get("reasoning_observed").and_then(Value::as_bool).unwrap_or(false),
                "stop_reason": payload.get("stop_reason"),
                "error_summary": payload.get("error_summary"),
                "web_search_requests": payload.get("web_search_requests"),
                "web_search_mode": payload.get("web_search_mode"),
                "tools_offered": payload.get("tools_offered"),
                "tool_calls": payload.get("tool_calls").cloned().unwrap_or_else(|| json!([])),
                "hops": payload.get("hops").cloned().unwrap_or_else(|| json!([])),
                "via": payload.get("via").cloned().unwrap_or_else(|| json!([])),
                "decision": payload.get("decision"),
                "cross_zone_fallback": payload.get("cross_zone_fallback").and_then(Value::as_bool).unwrap_or(false),
            });
            if !req_id.is_empty() {
                list.retain(|item| {
                    item.get("request_id").and_then(Value::as_str) != Some(req_id.as_str())
                });
            }
            list.push(rec);
            if list.len() > 200 {
                let drop_n = list.len() - 200;
                list.drain(..drop_n);
            }
            result(
                host::storage_write(
                    "usage_traces.json",
                    &serde_json::to_vec(&list).unwrap_or_default(),
                )
                .map(|()| Value::Null),
            )
        }
        "slow" => {
            let ms = cfg["ms"].as_u64().unwrap_or(500);
            host::sleep_ms(ms);
            result(Ok(Value::Null))
        }
        "trap" => panic!("observer fixture trap on {event_type}"),
        _ => result(Ok(Value::Null)),
    }
}

#[cfg(target_arch = "wasm32")]
fn on_event(args: Value) -> Option<Value> {
    let payload = args.get("payload").cloned().unwrap_or(Value::Null);
    match str_of(&args, "event-type") {
        "echo" => result(Ok(payload)),
        "spin" => {
            let mut x: u64 = 0;
            loop {
                x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
            }
        }
        "grow" => {
            // 每轮 1 MiB，直到撞上宿主 ResourceLimiter 的线性内存上限
            let mut hoard: Vec<Vec<u8>> = Vec::new();
            loop {
                hoard.push(vec![1u8; 1 << 20]);
                std::hint::black_box(&hoard);
            }
        }
        "panic" => panic!("fixture panic: {payload}"),
        "sleep" => {
            host::sleep_ms(payload["ms"].as_u64().unwrap_or(0));
            result(Ok(json!("slept")))
        }
        "settings" => result(host::settings(str_of(&payload, "module"), None)),
        "emit" => {
            host::emit("default", &payload);
            result(Ok(Value::Null))
        }
        "storage" => result(storage(&payload)),
        "http" => result(http_text(&payload["req"])),
        "http-full" => result(http_full(&payload["req"])),
        "http-then-storage" => result(http_then_storage(&payload)),
        "bus" => result(host::bus_invoke(
            str_of(&payload, "slot"),
            str_of(&payload, "method"),
            &payload["payload"],
        )),
        "keypool" => {
            let pool = str_of(&payload, "pool");
            result(host::keypool_acquire(pool).map(|(key_id, _)| {
                if let Some(outcome) = payload["report"].as_str() {
                    host::keypool_report(
                        pool,
                        &key_id,
                        outcome,
                        payload["retry-after-ms"].as_u64(),
                    );
                }
                json!(key_id)
            }))
        }
        "log-secret" => {
            let pool = str_of(&payload, "pool");
            result(host::keypool_acquire(pool).map(|(key_id, secret)| {
                host::log(2, &format!("using key {key_id} = {secret}"));
                json!(key_id)
            }))
        }
        "handles" => {
            // 故意不释放：验证调用作用域结束时宿主回收全部句柄
            let n = payload["n"].as_u64().unwrap_or(1);
            for _ in 0..n {
                let _ = host::body_from_bytes(b"leak");
                let _ = host::body_new_pipe();
            }
            result(Ok(json!(n)))
        }
        "return-twice" => {
            host::early_return(&json!({"ok": 1}));
            host::early_return(&json!({"ok": 2}));
            None
        }
        "large" => result(Ok(json!(
            "x".repeat(payload["n"].as_u64().unwrap_or(0) as usize)
        ))),
        std_ev @ ("request.started" | "request.completed" | "request.failed"
        | "keypool.outcome" | "mcp.tool_called" | "plugin.lifecycle") => {
            handle_standard_observer_event(std_ev, &payload)
        }
        other => result(Err(PluginError::invalid_input(format!(
            "unknown event `{other}`"
        )))),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn on_event(_: Value) -> Option<Value> {
    None
}

#[cfg(target_arch = "wasm32")]
fn storage(p: &Value) -> Result<Value, PluginError> {
    let key = str_of(p, "key");
    match str_of(p, "op") {
        "write" => host::storage_write(key, str_of(p, "value").as_bytes()).map(|()| Value::Null),
        "read" => host::storage_read(key)
            .map(|v| v.map_or(Value::Null, |b| json!(String::from_utf8_lossy(&b)))),
        "delete" => host::storage_delete(key).map(|()| Value::Null),
        other => Err(PluginError::invalid_input(format!(
            "unknown storage op `{other}`"
        ))),
    }
}

/// 发请求并把响应体读成文本：`{"status": n, "body": "..."}`。
#[cfg(target_arch = "wasm32")]
fn http_text(req: &Value) -> Result<Value, PluginError> {
    let resp = host::http_send(req)?;
    let body = resp["body"].as_u64().unwrap_or(0) as u32;
    let bytes = host::body_read_all(body)?;
    Ok(json!({"status": resp["status"], "body": String::from_utf8_lossy(&bytes)}))
}

/// 发请求并返回状态码、正文与宿主测量的 `elapsed-ms`。
#[cfg(target_arch = "wasm32")]
fn http_full(req: &Value) -> Result<Value, PluginError> {
    let resp = host::http_send(req)?;
    let body = resp["body"].as_u64().unwrap_or(0) as u32;
    let bytes = host::body_read_all(body)?;
    Ok(json!({
        "status": resp["status"],
        "body": String::from_utf8_lossy(&bytes),
        "elapsed-ms": resp.get("elapsed-ms").cloned().unwrap_or(Value::Null),
    }))
}

/// 先挂起在 `http-send`，恢复后再依次写入指定存储键（供重载排空写围栏测试）。
#[cfg(target_arch = "wasm32")]
fn http_then_storage(payload: &Value) -> Result<Value, PluginError> {
    let resp = host::http_send(&payload["req"])?;
    let body = resp["body"].as_u64().unwrap_or(0) as u32;
    let _ = host::body_read_all(body)?;
    if let Some(writes) = payload.get("writes").and_then(Value::as_array) {
        for item in writes {
            let k = str_of(item, "key");
            let v = str_of(item, "value");
            host::storage_write(k, v.as_bytes())?;
        }
    }
    Ok(json!({"status": resp["status"]}))
}

// ------------------------------------------------------------ mcp-hub.call-tool：KeyPool + 受控 HTTP
//
// 夹具把 `call-tool` 的 `args.endpoint` 当作搜索上游，演示 `web_search` 这类反射工具的宿主能力链路。

zenpie_plugin::export!("mcp-hub", "call-tool", search);

#[cfg(target_arch = "wasm32")]
fn search(args: Value) -> Option<Value> {
    let q = &args["args"];
    let pool = "search-main";
    let outcome = (|| {
        let (key_id, secret) = host::keypool_acquire(pool)?;
        let req = json!({
            "method": "POST",
            "url": q["endpoint"],
            "headers": [{"name": "authorization", "value": b64(&format!("Bearer {secret}"))}],
            "body": host::body_from_bytes(q.to_string().as_bytes()),
            "timeout-ms": 5000,
        });
        let resp = host::http_send(&req)?;
        let status = resp["status"].as_u64().unwrap_or(0);
        let body = host::body_read_all(resp["body"].as_u64().unwrap_or(0) as u32)?;
        match status {
            200 => {
                host::keypool_report(pool, &key_id, "ok", None);
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                Ok(json!({"key-id": key_id, "upstream": v}))
            }
            429 => {
                host::keypool_report(pool, &key_id, "quota-exhausted", Some(30_000));
                Err(PluginError::quota_exhausted(
                    "upstream quota exhausted",
                    Some(30_000),
                ))
            }
            401 | 403 => {
                host::keypool_report(pool, &key_id, "unauthorized", None);
                Err(PluginError::new("unauthorized", "invalid api key"))
            }
            s => {
                host::keypool_report(pool, &key_id, "transient-error", None);
                Err(PluginError::internal(format!("upstream status {s}")))
            }
        }
    })();
    result(outcome)
}

#[cfg(not(target_arch = "wasm32"))]
fn search(_: Value) -> Option<Value> {
    None
}

// ------------------------------------------------------------ middleware：洋葱编排 / 短路 / 流式管道 / 故障隔离

zenpie_plugin::export!("middleware", "on-request", mw_on_request);
zenpie_plugin::export!("middleware", "on-response", mw_on_response);

#[cfg(target_arch = "wasm32")]
fn mw_on_request(args: Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    let ctx = &args["ctx"];
    let req = &args["req"];
    match str_of(&cfg, "mode") {
        "passthrough" | "sse_redact" => result(Ok(
            json!({"req": null, "short-circuit": null, "meta": null}),
        )),
        "tag" => {
            let tag = str_of(&cfg, "tag");
            let mut headers = req["headers"].as_array().cloned().unwrap_or_default();
            let trigger_sc = header_str(&req["headers"], "x-trigger-sc").is_some_and(|v| v == tag)
                || cfg["short_circuit"].as_bool().unwrap_or(false);
            if trigger_sc {
                let body_json = json!({
                    "short_circuited_by": tag,
                    "seen_meta": ctx["middleware_meta"],
                });
                let body_h = host::body_from_bytes(body_json.to_string().as_bytes());
                return result(Ok(json!({
                    "req": null,
                    "short-circuit": {
                        "status": 200,
                        "headers": [
                            {"name": "content-type", "value": b64("application/json")},
                            {"name": "x-mw-short-circuit", "value": b64(tag)}
                        ],
                        "body": body_h,
                    },
                    "meta": {"tag": tag, "short_circuit": true}
                })));
            }
            let prev = header_str(&req["headers"], "x-mw-req-order").unwrap_or_default();
            let next = if prev.is_empty() {
                tag.to_string()
            } else {
                format!("{prev},{tag}")
            };
            upsert_header(&mut headers, "x-mw-req-order", &next);
            let mut new_req = req.clone();
            new_req["headers"] = Value::Array(headers);
            result(Ok(json!({
                "req": new_req,
                "short-circuit": null,
                "meta": {"tag": tag, "prev_meta_keys": ctx["middleware_meta"].as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default()}
            })))
        }
        "trap" => panic!("middleware fixture intentional trap"),
        "sleep" => {
            host::sleep_ms(cfg["ms"].as_u64().unwrap_or(500));
            result(Ok(
                json!({"req": null, "short-circuit": null, "meta": null}),
            ))
        }
        "forge_via" => {
            let mut headers = req["headers"].as_array().cloned().unwrap_or_default();
            upsert_header(&mut headers, "x-zenpie-via", "inst_forged_by_mw");
            let mut new_req = req.clone();
            new_req["headers"] = Value::Array(headers);
            result(Ok(
                json!({"req": new_req, "short-circuit": null, "meta": null}),
            ))
        }
        "rewrite_model" => {
            let target_model = str_of(&cfg, "target_model");
            let body_h = req["body"].as_u64().unwrap_or(0) as u32;
            let raw = match host::body_read_all(body_h) {
                Ok(b) => b,
                Err(e) => return result(Err(e)),
            };
            let mut obj: Value = serde_json::from_slice(&raw).unwrap_or_else(|_| json!({}));
            obj["model"] = Value::String(target_model.to_string());
            let new_h = host::body_from_bytes(obj.to_string().as_bytes());
            let mut new_req = req.clone();
            new_req["body"] = Value::from(new_h);
            result(Ok(
                json!({"req": new_req, "short-circuit": null, "meta": null}),
            ))
        }
        _ => result(Ok(
            json!({"req": null, "short-circuit": null, "meta": null}),
        )),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn mw_on_request(_: Value) -> Option<Value> {
    None
}

#[cfg(target_arch = "wasm32")]
fn mw_on_response(args: Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    let ctx = &args["ctx"];
    let resp = &args["resp"];
    match str_of(&cfg, "mode") {
        "passthrough" => {
            // 零拷贝原样透传原响应体句柄，不触碰字节流
            result(Ok(resp.clone()))
        }
        "tag" => {
            let tag = str_of(&cfg, "tag");
            let mut headers = resp["headers"].as_array().cloned().unwrap_or_default();
            let prev = header_str(&resp["headers"], "x-mw-resp-order").unwrap_or_default();
            let next = if prev.is_empty() {
                tag.to_string()
            } else {
                format!("{prev},{tag}")
            };
            upsert_header(&mut headers, "x-mw-resp-order", &next);
            if let Some(sc_by) = ctx["short_circuited_by"].as_str() {
                upsert_header(&mut headers, "x-mw-ctx-sc-by", sc_by);
            }
            if let Some(meta_obj) = ctx["middleware_meta"].as_object() {
                let mut keys: Vec<&str> = meta_obj.keys().map(String::as_str).collect();
                keys.sort();
                upsert_header(&mut headers, "x-mw-meta-keys", &keys.join(","));
            }
            let mut new_resp = resp.clone();
            new_resp["headers"] = Value::Array(headers);
            result(Ok(new_resp))
        }
        "sse_redact" => {
            let find = cfg["find"].as_str().unwrap_or("SECRET_TOKEN");
            let replace = cfg["replace"].as_str().unwrap_or("[REDACTED]");
            let upstream = resp["body"].as_u64().unwrap_or(0) as u32;
            let (reader, writer) = host::body_new_pipe();
            let mut headers = resp["headers"].as_array().cloned().unwrap_or_default();
            upsert_header(&mut headers, "x-mw-redacted", "true");
            let status = resp["status"].as_u64().unwrap_or(200);
            // 提前返回响应头 + 新管道读句柄，实现零缓冲流式改写
            host::early_return(&json!({
                "ok": {
                    "status": status,
                    "headers": headers,
                    "body": reader,
                }
            }));
            let mut buf = vec![0u8; 4096];
            loop {
                match host::body_read_chunk(upstream, &mut buf) {
                    Ok(Some(n)) => {
                        let text = String::from_utf8_lossy(&buf[..n]);
                        let out = text.replace(find, replace);
                        if host::body_write_chunk(writer, out.as_bytes()).is_err() {
                            host::body_drop(upstream);
                            host::body_finish(writer, None);
                            return None;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        host::body_drop(upstream);
                        host::body_finish(writer, Some(&e));
                        return None;
                    }
                }
            }
            host::body_drop(upstream);
            host::body_finish(writer, None);
            None
        }
        _ => result(Ok(resp.clone())),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn mw_on_response(_: Value) -> Option<Value> {
    None
}

// ------------------------------------------------------------ tools + sync-backend fixture

zenpie_plugin::export!("tools", "discover-tools", tools_discover);
zenpie_plugin::export!("tools", "load-tool-schema", tools_unsupported);
zenpie_plugin::export!("tools", "call-tool", tools_unsupported);

fn tools_discover(_: Value) -> Option<Value> {
    result(Ok(serde_json::json!({"tools": []})))
}

fn tools_unsupported(_: Value) -> Option<Value> {
    crate::unsupported(Value::Null)
}

#[cfg(target_arch = "wasm32")]
fn post_mock_sync(base: &str, path: &str, body: &Value) -> Result<Value, PluginError> {
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let raw = serde_json::to_vec(body).unwrap_or_default();
    let handle = host::body_from_bytes(&raw);
    let resp = host::http_send(&json!({
        "method": "POST",
        "url": url,
        "headers": [{"name": "content-type", "value": b64("application/json")}],
        "body": handle,
        "timeout-ms": 15000,
    }))?;
    let status = resp["status"].as_u64().unwrap_or(500);
    let body_handle = resp["body"].as_u64().unwrap_or(0) as u32;
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match host::body_read_chunk(body_handle, &mut chunk) {
            Ok(Some(n)) => out.extend_from_slice(&chunk[..n]),
            Ok(None) => break,
            Err(e) => {
                host::body_drop(body_handle);
                return Err(e);
            }
        }
    }
    host::body_drop(body_handle);
    let parsed: Value = serde_json::from_slice(&out).unwrap_or(Value::Null);
    if status >= 400 {
        let msg = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("mock sync error");
        return Err(PluginError::internal(msg));
    }
    Ok(parsed)
}

#[cfg(target_arch = "wasm32")]
pub(super) fn invoke_action(args: Value) -> Option<Value> {
    let call = args.get("call").unwrap_or(&args);
    let action = str_of(call, "action");
    let base = str_of(call, "remote_url");
    match action {
        "usage-recorder-info" => result(Ok(json!({
            "capability": "usage-recorder",
            "label": "E2E Usage Fixture",
            "capture_prompt_preview": false,
        }))),
        "usage-list-traces" => {
            let list: Vec<Value> = host::storage_read("usage_traces.json")
                .ok()
                .flatten()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            let req_id = call
                .get("request_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let limit = call
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            let items: Vec<Value> = list
                .into_iter()
                .rev()
                .filter(|item| {
                    req_id
                        .is_none_or(|id| item.get("request_id").and_then(Value::as_str) == Some(id))
                })
                .take(limit)
                .collect();
            result(Ok(json!({
                "total": items.len(),
                "offset": 0,
                "limit": limit,
                "items": items,
            })))
        }
        "sync-backend-info" => result(Ok(json!({
            "capability": "remote-sync",
            "backend": "mock-http",
            "label": "E2E Mock Sync",
            "plan_merge": true,
        }))),
        "sync-plan-merge" => result(Ok(plan_mock_sync_merge(call))),
        "sync-remote-check" => result(post_mock_sync(base, "/check", call)),
        "sync-remote-fetch" => result(post_mock_sync(base, "/fetch", call)),
        "sync-remote-read-tree" => {
            let commit = str_of(call, "commit");
            let cache_only = call
                .get("cache_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let cache_key = format!("e2e_tree_{commit}");
            if cache_only {
                let cached = host::storage_read(&cache_key)
                    .ok()
                    .flatten()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
                return match cached {
                    Some(files) => result(Ok(json!({"cached": true, "files": files}))),
                    None => result(Ok(json!({"cached": false, "files": {}}))),
                };
            }
            let res = post_mock_sync(base, "/read-tree", call);
            if let Ok(ref v) = res
                && let Some(files) = v.get("files")
            {
                let _ =
                    host::storage_write(&cache_key, &serde_json::to_vec(files).unwrap_or_default());
            }
            result(res)
        }
        "sync-remote-commit-push" => {
            let res = post_mock_sync(base, "/commit-push", call);
            if let Ok(ref v) = res
                && let Some(commit) = v.get("commit").and_then(Value::as_str)
                && let Some(files) = call.get("files")
            {
                let cache_key = format!("e2e_tree_{commit}");
                let _ =
                    host::storage_write(&cache_key, &serde_json::to_vec(files).unwrap_or_default());
            }
            result(res)
        }
        _ => crate::unsupported(args),
    }
}

#[cfg(target_arch = "wasm32")]
fn plan_mock_sync_merge(call: &Value) -> Value {
    use std::collections::{BTreeMap, BTreeSet};

    let read_str_map = |key: &str| -> BTreeMap<String, String> {
        call.get(key)
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    };
    let read_u64_map = |key: &str| -> BTreeMap<String, u64> {
        call.get(key)
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_u64().map(|n| (k.clone(), n)))
                    .collect()
            })
            .unwrap_or_default()
    };
    let base = read_str_map("base_hashes");
    let local = read_str_map("local_hashes");
    let remote = read_str_map("remote_hashes");
    let local_ts = read_u64_map("local_updated_at");
    let remote_ts = read_u64_map("remote_updated_at");
    let remote_default_ts = call
        .get("remote_default_updated_at")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let policy = str_of(call, "policy").trim();
    let resolutions = read_str_map("resolutions");

    let mut all_paths = BTreeSet::new();
    all_paths.extend(base.keys().cloned());
    all_paths.extend(local.keys().cloned());
    all_paths.extend(remote.keys().cloned());
    all_paths.remove("manifest.json");

    let mut statuses = serde_json::Map::new();
    let mut remote_ahead = Vec::new();
    let mut local_ahead = Vec::new();
    let mut converged = Vec::new();
    let mut auto_resolutions = serde_json::Map::new();
    let mut conflicts = Vec::new();

    for path in all_paths {
        let base_h = base.get(&path);
        let local_h = local.get(&path);
        let remote_h = remote.get(&path);
        let st = if local_h == base_h && remote_h == base_h {
            "clean"
        } else if local_h == base_h && remote_h != base_h {
            remote_ahead.push(path.clone());
            "remote_ahead"
        } else if local_h != base_h && remote_h == base_h {
            local_ahead.push(path.clone());
            "local_ahead"
        } else if local_h == remote_h {
            converged.push(path.clone());
            "converged"
        } else if let Some(res) = resolutions.get(&path).map(String::as_str) {
            if res == "keep_local" {
                local_ahead.push(path.clone());
                "local_ahead"
            } else {
                remote_ahead.push(path.clone());
                "remote_ahead"
            }
        } else {
            let auto = match policy {
                "local_wins" => Some("keep_local"),
                "remote_wins" => Some("accept_remote"),
                "latest_wins" => {
                    let l_ts = local_ts.get(&path).copied().unwrap_or(0);
                    let r_ts = remote_ts.get(&path).copied().unwrap_or(remote_default_ts);
                    let accept_remote = if r_ts != l_ts {
                        r_ts > l_ts
                    } else {
                        remote_h.map(String::as_str).unwrap_or("")
                            >= local_h.map(String::as_str).unwrap_or("")
                    };
                    Some(if accept_remote {
                        "accept_remote"
                    } else {
                        "keep_local"
                    })
                }
                _ => None,
            };
            if let Some(choice) = auto {
                auto_resolutions.insert(path.clone(), Value::String(choice.into()));
                if choice == "keep_local" {
                    local_ahead.push(path.clone());
                    "local_ahead"
                } else {
                    remote_ahead.push(path.clone());
                    "remote_ahead"
                }
            } else {
                conflicts.push(json!({
                    "path": path,
                    "base_hash": base_h,
                    "local_hash": local_h,
                    "remote_hash": remote_h,
                }));
                "conflict"
            }
        };
        statuses.insert(path, Value::String(st.into()));
    }

    json!({
        "statuses": statuses,
        "remote_ahead": remote_ahead,
        "local_ahead": local_ahead,
        "converged": converged,
        "conflicts": conflicts,
        "auto_resolutions": auto_resolutions,
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn invoke_action(args: Value) -> Option<Value> {
    crate::unsupported(args)
}
