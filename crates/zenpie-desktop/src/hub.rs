//! Background commands and pure data helpers for MCP/Skills catalog drawers and configuration sheets.
//!
//! Cached reads and network refreshes publish incrementally; secret updates are sent directly to the
//! service for encrypted storage without persisting plaintext in desktop preferences.

mod provider_router;
#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::Arc;

use crate::client::AdminClient;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, skills_discovery as skills};
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, McpAuthHeaderInput, McpEnvInput, McpServerInfo,
    ProviderAuthorizeRequest, ProviderFinishRequest, UpdateMcpServerRequest, UpdatePoolKeyRequest,
    mcp_registry as mcp,
};

pub(crate) use provider_router::{
    CustomProviderPreset, CustomProviderPresetsMeta, ProviderStdInstance, RouterCandidateDraft,
    RouterRouteDraft, apply_router_settings, describe_supports_custom_instances,
    parse_custom_provider_presets, provider_std_instances, remove_provider_std_instance,
    router_aliases_from_settings, router_routes_from_settings, upsert_provider_std_instance,
};

/// Plaintext secret input kept strictly local between desktop and gateway KeyPool storage;
/// only non-secret metadata (`kind`, `name`, `bearer`, `has_value`, `keep_existing`) is ever sent
/// to plugin validation actions (`prepare_mcp_server`).
#[derive(Clone)]
pub(crate) struct PreparedMcpSecret {
    /// `"header"` or `"env"`.
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) bearer: bool,
    pub(crate) secret: Option<String>,
    pub(crate) existing_pool: Option<String>,
    pub(crate) has_existing_secret: bool,
}

impl fmt::Debug for PreparedMcpSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedMcpSecret")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("bearer", &self.bearer)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .field("existing_pool", &self.existing_pool)
            .field("has_existing_secret", &self.has_existing_secret)
            .finish()
    }
}

impl PreparedMcpSecret {
    /// Non-secret metadata payload safe to pass to `mcp-hub`'s `prepare_mcp_server` action.
    pub(crate) fn metadata_json(&self) -> Value {
        let has_value = self.secret.as_deref().is_some_and(|s| !s.is_empty());
        json!({
            "kind": self.kind,
            "name": self.name,
            "bearer": self.bearer,
            "has_value": has_value,
            "keep_existing": self.existing_pool.is_some() && self.has_existing_secret && !has_value,
        })
    }
}

#[derive(Debug)]
pub(crate) enum Request {
    McpSearch(mcp::Search),
    McpPreview(mcp::PreviewRequest),
    McpConfirm(mcp::Confirm),
    /// Manually add an HTTP/HTTPS or stdio MCP server.
    McpAddManual(AddMcpServerRequest),
    /// Batch-import MCP servers returned by `mcp-hub`'s `parse_mcp_import` plugin action.
    McpImportBatch(Vec<AddMcpServerRequest>),
    /// Validate non-secret MCP fields via `mcp-hub`'s `prepare_mcp_server` action, then add server
    /// with encrypted KeyPool secrets on gateway.
    McpPrepareAndAdd {
        plugin_id: String,
        values: Map<String, Value>,
        secrets: Vec<PreparedMcpSecret>,
        agents: Vec<String>,
    },
    /// Validate non-secret MCP fields via `mcp-hub`'s `prepare_mcp_server` action, then update
    /// server with encrypted KeyPool secrets on gateway.
    McpPrepareAndUpdate {
        plugin_id: String,
        server_id: String,
        values: Map<String, Value>,
        secrets: Vec<PreparedMcpSecret>,
    },
    /// Delete an MCP server and clean up its orphaned KeyPool secrets.
    McpDeleteServer {
        id: String,
    },
    /// Invoke any `ui-decl#invoke-action` on a gateway or local plugin (read-only / parse / validate).
    PluginUiAction {
        plugin_id: String,
        module: String,
        call: Value,
    },
    /// Add an encrypted key under `(plugin, pool)`.
    AddPoolKey {
        plugin: String,
        pool: String,
        req: AddPoolKeyRequest,
    },
    /// Update or rotate an existing key in place (rotating resets health state).
    UpdatePoolKey {
        plugin: String,
        pool: String,
        key_id: u64,
        req: UpdatePoolKeyRequest,
    },
    /// OAuth / subscription provider login step 1 (retrieve verification URL and device code).
    ProviderAuthorize {
        plugin: String,
        provider: String,
        method: String,
    },
    /// OAuth / subscription provider login step 2 (exchange code/poll token and save encrypted key).
    ProviderFinish {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
    },
    ProviderFinishLocalImport {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
        source: crate::local_import::ProbedLocalSource,
    },
    GrantProviderHostAndFinish {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
        host: String,
    },
    /// Add or update a custom OpenAI/Anthropic/Gemini-compatible endpoint (auto-granting allowed host).
    SaveProviderStdInstance {
        plugin_id: String,
        id: String,
        label: String,
        protocol: String,
        base_url: String,
    },
    /// Delete a custom provider endpoint.
    DeleteProviderStdInstance {
        plugin_id: String,
        id: String,
    },
    /// Validate route or alias via active `Slot::Router`'s `ui-decl#invoke-action`, then persist settings.
    ValidateAndSaveRouterSettings {
        plugin_id: String,
        validate_call: Value,
        next: Value,
    },
    SkillsSearch {
        query: String,
        force: bool,
    },
    SkillsDiscover {
        repository: String,
        skill: Option<String>,
    },
    SkillsReview {
        repository: Arc<skills::RepositorySkills>,
        path: String,
    },
    SkillsConfirm {
        plugin: String,
        review: Arc<skills::Review>,
        agents: Vec<String>,
    },
}

#[derive(Debug)]
pub(crate) enum Response {
    McpPage(mcp::SearchPage),
    McpPreview(mcp::Preview),
    McpServerSaved(McpServerInfo),
    PluginUiAction(Value),
    ProviderAuthorized(Value),
    ProviderHostGrantRequired {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
        host: String,
    },
    SkillsPage(Option<skills::SearchPage>),
    SkillsCandidates(Arc<skills::RepositorySkills>),
    SkillsReview(Arc<skills::Review>),
    Added(String),
}

pub(crate) type Reply = UnboundedSender<(bool, Result<Response, String>)>;

/// Whether this request mutates service state (used by `session.rs` to trigger live state refresh).
pub(crate) fn is_mutating(request: &Request) -> bool {
    matches!(
        request,
        Request::McpConfirm(_)
            | Request::McpAddManual(_)
            | Request::McpImportBatch(_)
            | Request::McpPrepareAndAdd { .. }
            | Request::McpPrepareAndUpdate { .. }
            | Request::McpDeleteServer { .. }
            | Request::AddPoolKey { .. }
            | Request::UpdatePoolKey { .. }
            | Request::ProviderFinish { .. }
            | Request::SaveProviderStdInstance { .. }
            | Request::DeleteProviderStdInstance { .. }
            | Request::ValidateAndSaveRouterSettings { .. }
            | Request::SkillsConfirm { .. }
    )
}

/// Whether this request mutates saved keys (triggers quota and provider model catalog refresh).
pub(crate) fn mutates_credentials(request: &Request) -> bool {
    matches!(
        request,
        Request::AddPoolKey { .. } | Request::UpdatePoolKey { .. } | Request::ProviderFinish { .. }
    )
}

/// Optional `(plugin_id, provider_id)` whose model catalog should be refreshed after this request succeeds.
pub(crate) fn model_refresh_target(request: &Request) -> Option<(Option<String>, Option<String>)> {
    match request {
        Request::AddPoolKey { plugin, .. } => Some((Some(plugin.clone()), None)),
        Request::UpdatePoolKey { plugin, req, .. } if req.secret.is_some() => {
            Some((Some(plugin.clone()), None))
        }
        Request::ProviderFinish {
            plugin, provider, ..
        } => Some((Some(plugin.clone()), Some(provider.clone()))),
        _ => None,
    }
}

/// Normalize a remote MCP URL for deduplication (lowercase scheme/host, strip default port, trailing `/`, and `#fragment`).
pub(crate) fn normalize_mcp_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let Some((scheme_raw, rest)) = without_frag.split_once("://") else {
        return without_frag.trim_end_matches('/').to_ascii_lowercase();
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    let (authority, path_and_query) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let auth_low = authority.to_ascii_lowercase();
    let clean_auth = match scheme.as_str() {
        "https" => auth_low.strip_suffix(":443").unwrap_or(&auth_low),
        "http" => auth_low.strip_suffix(":80").unwrap_or(&auth_low),
        _ => &auth_low,
    };
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p.trim_end_matches('/'), format!("?{q}")),
        None => (path_and_query.trim_end_matches('/'), String::new()),
    };
    format!("{scheme}://{clean_auth}{path}{query}")
}

/// Find whether a candidate MCP server matches an already-installed entry by ID, normalized URL,
/// registry name, or plugin-computed `canonical_slug`.
pub(crate) fn find_installed_mcp_server<'a>(
    installed: &'a [McpServerInfo],
    candidate_id: Option<&str>,
    candidate_url: Option<&str>,
    registry_name: Option<&str>,
    candidate_canonical_slug: Option<&str>,
) -> Option<&'a McpServerInfo> {
    let cand_id = candidate_id.map(str::trim).filter(|s| !s.is_empty());
    let cand_url = candidate_url
        .map(normalize_mcp_url)
        .filter(|s| !s.is_empty());
    let cand_reg = registry_name.map(str::trim).filter(|s| !s.is_empty());
    let cand_slug = candidate_canonical_slug
        .map(str::trim)
        .filter(|s| s.len() >= 3);

    installed.iter().find(|srv| {
        let srv_slug = srv
            .canonical_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Some(cid) = cand_id
            && (srv.id.eq_ignore_ascii_case(cid)
                || srv_slug.is_some_and(|ss| ss.eq_ignore_ascii_case(cid)))
        {
            return true;
        }
        if let Some(curl) = cand_url.as_deref() {
            let srv_url = normalize_mcp_url(&srv.url);
            if !srv_url.is_empty() && srv_url == curl {
                return true;
            }
        }
        if let Some(reg) = cand_reg {
            let srv_reg = srv
                .source
                .as_ref()
                .and_then(|s| s.get("registry_name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if srv_reg.is_some_and(|existing| existing.eq_ignore_ascii_case(reg)) {
                return true;
            }
        }
        if let Some(slug) = cand_slug
            && (srv.id.eq_ignore_ascii_case(slug)
                || srv_slug.is_some_and(|ss| ss.eq_ignore_ascii_case(slug)))
        {
            return true;
        }
        false
    })
}

/// Invoke a plugin's `ui-decl#invoke-action` on either `LocalHost` (for local slots such as
/// `skills-hub`) or gateway `AdminClient` (for gateway slots such as `mcp-hub` / `router-core`).
pub(crate) async fn invoke_plugin_ui_action(
    admin: &AdminClient,
    host: &LocalHost,
    plugin_id: &str,
    module: &str,
    call: &Value,
) -> Result<Value, String> {
    let is_local = host.has_plugin(plugin_id);
    if is_local {
        match host
            .ui_call(
                plugin_id,
                "invoke-action",
                json!({ "module": module, "call": call }),
            )
            .await
        {
            Ok(v) => Ok(v),
            Err(local_err) => admin
                .plugin_ui_invoke_action(plugin_id, module, call)
                .await
                .map_err(|_| local_err.to_string()),
        }
    } else {
        match admin.plugin_ui_invoke_action(plugin_id, module, call).await {
            Ok(v) => Ok(v),
            Err(gw_err) => host
                .ui_call(
                    plugin_id,
                    "invoke-action",
                    json!({ "module": module, "call": call }),
                )
                .await
                .map_err(|_| gw_err.to_string()),
        }
    }
}

/// Build `prepare_mcp_server` plugin call payload using strictly non-secret metadata.
pub(crate) fn build_prepare_mcp_call(
    mode: &str,
    values: &Map<String, Value>,
    secrets: &[PreparedMcpSecret],
) -> Value {
    let secret_meta: Vec<Value> = secrets
        .iter()
        .map(PreparedMcpSecret::metadata_json)
        .collect();
    json!({
        "action": "prepare_mcp_server",
        "input": {
            "mode": mode,
            "values": Value::Object(values.clone()),
            "secrets": secret_meta,
        }
    })
}

fn non_empty_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn string_vec(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn split_prepared_secrets(
    secrets: &[PreparedMcpSecret],
) -> (Vec<McpAuthHeaderInput>, Vec<McpEnvInput>) {
    let mut headers = Vec::new();
    let mut env = Vec::new();
    for s in secrets {
        let name = s.name.trim().to_string();
        if name.is_empty() {
            continue;
        }
        if s.kind == "env" {
            env.push(McpEnvInput {
                label: Some(name.clone()),
                name,
                pool: s.existing_pool.clone(),
                secret: s.secret.as_ref().filter(|v| !v.is_empty()).cloned(),
            });
        } else {
            headers.push(McpAuthHeaderInput {
                label: Some(name.clone()),
                name,
                bearer: s.bearer,
                pool: s.existing_pool.clone(),
                secret: s
                    .secret
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string),
            });
        }
    }
    (headers, env)
}

/// Convert normalized `prepare_mcp_server` output + local secrets into `AddMcpServerRequest`.
pub(crate) fn add_request_from_prepared(
    plugin_id: &str,
    prepared: &Value,
    secrets: &[PreparedMcpSecret],
    agents: Vec<String>,
) -> Result<AddMcpServerRequest, String> {
    let obj = prepared
        .as_object()
        .ok_or_else(|| "插件返回的 MCPs 配置格式无效".to_string())?;
    let transport = non_empty_str(obj, "transport").unwrap_or_else(|| "http".to_string());
    let id = non_empty_str(obj, "id");
    let label = non_empty_str(obj, "label").unwrap_or_default();
    let url = non_empty_str(obj, "url").unwrap_or_default();
    let command = non_empty_str(obj, "command");
    let args = string_vec(obj, "args");
    let (auth_headers, env) = split_prepared_secrets(secrets);
    if transport == "stdio" {
        Ok(AddMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            id,
            label,
            url: String::new(),
            command,
            args,
            env,
            auth_headers: Vec::new(),
            agents,
        })
    } else {
        Ok(AddMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            id,
            label,
            url,
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_headers,
            agents,
        })
    }
}

/// Convert normalized `prepare_mcp_server` output + local secrets into `UpdateMcpServerRequest`.
pub(crate) fn update_request_from_prepared(
    plugin_id: &str,
    prepared: &Value,
    secrets: &[PreparedMcpSecret],
) -> Result<UpdateMcpServerRequest, String> {
    let obj = prepared
        .as_object()
        .ok_or_else(|| "插件返回的 MCPs 配置格式无效".to_string())?;
    let transport = non_empty_str(obj, "transport").unwrap_or_else(|| "http".to_string());
    let label = non_empty_str(obj, "label");
    let (auth_headers, env) = split_prepared_secrets(secrets);
    if transport == "stdio" {
        Ok(UpdateMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            label,
            command: non_empty_str(obj, "command"),
            args: Some(string_vec(obj, "args")),
            env: Some(env),
            ..UpdateMcpServerRequest::default()
        })
    } else {
        Ok(UpdateMcpServerRequest {
            plugin_id: Some(plugin_id.to_string()),
            label,
            url: non_empty_str(obj, "url"),
            auth_headers: Some(auth_headers),
            ..UpdateMcpServerRequest::default()
        })
    }
}

pub(crate) async fn ensure_hosts_granted(
    admin: &AdminClient,
    plugin_id: &str,
    new_hosts: &[String],
) -> Result<(), String> {
    if new_hosts.is_empty() {
        return Ok(());
    }
    let mut hosts = admin.granted_hosts(plugin_id).await.unwrap_or_default();
    let mut changed = false;
    for h in new_hosts {
        if !hosts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(h))
        {
            hosts.push(h.clone());
            changed = true;
        }
    }
    if changed {
        admin
            .put_granted_hosts(plugin_id, &hosts)
            .await
            .map_err(|e| format!("授权访问域名失败：{e}"))?;
    }
    Ok(())
}

fn external_idp_host(input: &str) -> Option<String> {
    fn visit(value: &Value, depth: usize) -> Option<String> {
        if depth > 5 {
            return None;
        }
        match value {
            Value::Object(map) => {
                for key in ["token_endpoint", "tokenEndpoint", "issuer_url", "issuerUrl"] {
                    if let Some(raw) = map.get(key).and_then(Value::as_str) {
                        if key.starts_with("issuer")
                            && (map.contains_key("client_secret")
                                || map.contains_key("clientSecret"))
                        {
                            continue;
                        }
                        let endpoint = if key.starts_with("issuer") {
                            format!("{}/v1/token", raw.trim_end_matches('/'))
                        } else {
                            raw.to_string()
                        };
                        let url = reqwest::Url::parse(&endpoint).ok()?;
                        if url.scheme() != "https"
                            || !url.username().is_empty()
                            || url.password().is_some()
                        {
                            return None;
                        }
                        return url.host_str().map(|host| host.to_ascii_lowercase());
                    }
                }
                map.values().find_map(|value| visit(value, depth + 1))
            }
            Value::Array(items) => items.iter().find_map(|value| visit(value, depth + 1)),
            Value::String(raw)
                if raw
                    .trim_start()
                    .chars()
                    .next()
                    .is_some_and(|c| matches!(c, '{' | '[')) =>
            {
                serde_json::from_str::<Value>(raw)
                    .ok()
                    .and_then(|value| visit(&value, depth + 1))
            }
            _ => None,
        }
    }
    serde_json::from_str::<Value>(input)
        .ok()
        .and_then(|value| visit(&value, 0))
}

async fn provider_finish_with_consent(
    admin: &AdminClient,
    plugin: &str,
    provider: &str,
    req: ProviderFinishRequest,
) -> Result<Response, String> {
    if let Some(host) = external_idp_host(&req.input) {
        let granted = admin.granted_hosts(plugin).await.unwrap_or_default();
        if !granted
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&host))
        {
            return Ok(Response::ProviderHostGrantRequired {
                plugin: plugin.to_string(),
                provider: provider.to_string(),
                req,
                host,
            });
        }
    }
    admin
        .provider_finish(plugin, provider, &req)
        .await
        .map(|_| Response::Added(format!("已完成 {plugin}/{provider} 账号登录并保存密钥")))
        .map_err(|e| e.to_string())
}

pub(crate) async fn run(
    request: Request,
    admin: &AdminClient,
    host: &LocalHost,
    reply: Reply,
) -> Option<String> {
    let result = match request {
        Request::McpSearch(mut request) => {
            request.cache_only = true;
            if let Ok(page) = admin.mcp_registry_search(&request).await
                && reply.send((false, Ok(Response::McpPage(page)))).is_err()
            {
                return None;
            }
            request.cache_only = false;
            admin
                .mcp_registry_search(&request)
                .await
                .map(Response::McpPage)
                .map_err(|e| e.to_string())
        }
        Request::McpPreview(request) => admin
            .mcp_registry_preview(&request)
            .await
            .map(Response::McpPreview)
            .map_err(|e| e.to_string()),
        Request::McpConfirm(request) => admin
            .mcp_registry_confirm(&request)
            .await
            .map(|added| {
                let message = match added.tool_count {
                    Some(count) => format!("已添加 {}，连接正常（共 {count} 个工具）", added.id),
                    None => format!("已添加 {}，暂未读取到工具列表（可稍后重试）", added.id),
                };
                Response::Added(message)
            })
            .map_err(|e| e.to_string()),
        Request::McpAddManual(req) => admin
            .add_mcp_server(&req)
            .await
            .map(|info| Response::Added(format!("已添加 MCPs「{}」（{}）", info.label, info.id)))
            .map_err(|e| e.to_string()),
        Request::McpImportBatch(list) => {
            let mut added_ids = Vec::new();
            let mut errs = Vec::new();
            for req in list {
                let label = req.label.clone();
                match admin.add_mcp_server(&req).await {
                    Ok(info) => added_ids.push(info.label),
                    Err(e) => errs.push(format!("{label}: {e}")),
                }
            }
            if added_ids.is_empty() {
                Err(errs.join("；"))
            } else if errs.is_empty() {
                Ok(Response::Added(format!(
                    "已导入 {} 个 MCPs：{}",
                    added_ids.len(),
                    added_ids.join("、")
                )))
            } else {
                Ok(Response::Added(format!(
                    "已导入 {} 个服务（{}），另有 {} 项失败：{}",
                    added_ids.len(),
                    added_ids.join("、"),
                    errs.len(),
                    errs.join("；")
                )))
            }
        }
        Request::McpPrepareAndAdd {
            plugin_id,
            values,
            secrets,
            agents,
        } => {
            let call = build_prepare_mcp_call("add", &values, &secrets);
            match invoke_plugin_ui_action(admin, host, &plugin_id, "default", &call).await {
                Ok(prepared) => {
                    match add_request_from_prepared(&plugin_id, &prepared, &secrets, agents) {
                        Ok(req) => admin
                            .add_mcp_server(&req)
                            .await
                            .map(|info| {
                                Response::Added(format!(
                                    "已添加 MCPs「{}」（{}）",
                                    info.label, info.id
                                ))
                            })
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            }
        }
        Request::McpPrepareAndUpdate {
            plugin_id,
            server_id,
            values,
            secrets,
        } => {
            let call = build_prepare_mcp_call("edit", &values, &secrets);
            match invoke_plugin_ui_action(admin, host, &plugin_id, "default", &call).await {
                Ok(prepared) => match update_request_from_prepared(&plugin_id, &prepared, &secrets)
                {
                    Ok(req) => admin
                        .update_mcp_server(&server_id, &req)
                        .await
                        .map(Response::McpServerSaved)
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        }
        Request::McpDeleteServer { id } => admin
            .delete_mcp_server(&id)
            .await
            .map(|_| Response::Added(format!("已移除 MCPs「{id}」并清理已保存的密钥")))
            .map_err(|e| e.to_string()),
        Request::PluginUiAction {
            plugin_id,
            module,
            call,
        } => invoke_plugin_ui_action(admin, host, &plugin_id, &module, &call)
            .await
            .map(Response::PluginUiAction),
        Request::AddPoolKey { plugin, pool, req } => admin
            .add_pool_key(&plugin, &pool, &req)
            .await
            .map(|_| Response::Added(format!("已保存密钥（{plugin}/{pool}）")))
            .map_err(|e| e.to_string()),
        Request::UpdatePoolKey {
            plugin,
            pool,
            key_id,
            req,
        } => {
            let rotated = req.secret.is_some();
            admin
                .update_pool_key(&plugin, &pool, key_id, &req)
                .await
                .map(|_| {
                    Response::Added(if rotated {
                        format!("已更新密钥（{plugin}/{pool} #{key_id}）并恢复可用状态")
                    } else {
                        format!("已更新密钥（{plugin}/{pool} #{key_id}）设置")
                    })
                })
                .map_err(|e| e.to_string())
        }
        Request::ProviderAuthorize {
            plugin,
            provider,
            method,
        } => admin
            .provider_authorize(&plugin, &provider, &ProviderAuthorizeRequest { method })
            .await
            .map(Response::ProviderAuthorized)
            .map_err(|e| e.to_string()),
        Request::ProviderFinish {
            plugin,
            provider,
            req,
        } => provider_finish_with_consent(admin, &plugin, &provider, req).await,
        Request::ProviderFinishLocalImport {
            plugin,
            provider,
            mut req,
            source,
        } => match crate::local_import::read_local_import_source(&source) {
            Ok(input) => {
                req.input = input;
                provider_finish_with_consent(admin, &plugin, &provider, req).await
            }
            Err(e) => Err(e),
        },
        Request::GrantProviderHostAndFinish {
            plugin,
            provider,
            req,
            host,
        } => match ensure_hosts_granted(admin, &plugin, &[host]).await {
            Ok(()) => admin
                .provider_finish(&plugin, &provider, &req)
                .await
                .map(|_| Response::Added(format!("已完成 {plugin}/{provider} 账号登录并保存密钥")))
                .map_err(|e| e.to_string()),
            Err(e) => Err(e),
        },
        Request::SaveProviderStdInstance {
            plugin_id,
            id,
            label,
            protocol,
            base_url,
        } => match resolve_custom_instances_plugin_id(admin, &plugin_id).await {
            Ok(target_pid) => {
                let current = admin
                    .settings(&target_pid, "default")
                    .await
                    .unwrap_or_else(|_| json!({}));
                let builtins = if current
                    .get("instances")
                    .and_then(Value::as_object)
                    .is_none_or(|m| m.is_empty())
                {
                    fetch_custom_provider_builtins(admin, host, &target_pid).await
                } else {
                    Vec::new()
                };
                match upsert_provider_std_instance(
                    &current, &builtins, &id, &label, &protocol, &base_url,
                ) {
                    Ok((next, host_grant)) => {
                        let hosts: Vec<String> = host_grant.into_iter().collect();
                        match ensure_hosts_granted(admin, &target_pid, &hosts).await {
                            Ok(()) => admin
                                .put_settings(&target_pid, "default", &next)
                                .await
                                .map(|_| Response::Added(format!("已保存自定义接口「{id}」")))
                                .map_err(|e| e.to_string()),
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        },
        Request::DeleteProviderStdInstance { plugin_id, id } => {
            match resolve_custom_instances_plugin_id(admin, &plugin_id).await {
                Ok(target_pid) => {
                    let current = admin
                        .settings(&target_pid, "default")
                        .await
                        .unwrap_or_else(|_| json!({}));
                    let builtins = if current
                        .get("instances")
                        .and_then(Value::as_object)
                        .is_none_or(|m| m.is_empty())
                    {
                        fetch_custom_provider_builtins(admin, host, &target_pid).await
                    } else {
                        Vec::new()
                    };
                    let next = remove_provider_std_instance(&current, &builtins, &id);
                    admin
                        .put_settings(&target_pid, "default", &next)
                        .await
                        .map(|_| Response::Added(format!("已删除自定义接口「{id}」")))
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e),
            }
        }
        Request::ValidateAndSaveRouterSettings {
            plugin_id,
            validate_call,
            next,
        } => match resolve_router_plugin_id(admin, &plugin_id).await {
            Ok(pid) => {
                match invoke_plugin_ui_action(admin, host, &pid, "default", &validate_call).await {
                    Ok(_) => admin
                        .put_settings(&pid, "default", &next)
                        .await
                        .map(|_| Response::Added("模型路线与默认模型已保存".into()))
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        },
        Request::SkillsSearch { query, force } => {
            if let Ok(page) = host.cached_skill_search(&query).await
                && reply.send((false, Ok(Response::SkillsPage(page)))).is_err()
            {
                return None;
            }
            host.search_skills(&query, force)
                .await
                .map(Response::SkillsPage)
                .map_err(|e| e.to_string())
        }
        Request::SkillsDiscover { repository, skill } => {
            match host.discover_skills(&repository, skill.as_deref()).await {
                Ok(repository) if repository.candidates().len() == 1 => host
                    .review_skill(&repository, &repository.candidates()[0])
                    .await
                    .map(|review| Response::SkillsReview(Arc::new(review)))
                    .map_err(|e| e.to_string()),
                Ok(repository) => Ok(Response::SkillsCandidates(Arc::new(repository))),
                Err(error) => Err(error.to_string()),
            }
        }
        Request::SkillsReview { repository, path } => host
            .review_skill(&repository, &path)
            .await
            .map(|review| Response::SkillsReview(Arc::new(review)))
            .map_err(|e| e.to_string()),
        Request::SkillsConfirm {
            plugin,
            review,
            agents,
        } => host
            .install_skill(&plugin, &review, agents)
            .map(|id| Response::Added(format!("{id} 已加入本机技能库")))
            .map_err(|e| e.to_string()),
    };
    let added = match &result {
        Ok(Response::Added(message)) => Some(message.clone()),
        Ok(Response::McpServerSaved(info)) => Some(format!("MCPs「{}」配置已保存", info.label)),
        _ => None,
    };
    let _ = reply.send((true, result));
    added
}

async fn resolve_custom_instances_plugin_id(
    admin: &AdminClient,
    requested: &str,
) -> Result<String, String> {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
    }
    let mut listed_provider_plugins = std::collections::BTreeSet::new();
    if let Ok(caps) = admin.provider_capabilities().await {
        for cap in &caps {
            listed_provider_plugins.insert(cap.plugin_id.clone());
        }
        if let Some(cap) = caps.into_iter().find(|c| c.supports_custom_instances) {
            return Ok(cap.plugin_id);
        }
    }
    if let Ok(plugins) = admin.plugins().await {
        if let Some(pl) = plugins.iter().find(|p| {
            matches!(p.state, zenpie_api::PluginState::Active { .. })
                && p.capabilities
                    .get("supports_custom_instances")
                    .and_then(Value::as_bool)
                    == Some(true)
        }) {
            return Ok(pl.id.clone());
        }
        for pl in plugins.iter().filter(|p| {
            matches!(p.state, zenpie_api::PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "provider")
                && !listed_provider_plugins.contains(&p.id)
        }) {
            if let Ok(desc) = admin.plugin_ui_describe(&pl.id, "default").await
                && describe_supports_custom_instances(&desc)
            {
                return Ok(pl.id.clone());
            }
        }
    }
    Err("未安装支持自定义接口的模型供应商插件".into())
}

async fn resolve_router_plugin_id(admin: &AdminClient, requested: &str) -> Result<String, String> {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        return Ok(trimmed.to_string());
    }
    if let Ok(plugins) = admin.plugins().await
        && let Some(pl) = plugins.into_iter().find(|p| {
            matches!(p.state, zenpie_api::PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })
    {
        return Ok(pl.id);
    }
    Err("未安装或未启用路由组件".into())
}

async fn fetch_custom_provider_builtins(
    admin: &AdminClient,
    host: &LocalHost,
    plugin_id: &str,
) -> Vec<CustomProviderPreset> {
    let call = json!({ "action": "list_presets", "input": {} });
    match invoke_plugin_ui_action(admin, host, plugin_id, "default", &call).await {
        Ok(val) => parse_custom_provider_presets(&val).builtins,
        Err(_) => Vec::new(),
    }
}
