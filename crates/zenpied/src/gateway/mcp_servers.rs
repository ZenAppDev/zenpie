//! 远程 MCP 服务管理面：列出、手动新增、修改连接/鉴权头、删除与连通性测试。
//!
//! 凭据明文严禁落入 `plugin_settings`（只存 `pool` 引用名），一律经 `GatewayConfig`
//! 以 `enc:v1:` 加密存入目标 MCP 总控插件（通常为 `mcp-hub`）的 KeyPool，并在变更 URL 时
//! 同步授权目标主机至 `granted_hosts`。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use reqwest::Url;
use serde_json::{Value, json};
use zenpie_api::{
    AddMcpServerRequest, Assignment, LoadMode, McpAuthHeaderInput, McpServerAuthHeaderInfo,
    McpServerInfo, McpServerTestResult, PluginState, Targets, UpdateMcpServerRequest, paths,
};
use zenpie_core::config::{GatewayConfig, NewPoolKey, UpdatePoolKey};
use zenpie_core::crypto::MasterKey;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{HttpPolicy, unwrap_result};
use zenpie_host::{Capabilities, bus::ErrorCode};

use super::admin::{AdminError, AdminResult, pool_key_statuses, redact_quota_message};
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

fn invalid(msg: impl Into<String>) -> AdminError {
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
        if id == super::mcp_hub::BUILTIN_MCP_HUB_ID && s.uses_builtin_mcp() {
            return Ok(id.to_string());
        }
        return Err(invalid(format!("MCP 总控插件 `{id}` 未处于激活状态")));
    }
    if let Some(p) = plugins.into_iter().find(|p| {
        matches!(p.state, PluginState::Active { .. })
            && p.slots.iter().any(|slot| slot.slot == "mcp")
    }) {
        return Ok(p.id);
    }
    if s.uses_builtin_mcp() {
        return Ok(super::mcp_hub::BUILTIN_MCP_HUB_ID.to_string());
    }
    Err(invalid(
        "当前没有激活的 MCP 总控（内置 MCP 已停用且无外部 mcp 插件）",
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
            (s.uses_builtin_mcp()
                || cfg
                    .plugin_settings
                    .contains_key(super::mcp_hub::BUILTIN_MCP_HUB_ID)
                || !cfg.mcp.servers.is_empty())
            .then(|| super::mcp_hub::BUILTIN_MCP_HUB_ID.to_string())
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct HeaderRef {
    name: String,
    pool: String,
    bearer: bool,
}

fn extract_server_header_refs(record: &Value) -> Vec<HeaderRef> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(arr) = record.get("auth_headers").and_then(Value::as_array) {
        for item in arr {
            let Some(name) = item
                .get("name")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(pool) = item
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let bearer = item.get("bearer").and_then(Value::as_bool).unwrap_or(false);
            if seen.insert(name.clone()) {
                out.push(HeaderRef {
                    name,
                    pool: pool.to_string(),
                    bearer,
                });
            }
        }
    }
    if let Some(pool) = record
        .get("auth_pool")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && seen.insert("authorization".to_string())
    {
        out.push(HeaderRef {
            name: "authorization".to_string(),
            pool: pool.to_string(),
            bearer: true,
        });
    }
    out
}

fn server_record_to_info(
    s: &Shared,
    cfg: &GatewayConfig,
    plugin_id: &str,
    record: &Value,
) -> Result<Option<McpServerInfo>, GatewayError> {
    let Some(id) = record
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return Ok(None);
    };
    let label = record
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or(id)
        .to_string();
    let url = record
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let auth_pool = record
        .get("auth_pool")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    let mut auth_headers = Vec::new();
    for h in extract_server_header_refs(record) {
        let keys = pool_key_statuses(s, cfg, plugin_id, &h.pool)?;
        auth_headers.push(McpServerAuthHeaderInfo {
            name: h.name,
            pool: h.pool,
            bearer: h.bearer,
            keys,
        });
    }
    Ok(Some(McpServerInfo {
        plugin_id: plugin_id.to_string(),
        id: id.to_string(),
        label,
        url,
        auth_pool,
        auth_headers,
        source: record.get("source").cloned(),
    }))
}

fn referenced_pools_in_settings(
    settings: &Value,
    skip_server_id: Option<&str>,
) -> BTreeSet<String> {
    let mut pools = BTreeSet::new();
    if let Some(servers) = settings.get("servers").and_then(Value::as_array) {
        for srv in servers {
            let sid = srv.get("id").and_then(Value::as_str);
            if skip_server_id.is_some() && sid == skip_server_id {
                continue;
            }
            for h in extract_server_header_refs(srv) {
                pools.insert(h.pool);
            }
        }
    }
    if let Some(sources) = settings
        .get("search")
        .and_then(|s| s.get("sources"))
        .and_then(Value::as_array)
    {
        for src in sources {
            let pool = src
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .or_else(|| {
                    src.get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                });
            if let Some(p) = pool {
                pools.insert(p.to_string());
            }
        }
    }
    pools
}

fn ensure_mcp_settings_arrays(settings: &mut Value) -> Result<(), GatewayError> {
    if !settings.is_object() {
        return Err(GatewayError::Invalid("MCP 设置必须是 JSON 对象".into()));
    }
    for key in ["servers", "assignments"] {
        if settings.get(key).is_none() {
            settings[key] = json!([]);
        }
        if !settings[key].is_array() {
            return Err(GatewayError::Invalid(format!("MCP 设置 {key} 格式无效")));
        }
    }
    Ok(())
}

fn grant_host(cfg: &mut GatewayConfig, plugin_id: &str, host: &str) {
    let hosts = cfg.granted_hosts.entry(plugin_id.to_string()).or_default();
    if !hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        hosts.push(host.to_string());
    }
}

fn allocate_pool_name(
    server_id: &str,
    idx: usize,
    prefer_server_id: bool,
    used: &BTreeSet<String>,
) -> String {
    if prefer_server_id && !used.contains(server_id) {
        return server_id.to_string();
    }
    let base = format!("mcp-{server_id}-{idx}");
    if !used.contains(&base) {
        return base;
    }
    for n in 2.. {
        let candidate = format!("{base}-{n}");
        if !used.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("无限递增序号必有可用 pool 名称")
}

fn validate_header_inputs(
    inputs: &[McpAuthHeaderInput],
) -> Result<Vec<(String, McpAuthHeaderInput)>, GatewayError> {
    if inputs.len() > MAX_HEADERS {
        return Err(GatewayError::Invalid(format!(
            "单个 MCP 服务最多配置 {MAX_HEADERS} 个鉴权请求头"
        )));
    }
    let mut seen = BTreeSet::new();
    let mut normalized = Vec::with_capacity(inputs.len());
    for item in inputs {
        let name = item.name.trim().to_ascii_lowercase();
        if !safe_header_name(&name) {
            return Err(GatewayError::Invalid(format!(
                "请求头名称 `{}` 不合法或属于受保护的传输头",
                item.name
            )));
        }
        if !seen.insert(name.clone()) {
            return Err(GatewayError::Invalid(format!("请求头 `{name}` 重复声明")));
        }
        if let Some(secret) = item
            .secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && (secret.len() > 4096 || HeaderValue::from_str(secret).is_err())
        {
            return Err(GatewayError::Invalid(format!(
                "请求头 `{name}` 的密钥包含非法 HTTP 头字符或过长"
            )));
        }
        normalized.push((name, item.clone()));
    }
    Ok(normalized)
}

fn apply_server_auth_fields(record: &mut Value, headers: &[HeaderRef]) {
    let Some(obj) = record.as_object_mut() else {
        return;
    };
    if headers.is_empty() {
        obj.remove("auth_pool");
        obj.remove("auth_headers");
        return;
    }
    // 单条 Bearer Authorization 同时写 `auth_pool` 与 `auth_headers`，向下兼容旧版 mcp-hub。
    if headers.len() == 1 && headers[0].name == "authorization" && headers[0].bearer {
        obj.insert("auth_pool".into(), json!(headers[0].pool));
    } else {
        obj.remove("auth_pool");
    }
    let json_headers: Vec<Value> = headers
        .iter()
        .map(|h| json!({"name": h.name, "pool": h.pool, "bearer": h.bearer}))
        .collect();
    obj.insert("auth_headers".into(), Value::Array(json_headers));
}

fn add_server_to_config(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    req: &AddMcpServerRequest,
    url: &str,
    host: &str,
) -> Result<String, McpMutateError> {
    let label = clean_label(&req.label);
    if label.is_empty() {
        return Err(GatewayError::Invalid("服务名称不能为空".into()).into());
    }
    let headers = validate_header_inputs(&req.auth_headers)?;
    let mut settings = cfg.settings(plugin_id, MODULE);
    ensure_mcp_settings_arrays(&mut settings)?;

    let custom_id = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(custom) = custom_id
        && !valid_server_id(custom)
    {
        return Err(GatewayError::Invalid(format!(
            "服务 ID `{custom}` 不合法：仅允许字母、数字与 - _ ."
        ))
        .into());
    }
    if let Some((_, msg)) = find_duplicate_server(&settings, custom_id, Some(url), None, None) {
        return Err(McpMutateError::Conflict(msg));
    }

    let existing_server_ids: BTreeSet<String> = settings["servers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            e.get("id")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
        })
        .collect();
    let existing_assignment_ids: BTreeSet<String> = settings["assignments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            e.get("id")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
        })
        .collect();

    let id = match custom_id {
        Some(custom) => {
            let lower = custom.to_ascii_lowercase();
            if existing_server_ids.contains(&lower) || existing_assignment_ids.contains(&lower) {
                return Err(McpMutateError::Conflict(format!(
                    "MCP 服务 ID `{custom}` 已存在，请在列表中直接编辑"
                )));
            }
            custom.to_string()
        }
        None => generate_server_id(&label, host, |cand| {
            let lower = cand.to_ascii_lowercase();
            existing_server_ids.contains(&lower) || existing_assignment_ids.contains(&lower)
        }),
    };

    let mut used_pools = referenced_pools_in_settings(&settings, None);
    if let Some(existing) = cfg.keypools.get(plugin_id) {
        used_pools.extend(existing.keys().cloned());
    }

    let prefer_single_id =
        headers.len() == 1 && headers[0].0 == "authorization" && headers[0].1.bearer;
    let mut header_refs = Vec::with_capacity(headers.len());
    for (idx, (name, input)) in headers.into_iter().enumerate() {
        let secret = input
            .secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| GatewayError::Invalid(format!("请填写请求头 `{name}` 的密钥")))?;
        let pool = allocate_pool_name(&id, idx, prefer_single_id, &used_pools);
        used_pools.insert(pool.clone());
        let key_label = input
            .label
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .unwrap_or(&name);
        cfg.add_pool_key(
            master_key,
            plugin_id,
            &pool,
            NewPoolKey {
                label: key_label,
                secret,
                weight: 1,
                priority: 0,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))?;
        header_refs.push(HeaderRef {
            name,
            pool,
            bearer: input.bearer,
        });
    }

    let mut record = json!({
        "id": id,
        "label": label,
        "url": url,
        "source": {"kind": "manual"},
    });
    apply_server_auth_fields(&mut record, &header_refs);

    if let Some(servers) = settings["servers"].as_array_mut() {
        servers.push(record);
    }
    let mut agents = req.agents.clone();
    agents.retain(|a| !a.trim().is_empty());
    agents.sort_unstable();
    agents.dedup();
    let targets = if agents.is_empty() {
        Targets::Global
    } else {
        Targets::Specific { agents }
    };
    if let Some(assignments) = settings["assignments"].as_array_mut() {
        assignments.push(json!(Assignment {
            id: id.clone(),
            label,
            enabled: true,
            targets,
            load_mode: LoadMode::Dynamic,
        }));
    }
    grant_host(cfg, plugin_id, host);
    if plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
        cfg.apply_mcp_hub_settings(&settings);
    }
    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), settings);
    Ok(id)
}

fn update_server_in_config(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    id: &str,
    req: &UpdateMcpServerRequest,
    new_url_host: Option<(&str, &str)>,
) -> Result<Vec<(String, String, u64)>, McpMutateError> {
    let mut settings = cfg.settings(plugin_id, MODULE);
    ensure_mcp_settings_arrays(&mut settings)?;

    if let Some((url, _)) = new_url_host
        && let Some((_, msg)) = find_duplicate_server(&settings, None, Some(url), None, Some(id))
    {
        return Err(McpMutateError::Conflict(msg));
    }

    let other_referenced = referenced_pools_in_settings(&settings, Some(id));
    let mut used_pools = other_referenced.clone();
    if let Some(existing) = cfg.keypools.get(plugin_id) {
        used_pools.extend(existing.keys().cloned());
    }

    let Some(server_idx) = settings["servers"].as_array().and_then(|arr| {
        arr.iter()
            .position(|e| e.get("id").and_then(Value::as_str) == Some(id))
    }) else {
        return Err(GatewayError::NotFound(format!("MCP 服务 `{id}`")).into());
    };

    let old_headers = extract_server_header_refs(&settings["servers"][server_idx]);
    let old_pools_by_name: BTreeMap<String, String> = old_headers
        .iter()
        .map(|h| (h.name.clone(), h.pool.clone()))
        .collect();
    let old_pool_set: BTreeSet<String> = old_headers.iter().map(|h| h.pool.clone()).collect();

    let mut rotated_keys = Vec::new();
    let new_label = match req.label.as_deref() {
        Some(raw) => {
            let cleaned = clean_label(raw);
            if cleaned.is_empty() {
                return Err(GatewayError::Invalid("服务名称不能为空".into()).into());
            }
            Some(cleaned)
        }
        None => None,
    };

    if let Some(inputs) = req.auth_headers.as_deref() {
        let headers = validate_header_inputs(inputs)?;
        let prefer_single_id =
            headers.len() == 1 && headers[0].0 == "authorization" && headers[0].1.bearer;
        let mut next_refs = Vec::with_capacity(headers.len());
        let mut next_pool_set = BTreeSet::new();

        for (idx, (name, input)) in headers.into_iter().enumerate() {
            let requested_pool = input
                .pool
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty() && old_pool_set.contains(*p))
                .map(str::to_string);
            let pool = requested_pool
                .or_else(|| old_pools_by_name.get(&name).cloned())
                .unwrap_or_else(|| {
                    let allocated = allocate_pool_name(id, idx, prefer_single_id, &used_pools);
                    used_pools.insert(allocated.clone());
                    allocated
                });
            let existed_on_server = old_pool_set.contains(&pool);
            let secret = input
                .secret
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            if let Some(secret) = secret {
                let first_key_id = cfg
                    .keypools
                    .get(plugin_id)
                    .and_then(|pools| pools.get(&pool))
                    .and_then(|spec| spec.keys.first().map(|k| k.id));
                if let Some(key_id) = first_key_id {
                    cfg.update_pool_key(
                        master_key,
                        plugin_id,
                        &pool,
                        key_id,
                        UpdatePoolKey {
                            label: input
                                .label
                                .as_deref()
                                .map(str::trim)
                                .filter(|l| !l.is_empty()),
                            secret: Some(secret),
                            weight: None,
                            priority: None,
                        },
                    )
                    .map_err(|e| GatewayError::Config(e.to_string()))?;
                    rotated_keys.push((plugin_id.to_string(), pool.clone(), key_id));
                } else {
                    let key_label = input
                        .label
                        .as_deref()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .unwrap_or(&name);
                    cfg.add_pool_key(
                        master_key,
                        plugin_id,
                        &pool,
                        NewPoolKey {
                            label: key_label,
                            secret,
                            weight: 1,
                            priority: 0,
                        },
                    )
                    .map_err(|e| GatewayError::Config(e.to_string()))?;
                }
            } else if !existed_on_server && !cfg.has_pool_keys(plugin_id, &pool) {
                return Err(
                    GatewayError::Invalid(format!("新增请求头 `{name}` 时必须填写密钥")).into(),
                );
            }

            next_pool_set.insert(pool.clone());
            next_refs.push(HeaderRef {
                name,
                pool,
                bearer: input.bearer,
            });
        }

        apply_server_auth_fields(&mut settings["servers"][server_idx], &next_refs);

        // 清理已从本服务解绑且不再被其它服务/搜索源引用的孤立 KeyPool。
        for orphan in old_pool_set.difference(&next_pool_set) {
            if !other_referenced.contains(orphan) {
                cfg.remove_pool(plugin_id, orphan);
            }
        }
    }

    if let Some(label) = new_label {
        if let Some(obj) = settings["servers"][server_idx].as_object_mut() {
            obj.insert("label".into(), json!(label));
        }
        if let Some(assignments) = settings["assignments"].as_array_mut() {
            for item in assignments {
                if item.get("id").and_then(Value::as_str) == Some(id)
                    && let Some(obj) = item.as_object_mut()
                {
                    obj.insert("label".into(), json!(label));
                }
            }
        }
    }

    if let Some((url, host)) = new_url_host {
        if let Some(obj) = settings["servers"][server_idx].as_object_mut() {
            obj.insert("url".into(), json!(url));
        }
        grant_host(cfg, plugin_id, host);
    }

    if plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
        cfg.apply_mcp_hub_settings(&settings);
    }
    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), settings);
    Ok(rotated_keys)
}

fn delete_server_from_config(
    cfg: &mut GatewayConfig,
    plugin_id: &str,
    id: &str,
) -> Result<(), GatewayError> {
    let mut settings = cfg.settings(plugin_id, MODULE);
    ensure_mcp_settings_arrays(&mut settings)?;

    let Some(server_idx) = settings["servers"].as_array().and_then(|arr| {
        arr.iter()
            .position(|e| e.get("id").and_then(Value::as_str) == Some(id))
    }) else {
        return Err(GatewayError::NotFound(format!("MCP 服务 `{id}`")));
    };

    let owned_pools: BTreeSet<String> =
        extract_server_header_refs(&settings["servers"][server_idx])
            .into_iter()
            .map(|h| h.pool)
            .collect();
    let other_referenced = referenced_pools_in_settings(&settings, Some(id));

    if let Some(servers) = settings["servers"].as_array_mut() {
        servers.remove(server_idx);
    }
    if let Some(assignments) = settings["assignments"].as_array_mut() {
        assignments.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
    }

    for pool in owned_pools {
        if !other_referenced.contains(&pool) {
            cfg.remove_pool(plugin_id, &pool);
        }
    }

    if plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
        cfg.apply_mcp_hub_settings(&settings);
    }
    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), settings);
    Ok(())
}

pub(super) fn list_servers_for(
    s: &Shared,
    cfg: &GatewayConfig,
) -> Result<Vec<McpServerInfo>, GatewayError> {
    let Some(plugin_id) = find_mcp_plugin_id_readonly(s, cfg) else {
        return Ok(Vec::new());
    };
    let settings = if plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
        cfg.mcp_hub_settings_view()
    } else {
        cfg.settings(&plugin_id, MODULE)
    };
    let mut out = Vec::new();
    for record in settings
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(info) = server_record_to_info(s, cfg, &plugin_id, record)? {
            out.push(info);
        }
    }
    Ok(out)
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
    let settings = if plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
        cfg.mcp_hub_settings_view()
    } else {
        cfg.settings(&plugin_id, MODULE)
    };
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
    // Use built-in native Rust MCP client when no external Slot::Mcp plugin is active.
    if s.bus.active(zenpie_host::Slot::Mcp).is_none() {
        let t0 = Instant::now();
        let result = match super::mcp_hub::test_server(&s, &id).await {
            Ok(tool_count) => McpServerTestResult {
                id,
                ok: true,
                tool_count: Some(tool_count),
                latency_ms: t0.elapsed().as_millis() as u64,
                message: None,
            },
            Err(e) => McpServerTestResult {
                id,
                ok: false,
                tool_count: None,
                latency_ms: t0.elapsed().as_millis() as u64,
                message: Some(redact_quota_message(&s, &e.message)),
            },
        };
        return Ok(Json(result));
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
                message: Some("当前 MCP 总控插件版本暂不支持在线测试，请更新 mcp-hub 插件".into()),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_underscore_header_name_is_accepted_and_transport_headers_rejected() {
        assert!(safe_header_name("context7_api_key"));
        assert!(safe_header_name("x-api-key"));
        assert!(safe_header_name("authorization"));
        assert!(!safe_header_name("host"));
        assert!(!safe_header_name("mcp-session-id"));
        assert!(!safe_header_name("bad header"));
    }

    #[test]
    fn manual_add_update_rotate_and_delete_preserves_encryption_and_cleans_pools() {
        let key = MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();

        // Add Context7 with custom header CONTEXT7_API_KEY
        let add_req = AddMcpServerRequest {
            id: Some("context7".into()),
            label: "Context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            auth_headers: vec![McpAuthHeaderInput {
                name: "CONTEXT7_API_KEY".into(),
                bearer: false,
                pool: None,
                secret: Some("ctx7sk-initial-1111".into()),
                label: Some("main".into()),
            }],
            agents: vec!["claude".into()],
            ..AddMcpServerRequest::default()
        };
        let Ok((url, host)) = validate_mcp_url(&add_req.url, false) else {
            panic!("valid https");
        };
        let id =
            add_server_to_config(&mut cfg, &key, "mcp-hub", &add_req, &url, &host).expect("add");
        assert_eq!(id, "context7");
        assert!(cfg.granted_hosts["mcp-hub"].contains(&"mcp.context7.com".to_string()));
        let settings = cfg.settings("mcp-hub", MODULE);
        assert!(
            !settings.to_string().contains("ctx7sk-initial-1111"),
            "明文不得落入 plugin_settings"
        );
        let pool_name = settings["servers"][0]["auth_headers"][0]["pool"]
            .as_str()
            .expect("pool")
            .to_string();
        let plain = cfg.pool_keys(&key, "mcp-hub", &pool_name).expect("plain");
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].secret, "ctx7sk-initial-1111");

        // Update: rotate secret in place and rename label
        let upd_req = UpdateMcpServerRequest {
            label: Some("Context7 Docs".into()),
            url: None,
            auth_headers: Some(vec![McpAuthHeaderInput {
                name: "CONTEXT7_API_KEY".into(),
                bearer: false,
                pool: Some(pool_name.clone()),
                secret: Some("ctx7sk-rotated-2222".into()),
                label: Some("rotated".into()),
            }]),
            ..UpdateMcpServerRequest::default()
        };
        let rotated =
            update_server_in_config(&mut cfg, &key, "mcp-hub", "context7", &upd_req, None)
                .expect("update");
        assert_eq!(rotated.len(), 1);
        assert_eq!(rotated[0].1, pool_name);
        let plain = cfg.pool_keys(&key, "mcp-hub", &pool_name).expect("plain");
        assert_eq!(plain[0].secret, "ctx7sk-rotated-2222");
        assert_eq!(plain[0].label, "rotated");
        assert_eq!(
            cfg.settings("mcp-hub", MODULE)["assignments"][0]["label"],
            "Context7 Docs"
        );

        // Update: switch to single Bearer Authorization keeps auth_pool + cleans old pool
        let bearer_req = UpdateMcpServerRequest {
            auth_headers: Some(vec![McpAuthHeaderInput {
                name: "Authorization".into(),
                bearer: true,
                pool: None,
                secret: Some("ctx7sk-bearer-3333".into()),
                label: None,
            }]),
            ..UpdateMcpServerRequest::default()
        };
        update_server_in_config(&mut cfg, &key, "mcp-hub", "context7", &bearer_req, None)
            .expect("switch to bearer");
        assert!(
            !cfg.has_pool_keys("mcp-hub", &pool_name),
            "旧孤立池应被清理"
        );
        let srv = &cfg.settings("mcp-hub", MODULE)["servers"][0];
        assert_eq!(srv["auth_pool"], "context7");
        assert_eq!(srv["auth_headers"][0]["pool"], "context7");
        assert_eq!(
            cfg.pool_keys(&key, "mcp-hub", "context7").expect("plain")[0].secret,
            "ctx7sk-bearer-3333"
        );

        // Delete removes server, assignment, and dedicated keypool
        delete_server_from_config(&mut cfg, "mcp-hub", "context7").expect("delete");
        let settings = cfg.settings("mcp-hub", MODULE);
        assert!(settings["servers"].as_array().expect("servers").is_empty());
        assert!(
            settings["assignments"]
                .as_array()
                .expect("assignments")
                .is_empty()
        );
        assert!(!cfg.has_pool_keys("mcp-hub", "context7"));
    }

    #[test]
    fn legacy_auth_pool_extracts_as_bearer_authorization() {
        let legacy = json!({
            "id": "context7",
            "label": "Context7",
            "url": "https://mcp.context7.com/mcp",
            "auth_pool": "context7"
        });
        let refs = extract_server_header_refs(&legacy);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].name, "authorization");
        assert_eq!(refs[0].pool, "context7");
        assert!(refs[0].bearer);
    }

    #[test]
    fn duplicate_url_and_canonical_id_are_rejected_with_conflict() {
        assert_eq!(
            normalize_mcp_url("HTTPS://MCP.Context7.com:443/mcp/"),
            "https://mcp.context7.com/mcp"
        );
        assert_eq!(canonical_mcp_slug("io.github.upstash/context7"), "context7");
        assert_eq!(canonical_mcp_slug("mcp-context7"), "context7");
        assert_eq!(canonical_mcp_slug("com.notion/mcp"), "notion");

        let key = MasterKey::generate().expect("key");
        let mut cfg = GatewayConfig::default();
        let req1 = AddMcpServerRequest {
            id: Some("context7".into()),
            label: "Context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            ..AddMcpServerRequest::default()
        };
        let Ok((u1, h1)) = validate_mcp_url(&req1.url, false) else {
            panic!("valid url");
        };
        add_server_to_config(&mut cfg, &key, "mcp-hub", &req1, &u1, &h1).expect("first add");

        // 同地址（大小写与末尾斜杠不同）即使未指定 id 也应返回 Conflict
        let req_dup_url = AddMcpServerRequest {
            id: None,
            label: "Another Label".into(),
            url: "HTTPS://MCP.CONTEXT7.COM/mcp/".into(),
            ..AddMcpServerRequest::default()
        };
        let Ok((u2, h2)) = validate_mcp_url(&req_dup_url.url, false) else {
            panic!("valid url");
        };
        let err = add_server_to_config(&mut cfg, &key, "mcp-hub", &req_dup_url, &u2, &h2)
            .expect_err("duplicate url must conflict");
        assert!(matches!(err, McpMutateError::Conflict(_)));

        // 同规范 ID（mcp-context7 vs context7）应返回 Conflict
        let req_dup_id = AddMcpServerRequest {
            id: Some("mcp-context7".into()),
            label: "Context7 Alt".into(),
            url: "https://alt.example.com/mcp".into(),
            ..AddMcpServerRequest::default()
        };
        let Ok((u3, h3)) = validate_mcp_url(&req_dup_id.url, false) else {
            panic!("valid url");
        };
        let err = add_server_to_config(&mut cfg, &key, "mcp-hub", &req_dup_id, &u3, &h3)
            .expect_err("canonical id must conflict");
        assert!(matches!(err, McpMutateError::Conflict(_)));

        // Registry 名称 io.github.upstash/context7 与手动安装的 context7 亦命中去重
        let settings = cfg.settings("mcp-hub", MODULE);
        assert!(
            find_duplicate_server(
                &settings,
                None,
                Some("https://other.example.com/mcp"),
                Some("io.github.upstash/context7"),
                None
            )
            .is_some()
        );
    }
}
