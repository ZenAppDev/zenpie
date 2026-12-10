//! E2E 夹具插件。
//!
//! 网关变体实现 provider / router / mcp-hub / observer 四个 world（`mcp-hub.call-tool` 演示 KeyPool + 受控 HTTP，
//! 即反射为 MCP 工具的联网搜索形态，07-websearch.md）；
//! `local` 变体只实现 agent world（导入 `host-local-probe`，网关插件不允许）。
//!
//! `observer.on-event` 的 `event-type` 是一个「行为开关」，让测试能触发运行时的各条路径。

use serde_json::{Value, json};
use zenpie_plugin::{PluginError, result};

#[cfg(target_arch = "wasm32")]
use zenpie_plugin::guest::host;

fn unsupported(_: Value) -> Option<Value> {
    result(Err(PluginError::unsupported("fixture: not implemented")))
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

// ---------------------------------------------------------------- ui-decl（所有 world 共用）

#[cfg(not(feature = "protocol"))]
zenpie_plugin::export!("ui-decl", "describe", describe);
#[cfg(not(feature = "protocol"))]
zenpie_plugin::export!("ui-decl", "render-view", describe);
#[cfg(not(feature = "protocol"))]
zenpie_plugin::export!("ui-decl", "invoke-action", unsupported);

#[cfg(feature = "protocol")]
zenpie_plugin::export_1_1!("ui-decl", "describe", describe);
#[cfg(feature = "protocol")]
zenpie_plugin::export_1_1!("ui-decl", "render-view", describe);
#[cfg(feature = "protocol")]
zenpie_plugin::export_1_1!("ui-decl", "invoke-action", unsupported);

fn describe(_: Value) -> Option<Value> {
    result(Ok(json!({
        "layout": "master_detail",
        "nodes": [{"type": "section", "title": "Fixture", "children": [
            {"type": "key_value", "label": "status", "value": "ok"}
        ]}]
    })))
}

#[cfg(feature = "protocol")]
mod protocol;

#[cfg(all(not(feature = "local"), not(feature = "protocol")))]
mod gateway {
    use super::*;

    zenpie_plugin::abi_section!(
        "provider-plugin",
        "router-plugin",
        "mcp-hub-plugin",
        "middleware-plugin",
        "observer-plugin"
    );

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
            "write" => {
                host::storage_write(key, str_of(p, "value").as_bytes()).map(|()| Value::Null)
            }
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
                    host::keypool_report(pool, &key_id, "rate-limited", Some(30_000));
                    Err(PluginError::quota_exhausted(
                        "upstream rate limited",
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

    /// 最小 Base64 编码（避免为夹具引入额外依赖）。
    fn b64(s: &str) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let b = s.as_bytes();
        let mut out = String::new();
        for c in b.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            for i in 0..4 {
                if i <= c.len() {
                    out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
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

    // ------------------------------------------------------------ middleware：洋葱编排 / 短路 / 流式管道 / 故障隔离

    zenpie_plugin::export!("middleware", "on-request", mw_on_request);
    zenpie_plugin::export!("middleware", "on-response", mw_on_response);

    #[cfg(target_arch = "wasm32")]
    fn header_str(headers: &Value, name: &str) -> Option<String> {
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
    fn upsert_header(headers: &mut Vec<Value>, name: &str, value: &str) {
        headers.retain(|h| !str_of(h, "name").eq_ignore_ascii_case(name));
        headers.push(json!({"name": name, "value": b64(value)}));
    }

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
                let trigger_sc = header_str(&req["headers"], "x-trigger-sc")
                    .is_some_and(|v| v == tag)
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

    // ------------------------------------------------------------ provider：直通与流式改写

    zenpie_plugin::export!("provider", "list-providers", list_providers);
    zenpie_plugin::export!("provider", "authorize", unsupported);
    zenpie_plugin::export!("provider", "finish", unsupported);
    zenpie_plugin::export!("provider", "refresh", unsupported);
    zenpie_plugin::export!("provider", "models", provider_models);
    zenpie_plugin::export!("provider", "call", provider_call);
    zenpie_plugin::export!("provider", "quota", provider_quota);

    #[cfg(target_arch = "wasm32")]
    fn provider_models(args: Value) -> Option<Value> {
        let cfg = host::settings("default", None).unwrap_or(Value::Null);
        let provider_id = str_of(&args, "provider-id");
        if let Some(list) = cfg
            .get("models_by_provider")
            .and_then(|m| m.get(provider_id))
        {
            return result(Ok(list.clone()));
        }
        if let Some(list) = cfg.get("models") {
            return result(Ok(list.clone()));
        }
        unsupported(args)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn provider_models(args: Value) -> Option<Value> {
        unsupported(args)
    }

    #[cfg(target_arch = "wasm32")]
    fn list_providers(_: Value) -> Option<Value> {
        let cfg = host::settings("default", None).unwrap_or(Value::Null);
        if let Some(custom) = cfg.get("providers").filter(|v| v.is_array()) {
            return result(Ok(custom.clone()));
        }
        result(Ok(json!([{"id": "passthrough"}, {"id": "rewrite"}])))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn list_providers(_: Value) -> Option<Value> {
        result(Ok(json!([{"id": "passthrough"}, {"id": "rewrite"}])))
    }

    #[cfg(target_arch = "wasm32")]
    fn provider_quota(args: Value) -> Option<Value> {
        let cfg = host::settings("default", None).unwrap_or(Value::Null);
        let provider_id = str_of(&args, "provider-id");
        let mode = cfg
            .get("quota_modes")
            .and_then(|m| m.get(provider_id))
            .and_then(Value::as_str)
            .unwrap_or("unsupported");
        match mode {
            "windows_ok" => {
                let pool = args
                    .get("cred")
                    .and_then(|c| c.get("pool"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                result(Ok(json!({
                    "plan": provider_id,
                    "label": "Fixture Subscription",
                    "tier": "Pro",
                    "account_status": "active",
                    "healthy": false,
                    "warning": "接近 5 小时窗口上限（Bearer sk-ok-warn-leak-1122）",
                    "expires_at": "2027-01-01T00:00:00Z",
                    "unit": "Flows",
                    "received_pool": pool,
                    "debug": {"raw_token": "vela_ctrl_raw_leak_3344"},
                    "windows": [
                        {
                            "name": "5 小时",
                            "used": 850.0,
                            "limit": 1000.0,
                            "usage_percent": 85.0,
                            "resets_at": "2026-12-09T12:00:00Z",
                            "remaining_resets": 2
                        },
                        {
                            "name": "月度上限",
                            "used": null,
                            "limit": 20000.0,
                            "resets_at": null
                        }
                    ]
                })))
            }
            "balance_ok" => result(Ok(json!({
                "plan": provider_id,
                "label": "Fixture PAYG",
                "currency": "usd",
                "balance": 12.3456,
                "display": "$12.3456",
                "top_up": 10.0,
                "bonus": 2.3456,
                "windows": []
            }))),
            "unconfigured" => result(Err(PluginError::invalid_input(
                "需要管理 Key：请先在 KeyPool `zenmux-management` 添加凭据",
            ))),
            "not_found" => result(Err(PluginError::new(
                "not-found",
                "尚未找到 OAuth 凭据，请先完成登录",
            ))),
            "error_with_secret" => result(Err(PluginError::internal(
                "upstream rejected Bearer sk-secret-leak-99998888",
            ))),
            _ => result(Err(PluginError::unsupported("fixture: quota unsupported"))),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn provider_quota(_: Value) -> Option<Value> {
        unsupported(Value::Null)
    }

    #[cfg(target_arch = "wasm32")]
    fn provider_call(args: Value) -> Option<Value> {
        let mut req = args["req"].clone();
        let provider_id = str_of(&args, "provider-id");
        let cfg = host::settings("default", None).unwrap_or(Value::Null);
        // 支持通过 settings.providers_map[provider_id]、settings.base_url 或 settings.provider_base 补全相对路径
        let url_str = str_of(&req, "url");
        if url_str.starts_with('/') {
            let mapped = cfg
                .get("providers_map")
                .and_then(|m| m.get(provider_id))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let base = mapped.unwrap_or_else(|| {
                let b = str_of(&cfg, "base_url");
                if b.is_empty() {
                    str_of(&cfg, "provider_base")
                } else {
                    b
                }
            });
            if !base.is_empty() {
                let full = format!("{}{url_str}", base.trim_end_matches('/'));
                req["url"] = Value::String(full);
            }
        }
        let use_keypool = cfg["use_keypool"].as_bool().unwrap_or(false);
        let acquired = if use_keypool {
            let pool = args
                .get("cred")
                .and_then(|c| c.get("pool"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider_id);
            let (key_id, secret) = match host::keypool_acquire(pool) {
                Ok(pair) => pair,
                Err(e) => return result(Err(e)),
            };
            let mut headers = req["headers"].as_array().cloned().unwrap_or_default();
            upsert_header(&mut headers, "authorization", &format!("Bearer {secret}"));
            req["headers"] = Value::Array(headers);
            Some((pool.to_string(), key_id))
        } else {
            None
        };
        let resp = match host::http_send(&req) {
            Ok(r) => r,
            Err(e) => {
                if let Some((pool, key_id)) = &acquired {
                    host::keypool_report(pool, key_id, "transient-error", None);
                }
                return result(Err(e));
            }
        };
        if let Some((pool, key_id)) = &acquired {
            let status = resp["status"].as_u64().unwrap_or(0);
            match status {
                200..=299 => host::keypool_report(pool, key_id, "ok", None),
                401 | 403 => host::keypool_report(pool, key_id, "unauthorized", None),
                429 => {
                    let retry_ms = header_str(&resp["headers"], "retry-after")
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(|s| s.saturating_mul(1000))
                        .or(Some(30_000));
                    host::keypool_report(pool, key_id, "rate-limited", retry_ms);
                }
                500..=599 => host::keypool_report(pool, key_id, "transient-error", None),
                _ => {}
            }
        }
        if provider_id != "rewrite" {
            // 直通：上游响应体句柄原样交回，字节不进 Wasm 内存（§3.2）
            return result(Ok(resp));
        }
        // 改写：先提前返回响应头 + 管道读端，再逐块把 `data: X` 改写成 `data: X!`
        let upstream = resp["body"].as_u64().unwrap_or(0) as u32;
        let (reader, writer) = host::body_new_pipe();
        host::early_return(&json!({"ok": {"status": 200, "headers": [], "body": reader}}));
        let mut buf = vec![0u8; 4096];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match host::body_read_chunk(upstream, &mut buf) {
                Ok(Some(n)) => pending.extend_from_slice(&buf[..n]),
                Ok(None) => break,
                Err(e) => {
                    host::body_finish(writer, Some(&e));
                    return None;
                }
            }
            while let Some(pos) = pending.windows(2).position(|w| w == b"\n\n") {
                let event: Vec<u8> = pending.drain(..pos + 2).collect();
                let line = String::from_utf8_lossy(&event);
                let out = format!("{}!\n\n", line.trim_end());
                if host::body_write_chunk(writer, out.as_bytes()).is_err() {
                    return None;
                }
            }
        }
        host::body_drop(upstream);
        host::body_finish(writer, None);
        None
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn provider_call(_: Value) -> Option<Value> {
        None
    }

    // ------------------------------------------------------------ router / mcp-hub：总线链式调用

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
            "openai" | "openai_chat" => "openai_chat".into(),
            "responses" | "openai_responses" => "openai_responses".into(),
            "anthropic" => "anthropic".into(),
            "gemini" => "gemini".into(),
            other => other.to_string(),
        }
    }

    /// `route-ctx.next = {slot, method, payload}` 时经总线转发；设置 `router_mode = "decision_fixture"`
    /// 时支撑切片 1 宿主契约 E2E；若 settings 配置了 `routes` 则执行两档（同协议优先 + 可转换异协议次选）
    /// 选路与 `list-models`；若 settings 配置了 `candidates` 则直接返回候选；否则返回默认候选。
    #[cfg(target_arch = "wasm32")]
    fn select_candidates(args: Value) -> Option<Value> {
        let ctx = &args["route-ctx"];
        let cfg = host::settings("default", None).unwrap_or(Value::Null);
        if cfg.get("router_mode").and_then(Value::as_str) == Some("decision_fixture") {
            return result(decision_fixture_route(&cfg, ctx));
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
                        let p = norm_router_proto(
                            c.get("protocol")
                                .and_then(Value::as_str)
                                .unwrap_or("openai_chat"),
                        );
                        if !protos.contains(&p) {
                            protos.push(p);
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
            let Some(route) = routes
                .iter()
                .find(|r| r.get("name").and_then(Value::as_str) == Some(model))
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
                let cand_proto = c.get("protocol").and_then(Value::as_str).map(norm_router_proto);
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
                if is_peer && cand_proto.is_none() {
                    tier1.push(emitted);
                    continue;
                }
                let eff_proto = cand_proto.unwrap_or_else(|| "openai_chat".into());
                if eff_proto == inbound {
                    emitted["protocol"] = Value::String(eff_proto);
                    tier1.push(emitted);
                } else if cand_allow_tx && translatable.iter().any(|t| t == &eff_proto) {
                    emitted["protocol"] = Value::String(eff_proto);
                    tier2.push(emitted);
                }
            }
            tier1.extend(tier2);
            return result(Ok(Value::Array(tier1)));
        }
        if let Some(cands) = cfg.get("candidates").filter(|v| v.is_array()) {
            return result(Ok(cands.clone()));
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
}

#[cfg(feature = "local")]
mod local {
    use super::*;

    zenpie_plugin::abi_section!("agent-plugin");

    zenpie_plugin::export!("agent", "list-agents", list_agents);
    zenpie_plugin::export!("agent", "detect", detect);
    zenpie_plugin::export!("agent", "plan-sync", plan_sync);
    zenpie_plugin::export!("agent", "plan-unsync", unsupported);

    fn list_agents(_: Value) -> Option<Value> {
        result(Ok(json!([{"id": "codex"}])))
    }

    /// 只读探测：`input.paths` 逐个读，`input.binary` 定位二进制。
    #[cfg(target_arch = "wasm32")]
    fn detect(args: Value) -> Option<Value> {
        let _ = str_of(&args, "agent-id");
        let mut files = serde_json::Map::new();
        // detect 的 WIT 参数只有 agent-id；探测目标用约定路径
        for path in [
            "$HOME/.codex/config.toml",
            "$HOME/.codex/escape/secret.txt",
            "$HOME/.ssh/id_rsa",
        ] {
            let v = match host::read_text_file(path, 4096) {
                Ok(Some(text)) => json!({"ok": text}),
                Ok(None) => json!({"ok": null}),
                Err(e) => json!({"err": e.code}),
            };
            files.insert(path.to_string(), v);
        }
        let listing = host::list_dir("$HOME/.codex").map_err(|e| e.code);
        let binary = host::probe_binary("codex").map_err(|e| e.code);
        let denied_binary = host::probe_binary("bash").map_err(|e| e.code);
        result(Ok(json!({
            "files": files,
            "list": format!("{listing:?}"),
            "binary": format!("{binary:?}"),
            "denied-binary": format!("{denied_binary:?}"),
        })))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn detect(_: Value) -> Option<Value> {
        None
    }

    /// 返回标准 `SyncPlan`：MCP 地址写进 TOML（或 `zenpie_desktop::agent_sync` 传入 `gateway` 时写出模型目录），规则写进 `AGENTS.md` 受管区块。
    fn plan_sync(args: Value) -> Option<Value> {
        let input = &args["input"];
        if let Some(gw) = input.get("gateway").filter(|v| v.is_object()) {
            let mut ops = vec![json!({
                "kind": "edit_structured",
                "path": "$HOME/.codex/zenpie-gateway.json",
                "format": "jsonc",
                "edits": [
                    {"keys": ["base_url"], "value": gw["base_url"]},
                    {"keys": ["models"], "value": gw["models"]},
                    {"keys": ["model_details"], "value": gw.get("model_details").cloned().unwrap_or_else(|| json!([]))}
                ]
            })];
            if let Some(rules) = input.get("rules").filter(|r| !r.is_null()) {
                ops.push(json!({
                    "kind": "edit_managed_markdown",
                    "path": "$HOME/.codex/AGENTS.md",
                    "body": rules
                }));
            }
            return result(Ok(json!({
                "agent": "agent-codex",
                "operations": ops
            })));
        }
        result(Ok(json!({
            "agent": "agent-codex",
            "operations": [
                {"kind": "edit_structured", "path": "$HOME/.codex/config.toml", "format": "toml",
                 "edits": [{"keys": ["mcp_servers", "zenpie", "url"], "value": input["mcp_url"]}]},
                {"kind": "edit_managed_markdown", "path": "$HOME/.codex/AGENTS.md", "body": input["rules"]}
            ]
        })))
    }
}
