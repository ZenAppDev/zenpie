//! 远程 MCP 服务管理面：列出、手动新增、修改连接/鉴权头、删除与连通性测试。
//!
//! 凭据明文严禁落入 `plugin_settings`（只存 `pool` 引用名），一律经 `GatewayConfig`
//! 以 `enc:v1:` 加密存入目标 MCP 总控插件（通常为 `mcp-hub`）的 KeyPool，并在变更 URL 时
//! 同步授权目标主机至 `granted_hosts`。

mod config;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{HeaderName, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use reqwest::Url;
use serde_json::{Value, json};
use zenpie_api::{
    AddMcpServerRequest, McpServerInfo, McpServerTestResult, PluginState, UpdateMcpServerRequest,
    paths,
};
use zenpie_core::config::GatewayConfig;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{HttpPolicy, unwrap_result};
use zenpie_host::{Capabilities, bus::ErrorCode};

use self::config::{
    add_server_to_config, delete_server_from_config, list_servers_for, server_record_to_info,
    update_server_in_config,
};
use super::admin::{AdminError, AdminResult, redact_quota_message};
use super::{GatewayError, Shared};

const MODULE: &str = "default";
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
}

pub(super) fn invalid(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
}

pub(super) fn conflict_error(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::CONFLICT, "conflict", msg)
}

/// 远程 MCP 写入错误（区分 `409 Conflict` 重复冲突与普通校验/系统错误）。
#[derive(Debug)]
pub(super) enum McpMutateError {
    Conflict(String),
    Other(GatewayError),
}

impl From<GatewayError> for McpMutateError {
    fn from(err: GatewayError) -> Self {
        Self::Other(err)
    }
}

/// 将 MCP 远程端点 URL 规范化用于去重比对（小写协议与主机、去掉默认端口与末尾 `/`、忽略 `#fragment`）。
pub(super) fn normalize_mcp_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(u) = Url::parse(trimmed) {
        let scheme = u.scheme().to_ascii_lowercase();
        let host = u.host_str().unwrap_or_default().to_ascii_lowercase();
        let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
        let path = u.path().trim_end_matches('/');
        let query = u.query().map(|q| format!("?{q}")).unwrap_or_default();
        format!("{scheme}://{host}{port}{path}{query}")
    } else {
        trimmed
            .split('#')
            .next()
            .unwrap_or(trimmed)
            .trim_end_matches('/')
            .to_ascii_lowercase()
    }
}

fn slug_core(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let mut s = out.trim_matches('-').to_string();
    loop {
        let next = if let Some(rest) = s.strip_prefix("mcp-") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-mcp-server") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-mcp") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-server") {
            rest.to_string()
        } else {
            break;
        };
        let trimmed = next.trim_matches('-').to_string();
        if trimmed.is_empty() || trimmed == s {
            break;
        }
        s = trimmed;
    }
    s
}

fn is_generic_mcp_slug(slug: &str) -> bool {
    matches!(
        slug,
        "" | "mcp"
            | "server"
            | "remote"
            | "api"
            | "http"
            | "sse"
            | "docs"
            | "client"
            | "official"
            | "app"
    )
}

/// 从服务 ID、展示名或 Registry 名称（如 `io.github.upstash/context7`、`com.notion/mcp`）提取规范核心标识。
pub(super) fn canonical_mcp_slug(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((ns, tail)) = trimmed.rsplit_once('/') {
        let tail_core = slug_core(tail);
        if !is_generic_mcp_slug(&tail_core) {
            return tail_core;
        }
        let ns_tail = ns.rsplit('.').next().unwrap_or(ns);
        let ns_core = slug_core(ns_tail);
        if !is_generic_mcp_slug(&ns_core) {
            return ns_core;
        }
        return tail_core;
    }
    slug_core(trimmed)
}

/// 在 `mcp-hub` 设置的 `servers[]` 中检测是否存在重复服务（按规范 ID、规范 URL 或 Registry 名称/核心 slug）。
pub(super) fn find_duplicate_server(
    settings: &Value,
    candidate_id: Option<&str>,
    candidate_url: Option<&str>,
    candidate_registry_name: Option<&str>,
    skip_server_id: Option<&str>,
) -> Option<(String, String)> {
    let cand_id = candidate_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let cand_id_slug = cand_id
        .as_deref()
        .map(canonical_mcp_slug)
        .filter(|s| s.len() >= 3 && !is_generic_mcp_slug(s));
    let cand_url = candidate_url
        .map(normalize_mcp_url)
        .filter(|s| !s.is_empty());
    let cand_reg = candidate_registry_name
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let cand_reg_slug = cand_reg
        .map(canonical_mcp_slug)
        .filter(|s| s.len() >= 3 && !is_generic_mcp_slug(s));

    for rec in settings
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(rec_id) = rec
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if skip_server_id.is_some_and(|skip| skip.eq_ignore_ascii_case(rec_id)) {
            continue;
        }
        let rec_label = rec
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(rec_id);
        let rec_id_slug = canonical_mcp_slug(rec_id);

        if let Some(cid) = cand_id.as_deref()
            && (rec_id.eq_ignore_ascii_case(cid)
                || cand_id_slug
                    .as_deref()
                    .is_some_and(|cs| !rec_id_slug.is_empty() && cs == rec_id_slug))
        {
            return Some((
                rec_id.to_string(),
                format!("MCP 服务「{rec_label}」（ID: {rec_id}）已存在，请在列表中直接编辑"),
            ));
        }

        if let Some(curl) = cand_url.as_deref() {
            let rec_url = rec
                .get("url")
                .and_then(Value::as_str)
                .map(normalize_mcp_url)
                .unwrap_or_default();
            if !rec_url.is_empty() && rec_url == curl {
                return Some((
                    rec_id.to_string(),
                    format!(
                        "相同地址的 MCP 服务「{rec_label}」（{rec_id}）已存在，请在列表中直接编辑"
                    ),
                ));
            }
        }

        if let Some(reg) = cand_reg {
            let rec_reg = rec
                .get("source")
                .and_then(|s| s.get("registry_name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if rec_reg.is_some_and(|existing| existing.eq_ignore_ascii_case(reg)) {
                return Some((
                    rec_id.to_string(),
                    format!(
                        "MCP 服务「{rec_label}」（{rec_id}）已从 Registry 添加，请在列表中直接编辑"
                    ),
                ));
            }
            if cand_reg_slug
                .as_deref()
                .is_some_and(|rs| !rec_id_slug.is_empty() && rs == rec_id_slug)
            {
                return Some((
                    rec_id.to_string(),
                    format!("MCP 服务「{rec_label}」（{rec_id}）已存在，请在列表中直接编辑"),
                ));
            }
        }
    }
    None
}

fn safe_header_name(name: &str) -> bool {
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

fn valid_server_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn validate_mcp_url(raw: &str, dev_network: bool) -> Result<(String, String), AdminError> {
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
    if !dev_network
        && (host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
            || host.trim_end_matches('.').ends_with(".localhost"))
    {
        return Err(invalid(
            "正式模式下禁止添加 localhost 端点，请使用公网 HTTPS",
        ));
    }
    let policy = if dev_network {
        HttpPolicy::permissive_for_tests()
    } else {
        HttpPolicy::default()
    };
    policy
        .check(
            url.as_str(),
            &Capabilities::default(),
            std::slice::from_ref(&host),
        )
        .map_err(|e| invalid(e.message))?;
    Ok((url.to_string(), host))
}

fn resolve_mcp_plugin_id(s: &Shared, requested: Option<&str>) -> Result<String, AdminError> {
    let plugins = s.plugin_infos();
    if let Some(id) = requested.map(str::trim).filter(|id| !id.is_empty()) {
        let active = plugins.iter().any(|p| {
            p.id == id
                && matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|slot| slot.slot == "mcp")
        });
        if active {
            return Ok(id.to_string());
        }
        return Err(invalid(format!("MCP 工具核心组件 `{id}` 未处于启用状态")));
    }
    if let Some(p) = plugins.into_iter().find(|p| {
        matches!(p.state, PluginState::Active { .. })
            && p.slots.iter().any(|slot| slot.slot == "mcp")
    }) {
        return Ok(p.id);
    }
    Err(invalid(
        "尚未启用 MCP 工具核心组件（mcp-hub），请先在插件市场安装并启用",
    ))
}

fn find_mcp_plugin_id_readonly(s: &Shared, cfg: &GatewayConfig) -> Option<String> {
    s.plugin_infos()
        .into_iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|slot| slot.slot == "mcp")
        })
        .map(|p| p.id)
        .or_else(|| {
            cfg.plugin_settings
                .contains_key("mcp-hub")
                .then(|| "mcp-hub".to_string())
        })
}

fn clean_label(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                )
        })
        .take(120)
        .collect()
}

fn generate_server_id(label: &str, host: &str, used: impl Fn(&str) -> bool) -> String {
    let seed = if label.chars().any(|c| c.is_ascii_alphanumeric()) {
        label
    } else {
        host
    };
    let slug: String = seed
        .chars()
        .take(32)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    let base = if trimmed.is_empty() {
        "mcp-server".to_string()
    } else if trimmed.starts_with("mcp-") {
        trimmed.to_string()
    } else {
        format!("mcp-{trimmed}")
    };
    if !used(&base) {
        return base;
    }
    for n in 2.. {
        let candidate = format!("{base}-{n}");
        if !used(&candidate) {
            return candidate;
        }
    }
    unreachable!("无限递增序号必有可用 id")
}

async fn list_servers(State(s): State<Arc<Shared>>) -> AdminResult<Vec<McpServerInfo>> {
    let cfg = s.config();
    Ok(Json(list_servers_for(&s, &cfg)?))
}

async fn add_server(
    State(s): State<Arc<Shared>>,
    Json(req): Json<AddMcpServerRequest>,
) -> AdminResult<McpServerInfo> {
    let plugin_id = resolve_mcp_plugin_id(&s, req.plugin_id.as_deref())?;
    let (url, host) = validate_mcp_url(&req.url, s.dev_network)?;
    let master_key = s.key.clone();
    let mut conflict: Option<String> = None;
    let id = s
        .mutate_config("mcp.server_added", |cfg| {
            add_server_to_config(cfg, &master_key, &plugin_id, &req, &url, &host).map_err(|e| {
                match e {
                    McpMutateError::Conflict(msg) => {
                        conflict = Some(msg.clone());
                        GatewayError::Invalid(msg)
                    }
                    McpMutateError::Other(err) => err,
                }
            })
        })
        .map_err(|e| match conflict {
            Some(msg) => conflict_error(msg),
            None => AdminError::from(e),
        })?;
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
    let info = server_record_to_info(&s, &cfg, &plugin_id, record)?
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    Ok(Json(info))
}

async fn update_server(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateMcpServerRequest>,
) -> AdminResult<McpServerInfo> {
    let plugin_id = resolve_mcp_plugin_id(&s, req.plugin_id.as_deref())?;
    let validated_url = match req.url.as_deref() {
        Some(raw) => Some(validate_mcp_url(raw, s.dev_network)?),
        None => None,
    };
    let master_key = s.key.clone();
    let mut conflict: Option<String> = None;
    let rotated = s
        .mutate_config("mcp.server_updated", |cfg| {
            update_server_in_config(
                cfg,
                &master_key,
                &plugin_id,
                &id,
                &req,
                validated_url
                    .as_ref()
                    .map(|(u, h)| (u.as_str(), h.as_str())),
            )
            .map_err(|e| match e {
                McpMutateError::Conflict(msg) => {
                    conflict = Some(msg.clone());
                    GatewayError::Invalid(msg)
                }
                McpMutateError::Other(err) => err,
            })
        })
        .map_err(|e| match conflict {
            Some(msg) => conflict_error(msg),
            None => AdminError::from(e),
        })?;
    s.rebuild_keypools_resetting_many(&rotated)?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    if req.auth_headers.is_some() {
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
    let info = server_record_to_info(&s, &cfg, &plugin_id, record)?
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    Ok(Json(info))
}

async fn delete_server(State(s): State<Arc<Shared>>, Path(id): Path<String>) -> AdminResult<Value> {
    let plugin_id = resolve_mcp_plugin_id(&s, None)?;
    s.mutate_config("mcp.server_deleted", |cfg| {
        delete_server_from_config(cfg, &plugin_id, &id)
    })?;
    s.rebuild_keypools()?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    s.emit("keypool.changed", json!({"plugin": plugin_id}));
    Ok(Json(json!({"ok": true, "id": id})))
}

async fn test_server(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<McpServerTestResult> {
    let plugin_id = resolve_mcp_plugin_id(&s, None)?;
    let cfg = s.config();
    let settings = cfg.settings(&plugin_id, MODULE);
    let exists = settings
        .get("servers")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|e| e.get("id").and_then(Value::as_str) == Some(&id))
        });
    if !exists {
        return Err(GatewayError::NotFound(format!("MCP 服务 `{id}`")).into());
    }
    let plugin = s.loader.plugin(&plugin_id).await.map_err(|e| {
        AdminError::new(StatusCode::BAD_REQUEST, "plugin_unavailable", e.to_string())
    })?;
    let t0 = Instant::now();
    let out = plugin
        .call(
            &CallContext::host().with_budget(TEST_SERVER_BUDGET),
            "ui-decl",
            "invoke-action",
            json!({"action": "test-server", "server_id": id})
                .to_string()
                .into_bytes(),
        )
        .await;
    let latency_ms = t0.elapsed().as_millis() as u64;
    let result = match out {
        Ok(call_out) => match unwrap_result(call_out.value.unwrap_or(Value::Null)) {
            Ok(val) => {
                let tool_count = val
                    .get("tool_count")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok());
                McpServerTestResult {
                    id,
                    ok: true,
                    tool_count,
                    latency_ms,
                    message: None,
                }
            }
            Err(e) if e.code == ErrorCode::Unsupported => McpServerTestResult {
                id,
                ok: false,
                tool_count: None,
                latency_ms,
                message: Some(
                    "当前 MCP 工具核心组件（mcp-hub）版本暂不支持在线测试，请更新插件".into(),
                ),
            },
            Err(e) => McpServerTestResult {
                id,
                ok: false,
                tool_count: None,
                latency_ms,
                message: Some(redact_quota_message(&s, &e.message)),
            },
        },
        Err(e) => McpServerTestResult {
            id,
            ok: false,
            tool_count: None,
            latency_ms,
            message: Some(redact_quota_message(&s, &e.to_string())),
        },
    };
    Ok(Json(result))
}
