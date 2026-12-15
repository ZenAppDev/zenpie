//! Per-server single-flight OAuth 2.1 proactive & reactive 401 token refresh coordinator.

use std::sync::Arc;

use serde_json::{Value, json};
use zenpie_host::bus::{ErrorCode, PluginError};
use zenpie_host::wasm::{KeyOutcome, KeyPoolRegistry};

use super::{
    OAUTH_ACTION_BUDGET, OAuthCommit, OAuthPatchGuard, commit_oauth_credential_and_meta,
    extract_string_array, extract_target_oauth_from_settings, find_server_record,
    normalize_server_url, now_unix_secs, patch_server_oauth_in_config,
};
use crate::gateway::Shared;
use crate::gateway::admin::redact_quota_message;
use crate::gateway::mcp_servers::{MODULE, active_mcp_plugin_id, invoke_mcp_ui_action};
use crate::gateway::state::lock;

const OAUTH_REFRESH_LEAD_SECS: u64 = 120;
const OAUTH_401_PREFIX: &str = "mcp_oauth_401:";

pub(in crate::gateway::mcp_servers) fn server_refresh_lock(
    s: &Shared,
    plugin_id: &str,
    server_id: &str,
) -> Arc<tokio::sync::Mutex<()>> {
    let key = format!("{plugin_id}:{server_id}");
    let mut map = lock(&s.mcp_oauth_refresh_locks);
    Arc::clone(
        map.entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

pub(in crate::gateway::mcp_servers) fn remove_server_refresh_lock(
    s: &Shared,
    plugin_id: &str,
    server_id: &str,
) {
    let key = format!("{plugin_id}:{server_id}");
    lock(&s.mcp_oauth_refresh_locks).remove(&key);
}

fn needs_proactive_refresh(record: &Value, now: u64) -> bool {
    let Some(oauth) = record.get("oauth").and_then(Value::as_object) else {
        return false;
    };
    let has_pool = oauth
        .get("pool")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.trim().is_empty());
    let has_refresh = oauth
        .get("has_refresh_token")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let dead = oauth.get("dead").and_then(Value::as_bool).unwrap_or(false);
    let expires_at = oauth.get("expires_at").and_then(Value::as_u64).unwrap_or(0);
    let retry_at = oauth.get("retry_at").and_then(Value::as_u64).unwrap_or(0);
    has_pool
        && has_refresh
        && !dead
        && expires_at > 0
        && now.saturating_add(OAUTH_REFRESH_LEAD_SECS) >= expires_at
        && now >= retry_at
}

fn report_oauth_pool_unauthorized(s: &Shared, plugin_id: &str, pool: &str) {
    for slot in s.keypools.snapshot(plugin_id, pool) {
        s.keypools.report(
            plugin_id,
            pool,
            &slot.id.0.to_string(),
            KeyOutcome::Unauthorized,
        );
    }
}

/// Parses `PluginError` emitted by an OAuth MCP server on HTTP 401 (`mcp_oauth_401:<id>[:<hash>]`).
pub(crate) fn parse_oauth_401_signal(err: &PluginError) -> Option<(String, Option<String>)> {
    if err.code != ErrorCode::AuthExpired {
        return None;
    }
    let rest = err.message.trim().strip_prefix(OAUTH_401_PREFIX)?;
    let (server_id, hash) = match rest.split_once(':') {
        Some((sid, h)) => {
            let trimmed_h = h.trim();
            (
                sid.trim(),
                (!trimmed_h.is_empty()).then(|| trimmed_h.to_string()),
            )
        }
        None => (rest.trim(), None),
    };
    (!server_id.is_empty()).then(|| (server_id.to_string(), hash))
}

async fn refresh_server_single_flight(
    s: &Shared,
    plugin_id: &str,
    server_id: &str,
    stale_access_hash: Option<&str>,
    reactive: bool,
) -> bool {
    let lock_arc = server_refresh_lock(s, plugin_id, server_id);
    let _guard = lock_arc.lock().await;

    let now = now_unix_secs(s);
    let cfg = s.config();
    let settings = cfg.settings(plugin_id, MODULE);
    let Some(record) = find_server_record(&settings, server_id) else {
        return false;
    };
    let Some(expected_url) = record
        .get("url")
        .and_then(Value::as_str)
        .map(normalize_server_url)
        .filter(|u| !u.is_empty())
    else {
        return false;
    };
    let Some(oauth) = record.get("oauth").and_then(Value::as_object) else {
        return false;
    };
    let enabled = oauth
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_refresh = oauth
        .get("has_refresh_token")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let dead = oauth.get("dead").and_then(Value::as_bool).unwrap_or(false);
    let Some(expected_pool) = oauth
        .get("pool")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
    else {
        return false;
    };
    if !enabled || !has_refresh || dead {
        return false;
    }
    if !reactive && !needs_proactive_refresh(record, now) {
        return true;
    }
    let guard = OAuthPatchGuard::ActiveSession {
        expected_url: &expected_url,
        expected_pool: &expected_pool,
    };

    let val = match invoke_mcp_ui_action(
        s,
        plugin_id,
        json!({
            "action": "mcp-oauth-refresh",
            "server_id": server_id,
            "now_unix_secs": now,
            "settings": settings,
            "stale_access_hash": stale_access_hash,
        }),
        OAUTH_ACTION_BUDGET,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(
                server_id = %server_id,
                error = %redact_quota_message(s, &e.message),
                "MCP OAuth 刷新调用失败"
            );
            return false;
        }
    };

    match val.get("status").and_then(Value::as_str) {
        Some("already_refreshed") => true,
        Some("ok") => {
            if let Some(resp_pool) = val
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                && resp_pool != expected_pool
            {
                tracing::warn!(
                    server_id = %server_id,
                    expected_pool = %expected_pool,
                    returned_pool = %resp_pool,
                    "拒绝 MCP OAuth 刷新返回的不匹配 KeyPool"
                );
                return false;
            }
            let pool = expected_pool.as_str();
            let Some(credential) = val.get("credential").filter(|v| v.is_object()) else {
                return false;
            };
            let Some(next_oauth) = val
                .get("settings")
                .and_then(|st| extract_target_oauth_from_settings(st, server_id))
                .or_else(|| val.get("oauth_meta").filter(|v| v.is_object()).cloned())
                .or_else(|| val.get("oauth").filter(|v| v.is_object()).cloned())
            else {
                return false;
            };
            if let Err(e) = commit_oauth_credential_and_meta(
                s,
                OAuthCommit {
                    plugin_id,
                    server_id,
                    pool,
                    credential,
                    next_oauth,
                    guard,
                    audit_what: "mcp.oauth_refreshed",
                },
            ) {
                tracing::warn!(
                    server_id = %server_id,
                    error = %redact_quota_message(s, &e.to_string()),
                    "MCP OAuth 刷新凭据落盘失败"
                );
                return false;
            }
            true
        }
        Some("retry_later") => {
            if let Some(next_oauth) = val
                .get("settings")
                .and_then(|st| extract_target_oauth_from_settings(st, server_id))
                .or_else(|| val.get("oauth").filter(|v| v.is_object()).cloned())
                && s.mutate_config("mcp.oauth_backoff", |cfg| {
                    patch_server_oauth_in_config(cfg, plugin_id, server_id, next_oauth, guard)
                })
                .is_ok()
            {
                s.emit(
                    "plugin.settings_changed",
                    json!({"id": plugin_id, "module": MODULE}),
                );
            }
            false
        }
        Some("dead") => {
            let next_oauth = val
                .get("settings")
                .and_then(|st| extract_target_oauth_from_settings(st, server_id))
                .or_else(|| val.get("oauth").filter(|v| v.is_object()).cloned())
                .unwrap_or_else(|| {
                    let mut m = oauth.clone();
                    m.insert("dead".into(), Value::Bool(true));
                    Value::Object(m)
                });
            if s.mutate_config("mcp.oauth_dead", |cfg| {
                patch_server_oauth_in_config(cfg, plugin_id, server_id, next_oauth, guard)
            })
            .is_ok()
            {
                s.emit(
                    "plugin.settings_changed",
                    json!({"id": plugin_id, "module": MODULE}),
                );
                report_oauth_pool_unauthorized(s, plugin_id, &expected_pool);
                s.emit(
                    "keypool.changed",
                    json!({"plugin": plugin_id, "pool": expected_pool}),
                );
            }
            false
        }
        Some("needs_host_grant") => {
            tracing::warn!(
                server_id = %server_id,
                hosts = ?extract_string_array(&val, "hosts"),
                "MCP OAuth 刷新需要用户授权外部令牌域名"
            );
            false
        }
        _ => false,
    }
}

/// Proactively refreshes any soon-to-expire OAuth MCP token before a downstream RPC.
pub(crate) async fn ensure_oauth_ready(s: &Shared, server_id: Option<&str>) {
    let Some(plugin_id) = active_mcp_plugin_id(s) else {
        return;
    };
    let now = now_unix_secs(s);
    let settings = s.config().settings(&plugin_id, MODULE);
    let candidates: Vec<String> = match server_id {
        Some(sid) => find_server_record(&settings, sid)
            .filter(|rec| needs_proactive_refresh(rec, now))
            .map(|_| vec![sid.to_string()])
            .unwrap_or_default(),
        None => settings
            .get("servers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|rec| needs_proactive_refresh(rec, now))
            .filter_map(|rec| rec.get("id").and_then(Value::as_str).map(str::to_string))
            .collect(),
    };
    for sid in candidates {
        let _ = refresh_server_single_flight(s, &plugin_id, &sid, None, false).await;
    }
}

/// Reactively refreshes a server's OAuth token under per-server single-flight mutex after HTTP 401.
/// Returns `true` if a fresh (or already-rotated) access token is ready for a single retry.
pub(crate) async fn try_refresh_after_401(
    s: &Shared,
    server_id: &str,
    stale_access_hash: Option<&str>,
) -> bool {
    let Some(plugin_id) = active_mcp_plugin_id(s) else {
        return false;
    };
    refresh_server_single_flight(s, &plugin_id, server_id, stale_access_hash, true).await
}

/// Marks an OAuth MCP server permanently dead (`oauth.dead = true` + `KeyOutcome::Unauthorized`)
/// when a post-refresh retry still returns HTTP 401.
pub(crate) async fn mark_oauth_rejected_dead(s: &Shared, server_id: &str) {
    let Some(plugin_id) = active_mcp_plugin_id(s) else {
        return;
    };
    let lock_arc = server_refresh_lock(s, &plugin_id, server_id);
    let _guard = lock_arc.lock().await;

    let settings = s.config().settings(&plugin_id, MODULE);
    let Some(record) = find_server_record(&settings, server_id) else {
        return;
    };
    let Some(expected_url) = record
        .get("url")
        .and_then(Value::as_str)
        .map(normalize_server_url)
        .filter(|u| !u.is_empty())
    else {
        return;
    };
    let Some(mut oauth) = record.get("oauth").and_then(Value::as_object).cloned() else {
        return;
    };
    if oauth.get("enabled").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let Some(pool) = oauth
        .get("pool")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
    else {
        return;
    };
    let guard = OAuthPatchGuard::ActiveSession {
        expected_url: &expected_url,
        expected_pool: &pool,
    };
    oauth.insert("dead".into(), Value::Bool(true));
    if s.mutate_config("mcp.oauth_rejected", |cfg| {
        patch_server_oauth_in_config(cfg, &plugin_id, server_id, Value::Object(oauth), guard)
    })
    .is_ok()
    {
        s.emit(
            "plugin.settings_changed",
            json!({"id": plugin_id, "module": MODULE}),
        );
        report_oauth_pool_unauthorized(s, &plugin_id, &pool);
        s.emit(
            "keypool.changed",
            json!({"plugin": plugin_id, "pool": pool}),
        );
    }
}
