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

zenpie_plugin::export!("ui-decl", "describe", describe);
zenpie_plugin::export!("ui-decl", "render-view", describe);
zenpie_plugin::export!("ui-decl", "invoke-action", unsupported);

fn describe(_: Value) -> Option<Value> {
    result(Ok(json!({
        "layout": "master_detail",
        "nodes": [{"type": "section", "title": "Fixture", "children": [
            {"type": "key_value", "label": "status", "value": "ok"}
        ]}]
    })))
}

#[cfg(not(feature = "local"))]
mod gateway {
    use super::*;

    zenpie_plugin::abi_section!(
        "provider-plugin",
        "router-plugin",
        "mcp-hub-plugin",
        "observer-plugin"
    );

    // ------------------------------------------------------------ observer：行为开关

    zenpie_plugin::export!("observer", "on-event", on_event);
    zenpie_plugin::export!("observer", "flush", flush);

    fn flush(_: Value) -> Option<Value> {
        result(Ok(Value::Null))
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
            "bus" => result(host::bus_invoke(
                str_of(&payload, "slot"),
                str_of(&payload, "method"),
                &payload["payload"],
            )),
            "keypool" => {
                let pool = str_of(&payload, "pool");
                result(host::keypool_acquire(pool).map(|(key_id, _)| {
                    if let Some(outcome) = payload["report"].as_str() {
                        host::keypool_report(pool, &key_id, outcome, payload["retry-after-ms"].as_u64());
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
            "large" => result(Ok(json!("x".repeat(payload["n"].as_u64().unwrap_or(0) as usize)))),
            other => result(Err(PluginError::invalid_input(format!("unknown event `{other}`")))),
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
            other => Err(PluginError::invalid_input(format!("unknown storage op `{other}`"))),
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
                    Err(PluginError::quota_exhausted("upstream rate limited", Some(30_000)))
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

    // ------------------------------------------------------------ provider：直通与流式改写

    zenpie_plugin::export!("provider", "list-providers", list_providers);
    zenpie_plugin::export!("provider", "authorize", unsupported);
    zenpie_plugin::export!("provider", "finish", unsupported);
    zenpie_plugin::export!("provider", "refresh", unsupported);
    zenpie_plugin::export!("provider", "models", unsupported);
    zenpie_plugin::export!("provider", "call", provider_call);
    zenpie_plugin::export!("provider", "quota", unsupported);

    fn list_providers(_: Value) -> Option<Value> {
        result(Ok(json!([{"id": "passthrough"}, {"id": "rewrite"}])))
    }

    #[cfg(target_arch = "wasm32")]
    fn provider_call(args: Value) -> Option<Value> {
        let resp = match host::http_send(&args["req"]) {
            Ok(r) => r,
            Err(e) => return result(Err(e)),
        };
        if str_of(&args, "provider-id") == "passthrough" {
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

    /// `route-ctx.next = {slot, method, payload}` 时经总线转发，否则返回默认候选。
    #[cfg(target_arch = "wasm32")]
    fn select_candidates(args: Value) -> Option<Value> {
        forward(json!({"ctx": args["route-ctx"]}))
    }

    #[cfg(target_arch = "wasm32")]
    fn forward(args: Value) -> Option<Value> {
        let next = &args["ctx"]["next"];
        if next.is_null() {
            return result(Ok(json!(["default"])));
        }
        result(host::bus_invoke(str_of(next, "slot"), str_of(next, "method"), &next["payload"]))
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
        for path in ["$HOME/.codex/config.toml", "$HOME/.codex/escape/secret.txt", "$HOME/.ssh/id_rsa"] {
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

    /// 返回标准 `SyncPlan`：MCP 地址写进 TOML，规则写进 `AGENTS.md` 受管区块。
    fn plan_sync(args: Value) -> Option<Value> {
        let input = &args["input"];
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
