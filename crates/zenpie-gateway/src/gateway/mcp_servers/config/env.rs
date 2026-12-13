//! stdio MCP 环境变量宿主侧密钥校验（纯内存元数据转换，绝不向插件传递明文值）。

use std::collections::BTreeSet;

use serde_json::{Value, json};
use zenpie_api::McpEnvInput;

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

/// 校验环境变量名、明文大小及 NUL 字节，返回宿主密钥槽与仅含 `has_value` 标记的插件元数据。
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

    #[test]
    fn env_secrets_check_size_nul_and_never_leak_plaintext_in_meta() {
        let (_, meta) = extract_env_secrets_and_meta(&[McpEnvInput {
            name: "MCP_TOKEN".into(),
            pool: None,
            secret: Some("super-secret-env".into()),
            label: Some("prod".into()),
        }])
        .expect("valid env");
        assert_eq!(meta[0]["has_value"], true);
        assert!(!meta[0].to_string().contains("super-secret-env"));

        assert!(
            extract_env_secrets_and_meta(&[McpEnvInput {
                name: "BAD".into(),
                secret: Some("abc\0def".into()),
                ..McpEnvInput::default()
            }])
            .is_err()
        );
    }
}
