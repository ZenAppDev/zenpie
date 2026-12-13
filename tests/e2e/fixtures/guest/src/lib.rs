//! E2E 夹具插件。
//!
//! 网关变体实现 provider / router / mcp-hub / middleware / observer 五个 world
//! （`mcp-hub.call-tool` 演示 KeyPool + 受控 HTTP，即反射为 MCP 工具的联网搜索形态）；
//! `local` 变体只实现 agent world（导入 `host-local-probe`，网关插件不允许）；
//! `protocol` 变体实现 ABI `1.1` 的 `protocol-plugin`。
//!
//! `observer.on-event` 的 `event-type` 是一个「行为开关」，让测试能触发运行时的各条路径。

use serde_json::{Value, json};
use zenpie_plugin::{PluginError, result};

#[cfg(all(target_arch = "wasm32", feature = "local"))]
use zenpie_plugin::guest::host;

pub(crate) fn unsupported(_: Value) -> Option<Value> {
    result(Err(PluginError::unsupported("fixture: not implemented")))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// 最小 Base64 编码（避免为夹具引入额外依赖）。
#[cfg(all(target_arch = "wasm32", not(feature = "local")))]
pub(crate) fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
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

// ---------------------------------------------------------------- ui-decl（所有 world 共用）

#[cfg(all(not(feature = "local"), not(feature = "protocol")))]
zenpie_plugin::export!("ui-decl", "describe", describe);
#[cfg(all(not(feature = "local"), not(feature = "protocol")))]
zenpie_plugin::export!("ui-decl", "render-view", describe);
#[cfg(all(not(feature = "local"), not(feature = "protocol")))]
zenpie_plugin::export!("ui-decl", "invoke-action", gateway::invoke_action);

#[cfg(feature = "local")]
zenpie_plugin::export!("ui-decl", "describe", describe);
#[cfg(feature = "local")]
zenpie_plugin::export!("ui-decl", "render-view", describe);
#[cfg(feature = "local")]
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
mod gateway;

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
