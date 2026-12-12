//! stdio MCP 环境变量的 KeyPool 引用与轮换。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use zenpie_api::McpEnvInput;
use zenpie_core::config::{GatewayConfig, UpdatePoolKey};
use zenpie_core::crypto::MasterKey;

use super::{GatewayError, McpMutateError, add_header_pool_key, allocate_pool_name};

const MAX_ENV_VARS: usize = 64;

#[derive(Debug, Clone, Copy)]
pub(super) struct EnvTarget<'a> {
    pub(super) plugin_id: &'a str,
    pub(super) server_id: &'a str,
}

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

fn validate_env_inputs(inputs: &[McpEnvInput]) -> Result<Vec<(String, McpEnvInput)>, GatewayError> {
    if inputs.len() > MAX_ENV_VARS {
        return Err(GatewayError::Invalid(format!(
            "单个 stdio MCP 服务最多配置 {MAX_ENV_VARS} 个环境变量"
        )));
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(inputs.len());
    for item in inputs {
        let name = item.name.trim();
        let mut bytes = name.bytes();
        let valid = name.len() <= 128
            && bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
            && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !valid {
            return Err(GatewayError::Invalid(format!(
                "环境变量名 `{}` 不合法",
                item.name
            )));
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(GatewayError::Invalid(format!("环境变量 `{name}` 重复声明")));
        }
        if item
            .secret
            .as_deref()
            .is_some_and(|value| value.len() > 16 * 1024 || value.contains('\0'))
        {
            return Err(GatewayError::Invalid(format!(
                "环境变量 `{name}` 的值包含 NUL 或过长"
            )));
        }
        out.push((name.to_string(), item.clone()));
    }
    Ok(out)
}

pub(super) fn apply_server_env_fields(record: &mut Value, env: &[EnvRef]) {
    let Some(obj) = record.as_object_mut() else {
        return;
    };
    if env.is_empty() {
        obj.remove("env");
        return;
    }
    obj.insert(
        "env".into(),
        Value::Array(
            env.iter()
                .map(|item| json!({"name":item.name,"pool":item.pool}))
                .collect(),
        ),
    );
}

pub(super) fn add_env_to_config(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    server_id: &str,
    inputs: &[McpEnvInput],
    used_pools: &mut BTreeSet<String>,
) -> Result<Vec<EnvRef>, McpMutateError> {
    let inputs = validate_env_inputs(inputs)?;
    let mut refs = Vec::with_capacity(inputs.len());
    for (idx, (name, input)) in inputs.into_iter().enumerate() {
        let value = input
            .secret
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| GatewayError::Invalid(format!("请填写环境变量 `{name}` 的值")))?;
        let pool = allocate_pool_name(&format!("{server_id}-env"), idx, false, used_pools);
        used_pools.insert(pool.clone());
        add_header_pool_key(
            cfg,
            master_key,
            plugin_id,
            &pool,
            &name,
            input.label.as_deref(),
            value,
        )?;
        refs.push(EnvRef { name, pool });
    }
    Ok(refs)
}

pub(super) fn update_env_in_config(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    target: EnvTarget<'_>,
    record: &mut Value,
    inputs: &[McpEnvInput],
    other_referenced: &BTreeSet<String>,
    used_pools: &mut BTreeSet<String>,
) -> Result<Vec<(String, String, u64)>, McpMutateError> {
    let EnvTarget {
        plugin_id,
        server_id,
    } = target;
    let inputs = validate_env_inputs(inputs)?;
    let old_refs = extract_server_env_refs(record);
    let old_by_name: BTreeMap<String, String> = old_refs
        .iter()
        .map(|item| (item.name.to_ascii_lowercase(), item.pool.clone()))
        .collect();
    let old_pools: BTreeSet<String> = old_refs.iter().map(|item| item.pool.clone()).collect();
    let mut next_refs = Vec::with_capacity(inputs.len());
    let mut next_pools = BTreeSet::new();
    let mut rotated = Vec::new();

    for (idx, (name, input)) in inputs.into_iter().enumerate() {
        let pool = input
            .pool
            .as_deref()
            .map(str::trim)
            .filter(|pool| old_pools.contains(*pool) && !next_pools.contains(*pool))
            .map(str::to_string)
            .or_else(|| {
                old_by_name
                    .get(&name.to_ascii_lowercase())
                    .filter(|pool| !next_pools.contains(*pool))
                    .cloned()
            })
            .unwrap_or_else(|| {
                let allocated =
                    allocate_pool_name(&format!("{server_id}-env"), idx, false, used_pools);
                used_pools.insert(allocated.clone());
                allocated
            });
        let existed = old_pools.contains(&pool);
        let value = input.secret.as_deref().filter(|value| !value.is_empty());
        if let Some(value) = value {
            let first_key = cfg
                .keypools
                .get(plugin_id)
                .and_then(|pools| pools.get(&pool))
                .and_then(|spec| spec.keys.first().map(|key| key.id));
            if let Some(key_id) = first_key {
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
                            .filter(|label| !label.is_empty()),
                        secret: Some(value),
                        weight: None,
                        priority: None,
                    },
                )
                .map_err(|e| GatewayError::Config(e.to_string()))?;
                rotated.push((plugin_id.to_string(), pool.clone(), key_id));
            } else {
                add_header_pool_key(
                    cfg,
                    master_key,
                    plugin_id,
                    &pool,
                    &name,
                    input.label.as_deref(),
                    value,
                )?;
            }
        } else if !existed && !cfg.has_pool_keys(plugin_id, &pool) {
            return Err(
                GatewayError::Invalid(format!("新增环境变量 `{name}` 时必须填写值")).into(),
            );
        }
        next_pools.insert(pool.clone());
        next_refs.push(EnvRef { name, pool });
    }

    apply_server_env_fields(record, &next_refs);
    for orphan in old_pools.difference(&next_pools) {
        if !other_referenced.contains(orphan) {
            cfg.remove_pool(plugin_id, orphan);
        }
    }
    Ok(rotated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_names_are_validated_case_insensitively() {
        let valid = validate_env_inputs(&[McpEnvInput {
            name: "PATH".into(),
            secret: Some("a value with spaces".into()),
            ..McpEnvInput::default()
        }]);
        assert!(valid.is_ok());
        for name in ["", "1BAD", "BAD-NAME", "BAD=NAME"] {
            assert!(
                validate_env_inputs(&[McpEnvInput {
                    name: name.into(),
                    ..McpEnvInput::default()
                }])
                .is_err()
            );
        }
        assert!(
            validate_env_inputs(&[
                McpEnvInput {
                    name: "TOKEN".into(),
                    ..McpEnvInput::default()
                },
                McpEnvInput {
                    name: "token".into(),
                    ..McpEnvInput::default()
                }
            ])
            .is_err()
        );
    }
}
