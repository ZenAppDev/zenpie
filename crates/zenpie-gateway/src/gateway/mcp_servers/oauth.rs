//! Host-side MCP OAuth 2.1 orchestration: CSPRNG PKCE + S256, bounded RAM-only flow table,
//! per-server single-flight refresh serialization, `MasterKey` `enc:v1:` KeyPool commit/rotation,
//! and `HttpPolicy` host-grant validation.
//!
//! All OAuth 2.1 protocol mechanics (discovery, RFC 9728/8414, RFC 7591 DCR, token exchange,
//! refresh backoff) live inside the active `Slot::Mcp` plugin via `ui-decl#invoke-action`.

mod refresh;
#[cfg(test)]
mod test_fixtures;
#[cfg(test)]
mod tests;

pub(crate) use self::refresh::{
    ensure_oauth_ready, mark_oauth_rejected_dead, parse_oauth_401_signal, try_refresh_after_401,
};
pub(super) use self::refresh::{remove_server_refresh_lock, server_refresh_lock};

use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use reqwest::Url;
use serde_json::{Value, json};
use zenpie_api::{
    McpOAuthAuthorizeRequest, McpOAuthAuthorizeResponse, McpOAuthFinishRequest,
    McpOAuthFinishResponse, McpOAuthLogoutResponse, McpServerInfo,
};
use zenpie_core::config::{GatewayConfig, NewPoolKey, UpdatePoolKey};
use zenpie_core::crypto::{MasterKey, generate_secret};
use zenpie_host::Capabilities;
use zenpie_host::wasm::HttpPolicy;

use super::config::{commit_prepared_delete, normalized_record_to_info};
use super::{
    MODULE, invalid, invoke_mcp_ui_action, map_action_err, map_plan_rejection, pool_snapshot_lists,
    resolve_mcp_plugin_id,
};
use crate::gateway::admin::{AdminError, AdminResult, redact_quota_message};
use crate::gateway::state::lock;
use crate::gateway::{GatewayError, Shared};

const MAX_PENDING_FLOWS: usize = 32;
const PENDING_FLOW_TTL: Duration = Duration::from_secs(600);
pub(super) const OAUTH_ACTION_BUDGET: Duration = Duration::from_secs(30);

/// RAM-only pending MCP OAuth 2.1 PKCE session (never persisted to disk).
pub(crate) struct PendingMcpOAuthFlow {
    plugin_id: String,
    server_id: String,
    server_url: String,
    state: String,
    code_verifier: String,
    redirect_uri: String,
    pending_client: Value,
    created_at: Instant,
}

impl fmt::Debug for PendingMcpOAuthFlow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingMcpOAuthFlow")
            .field("plugin_id", &self.plugin_id)
            .field("server_id", &self.server_id)
            .field("server_url", &self.server_url)
            .field("state", &self.state)
            .field("code_verifier", &"<redacted>")
            .field("redirect_uri", &self.redirect_uri)
            .field("pending_client", &"<redacted>")
            .finish()
    }
}

/// Bounded in-memory table of in-flight MCP OAuth PKCE flows (max 32 entries, 10m TTL).
#[derive(Debug, Default)]
pub(crate) struct PendingMcpOAuthFlows {
    entries: VecDeque<PendingMcpOAuthFlow>,
}

impl PendingMcpOAuthFlows {
    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|entry| now.saturating_duration_since(entry.created_at) <= PENDING_FLOW_TTL);
    }

    pub(super) fn insert(&mut self, flow: PendingMcpOAuthFlow) {
        self.prune(flow.created_at);
        self.entries.retain(|entry| entry.state != flow.state);
        while self.entries.len() >= MAX_PENDING_FLOWS {
            self.entries.pop_front();
        }
        self.entries.push_back(flow);
    }

    /// Atomically removes and returns the matching flow (one-time claim prevents callback races).
    pub(super) fn claim(
        &mut self,
        plugin_id: &str,
        server_id: &str,
        auth_id: &str,
        now: Instant,
    ) -> Option<PendingMcpOAuthFlow> {
        self.prune(now);
        let idx = self.entries.iter().position(|entry| {
            entry.plugin_id == plugin_id && entry.server_id == server_id && entry.state == auth_id
        })?;
        self.entries.remove(idx)
    }

    /// Reinserts an unexpired flow only when token exchange stopped at `needs_host_grant`
    /// before hitting the upstream token server.
    fn reinsert_unexpired(&mut self, flow: PendingMcpOAuthFlow, now: Instant) {
        if now.saturating_duration_since(flow.created_at) <= PENDING_FLOW_TTL {
            self.insert(flow);
        }
    }

    /// Removes all pending login flows bound to `(plugin_id, server_id)`.
    pub(super) fn purge_server(&mut self, plugin_id: &str, server_id: &str) {
        self.entries
            .retain(|entry| !(entry.plugin_id == plugin_id && entry.server_id == server_id));
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Purges all RAM-only pending OAuth flows for a specific MCP server.
pub(super) fn purge_pending_oauth_flows(s: &Shared, plugin_id: &str, server_id: &str) {
    lock(&s.mcp_oauth_flows).purge_server(plugin_id, server_id);
}

/// Canonical URL normalization used to verify a server's URL did not change mid-flow/refresh.
pub(super) fn normalize_server_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(mut parsed) = Url::parse(trimmed) {
        parsed.set_fragment(None);
        return parsed.to_string();
    }
    trimmed.to_string()
}

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            "/api/v1/mcp/servers/{id}/oauth/authorize",
            post(oauth_authorize),
        )
        .route("/api/v1/mcp/servers/{id}/oauth/finish", post(oauth_finish))
        .route("/api/v1/mcp/servers/{id}/oauth/logout", post(oauth_logout))
}

/// Unified gateway Unix timestamp in seconds (respects test `OffsetClock`).
pub(crate) fn now_unix_secs(s: &Shared) -> u64 {
    s.now_ms() / 1000
}

/// Validates that `redirect_uri` is a plain-HTTP loopback URI with an explicit non-zero port.
pub(super) fn validate_loopback_redirect_uri(raw: &str) -> Result<String, AdminError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(invalid("OAuth 回调地址不能为空且长度不超过 512"));
    }
    let url = Url::parse(trimmed).map_err(|e| invalid(format!("OAuth 回调地址无效：{e}")))?;
    if url.scheme() != "http" {
        return Err(invalid("OAuth 回调地址必须使用本机 http:// 回环协议"));
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(invalid("OAuth 回调地址不能包含凭据或 `#` 片段"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| invalid("OAuth 回调地址缺少主机名"))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") {
        return Err(invalid(
            "OAuth 回调地址仅允许 127.0.0.1、localhost 或 ::1 本机回环",
        ));
    }
    if url.port().is_none_or(|p| p == 0) {
        return Err(invalid("OAuth 回调地址必须包含已绑定的非零端口"));
    }
    Ok(url.to_string())
}

/// Validates browser-launchable authorization endpoint (`http://` or `https://` only).
pub(super) fn validate_authorization_url(raw: &str) -> Result<Url, AdminError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_authorization_url",
            "OAuth 授权地址为空或过长",
        ));
    }
    let url = Url::parse(trimmed).map_err(|e| {
        AdminError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_authorization_url",
            format!("OAuth 授权地址格式无效：{e}"),
        )
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_authorization_url",
            "出于安全考虑，OAuth 授权地址仅允许 http:// 或 https://",
        ));
    }
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_authorization_url",
            "OAuth 授权地址缺少合法主机或包含内联凭据",
        ));
    }
    Ok(url)
}

/// Validates discovered external OAuth hosts against `HttpPolicy` before presenting to UI.
pub(super) fn validate_host_grants(
    raw_hosts: &[String],
    dev_network: bool,
) -> Result<Vec<String>, AdminError> {
    let policy = if dev_network {
        HttpPolicy::permissive_for_tests()
    } else {
        HttpPolicy::default()
    };
    let caps = Capabilities {
        allow_local_http: true,
        ..Capabilities::default()
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in raw_hosts {
        let host = raw
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if host.is_empty()
            || host.len() > 253
            || host
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'/' || b == b'@')
        {
            return Err(AdminError::new(
                StatusCode::BAD_GATEWAY,
                "invalid_host",
                format!("OAuth 服务返回的待授权域名无效：`{raw}`"),
            ));
        }
        let probe_host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        let probe_url = if dev_network {
            format!("http://{probe_host}/")
        } else {
            format!("https://{probe_host}/")
        };
        policy
            .check(&probe_url, &caps, std::slice::from_ref(&host))
            .map_err(|e| AdminError::new(StatusCode::BAD_GATEWAY, "invalid_host", e.message))?;
        if seen.insert(host.clone()) {
            out.push(host);
        }
    }
    if out.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "invalid_host",
            "OAuth 插件请求域名授权但未提供有效主机名",
        ));
    }
    Ok(out)
}

fn generate_pkce_material() -> Result<(String, String, String), AdminError> {
    let verifier = generate_secret("pkce").map_err(|e| {
        AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "entropy_failed",
            e.to_string(),
        )
    })?;
    let state = generate_secret("st").map_err(|e| {
        AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "entropy_failed",
            e.to_string(),
        )
    })?;
    let digest = zenpie_x::crypto::sha256_hex(verifier.as_bytes());
    let mut raw_digest = Vec::with_capacity(digest.len() / 2);
    for pair in digest.as_bytes().as_chunks::<2>().0 {
        let hex = std::str::from_utf8(pair).unwrap_or("00");
        let byte = u8::from_str_radix(hex, 16).unwrap_or(0);
        raw_digest.push(byte);
    }
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw_digest);
    Ok((state, verifier, challenge))
}

fn attach_pkce_params(
    auth_url: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> Result<String, AdminError> {
    let mut url = validate_authorization_url(auth_url)?;
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| {
            !k.eq_ignore_ascii_case("redirect_uri")
                && !k.eq_ignore_ascii_case("state")
                && !k.eq_ignore_ascii_case("code_challenge")
                && !k.eq_ignore_ascii_case("code_challenge_method")
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (k, v) in kept {
            pairs.append_pair(&k, &v);
        }
        pairs
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256");
    }
    Ok(url.to_string())
}

pub(super) fn find_server_record<'a>(settings: &'a Value, server_id: &str) -> Option<&'a Value> {
    settings
        .get("servers")
        .and_then(Value::as_array)?
        .iter()
        .find(|rec| rec.get("id").and_then(Value::as_str) == Some(server_id))
}

pub(super) fn extract_string_array(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn opt_redacted_message(s: &Shared, v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(|m| redact_quota_message(s, m))
}

fn sanitize_oauth_metadata(oauth_val: &Value) -> Value {
    let mut clean = oauth_val.clone();
    if let Some(obj) = clean.as_object_mut() {
        for forbidden in ["access_token", "refresh_token", "client_secret", "id_token"] {
            obj.remove(forbidden);
        }
    }
    clean
}

fn upsert_encrypted_oauth_pool_key(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    pool: &str,
    secret_json: &str,
    rotated: &mut Vec<(String, String, u64)>,
) -> Result<(), GatewayError> {
    let first_key = cfg
        .keypools
        .get(plugin_id)
        .and_then(|pools| pools.get(pool))
        .and_then(|spec| spec.keys.first().map(|k| k.id));
    if let Some(key_id) = first_key {
        cfg.update_pool_key(
            master_key,
            plugin_id,
            pool,
            key_id,
            UpdatePoolKey {
                label: Some("oauth"),
                secret: Some(secret_json),
                weight: None,
                priority: None,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))?;
        rotated.push((plugin_id.to_string(), pool.to_string(), key_id));
    } else {
        cfg.add_pool_key(
            master_key,
            plugin_id,
            pool,
            NewPoolKey {
                label: "oauth",
                secret: secret_json,
                weight: 1,
                priority: 0,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub(super) enum OAuthPatchGuard<'a> {
    /// Login commit: server must still exist and match the normalized URL authorized against.
    ServerUrl { expected_url: &'a str },
    /// Refresh/backoff/dead commit: server must keep URL, remain OAuth-enabled, and match pool.
    ActiveSession {
        expected_url: &'a str,
        expected_pool: &'a str,
    },
}

fn verify_oauth_patch_guard(
    record: &Value,
    guard: OAuthPatchGuard<'_>,
) -> Result<(), GatewayError> {
    let cur_url = record
        .get("url")
        .and_then(Value::as_str)
        .map(normalize_server_url);
    match guard {
        OAuthPatchGuard::ServerUrl { expected_url } => {
            if cur_url.as_deref() != Some(expected_url) {
                return Err(GatewayError::Invalid(
                    "MCP 服务地址已变更，请重新发起 OAuth 授权登录".into(),
                ));
            }
            Ok(())
        }
        OAuthPatchGuard::ActiveSession {
            expected_url,
            expected_pool,
        } => {
            let cur_oauth = record.get("oauth").and_then(Value::as_object);
            let enabled = cur_oauth
                .and_then(|o| o.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let pool = cur_oauth
                .and_then(|o| o.get("pool"))
                .and_then(Value::as_str)
                .map(str::trim);
            if cur_url.as_deref() != Some(expected_url) || !enabled || pool != Some(expected_pool) {
                return Err(GatewayError::Invalid(
                    "MCP 服务 OAuth 状态或地址在刷新期间已变更，丢弃过期的刷新结果".into(),
                ));
            }
            Ok(())
        }
    }
}

pub(super) fn patch_server_oauth_in_config(
    cfg: &mut GatewayConfig,
    plugin_id: &str,
    server_id: &str,
    next_oauth: Value,
    guard: OAuthPatchGuard<'_>,
) -> Result<(), GatewayError> {
    let mut current = cfg.settings(plugin_id, MODULE);
    let servers = current
        .get_mut("servers")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{server_id}`")))?;
    let target = servers
        .iter_mut()
        .find(|rec| rec.get("id").and_then(Value::as_str) == Some(server_id))
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{server_id}`")))?;
    verify_oauth_patch_guard(target, guard)?;
    let obj = target
        .as_object_mut()
        .ok_or_else(|| GatewayError::Config("MCP 服务配置结构无效".into()))?;
    obj.insert("oauth".into(), sanitize_oauth_metadata(&next_oauth));
    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), current);
    Ok(())
}

pub(super) fn extract_target_oauth_from_settings(
    next_settings: &Value,
    server_id: &str,
) -> Option<Value> {
    find_server_record(next_settings, server_id)?
        .get("oauth")
        .filter(|v| v.is_object())
        .cloned()
}

pub(super) struct OAuthCommit<'a> {
    pub(super) plugin_id: &'a str,
    pub(super) server_id: &'a str,
    pub(super) pool: &'a str,
    pub(super) credential: &'a Value,
    pub(super) next_oauth: Value,
    pub(super) guard: OAuthPatchGuard<'a>,
    pub(super) audit_what: &'a str,
}

pub(super) fn commit_oauth_credential_and_meta(
    s: &Shared,
    commit: OAuthCommit<'_>,
) -> Result<(), GatewayError> {
    let OAuthCommit {
        plugin_id,
        server_id,
        pool,
        credential,
        next_oauth,
        guard,
        audit_what,
    } = commit;
    let has_access = credential
        .get("access_token")
        .and_then(Value::as_str)
        .is_some_and(|t| !t.trim().is_empty());
    if !has_access || pool.trim().is_empty() {
        return Err(GatewayError::Config(
            "OAuth 插件返回了无效的凭据载荷或 KeyPool 名称".into(),
        ));
    }
    let secret_json =
        serde_json::to_string(credential).map_err(|e| GatewayError::Config(e.to_string()))?;
    let master_key = s.key.clone();
    let rotated = s.mutate_config(audit_what, |cfg| {
        let mut rotated = Vec::new();
        patch_server_oauth_in_config(cfg, plugin_id, server_id, next_oauth, guard)?;
        upsert_encrypted_oauth_pool_key(
            cfg,
            &master_key,
            plugin_id,
            pool,
            &secret_json,
            &mut rotated,
        )?;
        Ok(rotated)
    })?;
    s.rebuild_keypools_resetting_many(&rotated)?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    s.emit(
        "keypool.changed",
        json!({"plugin": plugin_id, "pool": pool}),
    );
    Ok(())
}

fn hydrate_server_info(
    s: &Shared,
    plugin_id: &str,
    server_id: &str,
) -> Result<McpServerInfo, GatewayError> {
    let cfg = s.config();
    let settings = cfg.settings(plugin_id, MODULE);
    let record = find_server_record(&settings, server_id)
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{server_id}`")))?;
    normalized_record_to_info(s, &cfg, plugin_id, record)?
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{server_id}`")))
}

async fn oauth_authorize(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<McpOAuthAuthorizeRequest>,
) -> AdminResult<McpOAuthAuthorizeResponse> {
    let plugin_id = resolve_mcp_plugin_id(&s, None)?;
    let redirect_uri = validate_loopback_redirect_uri(&req.redirect_uri)?;
    let cfg = s.config();
    let settings = cfg.settings(&plugin_id, MODULE);
    let record = find_server_record(&settings, &id)
        .ok_or_else(|| GatewayError::NotFound(format!("MCP 服务 `{id}`")))?;
    if record.get("command").and_then(Value::as_str).is_some() {
        return Err(invalid("本机 stdio MCP 服务不支持 OAuth 2.1 浏览器登录"));
    }
    let server_url = record
        .get("url")
        .and_then(Value::as_str)
        .map(normalize_server_url)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| invalid("MCP 服务缺少有效的 HTTP(S) 服务地址"))?;

    let val = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "mcp-oauth-authorize",
            "server_id": id,
            "redirect_uri": redirect_uri,
            "now_unix_secs": now_unix_secs(&s),
            "settings": settings,
            "client_id": req.client_id,
            "scopes": req.scopes,
        }),
        OAUTH_ACTION_BUDGET,
    )
    .await
    .map_err(map_action_err)?;

    match val.get("status").and_then(Value::as_str) {
        Some("needs_host_grant") => {
            let raw_hosts = extract_string_array(&val, "hosts");
            let hosts = validate_host_grants(&raw_hosts, s.dev_network)?;
            Ok(Json(McpOAuthAuthorizeResponse {
                status: "needs_host_grant".into(),
                plugin_id,
                hosts,
                stage: val.get("stage").and_then(Value::as_str).map(str::to_string),
                message: opt_redacted_message(&s, &val, &["message"]),
                ..McpOAuthAuthorizeResponse::default()
            }))
        }
        Some("error") => Ok(Json(McpOAuthAuthorizeResponse {
            status: "error".into(),
            plugin_id,
            error_kind: val
                .get("error_kind")
                .and_then(Value::as_str)
                .map(str::to_string),
            message: opt_redacted_message(&s, &val, &["message"]),
            ..McpOAuthAuthorizeResponse::default()
        })),
        Some("ready") => {
            let host_pkce = val.get("host_pkce").ok_or_else(|| {
                AdminError::new(
                    StatusCode::BAD_GATEWAY,
                    "plugin_error",
                    "MCP 插件未返回 host_pkce 授权规范",
                )
            })?;
            let auth_url = host_pkce
                .get("authorization_url")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    AdminError::new(
                        StatusCode::BAD_GATEWAY,
                        "plugin_error",
                        "host_pkce 缺少 authorization_url",
                    )
                })?;
            let final_redirect = host_pkce
                .get("redirect_uri")
                .and_then(Value::as_str)
                .map(validate_loopback_redirect_uri)
                .transpose()?
                .unwrap_or(redirect_uri);
            let pending_client = val
                .get("pending_client")
                .filter(|v| v.is_object())
                .cloned()
                .ok_or_else(|| {
                    AdminError::new(
                        StatusCode::BAD_GATEWAY,
                        "plugin_error",
                        "MCP 插件未返回 pending_client 元数据",
                    )
                })?;
            let (state, code_verifier, challenge) = generate_pkce_material()?;
            let verification_uri =
                attach_pkce_params(auth_url, &final_redirect, &state, &challenge)?;
            let mut callback_paths = extract_string_array(&val, "callback_paths");
            if callback_paths.is_empty() {
                callback_paths.push("/callback".into());
            }
            let issuer = val
                .get("issuer")
                .or_else(|| pending_client.get("issuer"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_string);
            let message = opt_redacted_message(&s, &val, &["instructions", "message"]);

            lock(&s.mcp_oauth_flows).insert(PendingMcpOAuthFlow {
                plugin_id: plugin_id.clone(),
                server_id: id,
                server_url,
                state: state.clone(),
                code_verifier,
                redirect_uri: final_redirect.clone(),
                pending_client,
                created_at: Instant::now(),
            });

            Ok(Json(McpOAuthAuthorizeResponse {
                status: "ready".into(),
                plugin_id,
                auth_id: Some(state),
                verification_uri: Some(verification_uri),
                redirect_uri: Some(final_redirect),
                callback_paths,
                issuer,
                message,
                ..McpOAuthAuthorizeResponse::default()
            }))
        }
        other => Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "plugin_error",
            format!("MCP OAuth 插件返回了未知状态：{other:?}"),
        )),
    }
}

async fn oauth_finish(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<McpOAuthFinishRequest>,
) -> AdminResult<McpOAuthFinishResponse> {
    let plugin_id = resolve_mcp_plugin_id(&s, None)?;
    let auth_id = req.auth_id.trim();
    let callback_url = req.callback_url.trim();
    if auth_id.is_empty() || callback_url.is_empty() || callback_url.len() > 8192 {
        return Err(invalid("缺少有效的 OAuth 登录会话标识或回调地址"));
    }

    let pending = lock(&s.mcp_oauth_flows)
        .claim(&plugin_id, &id, auth_id, Instant::now())
        .ok_or_else(|| invalid("OAuth 登录会话已过期或已被使用，请重新发起授权登录"))?;

    let cfg0 = s.config();
    let settings0 = cfg0.settings(&plugin_id, MODULE);
    let current_url = find_server_record(&settings0, &id)
        .and_then(|rec| rec.get("url").and_then(Value::as_str))
        .map(normalize_server_url);
    let flow_url = pending
        .pending_client
        .get("server_url")
        .and_then(Value::as_str)
        .map(normalize_server_url);
    if current_url.as_deref() != Some(pending.server_url.as_str())
        || flow_url
            .as_deref()
            .is_some_and(|fu| fu != pending.server_url.as_str())
    {
        return Err(invalid("MCP 服务地址已变更，请重新发起 OAuth 授权登录"));
    }
    let (existing_pools, _) = pool_snapshot_lists(&cfg0, &plugin_id);

    let val = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "mcp-oauth-exchange",
            "server_id": id,
            "flow": pending.pending_client,
            "callback_url": callback_url,
            "expected_state": pending.state,
            "code_verifier": pending.code_verifier,
            "redirect_uri": pending.redirect_uri,
            "now_unix_secs": now_unix_secs(&s),
            "settings": settings0,
            "existing_pools": existing_pools,
        }),
        OAUTH_ACTION_BUDGET,
    )
    .await
    .map_err(|mut e| {
        e.message = redact_quota_message(&s, &e.message);
        map_action_err(e)
    })?;

    match val.get("status").and_then(Value::as_str) {
        Some("needs_host_grant") => {
            let raw_hosts = extract_string_array(&val, "hosts");
            let hosts = validate_host_grants(&raw_hosts, s.dev_network)?;
            let settings_now = s.config().settings(&plugin_id, MODULE);
            let url_still_matches = find_server_record(&settings_now, &id)
                .and_then(|rec| rec.get("url").and_then(Value::as_str))
                .map(normalize_server_url)
                .as_deref()
                == Some(pending.server_url.as_str());
            if url_still_matches {
                lock(&s.mcp_oauth_flows).reinsert_unexpired(pending, Instant::now());
            }
            Ok(Json(McpOAuthFinishResponse {
                status: "needs_host_grant".into(),
                plugin_id,
                hosts,
                stage: val.get("stage").and_then(Value::as_str).map(str::to_string),
                message: opt_redacted_message(&s, &val, &["message"]),
                ..McpOAuthFinishResponse::default()
            }))
        }
        Some("error") => {
            let code = val
                .get("error_kind")
                .and_then(Value::as_str)
                .unwrap_or("oauth_exchange_failed");
            let msg = opt_redacted_message(&s, &val, &["message"])
                .unwrap_or_else(|| "OAuth 令牌换取失败".into());
            Err(AdminError::new(StatusCode::BAD_GATEWAY, code, msg))
        }
        Some("ok") => {
            let pool = val
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .ok_or_else(|| {
                    AdminError::new(
                        StatusCode::BAD_GATEWAY,
                        "plugin_error",
                        "OAuth 换取响应缺少 KeyPool 名称",
                    )
                })?;
            let credential = val
                .get("credential")
                .filter(|v| v.is_object())
                .ok_or_else(|| {
                    AdminError::new(
                        StatusCode::BAD_GATEWAY,
                        "plugin_error",
                        "OAuth 换取响应缺少凭据对象",
                    )
                })?;
            let next_oauth = val
                .get("settings")
                .and_then(|st| extract_target_oauth_from_settings(st, &id))
                .or_else(|| val.get("oauth_meta").filter(|v| v.is_object()).cloned())
                .or_else(|| val.get("oauth").filter(|v| v.is_object()).cloned())
                .ok_or_else(|| {
                    AdminError::new(
                        StatusCode::BAD_GATEWAY,
                        "plugin_error",
                        "OAuth 换取响应缺少非密钥 OAuth 元数据",
                    )
                })?;
            let lock_arc = server_refresh_lock(&s, &plugin_id, &id);
            let _guard = lock_arc.lock().await;
            commit_oauth_credential_and_meta(
                &s,
                OAuthCommit {
                    plugin_id: &plugin_id,
                    server_id: &id,
                    pool,
                    credential,
                    next_oauth,
                    guard: OAuthPatchGuard::ServerUrl {
                        expected_url: &pending.server_url,
                    },
                    audit_what: "mcp.oauth_signed_in",
                },
            )?;
            let server = hydrate_server_info(&s, &plugin_id, &id)?;
            Ok(Json(McpOAuthFinishResponse {
                status: "ok".into(),
                plugin_id,
                server: Some(server),
                message: Some("OAuth 授权登录成功".into()),
                ..McpOAuthFinishResponse::default()
            }))
        }
        other => Err(AdminError::new(
            StatusCode::BAD_GATEWAY,
            "plugin_error",
            format!("MCP OAuth 换取返回了未知状态：{other:?}"),
        )),
    }
}

async fn oauth_logout(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<McpOAuthLogoutResponse> {
    let plugin_id = resolve_mcp_plugin_id(&s, None)?;
    let lock_arc = server_refresh_lock(&s, &plugin_id, &id);
    let _guard = lock_arc.lock().await;
    purge_pending_oauth_flows(&s, &plugin_id, &id);

    let settings0 = s.config().settings(&plugin_id, MODULE);
    let plan = invoke_mcp_ui_action(
        &s,
        &plugin_id,
        json!({
            "action": "mcp-oauth-prepare-logout",
            "server_id": id,
            "settings": settings0,
        }),
        OAUTH_ACTION_BUDGET,
    )
    .await
    .map_err(map_action_err)?;
    map_plan_rejection(&plan)?;

    s.mutate_config("mcp.oauth_logged_out", |cfg| {
        commit_prepared_delete(cfg, &plugin_id, &settings0, &plan)
    })?;
    s.rebuild_keypools()?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    s.emit("keypool.changed", json!({"plugin": plugin_id}));

    let server = hydrate_server_info(&s, &plugin_id, &id).ok();
    Ok(Json(McpOAuthLogoutResponse {
        ok: true,
        id,
        server,
    }))
}
