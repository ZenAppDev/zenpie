mod env;

use std::collections::BTreeSet;

use axum::http::HeaderValue;
use serde_json::{Value, json};
use zenpie_api::{
    McpAuthHeaderInput, McpOAuthAppInput, McpServerAuthHeaderInfo, McpServerEnvInfo, McpServerInfo,
    McpServerOAuthInfo,
};
use zenpie_core::config::{GatewayConfig, NewPoolKey, UpdatePoolKey};
use zenpie_core::crypto::MasterKey;

use super::{MAX_HEADERS, MODULE, Shared, safe_header_name};
use crate::gateway::GatewayError;
use crate::gateway::admin::pool_key_statuses;

pub(super) use self::env::extract_env_secrets_and_meta;
use self::env::extract_server_env_refs;

#[derive(Debug, Clone)]
pub(crate) struct SecretSlot {
    pub(crate) secret: Option<String>,
    pub(crate) label: Option<String>,
    pub(crate) fallback_name: String,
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

pub(crate) fn strip_bearer_prefix(raw: &str) -> &str {
    let mut s = raw.trim();
    while s.len() >= 7 && s[..7].eq_ignore_ascii_case("bearer ") {
        s = s[7..].trim_start();
    }
    s
}

pub(crate) fn extract_header_secrets_and_meta(
    inputs: &[McpAuthHeaderInput],
) -> Result<(Vec<SecretSlot>, Vec<Value>), GatewayError> {
    if inputs.len() > MAX_HEADERS {
        return Err(GatewayError::Invalid(format!(
            "单个 MCP 服务最多配置 {MAX_HEADERS} 个鉴权请求头"
        )));
    }
    let mut slots = Vec::with_capacity(inputs.len());
    let mut meta = Vec::with_capacity(inputs.len());
    for item in inputs {
        let name = item.name.trim().to_ascii_lowercase();
        if !safe_header_name(&name) {
            return Err(GatewayError::Invalid(format!(
                "请求头名称 `{}` 不合法或属于受保护的传输头",
                item.name
            )));
        }
        let secret = item
            .secret
            .as_deref()
            .map(|raw| {
                if item.bearer {
                    strip_bearer_prefix(raw)
                } else {
                    raw.trim()
                }
            })
            .filter(|s| !s.is_empty());
        if let Some(s) = secret
            && (s.len() > 4096 || HeaderValue::from_str(s).is_err())
        {
            return Err(GatewayError::Invalid(format!(
                "请求头 `{name}` 的密钥包含非法 HTTP 头字符或过长"
            )));
        }
        slots.push(SecretSlot {
            secret: secret.map(str::to_string),
            label: item
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            fallback_name: name,
        });
        meta.push(json!({
            "name": item.name,
            "bearer": item.bearer,
            "pool": item.pool,
            "has_value": secret.is_some(),
        }));
    }
    Ok((slots, meta))
}

pub(super) fn extract_oauth_secret_and_meta(
    input: Option<&McpOAuthAppInput>,
) -> Result<(Option<SecretSlot>, Value), GatewayError> {
    let Some(oauth) = input else {
        return Ok((None, Value::Null));
    };
    let clean_client_id = oauth
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(cid) = clean_client_id
        && (cid.len() > 512 || cid.bytes().any(|b| b.is_ascii_control()))
    {
        return Err(GatewayError::Invalid(
            "OAuth Client ID 包含非法控制字符或过长".into(),
        ));
    }
    if oauth.callback_port == Some(0) {
        return Err(GatewayError::Invalid(
            "OAuth 固定回调端口不能为 0（留空表示自动分配临时端口）".into(),
        ));
    }
    let clean_scopes = oauth
        .scopes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(sc) = clean_scopes
        && (sc.len() > 1024 || sc.bytes().any(|b| b.is_ascii_control()))
    {
        return Err(GatewayError::Invalid(
            "OAuth Scopes 包含非法控制字符或过长".into(),
        ));
    }
    let secret = oauth
        .client_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(s) = secret
        && (s.len() > 4096 || s.bytes().any(|b| b.is_ascii_control()))
    {
        return Err(GatewayError::Invalid(
            "OAuth Client Secret 包含非法控制字符或过长".into(),
        ));
    }
    let slot = oauth.enabled.then(|| SecretSlot {
        secret: secret.map(str::to_string),
        label: Some("oauth-client-secret".into()),
        fallback_name: "oauth_client_secret".into(),
    });
    let meta = json!({
        "enabled": oauth.enabled,
        "client_id": clean_client_id,
        "has_client_secret": secret.is_some(),
        "clear_client_secret": oauth.clear_client_secret,
        "callback_port": oauth.callback_port,
        "scopes": clean_scopes,
    });
    Ok((slot, meta))
}

fn opt_trimmed_field(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn hydrate_oauth_info(
    s: &Shared,
    cfg: &GatewayConfig,
    plugin_id: &str,
    record: &Value,
) -> Result<Option<McpServerOAuthInfo>, GatewayError> {
    let Some(obj) = record.get("oauth").and_then(Value::as_object) else {
        return Ok(None);
    };
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let pool = opt_trimmed_field(obj, "pool");
    let client_id = opt_trimmed_field(obj, "client_id");
    let client_secret_pool = opt_trimmed_field(obj, "client_secret_pool");
    if !enabled && pool.is_none() && client_id.is_none() {
        return Ok(None);
    }
    let keys = match pool.as_deref() {
        Some(p) => pool_key_statuses(s, cfg, plugin_id, p)?,
        None => Vec::new(),
    };
    let signed_in = !keys.is_empty();
    let has_client_secret = client_secret_pool
        .as_deref()
        .is_some_and(|p| cfg.has_pool_keys(plugin_id, p));
    let callback_port = obj
        .get("callback_port")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .filter(|p| *p > 0);
    Ok(Some(McpServerOAuthInfo {
        enabled,
        signed_in,
        pool,
        client_id,
        has_client_secret,
        callback_port,
        custom_scopes: opt_trimmed_field(obj, "custom_scopes")
            .or_else(|| opt_trimmed_field(obj, "scopes")),
        issuer: opt_trimmed_field(obj, "issuer"),
        scope: opt_trimmed_field(obj, "scope"),
        signed_in_at: obj
            .get("signed_in_at")
            .and_then(Value::as_u64)
            .filter(|v| *v > 0),
        expires_at: obj
            .get("expires_at")
            .and_then(Value::as_u64)
            .filter(|v| *v > 0),
        has_refresh_token: obj
            .get("has_refresh_token")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        retry_at: obj
            .get("retry_at")
            .and_then(Value::as_u64)
            .filter(|v| *v > 0),
        dead: obj.get("dead").and_then(Value::as_bool).unwrap_or(false),
        keys,
    }))
}

pub(super) fn normalized_record_to_info(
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
    let command = record
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(str::to_string);
    let args = record
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut env = Vec::new();
    for item in extract_server_env_refs(record) {
        let keys = pool_key_statuses(s, cfg, plugin_id, &item.pool)?;
        env.push(McpServerEnvInfo {
            name: item.name,
            pool: item.pool,
            keys,
        });
    }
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
    let canonical_slug = record
        .get("canonical_slug")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let oauth = hydrate_oauth_info(s, cfg, plugin_id, record)?;
    Ok(Some(McpServerInfo {
        plugin_id: plugin_id.to_string(),
        id: id.to_string(),
        label,
        url,
        command,
        args,
        env,
        auth_pool,
        auth_headers,
        source: record.get("source").cloned().filter(|v| !v.is_null()),
        canonical_slug,
        oauth,
    }))
}

pub(super) fn upsert_pool_secret(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    pool: &str,
    update_label: Option<&str>,
    add_label: &str,
    secret: &str,
) -> Result<Option<(String, String, u64)>, GatewayError> {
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
                label: update_label,
                secret: Some(secret),
                weight: None,
                priority: None,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))?;
        Ok(Some((plugin_id.to_string(), pool.to_string(), key_id)))
    } else {
        cfg.add_pool_key(
            master_key,
            plugin_id,
            pool,
            NewPoolKey {
                label: add_label,
                secret,
                weight: 1,
                priority: 0,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))?;
        Ok(None)
    }
}

fn apply_pool_secret_op(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    pool: &str,
    existed_on_server: bool,
    slot: &SecretSlot,
    rotated: &mut Vec<(String, String, u64)>,
) -> Result<(), GatewayError> {
    if let Some(secret) = slot.secret.as_deref() {
        let add_label = slot.label.as_deref().unwrap_or(&slot.fallback_name);
        rotated.extend(upsert_pool_secret(
            cfg,
            master_key,
            plugin_id,
            pool,
            slot.label.as_deref(),
            add_label,
            secret,
        )?);
    } else if !existed_on_server && !cfg.has_pool_keys(plugin_id, pool) {
        return Err(GatewayError::Invalid(format!(
            "KeyPool `{pool}` 缺少加密凭据"
        )));
    }
    Ok(())
}

pub(crate) struct PreparedUpsertCommit<'a> {
    pub(crate) master_key: &'a MasterKey,
    pub(crate) plugin_id: &'a str,
    pub(crate) expected_settings: &'a Value,
    pub(crate) plan: &'a Value,
    pub(crate) header_slots: &'a [SecretSlot],
    pub(crate) env_slots: &'a [SecretSlot],
    pub(crate) oauth_secret_slot: Option<&'a SecretSlot>,
    pub(crate) validated_host: Option<&'a str>,
}

pub(crate) struct CommittedUpsert {
    pub(crate) id: String,
    pub(crate) rotated: Vec<(String, String, u64)>,
}

pub(crate) fn commit_prepared_upsert(
    cfg: &mut GatewayConfig,
    input: &PreparedUpsertCommit<'_>,
) -> Result<CommittedUpsert, GatewayError> {
    let PreparedUpsertCommit {
        master_key,
        plugin_id,
        expected_settings,
        plan,
        header_slots,
        env_slots,
        oauth_secret_slot,
        validated_host,
    } = *input;
    if cfg.settings(plugin_id, MODULE) != *expected_settings {
        return Err(GatewayError::Invalid(
            "MCP 服务配置已被并发修改，请重试".into(),
        ));
    }
    let id = plan
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| GatewayError::Config("MCP 插件未返回有效的服务 ID".into()))?
        .to_string();
    let next_settings = plan
        .get("settings")
        .filter(|v| v.is_object())
        .ok_or_else(|| GatewayError::Config("MCP 插件未返回有效 settings 对象".into()))?
        .clone();

    let mut rotated = Vec::new();
    for op in plan
        .get("secret_ops")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let kind = op.get("kind").and_then(Value::as_str).unwrap_or_default();
        let index = op
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| GatewayError::Config("secret_op 缺少合法索引".into()))?;
        let pool = op
            .get("pool")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| GatewayError::Config("secret_op 缺少合法 pool 名称".into()))?;
        let existed_on_server = op
            .get("existed_on_server")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let slot = match kind {
            "header" => header_slots.get(index),
            "env" => env_slots.get(index),
            "oauth_client_secret" if index == 0 => oauth_secret_slot,
            _ => None,
        }
        .ok_or_else(|| GatewayError::Config("secret_op 索引超出请求密钥列表范围".into()))?;
        apply_pool_secret_op(
            cfg,
            master_key,
            plugin_id,
            pool,
            existed_on_server,
            slot,
            &mut rotated,
        )?;
    }

    for orphan in plan
        .get("orphan_pools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        cfg.remove_pool(plugin_id, orphan);
    }

    if let Some(host) = validated_host.filter(|h| !h.is_empty()) {
        crate::gateway::state::grant_host(cfg, plugin_id, host)?;
    }

    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), next_settings);
    Ok(CommittedUpsert { id, rotated })
}

pub(super) fn commit_prepared_delete(
    cfg: &mut GatewayConfig,
    plugin_id: &str,
    expected_settings: &Value,
    plan: &Value,
) -> Result<(), GatewayError> {
    if cfg.settings(plugin_id, MODULE) != *expected_settings {
        return Err(GatewayError::Invalid(
            "MCP 服务配置已被并发修改，请重试".into(),
        ));
    }
    let next_settings = plan
        .get("settings")
        .filter(|v| v.is_object())
        .ok_or_else(|| GatewayError::Config("MCP 插件未返回有效 settings 对象".into()))?
        .clone();
    for orphan in plan
        .get("orphan_pools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        cfg.remove_pool(plugin_id, orphan);
    }
    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), next_settings);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_prepared_upsert_validates_and_normalizes_granted_hosts() {
        let key = MasterKey::from_bytes([7u8; 32]);
        let mut cfg = GatewayConfig::default();
        let expected = cfg.settings("mcp-hub", MODULE);
        let plan = json!({
            "id": "srv-1",
            "settings": {"servers": [{"id": "srv-1"}]},
            "secret_ops": [],
            "orphan_pools": []
        });

        let err = commit_prepared_upsert(
            &mut cfg,
            &PreparedUpsertCommit {
                master_key: &key,
                plugin_id: "mcp-hub",
                expected_settings: &expected,
                plan: &plan,
                header_slots: &[],
                env_slots: &[],
                oauth_secret_slot: None,
                validated_host: Some("*.evil.com"),
            },
        );
        assert!(
            err.is_err(),
            "commit_prepared_upsert must reject invalid allow_host patterns"
        );
        assert!(cfg.granted_hosts.is_empty());

        // Valid hosts are normalized to lowercase, sorted, and deduped.
        commit_prepared_upsert(
            &mut cfg,
            &PreparedUpsertCommit {
                master_key: &key,
                plugin_id: "mcp-hub",
                expected_settings: &expected,
                plan: &plan,
                header_slots: &[],
                env_slots: &[],
                oauth_secret_slot: None,
                validated_host: Some("Zeta.Example.COM"),
            },
        )
        .expect("commit zeta");
        let expected2 = cfg.settings("mcp-hub", MODULE);
        commit_prepared_upsert(
            &mut cfg,
            &PreparedUpsertCommit {
                master_key: &key,
                plugin_id: "mcp-hub",
                expected_settings: &expected2,
                plan: &plan,
                header_slots: &[],
                env_slots: &[],
                oauth_secret_slot: None,
                validated_host: Some("alpha.example.com"),
            },
        )
        .expect("commit alpha");
        assert_eq!(
            cfg.granted_hosts.get("mcp-hub").map(Vec::as_slice),
            Some(
                [
                    "alpha.example.com".to_string(),
                    "zeta.example.com".to_string()
                ]
                .as_slice()
            )
        );
    }
}
