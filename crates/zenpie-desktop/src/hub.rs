//! Background commands and pure data helpers for MCP/Skills catalog drawers and configuration sheets.
//!
//! Cached reads and network refreshes publish incrementally; secret updates are sent directly to the
//! service for encrypted storage without persisting plaintext in desktop preferences.

mod provider_router;
mod search;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, skills_discovery as skills};
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, McpAuthHeaderInput, McpServerInfo,
    ProviderAuthorizeRequest, ProviderFinishRequest, UpdateMcpServerRequest, UpdatePoolKeyRequest,
    mcp_registry as mcp,
};
use zenpie_client::AdminClient;

pub(crate) use provider_router::{
    ProviderStdInstance, RouterCandidateDraft, RouterRouteDraft, apply_router_settings,
    migrate_provider_std_settings, provider_std_instances, remove_provider_std_instance,
    router_aliases_from_settings, router_routes_from_settings, upsert_provider_std_instance,
};
pub(crate) use search::{
    SEARCH_KIND_SPECS, SearchSourceDraft, already_added_single_instance_names,
    apply_search_sources_to_settings, custom_search_hosts, default_add_search_kind_index,
    default_search_base_url, default_search_pool_for, is_search_kind_added,
    next_unique_search_source_id, prepare_search_source_with_initial_key, search_kind_spec,
    search_sources_from_settings, selectable_search_kinds, validate_and_build_search_source,
};

#[derive(Debug)]
pub(crate) enum Request {
    McpSearch(mcp::Search),
    McpPreview(mcp::PreviewRequest),
    McpConfirm(mcp::Confirm),
    /// Manually add a remote HTTP MCP server.
    McpAddManual(AddMcpServerRequest),
    /// Batch-import remote MCP servers parsed from an `mcpServers` JSON snippet.
    McpImportBatch(Vec<AddMcpServerRequest>),
    /// Update an existing MCP server's label, URL, or auth headers.
    McpUpdateServer {
        id: String,
        req: UpdateMcpServerRequest,
    },
    /// Delete a remote MCP server.
    McpDeleteServer {
        id: String,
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
    /// Save `mcp-hub` web search sources (auto-granting custom host permissions and optional initial key).
    SaveSearchSources {
        plugin_id: String,
        sources: Vec<SearchSourceDraft>,
        /// Optional `(pool_name, key_label, secret)` to store right after saving search sources.
        initial_api_key: Option<(String, String, String)>,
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
    /// Save `router-core` routes, `default_route`, and `aliases`.
    SaveRouterSettings(Value),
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
    ProviderAuthorized(Value),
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
            | Request::McpUpdateServer { .. }
            | Request::McpDeleteServer { .. }
            | Request::AddPoolKey { .. }
            | Request::UpdatePoolKey { .. }
            | Request::ProviderFinish { .. }
            | Request::SaveSearchSources { .. }
            | Request::SaveProviderStdInstance { .. }
            | Request::DeleteProviderStdInstance { .. }
            | Request::SaveRouterSettings(_)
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

fn mcp_slug_core(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let mut s = out.trim_matches('-').to_string();
    loop {
        let next = if let Some(rest) = s.strip_prefix("mcp-") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-mcp-server") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-mcp") {
            rest.to_string()
        } else if let Some(rest) = s.strip_suffix("-server") {
            rest.to_string()
        } else {
            break;
        };
        let trimmed = next.trim_matches('-').to_string();
        if trimmed.is_empty() || trimmed == s {
            break;
        }
        s = trimmed;
    }
    s
}

fn is_generic_mcp_slug(slug: &str) -> bool {
    matches!(
        slug,
        "" | "mcp"
            | "server"
            | "remote"
            | "api"
            | "http"
            | "sse"
            | "docs"
            | "client"
            | "official"
            | "app"
    )
}

/// Extract a canonical core slug from an MCP server ID, label, or registry name (e.g. `io.github.upstash/context7`).
pub(crate) fn canonical_mcp_slug(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((ns, tail)) = trimmed.rsplit_once('/') {
        let tail_core = mcp_slug_core(tail);
        if !is_generic_mcp_slug(&tail_core) {
            return tail_core;
        }
        let ns_tail = ns.rsplit('.').next().unwrap_or(ns);
        let ns_core = mcp_slug_core(ns_tail);
        if !is_generic_mcp_slug(&ns_core) {
            return ns_core;
        }
        return tail_core;
    }
    mcp_slug_core(trimmed)
}

/// Find whether a candidate MCP server matches an already-installed entry by ID, normalized URL, registry name, or canonical slug.
pub(crate) fn find_installed_mcp_server<'a>(
    installed: &'a [McpServerInfo],
    candidate_id: Option<&str>,
    candidate_url: Option<&str>,
    registry_name: Option<&str>,
    title: Option<&str>,
) -> Option<&'a McpServerInfo> {
    let cand_id = candidate_id.map(str::trim).filter(|s| !s.is_empty());
    let cand_id_slug = cand_id
        .map(canonical_mcp_slug)
        .filter(|s| s.len() >= 3 && !is_generic_mcp_slug(s));
    let cand_url = candidate_url
        .map(normalize_mcp_url)
        .filter(|s| !s.is_empty());
    let cand_reg = registry_name.map(str::trim).filter(|s| !s.is_empty());
    let cand_reg_slug = cand_reg
        .map(canonical_mcp_slug)
        .filter(|s| s.len() >= 3 && !is_generic_mcp_slug(s));
    let cand_title_slug = title
        .map(canonical_mcp_slug)
        .filter(|s| s.len() >= 3 && !is_generic_mcp_slug(s));

    installed.iter().find(|srv| {
        let srv_id_slug = canonical_mcp_slug(&srv.id);
        let srv_label_slug = canonical_mcp_slug(&srv.label);

        if let Some(cid) = cand_id
            && (srv.id.eq_ignore_ascii_case(cid)
                || cand_id_slug
                    .as_deref()
                    .is_some_and(|cs| !srv_id_slug.is_empty() && cs == srv_id_slug))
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
            if cand_reg_slug.as_deref().is_some_and(|rs| {
                (!srv_id_slug.is_empty() && rs == srv_id_slug)
                    || (!srv_label_slug.is_empty() && rs == srv_label_slug)
            }) {
                return true;
            }
            if cand_title_slug.as_deref().is_some_and(|ts| {
                (!srv_id_slug.is_empty() && ts == srv_id_slug)
                    || (!srv_label_slug.is_empty() && ts == srv_label_slug)
            }) {
                return true;
            }
        }
        false
    })
}

/// Parse remote HTTP MCP server entries from a standard `mcpServers` JSON snippet.
///
/// Accepts `{"mcpServers": { ... }}`, `{"servers": { ... }}`, or a direct top-level object
/// `{ "context7": { "url": "...", "headers": {...} } }`.
pub(crate) fn parse_mcp_servers_json(
    raw: &str,
    plugin_id: Option<String>,
    agents: Vec<String>,
) -> Result<Vec<AddMcpServerRequest>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请粘贴 JSON 配置内容".into());
    }
    let root: Value = serde_json::from_str(trimmed).map_err(|e| format!("JSON 解析失败：{e}"))?;
    let map = root
        .get("mcpServers")
        .or_else(|| root.get("servers"))
        .and_then(Value::as_object)
        .or_else(|| root.as_object())
        .ok_or_else(|| {
            "JSON 顶层应为对象，例如 {\"mcpServers\": {\"context7\": {\"url\": \"https://...\"}}}"
                .to_string()
        })?;
    if map.is_empty() {
        return Err("未在 JSON 中找到任何 MCP 服务条目".into());
    }

    let mut out = Vec::new();
    let mut skipped_stdio = Vec::new();
    for (key, val) in map {
        let Some(obj) = val.as_object() else {
            continue;
        };
        let url = obj
            .get("url")
            .or_else(|| obj.get("httpUrl"))
            .or_else(|| obj.get("serverUrl"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(url) = url else {
            if obj.get("command").is_some() {
                skipped_stdio.push(key.clone());
            }
            continue;
        };
        let label = obj
            .get("label")
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(key)
            .to_string();
        let mut auth_headers = Vec::new();
        if let Some(headers) = obj.get("headers").and_then(Value::as_object) {
            for (hname, hval) in headers {
                let Some(raw_val) = hval.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let lower = hname.trim().to_ascii_lowercase();
                let (bearer, secret) = if lower == "authorization" {
                    if let Some(rest) = raw_val
                        .strip_prefix("Bearer ")
                        .or_else(|| raw_val.strip_prefix("bearer "))
                    {
                        (true, rest.trim().to_string())
                    } else {
                        (false, raw_val.to_string())
                    }
                } else {
                    (false, raw_val.to_string())
                };
                if !secret.is_empty() {
                    auth_headers.push(McpAuthHeaderInput {
                        name: hname.trim().to_string(),
                        bearer,
                        pool: None,
                        secret: Some(secret),
                        label: Some(hname.trim().to_string()),
                    });
                }
            }
        }
        out.push(AddMcpServerRequest {
            plugin_id: plugin_id.clone(),
            id: Some(key.trim().to_ascii_lowercase()),
            label,
            url: url.to_string(),
            auth_headers,
            agents: agents.clone(),
        });
    }
    if out.is_empty() {
        if !skipped_stdio.is_empty() {
            return Err(format!(
                "检测到仅含本机命令行（stdio）的服务（{}），此处仅支持填写带 `url` 的远程 HTTP MCP 服务",
                skipped_stdio.join(", ")
            ));
        }
        return Err("未在 JSON 中找到包含 `url` 字段的远程 MCP 服务".into());
    }
    Ok(out)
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
            .map(|info| {
                Response::Added(format!(
                    "已添加远程 MCP 服务「{}」（{}）",
                    info.label, info.id
                ))
            })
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
                    "已导入 {} 个 MCP 服务：{}",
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
        Request::McpUpdateServer { id, req } => admin
            .update_mcp_server(&id, &req)
            .await
            .map(Response::McpServerSaved)
            .map_err(|e| e.to_string()),
        Request::McpDeleteServer { id } => admin
            .delete_mcp_server(&id)
            .await
            .map(|_| Response::Added(format!("已移除 MCP 服务「{id}」并清理已保存的密钥")))
            .map_err(|e| e.to_string()),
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
        } => admin
            .provider_finish(&plugin, &provider, &req)
            .await
            .map(|_| Response::Added(format!("已完成 {plugin}/{provider} 账号登录并保存密钥")))
            .map_err(|e| e.to_string()),
        Request::SaveSearchSources {
            plugin_id,
            sources,
            initial_api_key,
        } => {
            let custom_hosts = custom_search_hosts(&sources);
            match ensure_hosts_granted(admin, &plugin_id, &custom_hosts).await {
                Ok(()) => {
                    let current = admin
                        .settings(&plugin_id, "default")
                        .await
                        .unwrap_or_else(|_| json!({}));
                    let next = apply_search_sources_to_settings(&current, &sources);
                    let save_res = admin.put_settings(&plugin_id, "default", &next).await;
                    match save_res {
                        Ok(_) => {
                            if let Some((pool, label, secret)) = initial_api_key
                                && !pool.trim().is_empty()
                                && !secret.trim().is_empty()
                            {
                                let req = AddPoolKeyRequest {
                                    label: if label.trim().is_empty() {
                                        pool.trim().to_string()
                                    } else {
                                        label.trim().to_string()
                                    },
                                    secret: secret.trim().to_string(),
                                    weight: 1,
                                    priority: 0,
                                };
                                match admin.add_pool_key(&plugin_id, pool.trim(), &req).await {
                                    Ok(_) => {
                                        Ok(Response::Added("联网搜索源与 API 密钥已保存".into()))
                                    }
                                    Err(e) => Err(format!(
                                        "搜索源已保存，但保存 API 密钥失败（可在卡片内重试）：{e}"
                                    )),
                                }
                            } else {
                                Ok(Response::Added("联网搜索源配置已保存".into()))
                            }
                        }
                        Err(e) => Err(e.to_string()),
                    }
                }
                Err(e) => Err(e),
            }
        }
        Request::SaveProviderStdInstance {
            plugin_id,
            id,
            label,
            protocol,
            base_url,
        } => {
            let target_pid = if plugin_id.trim().is_empty() {
                "provider-std"
            } else {
                plugin_id.trim()
            };
            let current = admin
                .settings(target_pid, "default")
                .await
                .unwrap_or_else(|_| json!({}));
            match upsert_provider_std_instance(&current, &id, &label, &protocol, &base_url) {
                Ok((next, host_grant)) => {
                    let hosts: Vec<String> = host_grant.into_iter().collect();
                    match ensure_hosts_granted(admin, target_pid, &hosts).await {
                        Ok(()) => admin
                            .put_settings(target_pid, "default", &next)
                            .await
                            .map(|_| Response::Added(format!("已保存自定义接口「{id}」")))
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            }
        }
        Request::DeleteProviderStdInstance { plugin_id, id } => {
            let target_pid = if plugin_id.trim().is_empty() {
                "provider-std"
            } else {
                plugin_id.trim()
            };
            let current = admin
                .settings(target_pid, "default")
                .await
                .unwrap_or_else(|_| json!({}));
            let next = remove_provider_std_instance(&current, &id);
            admin
                .put_settings(target_pid, "default", &next)
                .await
                .map(|_| Response::Added(format!("已删除自定义接口「{id}」")))
                .map_err(|e| e.to_string())
        }
        Request::SaveRouterSettings(next) => admin
            .put_settings("router-core", "default", &next)
            .await
            .map(|_| Response::Added("模型路线与默认模型已保存".into()))
            .map_err(|e| e.to_string()),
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
        Ok(Response::McpServerSaved(info)) => Some(format!("MCP 服务「{}」配置已保存", info.label)),
        _ => None,
    };
    let _ = reply.send((true, result));
    added
}
