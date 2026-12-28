use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zenpie_api::{
    AddMcpServerRequest, HubMcpPrepareAddRequest, HubMcpPrepareUpdateRequest,
    HubProviderStdDeleteRequest, HubProviderStdSaveRequest, HubRouterSaveRequest,
    McpAuthHeaderInput, McpEnvInput, McpOAuthAppInput, McpServerInfo, PluginState,
    PreparedMcpSecretDto, UpdateMcpServerRequest, paths,
};
use zenpie_core::router::RouterConfig;
use zenpie_host::Slot;
use zenpie_host::wasm::unwrap_result;

use super::Shared;
use super::admin::{AdminError, AdminResult};
use crate::gateway::Json;

fn bad_req(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
}

fn opt_trimmed_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn string_vec(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn secrets_meta_json(secrets: &[PreparedMcpSecretDto]) -> Vec<Value> {
    secrets
        .iter()
        .map(|sec| {
            let has_value = sec.secret.as_deref().is_some_and(|v| !v.is_empty());
            json!({
                "kind": sec.kind,
                "name": sec.name,
                "bearer": sec.bearer,
                "has_value": has_value,
                "keep_existing": sec.existing_pool.is_some() && sec.has_existing_secret && !has_value,
            })
        })
        .collect()
}

fn split_prepared_secrets(
    secrets: &[PreparedMcpSecretDto],
) -> (Vec<McpAuthHeaderInput>, Vec<McpEnvInput>, Option<String>) {
    let mut headers = Vec::new();
    let mut env = Vec::new();
    let mut oauth_client_secret = None;
    for s in secrets {
        if s.kind == "oauth_client_secret" {
            if let Some(sec) = s.secret.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                oauth_client_secret = Some(sec.to_string());
            }
            continue;
        }
        let name = s.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        if s.kind == "env" {
            env.push(McpEnvInput {
                label: Some(name.clone()),
                name,
                pool: s.existing_pool.clone(),
                secret: s.secret.as_ref().filter(|v| !v.is_empty()).cloned(),
            });
        } else {
            headers.push(McpAuthHeaderInput {
                label: Some(name.clone()),
                name,
                bearer: s.bearer,
                pool: s.existing_pool.clone(),
                secret: s
                    .secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string),
            });
        }
    }
    (headers, env, oauth_client_secret)
}

fn oauth_input_from_prepared(
    prepared: &Map<String, Value>,
    client_secret: Option<String>,
) -> Option<McpOAuthAppInput> {
    let oauth_obj = prepared.get("oauth").and_then(Value::as_object)?;
    let enabled = oauth_obj
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let clear_client_secret = oauth_obj
        .get("clear_client_secret")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let callback_port = oauth_obj
        .get("callback_port")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .filter(|p| *p > 0);
    Some(McpOAuthAppInput {
        enabled,
        client_id: opt_trimmed_str(oauth_obj, "client_id"),
        client_secret: if clear_client_secret {
            None
        } else {
            client_secret
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        },
        clear_client_secret,
        callback_port,
        scopes: opt_trimmed_str(oauth_obj, "scopes")
            .or_else(|| opt_trimmed_str(oauth_obj, "custom_scopes")),
    })
}

fn add_request_from_prepared(
    plugin_id: &str,
    prepared: &Value,
    secrets: &[PreparedMcpSecretDto],
    agents: Vec<String>,
) -> Result<AddMcpServerRequest, String> {
    let obj = prepared
        .as_object()
        .ok_or_else(|| "插件返回的 MCPs 配置格式无效".to_string())?;
    let transport = opt_trimmed_str(obj, "transport").unwrap_or_else(|| "http".to_string());
    let id = opt_trimmed_str(obj, "id");
    let label = opt_trimmed_str(obj, "label").unwrap_or_default();
    let url = opt_trimmed_str(obj, "url").unwrap_or_default();
    let command = opt_trimmed_str(obj, "command");
    let args = string_vec(obj, "args");
    let (auth_headers, env, oauth_secret) = split_prepared_secrets(secrets);
    if transport == "stdio" {
        Ok(AddMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            id,
            label,
            url: String::new(),
            command,
            args,
            env,
            auth_headers: Vec::new(),
            agents,
            oauth: None,
        })
    } else {
        let oauth = oauth_input_from_prepared(obj, oauth_secret);
        Ok(AddMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            id,
            label,
            url,
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_headers,
            agents,
            oauth,
        })
    }
}

fn update_request_from_prepared(
    plugin_id: &str,
    prepared: &Value,
    secrets: &[PreparedMcpSecretDto],
) -> Result<UpdateMcpServerRequest, String> {
    let obj = prepared
        .as_object()
        .ok_or_else(|| "插件返回的 MCPs 配置格式无效".to_string())?;
    let transport = opt_trimmed_str(obj, "transport").unwrap_or_else(|| "http".to_string());
    let label = opt_trimmed_str(obj, "label");
    let (auth_headers, env, oauth_secret) = split_prepared_secrets(secrets);
    if transport == "stdio" {
        Ok(UpdateMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            label,
            command: opt_trimmed_str(obj, "command"),
            args: Some(string_vec(obj, "args")),
            env: Some(env),
            ..UpdateMcpServerRequest::default()
        })
    } else {
        let oauth = oauth_input_from_prepared(obj, oauth_secret).or_else(|| {
            matches!(
                opt_trimmed_str(obj, "auth_mode").as_deref(),
                Some("none" | "headers")
            )
            .then(|| McpOAuthAppInput {
                enabled: false,
                ..McpOAuthAppInput::default()
            })
        });
        Ok(UpdateMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            label,
            url: opt_trimmed_str(obj, "url"),
            auth_headers: Some(auth_headers),
            oauth,
            ..UpdateMcpServerRequest::default()
        })
    }
}

async fn invoke_ui_raw(
    s: &Arc<Shared>,
    plugin_id: &str,
    method: &str,
    args: Value,
) -> Result<Value, AdminError> {
    if s.is_local_plugin(plugin_id)
        && let Some(host) = &s.local_host
    {
        return host
            .ui_call(plugin_id, method, args)
            .await
            .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string()));
    }
    let plugin = s.loader.plugin(plugin_id).await.map_err(|e| {
        AdminError::new(StatusCode::BAD_REQUEST, "plugin_unavailable", e.to_string())
    })?;
    let scope = if s.loader.has_slot(plugin_id, Slot::Provider) {
        zenpie_x::proxy::ProxyScope::Inference {
            agent_id: None,
            plugin_id,
            provider_id: None,
        }
    } else {
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(plugin_id),
        }
    };
    let out = plugin
        .call(
            &s.call_ctx_for_scope(Duration::from_secs(15), scope),
            "ui-decl",
            method,
            zenpie_x::json::to_vec(&args).unwrap_or_default(),
        )
        .await
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "plugin_error", e.to_string()))?;
    unwrap_result(out.value.unwrap_or(Value::Null))
        .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, e.code.as_wit(), e.message))
}

async fn invoke_ui_action(
    s: &Arc<Shared>,
    plugin_id: &str,
    module: &str,
    call: Value,
) -> Result<Value, AdminError> {
    invoke_ui_raw(
        s,
        plugin_id,
        "invoke-action",
        json!({ "module": module, "call": call }),
    )
    .await
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CustomProviderPreset {
    #[serde(default)]
    id: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    builtin: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CustomProviderPresetsMeta {
    #[serde(default)]
    builtins: Vec<CustomProviderPreset>,
    #[serde(default)]
    presets: Vec<CustomProviderPreset>,
}

fn normalize_std_protocol(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        "openai".into()
    } else {
        lower
    }
}

fn host_from_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.bytes().any(|b| b.is_ascii_control())
        || trimmed.chars().any(char::is_whitespace)
    {
        return None;
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim()
        .to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn parse_builtin_presets(value: &Value) -> Vec<CustomProviderPreset> {
    let root = value.get("data").unwrap_or(value);
    let mut meta: CustomProviderPresetsMeta =
        zenpie_x::json::from_value(root.clone()).unwrap_or_default();
    let clean = |items: &mut Vec<CustomProviderPreset>| {
        items.retain(|p| !p.id.trim().is_empty());
        for p in items {
            p.id = p.id.trim().to_string();
            p.label = if p.label.trim().is_empty() {
                p.id.clone()
            } else {
                p.label.trim().to_string()
            };
            p.kind = normalize_std_protocol(&p.kind);
            p.base_url = p.base_url.trim().to_string();
        }
    };
    clean(&mut meta.builtins);
    clean(&mut meta.presets);
    if meta.builtins.is_empty() && !meta.presets.is_empty() {
        meta.builtins = meta.presets.into_iter().filter(|p| p.builtin).collect();
    }
    meta.builtins
}

fn std_instance_entry(label: &str, protocol: &str, base_url: &str) -> Value {
    json!({"kind": protocol, "base_url": base_url, "label": label})
}

fn provider_std_instance_map(
    settings: &Value,
    builtins: &[CustomProviderPreset],
) -> (Value, Map<String, Value>) {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let mut map = match next.get_mut("instances").map(Value::take) {
        Some(Value::Object(map)) => map,
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| {
                let id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_string();
                Some((id, item))
            })
            .collect(),
        _ => Map::new(),
    };
    if map.is_empty() {
        for b in builtins.iter().filter(|b| !b.id.trim().is_empty()) {
            map.insert(
                b.id.clone(),
                std_instance_entry(&b.label, &b.kind, &b.base_url),
            );
        }
    }
    (next, map)
}

async fn resolve_custom_instances_plugin_id(
    s: &Arc<Shared>,
    requested: &str,
) -> Result<String, AdminError> {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        if !s.plugin_has_slot(trimmed, Slot::Provider) {
            return Err(bad_req(format!(
                "插件 `{trimmed}` 未安装或未声明 provider 槽位"
            )));
        }
        return Ok(trimmed.to_string());
    }
    let plugins = s.plugin_infos();
    if let Some(pl) = plugins.iter().find(|p| {
        matches!(p.state, PluginState::Active { .. })
            && p.capabilities
                .get("supports_custom_instances")
                .and_then(Value::as_bool)
                == Some(true)
    }) {
        return Ok(pl.id.clone());
    }
    let mut listed = BTreeSet::new();
    for pl in plugins.iter().filter(|p| {
        matches!(p.state, PluginState::Active { .. })
            && p.slots.iter().any(|sl| sl.slot == "provider")
    }) {
        if !listed.insert(pl.id.clone()) {
            continue;
        }
        if let Ok(desc_val) =
            invoke_ui_raw(s, &pl.id, "describe", json!({"module": "default"})).await
            && let Ok(desc) = zenpie_x::json::from_value::<zenpie_api::PluginUiDescribe>(desc_val)
            && desc.actions.iter().any(|a| a.id == "list_presets")
        {
            return Ok(pl.id.clone());
        }
    }
    Err(bad_req("未安装支持自定义接口的模型供应商插件"))
}

async fn resolve_router_plugin_id(s: &Arc<Shared>, requested: &str) -> Result<String, AdminError> {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
    }
    s.bus
        .active(Slot::Router)
        .map(|r| r.plugin_id)
        .or_else(|| {
            s.plugin_infos()
                .into_iter()
                .find(|p| {
                    matches!(p.state, PluginState::Active { .. })
                        && p.slots.iter().any(|sl| sl.slot == "router")
                })
                .map(|p| p.id)
        })
        .ok_or_else(|| bad_req("未安装或未启用路由组件"))
}

async fn load_instance_settings_and_builtins(
    s: &Arc<Shared>,
    plugin_id: &str,
) -> Result<(String, Value, Vec<CustomProviderPreset>), AdminError> {
    let target_pid = resolve_custom_instances_plugin_id(s, plugin_id).await?;
    let current = {
        let cfg = s.config();
        crate::gateway::state::synthesize_router_settings(&cfg, &s.bus, &target_pid, "default")
    };
    let builtins = if current
        .get("instances")
        .and_then(Value::as_object)
        .is_none_or(|m| m.is_empty())
    {
        invoke_ui_action(
            s,
            &target_pid,
            "default",
            json!({ "action": "list_presets", "input": {} }),
        )
        .await
        .map(|v| parse_builtin_presets(&v))
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok((target_pid, current, builtins))
}

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::HUB_MCP_PREPARE_ADD, post(mcp_prepare_add))
        .route(paths::HUB_MCP_PREPARE_UPDATE, post(mcp_prepare_update))
        .route(paths::HUB_PROVIDER_STD_SAVE, post(provider_std_save))
        .route(paths::HUB_PROVIDER_STD_DELETE, post(provider_std_delete))
        .route(paths::HUB_ROUTER_SAVE, post(router_save))
}

async fn mcp_prepare_add(
    State(s): State<Arc<Shared>>,
    Json(req): Json<HubMcpPrepareAddRequest>,
) -> AdminResult<McpServerInfo> {
    let call = json!({
        "action": "prepare_mcp_server",
        "input": {
            "mode": "add",
            "values": Value::Object(req.values),
            "secrets": secrets_meta_json(&req.secrets),
        }
    });
    let prepared = invoke_ui_action(&s, &req.plugin_id, "default", call).await?;
    let add_req = add_request_from_prepared(&req.plugin_id, &prepared, &req.secrets, req.agents)
        .map_err(bad_req)?;
    super::mcp_servers::add_server(State(s), Json(add_req)).await
}

async fn mcp_prepare_update(
    State(s): State<Arc<Shared>>,
    Json(req): Json<HubMcpPrepareUpdateRequest>,
) -> AdminResult<McpServerInfo> {
    let call = json!({
        "action": "prepare_mcp_server",
        "input": {
            "mode": "edit",
            "values": Value::Object(req.values),
            "secrets": secrets_meta_json(&req.secrets),
        }
    });
    let prepared = invoke_ui_action(&s, &req.plugin_id, "default", call).await?;
    let upd_req =
        update_request_from_prepared(&req.plugin_id, &prepared, &req.secrets).map_err(bad_req)?;
    super::mcp_servers::update_server(State(s), Path(req.server_id), Json(upd_req)).await
}

async fn provider_std_save(
    State(s): State<Arc<Shared>>,
    Json(req): Json<HubProviderStdSaveRequest>,
) -> AdminResult<Value> {
    let id = req.id.trim().to_ascii_lowercase();
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(bad_req(
            "接口标识不能为空，且仅允许小写字母、数字、`-` 与 `_`",
        ));
    }
    let base_url = req.base_url.trim().to_string();
    let host = host_from_url(&base_url)
        .ok_or_else(|| bad_req("接口地址必须以 https:// 或 http:// 开头"))?;
    let host = crate::gateway::state::validate_allow_host(&host)?;
    let label = if req.label.trim().is_empty() {
        id.clone()
    } else {
        req.label.trim().to_string()
    };
    let protocol = normalize_std_protocol(&req.protocol);
    let (target_pid, current, builtins) =
        load_instance_settings_and_builtins(&s, &req.plugin_id).await?;
    let (mut next, mut map) = provider_std_instance_map(&current, &builtins);
    map.insert(id.clone(), std_instance_entry(&label, &protocol, &base_url));
    next["instances"] = Value::Object(map);
    let saved = next.clone();
    s.mutate_config("plugin.settings", |cfg| {
        crate::gateway::state::grant_host(cfg, &target_pid, &host)?;
        cfg.plugin_settings
            .entry(target_pid.clone())
            .or_default()
            .insert("default".into(), next);
        Ok(())
    })?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": target_pid, "module": "default"}),
    );
    Ok(Json(
        json!({"ok": true, "id": id, "plugin_id": target_pid, "settings": saved}),
    ))
}

async fn provider_std_delete(
    State(s): State<Arc<Shared>>,
    Json(req): Json<HubProviderStdDeleteRequest>,
) -> AdminResult<Value> {
    let id = req.id.trim().to_string();
    let (target_pid, current, builtins) =
        load_instance_settings_and_builtins(&s, &req.plugin_id).await?;
    let (mut next, mut map) = provider_std_instance_map(&current, &builtins);
    map.remove(&id);
    next["instances"] = Value::Object(map);
    let saved = next.clone();
    s.mutate_config("plugin.settings", |cfg| {
        cfg.plugin_settings
            .entry(target_pid.clone())
            .or_default()
            .insert("default".into(), next);
        Ok(())
    })?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": target_pid, "module": "default"}),
    );
    Ok(Json(
        json!({"ok": true, "id": id, "plugin_id": target_pid, "settings": saved}),
    ))
}

fn persist_router_save(s: &Shared, target_pid: &str, next: Value) -> Result<Value, AdminError> {
    if !next.is_object() {
        return Err(bad_req("路由设置必须是 JSON 对象"));
    }
    let parsed_router = RouterConfig::from_legacy_value(&next);
    let saved = s.mutate_config("router.updated", |cfg| {
        cfg.plugin_settings
            .entry(target_pid.to_string())
            .or_default()
            .insert("default".into(), next);
        crate::gateway::state::apply_router_config(cfg, &[target_pid], parsed_router)?;
        Ok(cfg.settings(target_pid, "default"))
    })?;
    Ok(saved)
}

async fn router_save(
    State(s): State<Arc<Shared>>,
    Json(req): Json<HubRouterSaveRequest>,
) -> AdminResult<Value> {
    let target_pid = resolve_router_plugin_id(&s, &req.plugin_id).await?;
    let validated = invoke_ui_action(&s, &target_pid, "default", req.validate_call).await?;
    let saved = persist_router_save(&s, &target_pid, req.next)?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": target_pid, "module": "default"}),
    );
    s.emit("router.updated", json!({"plugin_id": target_pid}));
    Ok(Json(
        json!({"ok": true, "plugin_id": target_pid, "validated": validated, "settings": saved}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::state::test_support::{new_test_gateway, register_test_plugin};

    #[tokio::test]
    async fn provider_std_save_requires_provider_slot_and_valid_allow_host() {
        let gw = new_test_gateway("hub-b4", false);
        register_test_plugin(&gw.shared, "provider-std", Slot::Provider);
        register_test_plugin(&gw.shared, "mcp-bridge", Slot::Mcp);

        // Pre-populate non-empty instances map so load_instance_settings_and_builtins skips plugin RPC.
        gw.shared
            .mutate_config("seed", |cfg| {
                for pid in ["provider-std", "mcp-bridge"] {
                    cfg.plugin_settings.entry(pid.into()).or_default().insert(
                        "default".into(),
                        json!({"instances": {"seed": {"kind": "openai", "base_url": "https://api.openai.com/v1", "label": "Seed"}}}),
                    );
                }
                Ok(())
            })
            .expect("seed settings");

        // 1. Non-provider plugin_id must be rejected.
        let non_provider = provider_std_save(
            State(Arc::clone(&gw.shared)),
            Json(HubProviderStdSaveRequest {
                plugin_id: "mcp-bridge".into(),
                id: "my-api".into(),
                label: "My API".into(),
                protocol: "openai".into(),
                base_url: "https://api.example.com/v1".into(),
            }),
        )
        .await;
        assert!(
            non_provider.is_err(),
            "provider_std_save must reject non-provider plugin_id"
        );
        assert!(
            !gw.shared.config().granted_hosts.contains_key("mcp-bridge"),
            "non-provider plugin must not receive granted_hosts"
        );

        // 2. Uninstalled plugin_id must be rejected.
        let missing = provider_std_save(
            State(Arc::clone(&gw.shared)),
            Json(HubProviderStdSaveRequest {
                plugin_id: "ghost-plugin".into(),
                id: "my-api".into(),
                label: "My API".into(),
                protocol: "openai".into(),
                base_url: "https://api.example.com/v1".into(),
            }),
        )
        .await;
        assert!(
            missing.is_err(),
            "provider_std_save must reject unknown plugin_id"
        );

        // 3. Invalid allow_host (wildcard / underscore / bad label) must be rejected even for a real provider plugin.
        for bad_url in [
            "https://*.evil.com/v1",
            "https://bad_host.example.com/v1",
            "https://-bad.example.com/v1",
        ] {
            let res = provider_std_save(
                State(Arc::clone(&gw.shared)),
                Json(HubProviderStdSaveRequest {
                    plugin_id: "provider-std".into(),
                    id: "bad-host".into(),
                    label: "Bad".into(),
                    protocol: "openai".into(),
                    base_url: bad_url.into(),
                }),
            )
            .await;
            assert!(
                res.is_err(),
                "provider_std_save must reject invalid host in {bad_url}"
            );
        }
        assert!(
            gw.shared
                .config()
                .granted_hosts
                .get("provider-std")
                .is_none_or(Vec::is_empty),
            "invalid hosts must not be written to granted_hosts"
        );

        // 4. Valid provider plugin + valid host succeeds.
        provider_std_save(
            State(Arc::clone(&gw.shared)),
            Json(HubProviderStdSaveRequest {
                plugin_id: "provider-std".into(),
                id: "good-api".into(),
                label: "Good".into(),
                protocol: "openai".into(),
                base_url: "https://api.example.com/v1".into(),
            }),
        )
        .await
        .expect("valid provider_std_save should succeed");
        assert_eq!(
            gw.shared.config().granted_hosts.get("provider-std"),
            Some(&vec!["api.example.com".to_string()])
        );
    }

    #[test]
    fn persist_router_save_strips_cross_zone_fallback_and_validates_efforts() {
        let gw = new_test_gateway("hub-b3-router-save", false);
        gw.shared
            .mutate_config("seed", |cfg| {
                cfg.router.routes = vec![zenpie_core::router::RouteGroupConfig {
                    name: "keep-cross".into(),
                    allow_cross_zone_fallback: true,
                    ..Default::default()
                }];
                Ok(())
            })
            .expect("seed");

        let saved = persist_router_save(
            &gw.shared,
            "router-basic",
            json!({
                "routes": [
                    {"name": "keep-cross", "allow_cross_zone_fallback": false, "candidates": []},
                    {"name": "new-route", "allow_cross_zone_fallback": true, "candidates": []}
                ]
            }),
        )
        .expect("router_save should succeed with sanitized flags");

        let cfg = gw.shared.config();
        assert!(
            cfg.router
                .routes
                .iter()
                .find(|r| r.name == "keep-cross")
                .is_some_and(|r| r.allow_cross_zone_fallback)
        );
        assert!(
            cfg.router
                .routes
                .iter()
                .find(|r| r.name == "new-route")
                .is_some_and(|r| !r.allow_cross_zone_fallback)
        );
        let saved_new = saved["routes"]
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find(|r| r.get("name").and_then(Value::as_str) == Some("new-route"))
            })
            .expect("saved route present");
        assert_ne!(
            saved_new
                .get("allow_cross_zone_fallback")
                .and_then(Value::as_bool),
            Some(true)
        );

        let bad = persist_router_save(
            &gw.shared,
            "router-basic",
            json!({
                "routes": [
                    {"name": "bad", "reasoning_efforts": ["invalid-level"], "candidates": []}
                ]
            }),
        );
        assert!(
            bad.is_err(),
            "router_save must reject invalid reasoning_efforts"
        );
    }
}
