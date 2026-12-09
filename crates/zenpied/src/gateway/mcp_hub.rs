//! Built-in native MCP + WebSearch/Fetch Hub (Route B).
//!
//! Replaces the external `mcp-hub.wasm` dependency so `/mcp`, remote Streamable HTTP MCP servers,
//! federated peer MCP tools, and built-in `web_search` / `fetch` tools work 100% out-of-the-box
//! while reusing `Shared`'s encrypted `HostKeyPools`, `granted_hosts`, and pure-Rust `reqwest`
//! client with SSRF private-IP protection.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use zenpie_decl::{Assignment, LoadMode, Targets, assignments_of};
use zenpie_host::bus::{ErrorCode, PluginError};
use zenpie_host::wasm::{KeyOutcome, KeyPoolRegistry};

use super::Shared;

/// Built-in MCP Hub namespace used for KeyPools, granted hosts, and legacy settings compatibility.
pub(crate) const BUILTIN_MCP_HUB_ID: &str = "mcp-hub";

/// Built-in search tool name / ID.
pub(crate) const WEB_SEARCH: &str = "web_search";
/// Built-in web page extraction tool name / ID.
pub(crate) const FETCH: &str = "fetch";
/// All built-in search tools.
pub(crate) const SEARCH_TOOLS: [&str; 2] = [WEB_SEARCH, FETCH];
/// Prefix for federated peer entries in the 3D assignment matrix.
pub(crate) const PEER_PREFIX: &str = "peer:";

const MAX_RESULTS: u64 = 20;
const ANYSEARCH_MAX_RESULTS: u64 = 10;
const MAX_SNIPPET_CHARS: usize = 500;
const MAX_FETCH_CHARS: usize = 100_000;
const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Whether `id` is a built-in search tool (`web_search` or `fetch`).
pub(crate) fn is_builtin_search(id: &str) -> bool {
    SEARCH_TOOLS.contains(&id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthHeader {
    pub(crate) name: String,
    pub(crate) pool: String,
    pub(crate) bearer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteServer {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) url: String,
    pub(crate) auth_pool: Option<String>,
    pub(crate) auth_headers: Vec<AuthHeader>,
}

impl RemoteServer {
    pub(crate) fn resolved_auth_headers(&self) -> Vec<AuthHeader> {
        let mut out = Vec::new();
        let mut has_authorization = false;
        for h in &self.auth_headers {
            let name = h.name.trim().to_ascii_lowercase();
            let pool = h.pool.trim();
            if name.is_empty() || pool.is_empty() {
                continue;
            }
            if name == "authorization" {
                has_authorization = true;
            }
            out.push(AuthHeader {
                name,
                pool: pool.to_string(),
                bearer: h.bearer,
            });
        }
        if let Some(pool) = self
            .auth_pool
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            && !has_authorization
        {
            out.push(AuthHeader {
                name: "authorization".to_string(),
                pool: pool.to_string(),
                bearer: true,
            });
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchSource {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) base_url: String,
    pub(crate) pool: Option<String>,
}

impl SearchSource {
    pub(crate) fn supports_extract(&self) -> bool {
        matches!(self.kind.as_str(), "anysearch" | "tavily" | "exa")
    }

    pub(crate) fn allows_anonymous(&self) -> bool {
        matches!(self.kind.as_str(), "anysearch" | "searxng")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PeerTools {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) tools: Vec<Value>,
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn default_search_base(kind: &str) -> &'static str {
    match kind {
        "anysearch" => "https://api.anysearch.com",
        "tavily" => "https://api.tavily.com",
        "brave" => "https://api.search.brave.com",
        "exa" => "https://api.exa.ai",
        _ => "",
    }
}

fn join_url(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

fn anysearch_url(base_url: &str, endpoint: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/v1") {
        join_url(trimmed, endpoint)
    } else {
        join_url(trimmed, &format!("v1/{}", endpoint.trim_start_matches('/')))
    }
}

fn encode_query_component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn clip(s: &str, max: usize) -> (String, bool) {
    let mut it = s.chars();
    let out: String = it.by_ref().take(max).collect();
    (out, it.next().is_some())
}

/// Sanitize `<server>__<tool>` MCP tool names to `[A-Za-z0-9_-]` (max 64 chars).
pub(crate) fn tool_name(server: &str, tool: &str) -> String {
    format!("{server}__{tool}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

/// Parse remote MCP servers from merged MCP settings JSON.
pub(crate) fn servers_from_settings(settings: &Value) -> Vec<RemoteServer> {
    settings
        .get("servers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let id = s.get("id")?.as_str()?.trim().to_string();
                    if id.is_empty() || is_builtin_search(&id) || id.starts_with(PEER_PREFIX) {
                        return None;
                    }
                    let url = s.get("url")?.as_str()?.trim().to_string();
                    if url.is_empty() {
                        return None;
                    }
                    let label = s
                        .get("label")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .unwrap_or(&id)
                        .to_string();
                    let auth_pool = s
                        .get("auth_pool")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(str::to_string);
                    let auth_headers = s
                        .get("auth_headers")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(|item| {
                                    let name = item
                                        .get("name")
                                        .and_then(Value::as_str)?
                                        .trim()
                                        .to_ascii_lowercase();
                                    let pool = item
                                        .get("pool")
                                        .and_then(Value::as_str)?
                                        .trim()
                                        .to_string();
                                    if name.is_empty() || pool.is_empty() {
                                        return None;
                                    }
                                    Some(AuthHeader {
                                        name,
                                        pool,
                                        bearer: item
                                            .get("bearer")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(RemoteServer {
                        id,
                        label,
                        url,
                        auth_pool,
                        auth_headers,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parse enabled search sources from merged MCP settings JSON.
pub(crate) fn search_sources_from_settings(settings: &Value) -> Vec<SearchSource> {
    settings
        .pointer("/search/sources")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let obj = match s {
                        Value::String(id) => json!({"id": id}),
                        Value::Object(_) => s.clone(),
                        _ => return None,
                    };
                    if !obj.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
                        return None;
                    }
                    let id = obj.get("id")?.as_str()?.trim().to_string();
                    if id.is_empty() {
                        return None;
                    }
                    let kind = obj
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|k| !k.is_empty())
                        .unwrap_or(&id)
                        .to_ascii_lowercase();
                    let base_url = obj
                        .get("base_url")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .unwrap_or(default_search_base(&kind))
                        .to_string();
                    if base_url.is_empty() {
                        return None;
                    }
                    let pool = match obj.get("pool") {
                        Some(Value::Null) => None,
                        Some(Value::String(p)) => {
                            let p = p.trim();
                            (!p.is_empty()).then(|| p.to_string())
                        }
                        _ if kind == "searxng" => None,
                        _ => Some(id.clone()),
                    };
                    Some(SearchSource {
                        id,
                        kind,
                        base_url,
                        pool,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn server_assignment(settings: &Value, server_id: &str) -> Assignment {
    assignments_of(settings)
        .into_iter()
        .find(|a| a.id == server_id)
        .unwrap_or(Assignment {
            id: server_id.to_string(),
            label: server_id.to_string(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        })
}

fn peer_assignment(settings: &Value, peer_id: &str) -> Assignment {
    let id = format!("{PEER_PREFIX}{peer_id}");
    assignments_of(settings)
        .into_iter()
        .find(|a| a.id == id)
        .unwrap_or(Assignment {
            label: peer_id.to_string(),
            id,
            enabled: false,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        })
}

fn visible_servers(settings: &Value, agent: Option<&str>) -> Vec<(RemoteServer, LoadMode)> {
    servers_from_settings(settings)
        .into_iter()
        .filter_map(|s| {
            let a = server_assignment(settings, &s.id);
            a.visible_to(agent).then_some((s, a.load_mode))
        })
        .collect()
}

fn visible_search_tools(settings: &Value, agent: Option<&str>) -> Vec<(&'static str, LoadMode)> {
    let list = search_sources_from_settings(settings);
    let assigned = assignments_of(settings);
    SEARCH_TOOLS
        .iter()
        .filter(|tool| match **tool {
            WEB_SEARCH => !list.is_empty(),
            _ => list.iter().any(SearchSource::supports_extract),
        })
        .filter_map(|tool| {
            let a = assigned.iter().find(|a| a.id == *tool)?;
            a.visible_to(agent).then_some((*tool, a.load_mode))
        })
        .collect()
}

fn search_description(tool: &str) -> &'static str {
    match tool {
        WEB_SEARCH => {
            "Search the web (web_search) and return ranked results (title, url, snippet, source)."
        }
        _ => {
            "Fetch a web page (web_fetch / fetch) through the search provider's extract API and return readable text."
        }
    }
}

fn search_schema(tool: &str) -> Value {
    match tool {
        WEB_SEARCH => json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "minLength": 1},
                "max_results": {"type": "integer", "minimum": 1, "maximum": MAX_RESULTS}
            },
            "required": ["query"]
        }),
        _ => json!({
            "type": "object",
            "properties": {
                "url": {"type": "string", "format": "uri"}
            },
            "required": ["url"]
        }),
    }
}

fn search_catalog_entry(tool: &str, mode: LoadMode) -> Value {
    let mut e = json!({
        "id": tool,
        "name": tool,
        "description": search_description(tool),
        "load_mode": mode,
    });
    if mode == LoadMode::Static {
        e["input_schema"] = search_schema(tool);
    }
    e
}

fn remote_catalog_entry(server: &RemoteServer, mode: LoadMode, tool: &Value) -> Value {
    let name = str_of(tool, "name");
    let mut e = json!({
        "id": format!("{}::{name}", server.id),
        "name": tool_name(&server.id, name),
        "description": format!("[{}] {}", server.label, str_of(tool, "description")),
        "load_mode": mode,
    });
    if mode == LoadMode::Static {
        e["input_schema"] = tool
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object"}));
    }
    e
}

fn parse_peers(peers_val: &Value) -> Vec<PeerTools> {
    peers_val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let id = p.get("id")?.as_str()?.to_string();
                    let label = p
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|n| !n.is_empty())
                        .unwrap_or(&id)
                        .to_string();
                    let tools = p
                        .get("tools")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    Some(PeerTools { id, label, tools })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn peer_catalog_entries(
    settings: &Value,
    agent: Option<&str>,
    peers: &[PeerTools],
) -> Vec<Value> {
    let visible: Vec<(&PeerTools, LoadMode)> = peers
        .iter()
        .filter_map(|p| {
            let a = peer_assignment(settings, &p.id);
            a.visible_to(agent).then_some((p, a.load_mode))
        })
        .collect();
    let local_prefixes: Vec<String> = servers_from_settings(settings)
        .iter()
        .map(|s| format!("{}__", s.id))
        .collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for (p, _) in &visible {
        for t in &p.tools {
            *counts.entry(str_of(t, "name")).or_default() += 1;
        }
    }
    let mut out = Vec::new();
    for (p, mode) in visible {
        for t in &p.tools {
            let native = str_of(t, "name");
            if native.is_empty() {
                continue;
            }
            let clash = is_builtin_search(native)
                || local_prefixes
                    .iter()
                    .any(|pre| native.starts_with(pre.as_str()))
                || counts.get(native).copied().unwrap_or(0) > 1;
            let name = if clash {
                tool_name(&p.id, native)
            } else {
                native.to_string()
            };
            let mut e = json!({
                "id": format!("{PEER_PREFIX}{}::{native}", p.id),
                "name": name,
                "description": format!("[{}] {}", p.label, str_of(t, "description")),
                "load_mode": mode,
                "peer": {"id": p.id, "tool": native},
            });
            if mode == LoadMode::Static {
                e["input_schema"] = t
                    .get("input_schema")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"}));
            }
            out.push(e);
        }
    }
    out
}

/// Extract a JSON-RPC 2.0 response from either plain JSON or SSE (`data: ...`) bytes.
pub(crate) fn parse_rpc_body(raw: &[u8]) -> Option<Value> {
    if let Ok(v) = serde_json::from_slice::<Value>(raw) {
        return Some(v);
    }
    let text = String::from_utf8_lossy(raw);
    text.lines()
        .filter_map(|l| l.strip_prefix("data:").map(str::trim))
        .filter_map(|d| serde_json::from_str::<Value>(d).ok())
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
}

fn retry_after_from_headers(headers: &HeaderMap) -> Option<Duration> {
    let raw = headers.get("retry-after")?.to_str().ok()?.trim();
    raw.parse::<u64>().ok().map(Duration::from_secs)
}

fn outcome_for_status(
    status: u16,
    retry_after: Option<Duration>,
    treat_402_as_limit: bool,
) -> KeyOutcome {
    match status {
        200..=299 => KeyOutcome::Ok,
        401 | 403 => KeyOutcome::Unauthorized,
        402 if treat_402_as_limit => KeyOutcome::RateLimited(retry_after),
        429 => KeyOutcome::RateLimited(retry_after),
        _ if status >= 500 || status == 408 => KeyOutcome::TransientError,
        _ => KeyOutcome::Ok,
    }
}

fn private_v4(ip: Ipv4Addr) -> bool {
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || (ip.octets()[0] == 100 && (ip.octets()[1] & 0xC0) == 64)
}

fn private_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || (seg & 0xFE00) == 0xFC00
        || (seg & 0xFFC0) == 0xFE80
        || ip.to_ipv4_mapped().is_some_and(private_v4)
}

/// SSRF URL guard for `fetch`: allows only `http(s)` and blocks `localhost` / private IP literals.
pub(crate) fn check_fetch_url(url: &str) -> Result<(), String> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or_else(|| "只支持 http / https URL".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        return Err("URL 缺少主机".into());
    }
    let host = host.trim_end_matches('.');
    if host == "localhost" || host.ends_with(".localhost") {
        return Err("不允许抓取本机地址".into());
    }
    let private = match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => private_v4(v4),
        Ok(IpAddr::V6(v6)) => private_v6(v6),
        Err(_) => false,
    };
    if private {
        return Err("不允许抓取私网、回环或链路本地地址".into());
    }
    Ok(())
}

/// Perform a Streamable HTTP MCP JSON-RPC call (`initialize` -> `notifications/initialized` -> `method`).
pub(crate) async fn rpc(
    s: &Shared,
    server: &RemoteServer,
    method: &str,
    params: Value,
) -> Result<Value, PluginError> {
    let mut base_headers: Vec<(String, String)> = vec![
        ("content-type".into(), "application/json".into()),
        (
            "accept".into(),
            "application/json, text/event-stream".into(),
        ),
    ];
    let mut leases: Vec<(String, String)> = Vec::new();
    for auth in server.resolved_auth_headers() {
        let lease = s.keypools.acquire(BUILTIN_MCP_HUB_ID, &auth.pool)?;
        let value = if auth.bearer {
            format!("Bearer {}", lease.secret)
        } else {
            lease.secret
        };
        base_headers.push((auth.name, value));
        leases.push((auth.pool, lease.key_id));
    }

    let report_leases = |status: u16, headers: Option<&HeaderMap>| {
        let retry = headers.and_then(retry_after_from_headers);
        let outcome = outcome_for_status(status, retry, false);
        for (pool, key_id) in &leases {
            s.keypools.report(BUILTIN_MCP_HUB_ID, pool, key_id, outcome);
        }
    };

    let send = |extra_headers: &[(String, String)], body: Value| {
        let client = s.mcp_http_client();
        let mut req = client
            .post(&server.url)
            .timeout(RPC_TIMEOUT)
            .body(serde_json::to_vec(&body).unwrap_or_default());
        for (k, v) in extra_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req = req.header(name, val);
            }
        }
        async move {
            let resp = req
                .send()
                .await
                .map_err(|e| PluginError::internal(format!("连接 {} 失败：{e}", server.id)))?;
            let status = resp.status().as_u16();
            let headers = resp.headers().clone();
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| PluginError::internal(format!("读取 {} 响应失败：{e}", server.id)))?;
            Ok::<_, PluginError>((status, headers, bytes.to_vec()))
        }
    };

    let init = json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "zenpie-mcp-hub", "version": env!("CARGO_PKG_VERSION")}
        }
    });
    let (status, init_headers, _) = match send(&base_headers, init).await {
        Ok(r) => r,
        Err(e) => {
            report_leases(503, None);
            return Err(e);
        }
    };
    if status >= 400 {
        report_leases(status, Some(&init_headers));
        return Err(PluginError::new(
            if status == 401 || status == 403 {
                ErrorCode::Unauthorized
            } else {
                ErrorCode::Internal
            },
            format!("{} initialize 返回 {status}", server.id),
        ));
    }

    let mut session_headers = base_headers;
    if let Some(sid) = init_headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
    {
        session_headers.push(("mcp-session-id".into(), sid.to_string()));
    }
    let _ = send(
        &session_headers,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;

    let (status, resp_headers, raw) = match send(
        &session_headers,
        json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            report_leases(503, None);
            return Err(e);
        }
    };
    report_leases(status, Some(&resp_headers));
    if status >= 400 {
        return Err(PluginError::new(
            if status == 401 || status == 403 {
                ErrorCode::Unauthorized
            } else {
                ErrorCode::Internal
            },
            format!("{} {method} 返回 {status}", server.id),
        ));
    }
    let v = parse_rpc_body(&raw).ok_or_else(|| PluginError::internal("上游响应不是 JSON-RPC"))?;
    if let Some(err) = v.get("error") {
        return Err(PluginError::internal(format!(
            "{}: {}",
            server.id,
            str_of(err, "message")
        )));
    }
    Ok(v.get("result").cloned().unwrap_or(Value::Null))
}

/// Directly test connectivity to a configured remote MCP server and return its tool count
/// (replaces legacy `ui-decl#invoke-action` `"test-server"` backdoor).
pub(crate) async fn test_server(s: &Shared, server_id: &str) -> Result<usize, PluginError> {
    let settings = s.config().mcp_hub_settings_view();
    let Some(server) = servers_from_settings(&settings)
        .into_iter()
        .find(|sv| sv.id == server_id)
    else {
        return Err(PluginError::invalid_input(format!(
            "未知 MCP 服务 `{server_id}`"
        )));
    };
    let result = rpc(s, &server, "tools/list", json!({})).await?;
    let count = result
        .get("tools")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    Ok(count)
}

/// Built-in `discover-catalog`: aggregates visible remote MCP servers, built-in `web_search`/`fetch`,
/// and federated peer tools filtered by the 3D agent assignment matrix.
pub(crate) async fn discover_catalog(
    s: &Shared,
    agent: Option<&str>,
    include_dynamic: bool,
    peers_val: &Value,
) -> Vec<Value> {
    let cfg = s.config();
    if !cfg.mcp.enabled {
        return Vec::new();
    }
    let settings = cfg.mcp_hub_settings_view();
    let mut out = Vec::new();
    for (server, mode) in visible_servers(&settings, agent) {
        if mode == LoadMode::Dynamic && !include_dynamic {
            out.push(json!({
                "id": format!("{}::*", server.id),
                "name": server.id,
                "description": server.label,
                "load_mode": mode,
                "placeholder": true,
            }));
            continue;
        }
        match rpc(s, &server, "tools/list", json!({})).await {
            Ok(r) => {
                for t in r
                    .get("tools")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
                {
                    out.push(remote_catalog_entry(&server, mode, &t));
                }
            }
            Err(e) => {
                s.logs
                    .record_gateway("warn", "mcp_hub", format!("{} 不可用：{e}", server.id));
            }
        }
    }
    for (tool, mode) in visible_search_tools(&settings, agent) {
        out.push(search_catalog_entry(tool, mode));
    }
    out.extend(peer_catalog_entries(
        &settings,
        agent,
        &parse_peers(peers_val),
    ));
    out
}

/// Built-in `load-tool-schema`: returns JSON Schema for a built-in search tool or remote MCP tool.
pub(crate) async fn load_tool_schema(
    s: &Shared,
    agent: Option<&str>,
    tool_id: &str,
) -> Result<Value, PluginError> {
    let settings = s.config().mcp_hub_settings_view();
    if is_builtin_search(tool_id) {
        if visible_search_tools(&settings, agent)
            .iter()
            .any(|(t, _)| *t == tool_id)
        {
            return Ok(search_schema(tool_id));
        }
        return Err(PluginError::invalid_input(format!("未知工具 {tool_id}")));
    }
    let (server_id, tool) = tool_id
        .split_once("::")
        .ok_or_else(|| PluginError::invalid_input("tool-id 格式应为 <server>::<tool>"))?;
    let server = visible_servers(&settings, agent)
        .into_iter()
        .map(|(sv, _)| sv)
        .find(|sv| sv.id == server_id)
        .ok_or_else(|| PluginError::capability_denied("该服务对当前 Agent 不可见"))?;
    let r = rpc(s, &server, "tools/list", json!({})).await?;
    r.get("tools")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|t| str_of(t, "name") == tool))
        .and_then(|t| t.get("inputSchema").cloned())
        .ok_or_else(|| PluginError::invalid_input(format!("工具 {tool} 不存在")))
}

/// Built-in `call-tool`: executes built-in `web_search` / `fetch` or forwards to an upstream MCP server.
pub(crate) async fn call_tool(
    s: &Shared,
    agent: Option<&str>,
    tool_id: &str,
    args: Value,
) -> Result<Value, PluginError> {
    let cfg = s.config();
    if !cfg.mcp.enabled {
        return Err(PluginError::capability_denied("内置 MCP Hub 已停用"));
    }
    let settings = cfg.mcp_hub_settings_view();
    if is_builtin_search(tool_id) {
        if !visible_search_tools(&settings, agent)
            .iter()
            .any(|(t, _)| *t == tool_id)
        {
            return Err(PluginError::invalid_input(format!("未知工具 {tool_id}")));
        }
        return match tool_id {
            WEB_SEARCH => run_search(s, &settings, &args).await,
            _ => run_fetch(s, &settings, &args).await,
        };
    }
    let (server_id, tool) = tool_id
        .split_once("::")
        .ok_or_else(|| PluginError::invalid_input("tool-id 格式应为 <server>::<tool>"))?;
    let server = visible_servers(&settings, agent)
        .into_iter()
        .map(|(sv, _)| sv)
        .find(|sv| sv.id == server_id)
        .ok_or_else(|| PluginError::capability_denied("该服务对当前 Agent 不可见"))?;
    rpc(
        s,
        &server,
        "tools/call",
        json!({"name": tool, "arguments": args}),
    )
    .await
}

// ------------------------------------------------------------------ Built-in WebSearch & Fetch

pub(crate) struct OutboundSearchRequest {
    pub(crate) method: &'static str,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Value>,
}

fn search_auth_headers(kind: &str, secret: Option<&str>) -> Vec<(String, String)> {
    let Some(k) = secret.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    match kind {
        "anysearch" | "tavily" => vec![("authorization".into(), format!("Bearer {k}"))],
        "brave" => vec![("x-subscription-token".into(), k.to_string())],
        "exa" => vec![("x-api-key".into(), k.to_string())],
        _ => Vec::new(),
    }
}

pub(crate) fn build_search_request(
    src: &SearchSource,
    query: &str,
    max: u64,
    secret: Option<&str>,
) -> OutboundSearchRequest {
    let headers = search_auth_headers(&src.kind, secret);
    match src.kind.as_str() {
        "anysearch" => OutboundSearchRequest {
            method: "POST",
            url: anysearch_url(&src.base_url, "/search"),
            headers,
            body: Some(json!({"query": query, "max_results": max.clamp(1, ANYSEARCH_MAX_RESULTS)})),
        },
        "tavily" => OutboundSearchRequest {
            method: "POST",
            url: join_url(&src.base_url, "/search"),
            headers,
            body: Some(json!({"query": query, "max_results": max})),
        },
        "brave" => OutboundSearchRequest {
            method: "GET",
            url: format!(
                "{}?q={}&count={max}",
                join_url(&src.base_url, "/res/v1/web/search"),
                encode_query_component(query)
            ),
            headers,
            body: None,
        },
        "exa" => OutboundSearchRequest {
            method: "POST",
            url: join_url(&src.base_url, "/search"),
            headers,
            body: Some(json!({
                "query": query,
                "numResults": max,
                "contents": {"text": {"maxCharacters": MAX_SNIPPET_CHARS}}
            })),
        },
        _ => OutboundSearchRequest {
            method: "GET",
            url: format!(
                "{}?q={}&format=json",
                join_url(&src.base_url, "/search"),
                encode_query_component(query)
            ),
            headers,
            body: None,
        },
    }
}

pub(crate) fn build_extract_request(
    src: &SearchSource,
    url: &str,
    secret: Option<&str>,
) -> Option<OutboundSearchRequest> {
    let headers = search_auth_headers(&src.kind, secret);
    match src.kind.as_str() {
        "anysearch" => Some(OutboundSearchRequest {
            method: "POST",
            url: anysearch_url(&src.base_url, "/extract"),
            headers,
            body: Some(json!({"url": url})),
        }),
        "tavily" => Some(OutboundSearchRequest {
            method: "POST",
            url: join_url(&src.base_url, "/extract"),
            headers,
            body: Some(json!({"urls": [url]})),
        }),
        "exa" => Some(OutboundSearchRequest {
            method: "POST",
            url: join_url(&src.base_url, "/contents"),
            headers,
            body: Some(json!({"urls": [url], "text": true})),
        }),
        _ => None,
    }
}

fn anysearch_envelope_error(body: &Value) -> Option<String> {
    let code = body.get("code")?.as_i64()?;
    (code != 0).then(|| format!("AnySearch 返回错误码 {code}"))
}

pub(crate) fn parse_search_results(
    kind: &str,
    body: &Value,
    max: usize,
) -> Result<Vec<Value>, String> {
    if kind == "anysearch" {
        if let Some(err) = anysearch_envelope_error(body) {
            return Err(err);
        }
        let list = body
            .pointer("/data/results")
            .or_else(|| body.get("results"))
            .and_then(Value::as_array)
            .ok_or_else(|| "AnySearch 搜索响应缺少 data.results 数组".to_string())?;
        return Ok(list
            .iter()
            .take(max)
            .map(|r| {
                let raw_snippet = {
                    let c = str_of(r, "content");
                    if c.is_empty() {
                        str_of(r, "snippet")
                    } else {
                        c
                    }
                };
                let (snippet, _) = clip(raw_snippet, MAX_SNIPPET_CHARS);
                json!({"title": str_of(r, "title"), "url": str_of(r, "url"), "snippet": snippet})
            })
            .collect());
    }
    let (list, snippet_key) = match kind {
        "brave" => (body.pointer("/web/results"), "description"),
        "exa" => (body.get("results"), "text"),
        _ => (body.get("results"), "content"),
    };
    Ok(list
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .take(max)
                .map(|r| {
                    let (snippet, _) = clip(str_of(r, snippet_key), MAX_SNIPPET_CHARS);
                    json!({"title": str_of(r, "title"), "url": str_of(r, "url"), "snippet": snippet})
                })
                .collect()
        })
        .unwrap_or_default())
}

pub(crate) fn parse_extract_result(kind: &str, body: &Value, requested: &str) -> Option<Value> {
    if kind == "anysearch" {
        if anysearch_envelope_error(body).is_some() {
            return None;
        }
        let data = body.get("data").filter(|v| v.is_object()).unwrap_or(body);
        let text = data
            .get("content")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())?;
        let (content, truncated) = clip(text, MAX_FETCH_CHARS);
        let url = data
            .get("url")
            .and_then(Value::as_str)
            .filter(|u| !u.is_empty())
            .unwrap_or(requested);
        return Some(json!({
            "url": url,
            "title": str_of(data, "title"),
            "content": content,
            "truncated": truncated,
            "content_type": "text/plain",
        }));
    }
    let first = body.pointer("/results/0")?;
    let text = match kind {
        "exa" => first.get("text"),
        _ => first.get("raw_content"),
    }
    .and_then(Value::as_str)
    .filter(|t| !t.is_empty())?;
    let (content, truncated) = clip(text, MAX_FETCH_CHARS);
    let url = first
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or(requested);
    Some(json!({
        "url": url,
        "title": str_of(first, "title"),
        "content": content,
        "truncated": truncated,
        "content_type": "text/plain",
    }))
}

fn search_retryable(status: u16) -> bool {
    matches!(status, 401 | 402 | 403 | 408 | 429) || status >= 500
}

fn search_error_code(status: u16) -> ErrorCode {
    match status {
        402 | 429 => ErrorCode::QuotaExhausted,
        401 | 403 => ErrorCode::Unauthorized,
        408 => ErrorCode::Timeout,
        400..=499 => ErrorCode::InvalidInput,
        _ => ErrorCode::Internal,
    }
}

async fn execute_search_with_fallback(
    s: &Shared,
    list: &[SearchSource],
    build: impl Fn(&SearchSource, Option<&str>) -> Option<OutboundSearchRequest>,
    parse: impl Fn(&SearchSource, &Value) -> Result<Value, PluginError>,
) -> Result<Value, PluginError> {
    let mut failures = Vec::new();
    let mut last_code = ErrorCode::Internal;
    for src in list {
        let lease = match &src.pool {
            Some(pool) => match s.keypools.acquire(BUILTIN_MCP_HUB_ID, pool) {
                Ok(l) => Some((pool.clone(), l)),
                Err(e) if src.allows_anonymous() && e.code == ErrorCode::InvalidInput => None,
                Err(e) => {
                    failures.push(format!("{}: {}", src.id, e.message));
                    last_code = ErrorCode::QuotaExhausted;
                    continue;
                }
            },
            None => None,
        };
        let Some(out_req) = build(src, lease.as_ref().map(|(_, l)| l.secret.as_str())) else {
            continue;
        };
        let client = s.mcp_http_client();
        let mut req = match out_req.method {
            "POST" => client.post(&out_req.url),
            _ => client.get(&out_req.url),
        }
        .timeout(SEARCH_TIMEOUT)
        .header("accept", "application/json");
        for (k, v) in &out_req.headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                req = req.header(name, val);
            }
        }
        if let Some(body) = out_req.body {
            req = req
                .header("content-type", "application/json")
                .body(serde_json::to_vec(&body).unwrap_or_default());
        }

        let report = |status: u16, headers: Option<&HeaderMap>| {
            if let Some((pool, l)) = &lease {
                let outcome =
                    outcome_for_status(status, headers.and_then(retry_after_from_headers), true);
                s.keypools
                    .report(BUILTIN_MCP_HUB_ID, pool, &l.key_id, outcome);
            }
        };

        match req.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let resp_headers = resp.headers().clone();
                let bytes = resp.bytes().await.unwrap_or_default();
                report(status, Some(&resp_headers));
                if status < 400 {
                    let body: Value = match serde_json::from_slice(&bytes) {
                        Ok(v) => v,
                        Err(e) => {
                            failures.push(format!("{}: 响应不是 JSON ({e})", src.id));
                            last_code = ErrorCode::Internal;
                            continue;
                        }
                    };
                    match parse(src, &body) {
                        Ok(out) => return Ok(out),
                        Err(e) => {
                            failures.push(format!("{}: {}", src.id, e.message));
                            last_code = ErrorCode::Internal;
                        }
                    }
                } else {
                    let msg = format!("{} 返回 {status}", src.id);
                    if !search_retryable(status) {
                        return Err(PluginError::new(search_error_code(status), msg));
                    }
                    failures.push(msg);
                    last_code = search_error_code(status);
                }
            }
            Err(e) => {
                report(503, None);
                failures.push(format!("{}: {e}", src.id));
                last_code = ErrorCode::Internal;
            }
        }
    }
    Err(PluginError::new(
        last_code,
        format!("全部搜索源均失败：{}", failures.join("；")),
    ))
}

async fn run_search(s: &Shared, settings: &Value, args: &Value) -> Result<Value, PluginError> {
    let query = str_of(args, "query").trim().to_string();
    if query.is_empty() {
        return Err(PluginError::invalid_input("query 不能为空"));
    }
    let max = args
        .get("max_results")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, MAX_RESULTS);
    let list = search_sources_from_settings(settings);
    if list.is_empty() {
        return Err(PluginError::new(
            ErrorCode::Unsupported,
            "尚未配置任何搜索源",
        ));
    }
    execute_search_with_fallback(
        s,
        &list,
        |src, secret| Some(build_search_request(src, &query, max, secret)),
        |src, body| {
            let results = parse_search_results(&src.kind, body, max as usize)
                .map_err(PluginError::internal)?;
            Ok(json!({"source": src.id, "query": query, "results": results}))
        },
    )
    .await
}

async fn run_fetch(s: &Shared, settings: &Value, args: &Value) -> Result<Value, PluginError> {
    let url = str_of(args, "url").trim().to_string();
    check_fetch_url(&url).map_err(PluginError::invalid_input)?;
    let list: Vec<SearchSource> = search_sources_from_settings(settings)
        .into_iter()
        .filter(SearchSource::supports_extract)
        .collect();
    if list.is_empty() {
        return Err(PluginError::new(
            ErrorCode::Unsupported,
            "fetch 需要启用支持 extract 的搜索源（AnySearch / Tavily / Exa）",
        ));
    }
    execute_search_with_fallback(
        s,
        &list,
        |src, secret| build_extract_request(src, &url, secret),
        |src, body| {
            parse_extract_result(&src.kind, body, &url)
                .ok_or_else(|| PluginError::internal(format!("{} 未返回抽取正文", src.id)))
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rpc_body_handles_json_and_sse() {
        let j = br#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#;
        assert!(parse_rpc_body(j).is_some());

        let sse =
            b"event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n";
        let parsed = parse_rpc_body(sse).expect("sse rpc");
        assert_eq!(parsed["result"]["ok"], true);
    }

    #[test]
    fn check_fetch_url_blocks_ssrf_targets() {
        assert!(check_fetch_url("https://example.com/docs").is_ok());
        assert!(check_fetch_url("http://127.0.0.1/secret").is_err());
        assert!(check_fetch_url("http://localhost:8080/x").is_err());
        assert!(check_fetch_url("http://10.0.0.1/meta").is_err());
        assert!(check_fetch_url("http://169.254.169.254/latest/meta-data").is_err());
        assert!(check_fetch_url("http://100.64.0.1/cgnat").is_err());
        assert!(check_fetch_url("http://[::1]/loopback").is_err());
        assert!(check_fetch_url("file:///etc/passwd").is_err());
    }

    #[test]
    fn search_and_extract_parsers_normalize_all_five_backends() {
        let anysearch = json!({"code": 0, "data": {"results": [{"title": "Rust", "url": "https://rust-lang.org", "content": "Fast"}]}});
        let res = parse_search_results("anysearch", &anysearch, 5).expect("anysearch");
        assert_eq!(res[0]["snippet"], "Fast");

        let err_env = json!({"code": 4001, "message": "quota"});
        assert!(parse_search_results("anysearch", &err_env, 5).is_err());

        let brave = json!({"web": {"results": [{"title": "B", "url": "https://b.test", "description": "desc"}]}});
        assert_eq!(
            parse_search_results("brave", &brave, 5).expect("brave")[0]["snippet"],
            "desc"
        );

        let exa = json!({"results": [{"title": "E", "url": "https://e.test", "text": "body"}]});
        assert_eq!(
            parse_search_results("exa", &exa, 5).expect("exa")[0]["snippet"],
            "body"
        );
        let extracted = parse_extract_result("exa", &exa, "https://e.test").expect("exa extract");
        assert_eq!(extracted["content"], "body");

        let tavily = json!({"results": [{"url": "https://t.test", "title": "T", "raw_content": "full text"}]});
        let extracted_t =
            parse_extract_result("tavily", &tavily, "https://t.test").expect("tavily");
        assert_eq!(extracted_t["content"], "full text");
    }

    #[test]
    fn assignment_matrix_filters_search_and_peer_collisions() {
        let settings = json!({
            "servers": [{"id": "ctx7", "label": "Context7", "url": "https://mcp.context7.com/mcp"}],
            "search": {"sources": ["anysearch"]},
            "assignments": [
                {"id": "web_search", "enabled": true, "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "dynamic"},
                {"id": "peer:gpu", "enabled": true, "targets": {"mode": "global"}, "load_mode": "static"}
            ]
        });
        // web_search visible only to claude; fetch unassigned -> hidden.
        assert_eq!(
            visible_search_tools(&settings, Some("claude")),
            vec![("web_search", LoadMode::Dynamic)]
        );
        assert!(visible_search_tools(&settings, Some("codex")).is_empty());

        // Peer tool colliding with web_search gets prefixed with peer id.
        let peers = vec![PeerTools {
            id: "gpu".into(),
            label: "GPU".into(),
            tools: vec![
                json!({"name": "web_search", "description": "remote search"}),
                json!({"name": "run_sql", "description": "query"}),
            ],
        }];
        let entries = peer_catalog_entries(&settings, Some("claude"), &peers);
        assert_eq!(entries[0]["name"], "gpu__web_search");
        assert_eq!(entries[1]["name"], "run_sql");
    }
}
