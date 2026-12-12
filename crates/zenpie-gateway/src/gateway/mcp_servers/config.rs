//! MCP 服务配置与 KeyPool 变更落盘实现。

mod env;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use axum::http::HeaderValue;
use serde_json::{Value, json};
use zenpie_api::{
    AddMcpServerRequest, Assignment, LoadMode, McpAuthHeaderInput, McpServerAuthHeaderInfo,
    McpServerEnvInfo, McpServerInfo, Targets, UpdateMcpServerRequest,
};
use zenpie_core::config::{GatewayConfig, NewPoolKey, UpdatePoolKey};
use zenpie_core::crypto::MasterKey;

use super::{
    MAX_HEADERS, MODULE, McpMutateError, Shared, clean_label, find_duplicate_server,
    find_mcp_plugin_id_readonly, generate_server_id, safe_header_name, valid_server_id,
};
use crate::gateway::GatewayError;
use crate::gateway::admin::pool_key_statuses;

use self::env::{
    EnvTarget, add_env_to_config, apply_server_env_fields, extract_server_env_refs,
    update_env_in_config,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct HeaderRef {
    name: String,
    pool: String,
    bearer: bool,
}

fn add_header_pool_key(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    pool: &str,
    header_name: &str,
    label: Option<&str>,
    secret: &str,
) -> Result<(), GatewayError> {
    let key_label = label
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or(header_name);
    cfg.add_pool_key(
        master_key,
        plugin_id,
        pool,
        NewPoolKey {
            label: key_label,
            secret,
            weight: 1,
            priority: 0,
        },
    )
    .map_err(|e| GatewayError::Config(e.to_string()))?;
    Ok(())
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

pub(super) fn server_record_to_info(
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
        .filter(|command| !command.is_empty())
        .map(str::to_string);
    let args = record
        .get("args")
        .and_then(Value::as_array)
        .map(|args| {
            args.iter()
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
        source: record.get("source").cloned(),
    }))
}

fn collect_generic_pool_refs(val: &Value, pools: &mut BTreeSet<String>) {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                if (k == "pool" || k == "auth_pool")
                    && let Some(p) = v.as_str().map(str::trim).filter(|s| !s.is_empty())
                {
                    pools.insert(p.to_string());
                } else {
                    collect_generic_pool_refs(v, pools);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_generic_pool_refs(item, pools);
            }
        }
        _ => {}
    }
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
            for item in extract_server_env_refs(srv) {
                pools.insert(item.pool);
            }
        }
    }
    if let Some(map) = settings.as_object() {
        for (k, v) in map {
            if k != "servers" {
                collect_generic_pool_refs(v, &mut pools);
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
    obj.remove("auth_pool");
    if headers.is_empty() {
        obj.remove("auth_headers");
        return;
    }
    let json_headers: Vec<Value> = headers
        .iter()
        .map(|h| json!({"name": h.name, "pool": h.pool, "bearer": h.bearer}))
        .collect();
    obj.insert("auth_headers".into(), Value::Array(json_headers));
}

fn is_batch_command(command: &str) -> bool {
    Path::new(command)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
}

fn normalize_stdio(command: &str, args: &[String]) -> Result<(String, Vec<String>), GatewayError> {
    let command = command.trim();
    if command.is_empty()
        || command.len() > 4096
        || command.chars().any(char::is_control)
        || Path::new(command)
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(GatewayError::Invalid(
            "stdio command 不能为空、过长、包含控制字符或 `..` 路径穿越".into(),
        ));
    }
    let is_batch = is_batch_command(command);
    if args.len() > 128
        || args.iter().any(|arg| {
            arg.len() > 16 * 1024 || arg.contains('\0') || (is_batch && arg.contains(['\r', '\n']))
        })
    {
        return Err(GatewayError::Invalid(
            "stdio args 最多 128 项，单项不超过 16 KiB 且不能包含非法控制字符".into(),
        ));
    }
    Ok((command.to_string(), args.to_vec()))
}

pub(super) fn add_server_to_config(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    plugin_id: &str,
    req: &AddMcpServerRequest,
    url_host: Option<(&str, &str)>,
) -> Result<String, McpMutateError> {
    let label = clean_label(&req.label);
    if label.is_empty() {
        return Err(GatewayError::Invalid("服务名称不能为空".into()).into());
    }
    let stdio = req
        .command
        .as_deref()
        .map(|command| normalize_stdio(command, &req.args))
        .transpose()?;
    if stdio.is_some() && (!req.url.trim().is_empty() || !req.auth_headers.is_empty()) {
        return Err(
            GatewayError::Invalid("stdio MCP 的 command 与 url/auth_headers 互斥".into()).into(),
        );
    }
    if stdio.is_none() && (!req.args.is_empty() || !req.env.is_empty()) {
        return Err(GatewayError::Invalid("HTTP MCP 不能设置 args 或 env".into()).into());
    }
    if stdio.is_none() && url_host.is_none() {
        return Err(GatewayError::Invalid("HTTP MCP 必须填写 url".into()).into());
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
    if let Some((_, msg)) = find_duplicate_server(
        &settings,
        custom_id,
        url_host.map(|(url, _)| url),
        None,
        None,
    ) {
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
        None => generate_server_id(&label, url_host.map_or("stdio", |(_, host)| host), |cand| {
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
        add_header_pool_key(
            cfg,
            master_key,
            plugin_id,
            &pool,
            &name,
            input.label.as_deref(),
            secret,
        )?;
        header_refs.push(HeaderRef {
            name,
            pool,
            bearer: input.bearer,
        });
    }

    let mut record = json!({
        "id": id,
        "label": label,
        "source": {"kind": "manual"},
    });
    if let Some((url, _)) = url_host {
        record["url"] = json!(url);
    }
    if let Some((command, args)) = stdio {
        record["command"] = json!(command);
        record["args"] = json!(args);
        let env = add_env_to_config(cfg, master_key, plugin_id, &id, &req.env, &mut used_pools)?;
        apply_server_env_fields(&mut record, &env);
    }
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
    if let Some((_, host)) = url_host {
        grant_host(cfg, plugin_id, host);
    }
    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), settings);
    Ok(id)
}

pub(super) fn update_server_in_config(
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

    let is_stdio = settings["servers"][server_idx]
        .get("command")
        .and_then(Value::as_str)
        .is_some();
    if is_stdio && (new_url_host.is_some() || req.auth_headers.is_some()) {
        return Err(GatewayError::Invalid(
            "stdio MCP 不能设置 url 或 auth_headers；如需更换传输类型请删除后重新添加".into(),
        )
        .into());
    }
    if !is_stdio && (req.command.is_some() || req.args.is_some() || req.env.is_some()) {
        return Err(GatewayError::Invalid(
            "HTTP MCP 不能设置 command/args/env；如需更换传输类型请删除后重新添加".into(),
        )
        .into());
    }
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
                .filter(|p| {
                    !p.is_empty() && old_pool_set.contains(*p) && !next_pool_set.contains(*p)
                })
                .map(str::to_string);
            let pool = requested_pool
                .or_else(|| {
                    old_pools_by_name
                        .get(&name)
                        .filter(|p| !next_pool_set.contains(*p))
                        .cloned()
                })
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
                    add_header_pool_key(
                        cfg,
                        master_key,
                        plugin_id,
                        &pool,
                        &name,
                        input.label.as_deref(),
                        secret,
                    )?;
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

    if is_stdio {
        if let Some(command) = req.command.as_deref() {
            let existing_args;
            let args = match req.args.as_deref() {
                Some(args) => args,
                None => {
                    existing_args = settings["servers"][server_idx]["args"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    &existing_args
                }
            };
            let (command, args) = normalize_stdio(command, args)?;
            settings["servers"][server_idx]["command"] = json!(command);
            settings["servers"][server_idx]["args"] = json!(args);
        } else if let Some(args) = req.args.as_deref() {
            let existing = settings["servers"][server_idx]["command"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let (_, args) = normalize_stdio(&existing, args)?;
            settings["servers"][server_idx]["args"] = json!(args);
        }
        if let Some(inputs) = req.env.as_deref() {
            let env_rotated = update_env_in_config(
                cfg,
                master_key,
                EnvTarget {
                    plugin_id,
                    server_id: id,
                },
                &mut settings["servers"][server_idx],
                inputs,
                &other_referenced,
                &mut used_pools,
            )?;
            rotated_keys.extend(env_rotated);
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

    cfg.plugin_settings
        .entry(plugin_id.to_string())
        .or_default()
        .insert(MODULE.to_string(), settings);
    Ok(rotated_keys)
}

pub(super) fn delete_server_from_config(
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
            .chain(
                extract_server_env_refs(&settings["servers"][server_idx])
                    .into_iter()
                    .map(|item| item.pool),
            )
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
    let settings = cfg.settings(&plugin_id, MODULE);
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
