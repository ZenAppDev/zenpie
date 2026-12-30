use std::collections::BTreeSet;

use zenpie_api::McpEnvInput;
use zenpie_x::json::{Value, json};

use super::GatewayError;
use super::SecretSlot;

const MAX_ENV_VARS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EnvRef {
    pub(super) name: String,
    pub(super) pool: String,
}

pub(super) fn extract_server_env_refs(record: &Value) -> Vec<EnvRef> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in record
        .get("env")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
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
        if seen.insert(name.to_ascii_lowercase()) {
            out.push(EnvRef {
                name: name.to_string(),
                pool: pool.to_string(),
            });
        }
    }
    out
}

pub(in crate::gateway::mcp_servers) fn extract_env_secrets_and_meta(
    inputs: &[McpEnvInput],
) -> Result<(Vec<SecretSlot>, Vec<Value>), GatewayError> {
    if inputs.len() > MAX_ENV_VARS {
        return Err(GatewayError::Invalid(format!(
            "单个 stdio MCP 服务最多配置 {MAX_ENV_VARS} 个环境变量"
        )));
    }
    let mut slots = Vec::with_capacity(inputs.len());
    let mut meta = Vec::with_capacity(inputs.len());
    for item in inputs {
        let name = item.name.trim();
        if zenpie_x::process::is_dangerous_child_env_var(name) {
            return Err(GatewayError::Invalid(format!(
                "禁止配置不安全的环境变量 `{name}`"
            )));
        }
        let value = item.secret.as_deref().filter(|v| !v.is_empty());
        if let Some(v) = value
            && (v.len() > 16 * 1024 || v.contains('\0'))
        {
            return Err(GatewayError::Invalid(format!(
                "环境变量 `{name}` 的值包含 NUL 或过长"
            )));
        }
        slots.push(SecretSlot {
            secret: value.map(str::to_string),
            label: item
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            fallback_name: name.to_string(),
        });
        meta.push(json!({
            "name": item.name,
            "pool": item.pool,
            "has_value": value.is_some(),
        }));
    }
    Ok((slots, meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_input(name: &str, secret: &str) -> McpEnvInput {
        McpEnvInput {
            name: name.to_string(),
            pool: Some("p1".to_string()),
            secret: Some(secret.to_string()),
            label: None,
        }
    }

    #[test]
    fn rejects_dangerous_injection_env_vars_and_allows_regular_ones() {
        for blocked in [
            "LD_PRELOAD",
            "ld_library_path",
            "DYLD_INSERT_LIBRARIES",
            "NODE_OPTIONS",
            "PYTHONSTARTUP",
            "BASH_ENV",
        ] {
            assert!(
                extract_env_secrets_and_meta(&[env_input(blocked, "x")]).is_err(),
                "expected `{blocked}` to be rejected"
            );
        }
        let (slots, meta) =
            extract_env_secrets_and_meta(&[env_input("API_KEY", "secret-val")]).expect("allowed");
        assert_eq!(slots.len(), 1);
        assert_eq!(meta.len(), 1);
    }
}
