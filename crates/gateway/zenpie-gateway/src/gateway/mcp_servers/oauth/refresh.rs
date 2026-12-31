use std::sync::Arc;

use zenpie_host::bus::{ErrorCode, PluginError};
use zenpie_host::wasm::{KeyOutcome, KeyPoolRegistry};
use zenpie_x::json::{Value, json};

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
    let enabled = oauth
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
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
    enabled
        && has_pool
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
            s.invalidate_mcp_catalog_cache();
            true
        }
        Some("retry_later") => {
            if let Some(next_oauth) = val
                .get("settings")
                .and_then(|st| extract_target_oauth_from_settings(st, server_id))
                .or_else(|| val.get("oauth").filter(|v| v.is_object()).cloned())
            {
                let patched = {
                    let mut edit = s.begin_config_edit("mcp.oauth_backoff");
                    patch_server_oauth_in_config(
                        &mut edit.config,
                        plugin_id,
                        server_id,
                        next_oauth,
                        guard,
                    )
                    .is_ok()
                        && edit.commit().is_ok()
                };
                if patched {
                    s.emit(
                        "plugin.settings_changed",
                        json!({"id": plugin_id, "module": MODULE}),
                    );
                }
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
            let patched = {
                let mut edit = s.begin_config_edit("mcp.oauth_dead");
                patch_server_oauth_in_config(
                    &mut edit.config,
                    plugin_id,
                    server_id,
                    next_oauth,
                    guard,
                )
                .is_ok()
                    && edit.commit().is_ok()
            };
            if patched {
                s.emit(
                    "plugin.settings_changed",
                    json!({"id": plugin_id, "module": MODULE}),
                );
                report_oauth_pool_unauthorized(s, plugin_id, &expected_pool);
                s.emit(
                    "keypool.changed",
                    json!({"plugin": plugin_id, "pool": expected_pool}),
                );
                s.invalidate_mcp_catalog_cache();
            }
            false
        }
        Some("needs_host_grant") => {
            let hosts = extract_string_array(&val, "hosts");
            tracing::warn!(
                server_id = %server_id,
                hosts = ?hosts,
                "MCP OAuth 刷新需要用户授权外部令牌域名"
            );
            false
        }
        _ => false,
    }
}

pub(crate) async fn ensure_oauth_ready(s: &Shared, server_id: Option<&str>) {
    let Some(plugin_id) = active_mcp_plugin_id(s) else {
        return;
    };
    let cfg = s.config();
    let Some(servers) = cfg
        .plugin_settings
        .get(&plugin_id)
        .and_then(|m| m.get(MODULE))
        .and_then(|v| v.get("servers"))
        .and_then(Value::as_array)
    else {
        return;
    };
    if !servers
        .iter()
        .any(|rec| rec.get("oauth").is_some_and(Value::is_object))
    {
        return;
    }
    let now = now_unix_secs(s);
    if let Some(sid) = server_id {
        let need = servers
            .iter()
            .find(|rec| rec.get("id").and_then(Value::as_str) == Some(sid))
            .is_some_and(|rec| needs_proactive_refresh(rec, now));
        drop(cfg);
        if need {
            let _ = refresh_server_single_flight(s, &plugin_id, sid, None, false).await;
        }
        return;
    }
    let candidates: Vec<String> = servers
        .iter()
        .filter(|rec| needs_proactive_refresh(rec, now))
        .filter_map(|rec| rec.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    drop(cfg);
    for sid in candidates {
        let _ = refresh_server_single_flight(s, &plugin_id, &sid, None, false).await;
    }
}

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

fn current_pool_access_token_hash(
    s: &Shared,
    cfg: &zenpie_core::config::GatewayConfig,
    plugin_id: &str,
    pool: &str,
) -> Option<String> {
    let plain = cfg
        .pool_keys(&s.key, plugin_id, pool)
        .ok()?
        .into_iter()
        .next()?
        .secret;
    let raw_token = zenpie_x::json::from_str::<Value>(&plain)
        .ok()
        .and_then(|v| {
            v.get("access_token")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or(plain);
    let trimmed = raw_token.trim();
    (!trimmed.is_empty()).then(|| zenpie_x::crypto::sha256_hex(trimmed.as_bytes()))
}

pub(crate) async fn mark_oauth_rejected_dead(
    s: &Shared,
    server_id: &str,
    stale_access_hash: Option<&str>,
) {
    let Some(plugin_id) = active_mcp_plugin_id(s) else {
        return;
    };
    let lock_arc = server_refresh_lock(s, &plugin_id, server_id);
    let _guard = lock_arc.lock().await;

    let cfg = s.config();
    let settings = cfg.settings(&plugin_id, MODULE);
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
    if let Some(stale) = stale_access_hash.map(str::trim).filter(|h| !h.is_empty())
        && let Some(cur_hash) = current_pool_access_token_hash(s, &cfg, &plugin_id, &pool)
        && !cur_hash.eq_ignore_ascii_case(stale)
    {
        return;
    }
    drop(cfg);
    let guard = OAuthPatchGuard::ActiveSession {
        expected_url: &expected_url,
        expected_pool: &pool,
    };
    oauth.insert("dead".into(), Value::Bool(true));
    let patched = {
        let mut edit = s.begin_config_edit("mcp.oauth_rejected");
        patch_server_oauth_in_config(
            &mut edit.config,
            &plugin_id,
            server_id,
            Value::Object(oauth),
            guard,
        )
        .is_ok()
            && edit.commit().is_ok()
    };
    if patched {
        s.emit(
            "plugin.settings_changed",
            json!({"id": plugin_id, "module": MODULE}),
        );
        report_oauth_pool_unauthorized(s, &plugin_id, &pool);
        s.emit(
            "keypool.changed",
            json!({"plugin": plugin_id, "pool": pool}),
        );
        s.invalidate_mcp_catalog_cache();
    }
}
