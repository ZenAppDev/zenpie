//! E2E 与性能基准使用的 ABI `1.1` 协议转换夹具插件（`protocol-plugin`）。
//!
//! 实现 4 套公开协议（`openai_chat` / `openai_responses` / `anthropic` / `gemini`）经内部
//! Canonical IR 的全量互转（非流式 JSON、流式 SSE 增量状态机、Tool Call、Thinking、Usage、错误体），
//! 并支持通过模块设置 `mode` 注入故障（`trap_request` / `trap_response_header` / `trap_response_stream` / `sleep`）。

use serde_json::{Value, json};
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::PluginError;
use zenpie_plugin::result;

#[cfg(target_arch = "wasm32")]
use crate::{b64_encode, str_of};
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::guest::v1_1::host;

#[cfg(target_arch = "wasm32")]
mod request;
#[cfg(target_arch = "wasm32")]
mod response;
#[cfg(target_arch = "wasm32")]
mod stream;

zenpie_plugin::abi_section_1_1!("protocol-plugin");
zenpie_plugin::export_1_1!("protocol", "capabilities", capabilities);
zenpie_plugin::export_1_1!("protocol", "translate-request", translate_request);
zenpie_plugin::export_1_1!("protocol", "translate-response", translate_response);

const PROTOCOLS: [&str; 4] = ["openai_chat", "openai_responses", "anthropic", "gemini"];

#[cfg(target_arch = "wasm32")]
fn norm_proto(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai_chat" => "openai_chat",
        "responses" | "openai_responses" => "openai_responses",
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => raw,
    }
}

#[cfg(target_arch = "wasm32")]
fn header(name: &str, value: &str) -> Value {
    json!({"name": name, "value": b64_encode(value.as_bytes())})
}

#[cfg(target_arch = "wasm32")]
fn strip_headers(headers: &Value, names: &[&str]) -> Vec<Value> {
    headers
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|h| {
                    h.get("name")
                        .and_then(Value::as_str)
                        .is_none_or(|n| !names.iter().any(|x| x.eq_ignore_ascii_case(n)))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn capabilities(_: Value) -> Option<Value> {
    let mut pairs = Vec::new();
    for from in PROTOCOLS {
        for to in PROTOCOLS {
            if from != to {
                pairs.push(json!({"from": from, "to": to, "streaming": true}));
            }
        }
    }
    result(Ok(json!({
        "schema_version": 1,
        "protocols": PROTOCOLS,
        "pairs": pairs,
        "endpoints": [
            {
                "id": "systemone",
                "method": "POST",
                "path": "/v1/systemone",
                "error_style": "openai",
                "is_passthrough": true,
                "aliases": ["jev", "decisions"]
            }
        ],
        "supports_strict": true,
    })))
}

#[cfg(target_arch = "wasm32")]
fn translate_request(args: Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    match str_of(&cfg, "mode") {
        "trap_request" => panic!("protocol fixture trap on translate-request"),
        "sleep" => {
            host::sleep_ms(cfg["ms"].as_u64().unwrap_or(100));
        }
        _ => {}
    }
    let ctx = &args["ctx"];
    let req = &args["req"];
    let from = norm_proto(str_of(ctx, "from_protocol"));
    let to = norm_proto(str_of(ctx, "to_protocol"));
    let upstream_model = str_of(ctx, "upstream_model");
    let stream = ctx.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let strict = str_of(ctx, "lossy_mode") == "strict";

    let raw_body = match req.get("body").and_then(Value::as_u64) {
        Some(h) => match host::body_read_all(h as u32) {
            Ok(b) => b,
            Err(e) => return result(Err(e)),
        },
        None => Vec::new(),
    };
    let body_json: Value = match serde_json::from_slice(&raw_body) {
        Ok(v) => v,
        Err(e) => {
            return result(Err(PluginError::invalid_input(format!(
                "请求体 JSON 非法：{e}"
            ))));
        }
    };
    let ir = match request::decode_request(from, &body_json, upstream_model, stream) {
        Ok(ir) => ir,
        Err(e) => return result(Err(e)),
    };
    if strict && !ir.warnings.is_empty() {
        return result(Err(PluginError::invalid_input(format!(
            "unsupported_feature: {}",
            ir.warnings.join(",")
        ))));
    }
    let (target_url, out_body) = match request::encode_request(to, &ir) {
        Ok(v) => v,
        Err(e) => return result(Err(e)),
    };
    let out_bytes = serde_json::to_vec(&out_body).unwrap_or_default();
    let out_handle = host::body_from_bytes(&out_bytes);
    let mut headers = strip_headers(&req["headers"], &["content-length", "content-type"]);
    headers.push(header("content-type", "application/json"));

    result(Ok(json!({
        "req": {
            "method": req.get("method").and_then(Value::as_str).unwrap_or("POST"),
            "url": target_url,
            "headers": headers,
            "body": out_handle,
            "timeout-ms": req.get("timeout-ms").cloned().unwrap_or(Value::Null),
        },
        "meta": {"inbound_model": str_of(ctx, "inbound_model")},
        "warnings": ir.warnings,
    })))
}

#[cfg(not(target_arch = "wasm32"))]
fn translate_request(_: Value) -> Option<Value> {
    None
}

#[cfg(target_arch = "wasm32")]
fn translate_response(args: Value) -> Option<Value> {
    let cfg = host::settings("default", None).unwrap_or(Value::Null);
    let mode = str_of(&cfg, "mode").to_string();
    if mode == "trap_response_header" {
        panic!("protocol fixture trap before response headers");
    }
    let ctx = &args["ctx"];
    let op = str_of(ctx, "op").trim();
    if !op.is_empty() && op != "translate" {
        return result(Err(PluginError::unsupported(format!(
            "fixture: unsupported protocol response op `{op}`"
        ))));
    }
    let resp = &args["resp"];
    let from = norm_proto(str_of(ctx, "from_protocol"));
    let to = norm_proto(str_of(ctx, "to_protocol"));
    let inbound_model = str_of(ctx, "inbound_model");
    let status = resp.get("status").and_then(Value::as_u64).unwrap_or(200) as u16;
    let is_error = ctx
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || status >= 400;
    let stream = ctx.get("stream").and_then(Value::as_bool).unwrap_or(false) && !is_error;
    let upstream_handle = resp.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;

    if is_error {
        let raw = match host::body_read_all(upstream_handle) {
            Ok(b) => b,
            Err(e) => return result(Err(e)),
        };
        let err_json = response::translate_error_body(to, status, &raw);
        let bytes = serde_json::to_vec(&err_json).unwrap_or_default();
        let out_handle = host::body_from_bytes(&bytes);
        let mut headers = strip_headers(&resp["headers"], &["content-length", "content-type"]);
        headers.push(header("content-type", "application/json"));
        return result(Ok(json!({
            "resp": {"status": status, "headers": headers, "body": out_handle},
            "warnings": [],
        })));
    }

    if !stream {
        let raw = match host::body_read_all(upstream_handle) {
            Ok(b) => b,
            Err(e) => return result(Err(e)),
        };
        let body_json: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        let ir = response::decode_response(from, &body_json, inbound_model);
        let encoded = response::encode_response(to, &ir);
        let bytes = serde_json::to_vec(&encoded).unwrap_or_default();
        let out_handle = host::body_from_bytes(&bytes);
        let mut headers = strip_headers(&resp["headers"], &["content-length", "content-type"]);
        headers.push(header("content-type", "application/json"));
        return result(Ok(json!({
            "resp": {"status": status, "headers": headers, "body": out_handle},
            "warnings": ir.warnings,
        })));
    }

    // 流式 SSE 转换：提前交出响应头与管道读端，随后逐块增量转换
    let (reader, writer) = host::body_new_pipe();
    let mut headers = strip_headers(
        &resp["headers"],
        &["content-length", "content-type", "content-encoding"],
    );
    headers.push(header("content-type", "text/event-stream; charset=utf-8"));
    host::early_return(&json!({
        "ok": {
            "resp": {"status": status, "headers": headers, "body": reader},
            "warnings": [],
        }
    }));

    if mode == "trap_response_stream" {
        let _ = host::body_write_chunk(writer, b"data: {\"partial\":true}\n\n");
        // 等待宿主把 200 响应头与首块刷出到 TCP 后再触发流中途 Trap
        host::sleep_ms(50);
        panic!("protocol fixture trap mid-stream");
    }

    let sleep_chunk_ms = cfg
        .get("sleep_chunk_ms")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut buf = vec![0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();
    let mut out_buf = String::new();
    let mut sent_header_events = false;

    loop {
        match host::body_read_chunk(upstream_handle, &mut buf) {
            Ok(Some(n)) => pending.extend_from_slice(&buf[..n]),
            Ok(None) => break,
            Err(e) => {
                host::body_drop(upstream_handle);
                host::body_finish(writer, Some(&e));
                return None;
            }
        }
        while let Some((pos, sep_len)) = find_sse_sep(&pending) {
            let block: Vec<u8> = pending.drain(..pos).collect();
            pending.drain(..sep_len);
            let text = String::from_utf8_lossy(&block);
            let mut data_lines = Vec::new();
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("data:") {
                    data_lines.push(rest.trim_start_matches(' '));
                }
            }
            if data_lines.is_empty() {
                continue;
            }
            let data = data_lines.join("\n");
            let events = stream::decode_sse_event(from, &data);
            if !events.is_empty() {
                out_buf.clear();
                if !sent_header_events && to == "anthropic" {
                    sent_header_events = true;
                    let start = json!({
                        "type": "message_start",
                        "message": {"id": "msg_zenpie", "type": "message", "role": "assistant", "model": inbound_model, "content": []}
                    });
                    out_buf.push_str("event: message_start\ndata: ");
                    out_buf.push_str(&start.to_string());
                    out_buf.push_str("\n\n");
                }
                for ev in events {
                    stream::encode_sse_event(to, inbound_model, ev, &mut out_buf);
                }
                if !out_buf.is_empty() {
                    if sleep_chunk_ms > 0 {
                        host::sleep_ms(sleep_chunk_ms);
                    }
                    if host::body_write_chunk(writer, out_buf.as_bytes()).is_err() {
                        host::body_drop(upstream_handle);
                        return None;
                    }
                }
            }
        }
    }
    host::body_drop(upstream_handle);
    host::body_finish(writer, None);
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn translate_response(_: Value) -> Option<Value> {
    None
}

#[cfg(target_arch = "wasm32")]
fn find_sse_sep(buf: &[u8]) -> Option<(usize, usize)> {
    let lf = buf.windows(2).position(|w| w == b"\n\n");
    let crlf = buf.windows(4).position(|w| w == b"\r\n\r\n");
    match (crlf, lf) {
        (Some(c), Some(l)) if c < l => Some((c, 4)),
        (Some(c), None) => Some((c, 4)),
        (_, Some(l)) => Some((l, 2)),
        (None, None) => None,
    }
}
