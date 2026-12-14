//! 远程 MCP 服务管理面：列出、手动新增、修改连接/鉴权头、删除与连通性测试。
//!
//! 本模块仅保留宿主安全边界与薄 HTTP/配置提交逻辑：
//! - 传输 Schema 归一化、URL/Slug 去重及配置列表增删构型全部委托给活跃 `Slot::Mcp` 插件的
//!   `ui-decl#invoke-action`（`mcp-server-list-normalized` / `mcp-server-prepare-upsert` /
//!   `mcp-server-prepare-delete` / `mcp-server-check-duplicate`）；
//! - 凭据明文**严禁**传入插件或落入 `plugin_settings`，一律经 `GatewayConfig` + `MasterKey`
//!   在核内验证后以 `enc:v1:` 加密存入 KeyPool，`HttpPolicy` 与 `granted_hosts` 由宿主强控。

mod config;
pub(super) mod oauth;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{HeaderName, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use reqwest::Url;
use serde_json::{Value, json};
use zenpie_api::{
    AddMcpServerRequest, McpServerInfo, McpServerTestResult, McpServerToolInfo, PluginState,
    UpdateMcpServerRequest, paths,
};
use zenpie_core::config::GatewayConfig;
use zenpie_decl::{Targets, assignments_of};
use zenpie_host::bus::{ErrorCode, PluginError};
use zenpie_host::wasm::{HttpPolicy, unwrap_result};
use zenpie_host::{Capabilities, Slot};

use self::config::{
    PreparedUpsertCommit, commit_prepared_delete, commit_prepared_upsert,
    extract_env_secrets_and_meta, extract_header_secrets_and_meta, extract_oauth_secret_and_meta,
    normalized_record_to_info,
};
pub(super) use self::config::{
    PreparedUpsertCommit as RegistryUpsertCommit, commit_prepared_upsert as commit_registry_upsert,
    extract_header_secrets_and_meta as extract_registry_header_secrets_and_meta,
};
pub(super) use self::oauth::PendingMcpOAuthFlows;
use super::admin::{AdminError, AdminResult, redact_quota_message};
use super::{GatewayError, Shared};

pub(super) const MODULE: &str = "default";
const MAX_HEADERS: usize = 16;
const TEST_SERVER_BUDGET: Duration = Duration::from_secs(15);

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::MCP_SERVERS, get(list_servers).post(add_server))
        .route(
            "/api/v1/mcp/servers/{id}",
            put(update_server).delete(delete_server),
        )
        .route("/api/v1/mcp/servers/{id}/test", post(test_server))
        .merge(oauth::routes())
}

pub(super) fn invalid(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
}

pub(super) fn conflict_error(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::CONFLICT, "conflict", msg)
}

pub(super) fn safe_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && HeaderName::from_bytes(name.as_bytes()).is_ok()
        && !matches!(
            name,
            "host"
                | "content-type"
                | "content-length"
                | "accept"
                | "connection"
                | "transfer-encoding"
                | "upgrade"
                | "te"
                | "trailer"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authorization"
                | "mcp-session-id"
                | "mcp-protocol-version"
        )
}

/// 宿主侧 `HttpPolicy` + `dev_network` 端点 URL 安全校验：允许公网、内网与本机回环的 `http://` / `https://`，
/// 继续拒绝未替换占位符、`#fragment`、内联凭据与云元数据/链路本地/多播/`0.0.0.0`。
pub(super) fn validate_mcp_url(
    raw: &str,
    dev_network: bool,
) -> Result<(String, String), AdminError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(invalid("MCP 端点 URL 不能为空且长度不超过 2048"));
    }
    if trimmed.contains(['{', '}']) {
        return Err(invalid("MCP 端点 URL 不能包含未替换的占位符 `{...}`"));
    }
    let url = Url::parse(trimmed).map_err(|e| invalid(format!("MCP 端点 URL 无效：{e}")))?;
    if url.fragment().is_some() {
        return Err(invalid("MCP 端点 URL 不能包含 `#` 片段"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| invalid("MCP 端点 URL 缺少主机名"))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let policy = if dev_network {
        HttpPolicy::permissive_for_tests()
    } else {
        HttpPolicy::default()
    };
    let caps = Capabilities {
        allow_local_http: true,
        ..Capabilities::default()
    };
    policy
        .check(url.as_str(), &caps, std::slice::from_ref(&host))
        .map_err(|e| invalid(e.message))?;
    Ok((url.to_string(), host))
}

/// 返回当前激活的 `Slot::Mcp` 插件 ID（若未启用返回 `None`）。
pub(super) fn active_mcp_plugin_id(s: &Shared) -> Option<String> {
    s.plugin_infos()
        .into_iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|slot| slot.slot == "mcp")
        })
        .map(|p| p.id)
        .or_else(|| s.bus.active(Slot::Mcp).map(|r| r.plugin_id))
}

/// 动态解析当前激活的 `Slot::Mcp` 插件 ID（绝不硬编码特定插件 ID）。
pub(super) fn resolve_mcp_plugin_id(
    s: &Shared,
    requested: Option<&str>,
) -> Result<String, AdminError> {
    if let Some(id) = requested.map(str::trim).filter(|id| !id.is_empty()) {
        let active = s.plugin_infos().iter().any(|p| {
            p.id == id
                && matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|slot| slot.slot == "mcp")
        }) || s.bus.active(Slot::Mcp).is_some_and(|r| r.plugin_id == id);
        if active {
            return Ok(id.to_string());
        }
        return Err(invalid(format!("MCP 工具核心组件 `{id}` 未处于启用状态")));
    }
    active_mcp_plugin_id(s)
        .ok_or_else(|| invalid("尚未启用 MCP 工具核心组件，请先在插件市场安装并启用"))
}

pub(super) fn find_mcp_plugin_id_readonly(s: &Shared, cfg: &GatewayConfig) -> Option<String> {
    if let Some(active) = s
        .plugin_infos()
        .into_iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|slot| slot.slot == "mcp")
        })
        .map(|p| p.id)
    {
        return Some(active);
    }
    let has_servers_setting = |pid: &str| -> bool {
        cfg.plugin_settings
            .get(pid)
            .and_then(|mods| mods.get(MODULE))
            .and_then(|v| v.get("servers"))
            .is_some_and(Value::is_array)
    };
    cfg.active_plugins
        .iter()
        .find(|pid| has_servers_setting(pid))
        .cloned()
        .or_else(|| {
            cfg.plugin_settings
                .keys()
                .find(|pid| has_servers_setting(pid))
                .cloned()
        })
}

/// 调用指定 `Slot::Mcp` 插件的 `ui-decl#invoke-action`（优先真实 Wasm loader，测试时兼容总线 mock）。
pub(super) async fn invoke_mcp_ui_action(
    s: &Shared,
    plugin_id: &str,
    call: Value,
    budget: Duration,
) -> Result<Value, PluginError> {
    let call_ctx = s.call_ctx_for_scope(
        budget,
        zenpie_x::proxy::ProxyScope::McpAndTools {
            plugin_id: Some(plugin_id),
        },
    );
    let payload = serde_json::to_vec(&json!({
        "module": MODULE,
        "call": call,
    }))
    .unwrap_or_default();

    if let Ok(plugin) = s.loader.plugin(plugin_id).await {
        let out = plugin
            .call(&call_ctx, "ui-decl", "invoke-action", payload)
            .await
            .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
        return unwrap_result(out.value.unwrap_or(Value::Null));
    }

    if s.bus
        .active(Slot::Mcp)
        .is_some_and(|active| active.plugin_id == plugin_id)
    {
        let raw = s
            .bus
            .invoke(&call_ctx, Slot::Mcp, "ui-decl#invoke-action", &payload)
            .await
            .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
        let val: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        return unwrap_result(val);
    }

    Err(PluginError::new(
        ErrorCode::DeviceUnavailable,
        "MCP 工具核心组件当前不可用",
    ))
}

pub(super) fn map_plan_rejection(plan: &Value) -> Result<(), AdminError> {
    if plan.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let msg = plan
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("MCP 服务配置请求被拒绝");
    if plan.get("conflict").and_then(Value::as_bool) == Some(true) {
        return Err(conflict_error(msg));
    }
    if plan.get("not_found").and_then(Value::as_bool) == Some(true) {
        return Err(AdminError::from(GatewayError::NotFound(msg.to_string())));
    }
    Err(invalid(msg))
}

pub(super) fn map_action_err(e: PluginError) -> AdminError {
    if e.code == ErrorCode::Unsupported {
        return invalid("当前 MCP 工具核心组件版本暂不支持此操作，请更新插件");
    }
    match e.code {
        ErrorCode::InvalidInput | ErrorCode::StateMismatch => invalid(e.message),
        ErrorCode::NeedsReauth => {
            AdminError::new(StatusCode::BAD_GATEWAY, "needs_reauth", e.message)
        }
        ErrorCode::DeviceUnavailable => AdminError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "plugin_unavailable",
            e.message,
        ),
        _ => AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", e.message),
    }
}

pub(super) fn pool_snapshot_lists(
    cfg: &GatewayConfig,
    plugin_id: &str,
) -> (Vec<String>, Vec<String>) {
    let existing_pools: Vec<String> = cfg
        .keypools
        .get(plugin_id)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let pools_with_keys: Vec<String> = existing_pools
        .iter()
        .filter(|pool| cfg.has_pool_keys(plugin_id, pool))
        .cloned()
        .collect();
    (existing_pools, pools_with_keys)
}

async fn list_servers(State(s): State<Arc<Shared>>) -> AdminResult<Vec<McpServerInfo>> {
    let cfg = s.config();
    let Some(plugin_id) = find_mcp_plugin_id_readonly(&s, &cfg) else {
        return Ok(Json(Vec::new()));
    };
    let settings = cfg.settings(&plugin_id, MODULE);
    let raw_items = if let Ok(val) = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "mcp-server-list-normalized",
            "settings": settings,
            "plugin_id": plugin_id,
        }),
        TEST_SERVER_BUDGET,
    )
    .await
        && let Some(arr) = val.get("servers").and_then(Value::as_array)
    {
        arr.clone()
    } else {
        settings
            .get("servers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };

    let mut out = Vec::new();
    for rec in &raw_items {
        if let Some(info) = normalized_record_to_info(&s, &cfg, &plugin_id, rec)? {
            out.push(info);
        }
    }
    Ok(Json(out))
}

async fn add_server(
    State(s): State<Arc<Shared>>,
    Json(req): Json<AddMcpServerRequest>,
) -> AdminResult<McpServerInfo> {
    let plugin_id = resolve_mcp_plugin_id(&s, req.plugin_id.as_deref())?;
    if (req.command.is_some() || !req.args.is_empty() || !req.env.is_empty()) && !s.allow_stdio_mcp
    {
        return Err(invalid(
            "远程无头模式默认禁用 stdio MCP；如确需使用，请显式添加 --allow-stdio-mcp",
        ));
    }
    if req.command.is_some() && !req.url.trim().is_empty() {
        return Err(invalid("command 与 url 互斥，请只选择一种 MCP 传输"));
    }
    if req.command.is_some() && req.oauth.as_ref().is_some_and(|o| o.enabled) {
        return Err(invalid("本机 stdio MCP 服务不支持 OAuth 2.1 授权"));
    }
    let validated_url = if req.command.is_some() {
        None
    } else {
        Some(validate_mcp_url(&req.url, s.dev_network)?)
    };

    let (header_slots, header_meta) = extract_header_secrets_and_meta(&req.auth_headers)?;
    let (env_slots, env_meta) = extract_env_secrets_and_meta(&req.env)?;
    let (oauth_slot, oauth_meta) = extract_oauth_secret_and_meta(req.oauth.as_ref())?;

    let cfg0 = s.config();
    let settings0 = cfg0.settings(&plugin_id, MODULE);
    let (existing_pools, pools_with_keys) = pool_snapshot_lists(&cfg0, &plugin_id);

    let plan = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "mcp-server-prepare-upsert",
            "mode": "add",
            "settings": settings0,
            "existing_pools": existing_pools,
            "pools_with_keys": pools_with_keys,
            "allow_local": s.dev_network,
            "id": req.id,
            "label": req.label,
            "url": validated_url.as_ref().map(|(u, _)| u.as_str()).unwrap_or(req.url.as_str()),
            "command": req.command,
            "args": if req.args.is_empty() { Value::Null } else { json!(req.args) },
            "auth_headers": header_meta,
            "env": env_meta,
            "oauth": oauth_meta,
            "agents": req.agents,
        }),
        TEST_SERVER_BUDGET,
    )
    .await
    .map_err(map_action_err)?;
    map_plan_rejection(&plan)?;

    if !s.allow_stdio_mcp && plan.get("transport").and_then(Value::as_str) != Some("http") {
        return Err(invalid("未开启 --allow-stdio-mcp 时禁止写入 stdio MCP"));
    }
    if let Some(u) = plan.get("url").and_then(Value::as_str) {
        let _ = validate_mcp_url(u, s.dev_network)?;
    }

    let master_key = s.key.clone();
    let host_from_req = validated_url.as_ref().map(|(_, h)| h.as_str());
    let res = s.mutate_config("mcp.server_added", |cfg| {
        commit_prepared_upsert(
            cfg,
            &PreparedUpsertCommit {
                master_key: &master_key,
                plugin_id: &plugin_id,
                expected_settings: &settings0,
                plan: &plan,
                header_slots: &header_slots,
                env_slots: &env_slots,
                oauth_secret_slot: oauth_slot.as_ref(),
                validated_host: host_from_req,
            },
        )
    })?;
    let id = res.id;

    s.rebuild_keypools()?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    s.emit("keypool.changed", json!({"plugin": plugin_id}));

    let cfg = s.config();
    let settings = cfg.settings(&plugin_id, MODULE);
    let record = settings["servers"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(&id))
        })
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    let info = normalized_record_to_info(&s, &cfg, &plugin_id, record)?
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    Ok(Json(info))
}

async fn update_server(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateMcpServerRequest>,
) -> AdminResult<McpServerInfo> {
    let plugin_id = resolve_mcp_plugin_id(&s, req.plugin_id.as_deref())?;
    if (req.command.is_some() || req.args.is_some() || req.env.is_some()) && !s.allow_stdio_mcp {
        return Err(invalid(
            "远程无头模式默认禁用 stdio MCP；如确需使用，请显式添加 --allow-stdio-mcp",
        ));
    }
    if req.command.is_some() && req.url.is_some() {
        return Err(invalid("command 与 url 不能在同一次更新中同时设置"));
    }
    if req.command.is_some() && req.oauth.as_ref().is_some_and(|o| o.enabled) {
        return Err(invalid("本机 stdio MCP 服务不支持 OAuth 2.1 授权"));
    }
    let validated_url = match req.url.as_deref() {
        Some(raw) => Some(validate_mcp_url(raw, s.dev_network)?),
        None => None,
    };

    let (header_slots, header_meta) = match req.auth_headers.as_deref() {
        Some(items) => {
            let (slots, meta) = extract_header_secrets_and_meta(items)?;
            (slots, Value::Array(meta))
        }
        None => (Vec::new(), Value::Null),
    };
    let (env_slots, env_meta) = match req.env.as_deref() {
        Some(items) => {
            let (slots, meta) = extract_env_secrets_and_meta(items)?;
            (slots, Value::Array(meta))
        }
        None => (Vec::new(), Value::Null),
    };
    let (oauth_slot, oauth_meta) = extract_oauth_secret_and_meta(req.oauth.as_ref())?;

    let lock_arc = oauth::server_refresh_lock(&s, &plugin_id, &id);
    let _oauth_guard = lock_arc.lock().await;

    let cfg0 = s.config();
    let settings0 = cfg0.settings(&plugin_id, MODULE);
    let old_record = oauth::find_server_record(&settings0, &id).cloned();
    let (existing_pools, pools_with_keys) = pool_snapshot_lists(&cfg0, &plugin_id);

    let plan = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "mcp-server-prepare-upsert",
            "mode": "update",
            "settings": settings0,
            "existing_pools": existing_pools,
            "pools_with_keys": pools_with_keys,
            "allow_local": s.dev_network,
            "id": id,
            "label": req.label,
            "url": validated_url.as_ref().map(|(u, _)| u.as_str()),
            "command": req.command,
            "args": req.args,
            "auth_headers": header_meta,
            "env": env_meta,
            "oauth": oauth_meta,
        }),
        TEST_SERVER_BUDGET,
    )
    .await
    .map_err(map_action_err)?;
    map_plan_rejection(&plan)?;

    if !s.allow_stdio_mcp && plan.get("transport").and_then(Value::as_str) != Some("http") {
        return Err(invalid("未开启 --allow-stdio-mcp 时禁止写入 stdio MCP"));
    }
    if let Some(u) = plan.get("url").and_then(Value::as_str) {
        let _ = validate_mcp_url(u, s.dev_network)?;
    }

    let master_key = s.key.clone();
    let host_from_req = validated_url.as_ref().map(|(_, h)| h.as_str());
    let res = s.mutate_config("mcp.server_updated", |cfg| {
        commit_prepared_upsert(
            cfg,
            &PreparedUpsertCommit {
                master_key: &master_key,
                plugin_id: &plugin_id,
                expected_settings: &settings0,
                plan: &plan,
                header_slots: &header_slots,
                env_slots: &env_slots,
                oauth_secret_slot: oauth_slot.as_ref(),
                validated_host: host_from_req,
            },
        )
    })?;
    s.rebuild_keypools_resetting_many(&res.rotated)?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    if req.auth_headers.is_some() || req.env.is_some() || req.oauth.is_some() {
        s.emit("keypool.changed", json!({"plugin": plugin_id}));
    }

    let cfg = s.config();
    let settings = cfg.settings(&plugin_id, MODULE);
    let record = settings["servers"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(&id))
        })
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    let old_url = old_record
        .as_ref()
        .and_then(|r| r.get("url").and_then(Value::as_str))
        .map(oauth::normalize_server_url);
    let new_url = record
        .get("url")
        .and_then(Value::as_str)
        .map(oauth::normalize_server_url);
    let new_oauth_enabled = record
        .get("oauth")
        .and_then(|o| o.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let old_client_id = old_record
        .as_ref()
        .and_then(|r| r.get("oauth"))
        .and_then(|o| o.get("client_id"))
        .and_then(Value::as_str);
    let new_client_id = record
        .get("oauth")
        .and_then(|o| o.get("client_id"))
        .and_then(Value::as_str);
    if old_url != new_url
        || !new_oauth_enabled
        || old_client_id != new_client_id
        || req
            .oauth
            .as_ref()
            .is_some_and(|o| !o.enabled || o.clear_client_secret)
    {
        oauth::purge_pending_oauth_flows(&s, &plugin_id, &id);
    }
    let info = normalized_record_to_info(&s, &cfg, &plugin_id, record)?
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    Ok(Json(info))
}

async fn delete_server(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> AdminResult<Value> {
    let plugin_id = resolve_mcp_plugin_id(&s, None)?;
    let lock_arc = oauth::server_refresh_lock(&s, &plugin_id, &id);
    let _oauth_guard = lock_arc.lock().await;
    oauth::purge_pending_oauth_flows(&s, &plugin_id, &id);

    let settings0 = s.config().settings(&plugin_id, MODULE);
    let plan = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "mcp-server-prepare-delete",
            "settings": settings0,
            "id": id,
        }),
        TEST_SERVER_BUDGET,
    )
    .await
    .map_err(map_action_err)?;
    map_plan_rejection(&plan)?;

    s.mutate_config("mcp.server_deleted", |cfg| {
        commit_prepared_delete(cfg, &plugin_id, &settings0, &plan)
    })?;
    oauth::remove_server_refresh_lock(&s, &plugin_id, &id);
    s.rebuild_keypools()?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    s.emit("keypool.changed", json!({"plugin": plugin_id}));
    Ok(Json(json!({"ok": true, "id": id})))
}

fn parse_direct_test_tools(val: &Value) -> Vec<McpServerToolInfo> {
    val.get("tools")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let name = t.get("name").and_then(Value::as_str)?.trim();
                    if name.is_empty() {
                        return None;
                    }
                    let title = t
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != name)
                        .map(str::to_string);
                    let description = t
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string();
                    Some(McpServerToolInfo {
                        name: name.to_string(),
                        title,
                        description,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn catalog_probe_agent(settings: &Value, server_id: &str) -> Option<Option<String>> {
    let assign = assignments_of(settings)
        .into_iter()
        .find(|a| a.id == server_id);
    match assign {
        None => Some(None),
        Some(a) if !a.enabled => None,
        Some(a) => match a.targets {
            Targets::Global => Some(None),
            Targets::Specific { agents } => agents.into_iter().next().map(Some),
            _ => None,
        },
    }
}

async fn fetch_server_tools_via_catalog(
    s: &Shared,
    server_id: &str,
    server_label: Option<&str>,
    agent: Option<&str>,
) -> Vec<McpServerToolInfo> {
    let payload = serde_json::to_vec(&json!({
        "ctx": {
            "agent": agent,
            "include_dynamic": true,
            "peers": [],
            "plugin_tools": [],
            "available_media_models": [],
            "now_unix_secs": zenpie_x::now_unix_secs(),
        }
    }))
    .unwrap_or_default();
    let Ok(raw) = s
        .bus
        .invoke(
            &s.mcp_call_ctx(TEST_SERVER_BUDGET),
            Slot::Mcp,
            "discover-catalog",
            &payload,
        )
        .await
    else {
        return Vec::new();
    };
    let items: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    let prefix = format!("{server_id}::");
    let label_prefix = server_label
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| format!("[{l}] "));
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            if item.get("placeholder").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            let id = item.get("id").and_then(Value::as_str)?;
            let raw_name = id.strip_prefix(&prefix)?.trim();
            if raw_name.is_empty() || raw_name == "*" {
                return None;
            }
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != raw_name)
                .map(str::to_string);
            let raw_desc = item
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let description = match &label_prefix {
                Some(lp) => raw_desc
                    .strip_prefix(lp.as_str())
                    .unwrap_or(raw_desc)
                    .trim(),
                None => raw_desc,
            }
            .to_string();
            Some(McpServerToolInfo {
                name: raw_name.to_string(),
                title,
                description,
            })
        })
        .collect()
}

async fn test_server(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<McpServerTestResult> {
    let plugin_id = resolve_mcp_plugin_id(&s, None)?;
    let cfg = s.config();
    let settings = cfg.settings(&plugin_id, MODULE);
    let record = settings
        .get("servers")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|e| e.get("id").and_then(Value::as_str) == Some(&id))
        })
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    let server_label = record
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_string);
    if record.get("command").and_then(Value::as_str).is_some() && !s.allow_stdio_mcp {
        return Ok(Json(McpServerTestResult {
            id,
            ok: false,
            tool_count: None,
            tools: Vec::new(),
            latency_ms: 0,
            message: Some(
                "远程无头模式默认禁用 stdio MCP；如确需使用，请显式添加 --allow-stdio-mcp".into(),
            ),
        }));
    }
    let t0 = Instant::now();
    oauth::ensure_oauth_ready(&s, Some(&id)).await;
    let mut out = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "test-server",
            "server_id": id,
            "now_unix_secs": oauth::now_unix_secs(&s),
        }),
        TEST_SERVER_BUDGET,
    )
    .await;
    if let Err(ref err) = out
        && let Some((sid, stale_hash)) = oauth::parse_oauth_401_signal(err)
        && oauth::try_refresh_after_401(&s, &sid, stale_hash.as_deref()).await
    {
        out = invoke_mcp_ui_action(
            &s,
            &plugin_id,
            json!({
                "action": "test-server",
                "server_id": id,
                "now_unix_secs": oauth::now_unix_secs(&s),
            }),
            TEST_SERVER_BUDGET,
        )
        .await;
        if let Err(ref retry_err) = out
            && let Some((sid2, _)) = oauth::parse_oauth_401_signal(retry_err)
        {
            oauth::mark_oauth_rejected_dead(&s, &sid2).await;
        }
    }
    let latency_ms = t0.elapsed().as_millis() as u64;
    let result = match out {
        Ok(val) => {
            let mut tools = parse_direct_test_tools(&val);
            let mut tool_count = val
                .get("tool_count")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            if tools.is_empty()
                && tool_count != Some(0)
                && let Some(probe_agent) = catalog_probe_agent(&settings, &id)
            {
                tools = fetch_server_tools_via_catalog(
                    &s,
                    &id,
                    server_label.as_deref(),
                    probe_agent.as_deref(),
                )
                .await;
            }
            if tool_count.is_none() && !tools.is_empty() {
                tool_count = Some(tools.len());
            }
            McpServerTestResult {
                id,
                ok: true,
                tool_count,
                tools,
                latency_ms,
                message: None,
            }
        }
        Err(e) if e.code == ErrorCode::Unsupported => McpServerTestResult {
            id,
            ok: false,
            tool_count: None,
            tools: Vec::new(),
            latency_ms,
            message: Some("当前 MCP 工具核心组件版本暂不支持在线测试，请更新插件".into()),
        },
        Err(e) => McpServerTestResult {
            id,
            ok: false,
            tool_count: None,
            tools: Vec::new(),
            latency_ms,
            message: Some(redact_quota_message(&s, &e.message)),
        },
    };
    Ok(Json(result))
}

#[cfg(test)]
mod test_tools_parsing {
    use super::*;

    #[test]
    fn parses_direct_tools_and_selects_catalog_probe_agent() {
        let parsed = parse_direct_test_tools(&json!({
            "tool_count": 2,
            "tools": [
                {"name": "search_docs", "title": "Search Docs", "description": "Search docs"},
                {"name": "migrate_guide", "title": "migrate_guide", "description": "Read guide"},
                {"name": "   ", "description": "ignored"}
            ]
        }));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "search_docs");
        assert_eq!(parsed[0].title.as_deref(), Some("Search Docs"));
        assert_eq!(parsed[1].title, None);

        let global_settings = json!({
            "assignments": [{"id": "srv-a", "enabled": true, "targets": {"mode": "global"}}]
        });
        assert_eq!(catalog_probe_agent(&global_settings, "srv-a"), Some(None));

        let specific_settings = json!({
            "assignments": [{"id": "srv-b", "enabled": true, "targets": {"mode": "specific", "agents": ["demo-agent"]}}]
        });
        assert_eq!(
            catalog_probe_agent(&specific_settings, "srv-b"),
            Some(Some("demo-agent".to_string()))
        );

        let unassigned_settings = json!({
            "assignments": [{"id": "srv-c", "enabled": true, "targets": {"mode": "specific", "agents": []}}]
        });
        assert_eq!(catalog_probe_agent(&unassigned_settings, "srv-c"), None);

        let disabled_settings = json!({
            "assignments": [{"id": "srv-d", "enabled": false, "targets": {"mode": "global"}}]
        });
        assert_eq!(catalog_probe_agent(&disabled_settings, "srv-d"), None);
    }
}
