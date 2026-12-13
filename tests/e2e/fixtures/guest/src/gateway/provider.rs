//! 网关变体 `provider` 导出：直通、流式改写与额度查询模拟。

use serde_json::{Value, json};
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::PluginError;
use zenpie_plugin::result;

#[cfg(target_arch = "wasm32")]
use super::{header_str, upsert_header};
#[cfg(target_arch = "wasm32")]
use crate::str_of;
use crate::unsupported;
#[cfg(target_arch = "wasm32")]
use zenpie_plugin::guest::host;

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
        // 直通：上游响应体句柄原样交回，字节不进 Wasm 内存（docs/architecture/03-plugin-abi.md 的「宿主与插件之间怎么传数据」一节）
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
