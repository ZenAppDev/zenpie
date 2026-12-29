mod mcp_oauth;
mod provider_router;

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, HubMcpPrepareAddRequest, HubMcpPrepareUpdateRequest,
    HubProviderStdDeleteRequest, HubProviderStdSaveRequest, HubRouterSaveRequest,
    McpOAuthAuthorizeRequest, McpOAuthAuthorizeResponse, McpOAuthFinishRequest,
    McpOAuthFinishResponse, McpOAuthLogoutResponse, McpServerInfo, PreparedMcpSecretDto,
    ProviderAuthorizeRequest, ProviderFinishLocalImportRequest, ProviderFinishRequest,
    RepositorySkillsDto, SearchPage, SkillReviewDto, SkillsConfirmRequest, SkillsDiscoverRequest,
    SkillsReviewRequest, SkillsSearchRequest, SkillsSummariesRequest, SkillsWarningsRequest,
    UpdatePoolKeyRequest, mcp_registry as mcp,
};

use crate::client::AdminClient;

pub use mcp_oauth::{add_request_from_prepared, update_request_from_prepared};
pub use provider_router::{
    CustomProviderPreset, CustomProviderPresetsMeta, ProviderStdInstance, RouterCandidateDraft,
    RouterRouteDraft, apply_router_settings, describe_supports_custom_instances,
    parse_custom_provider_presets, provider_std_instances, remove_provider_std_instance,
    router_aliases_from_settings, router_routes_from_settings, upsert_provider_std_instance,
};

#[derive(Clone)]
pub struct PreparedMcpSecret {
    pub kind: String,
    pub name: String,
    pub bearer: bool,
    pub secret: Option<String>,
    pub existing_pool: Option<String>,
    pub has_existing_secret: bool,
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
    pub fn metadata_json(&self) -> Value {
        let has_value = self.secret.as_deref().is_some_and(|s| !s.is_empty());
        json!({
            "kind": self.kind,
            "name": self.name,
            "bearer": self.bearer,
            "has_value": has_value,
            "keep_existing": self.existing_pool.is_some() && self.has_existing_secret && !has_value,
        })
    }

    pub fn to_dto(&self) -> PreparedMcpSecretDto {
        PreparedMcpSecretDto {
            kind: self.kind.clone(),
            name: self.name.clone(),
            bearer: self.bearer,
            secret: self.secret.clone(),
            existing_pool: self.existing_pool.clone(),
            has_existing_secret: self.has_existing_secret,
        }
    }
}

#[derive(Debug)]
pub enum Request {
    McpSearch(mcp::Search),
    McpPreview(mcp::PreviewRequest),
    McpConfirm(mcp::Confirm),
    McpAddManual(AddMcpServerRequest),
    McpImportBatch(Vec<AddMcpServerRequest>),
    McpPrepareAndAdd {
        plugin_id: String,
        values: Map<String, Value>,
        secrets: Vec<PreparedMcpSecret>,
        agents: Vec<String>,
    },
    McpPrepareAndUpdate {
        plugin_id: String,
        server_id: String,
        values: Map<String, Value>,
        secrets: Vec<PreparedMcpSecret>,
    },
    McpDeleteServer {
        id: String,
    },
    McpOAuthAuthorize {
        server_id: String,
        req: McpOAuthAuthorizeRequest,
    },
    GrantMcpOAuthHostsAndAuthorize {
        plugin_id: String,
        server_id: String,
        hosts: Vec<String>,
        req: McpOAuthAuthorizeRequest,
    },
    McpOAuthFinish {
        server_id: String,
        req: McpOAuthFinishRequest,
    },
    GrantMcpOAuthHostsAndFinish {
        plugin_id: String,
        server_id: String,
        hosts: Vec<String>,
        req: McpOAuthFinishRequest,
    },
    McpOAuthLogout {
        server_id: String,
    },
    PluginUiAction {
        plugin_id: String,
        module: String,
        call: Value,
    },
    AddPoolKey {
        plugin: String,
        pool: String,
        req: AddPoolKeyRequest,
    },
    UpdatePoolKey {
        plugin: String,
        pool: String,
        key_id: u64,
        req: UpdatePoolKeyRequest,
    },
    ProviderAuthorize {
        plugin: String,
        provider: String,
        method: String,
    },
    ProviderFinish {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
    },
    ProviderFinishLocalImport {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
        session_id: String,
        source_id: String,
    },
    GrantProviderHostAndFinish {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
        host: String,
    },
    SaveProviderStdInstance {
        plugin_id: String,
        id: String,
        label: String,
        protocol: String,
        base_url: String,
    },
    DeleteProviderStdInstance {
        plugin_id: String,
        id: String,
    },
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
        discovery_id: String,
        path: String,
    },
    SkillsConfirm {
        plugin: Option<String>,
        review_id: String,
        agents: Vec<String>,
    },
    SkillsWarnings {
        discovery_id: String,
        skills: Vec<String>,
    },
    SkillsSummaries {
        discovery_id: String,
        paths: Vec<String>,
    },
}

#[derive(Debug)]
pub enum Response {
    McpPage(mcp::SearchPage),
    McpPreview(mcp::Preview),
    McpServerSaved(McpServerInfo),
    McpOAuthAuthorized(McpOAuthAuthorizeResponse),
    McpOAuthFinished(McpOAuthFinishResponse),
    McpOAuthLoggedOut(McpOAuthLogoutResponse),
    PluginUiAction(Value),
    ProviderAuthorized(Value),
    ProviderHostGrantRequired {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
        host: String,
    },
    SkillsPage(Option<SearchPage>),
    SkillsCandidates(RepositorySkillsDto),
    SkillsReview(SkillReviewDto),
    SkillsWarnings(BTreeMap<String, Vec<String>>),
    SkillsSummaries(BTreeMap<String, String>),
    Added(String),
}

pub type Reply = UnboundedSender<(bool, Result<Response, String>)>;

impl Request {
    /// Exhaustive 3-bucket locality scope classification for every `hub::Request`.
    /// Adding a new variant without classifying it is a compile error.
    pub fn scope(&self) -> crate::session::CommandScope {
        use crate::session::CommandScope;
        match self {
            Self::ProviderFinishLocalImport { .. } => CommandScope::LocalHostOnly,
            Self::McpSearch(_)
            | Self::McpPreview(_)
            | Self::McpConfirm(_)
            | Self::McpAddManual(_)
            | Self::McpImportBatch(_)
            | Self::McpPrepareAndAdd { .. }
            | Self::McpPrepareAndUpdate { .. }
            | Self::McpDeleteServer { .. }
            | Self::McpOAuthAuthorize { .. }
            | Self::GrantMcpOAuthHostsAndAuthorize { .. }
            | Self::McpOAuthFinish { .. }
            | Self::GrantMcpOAuthHostsAndFinish { .. }
            | Self::McpOAuthLogout { .. }
            | Self::PluginUiAction { .. }
            | Self::AddPoolKey { .. }
            | Self::UpdatePoolKey { .. }
            | Self::ProviderAuthorize { .. }
            | Self::ProviderFinish { .. }
            | Self::GrantProviderHostAndFinish { .. }
            | Self::SaveProviderStdInstance { .. }
            | Self::DeleteProviderStdInstance { .. }
            | Self::ValidateAndSaveRouterSettings { .. }
            | Self::SkillsSearch { .. }
            | Self::SkillsDiscover { .. }
            | Self::SkillsReview { .. }
            | Self::SkillsConfirm { .. }
            | Self::SkillsWarnings { .. }
            | Self::SkillsSummaries { .. } => CommandScope::ContextScoped,
        }
    }
}

pub fn is_mutating(request: &Request) -> bool {
    !matches!(
        request,
        Request::McpSearch(_)
            | Request::McpPreview(_)
            | Request::McpOAuthAuthorize { .. }
            | Request::GrantMcpOAuthHostsAndAuthorize { .. }
            | Request::PluginUiAction { .. }
            | Request::ProviderAuthorize { .. }
            | Request::SkillsSearch { .. }
            | Request::SkillsDiscover { .. }
            | Request::SkillsReview { .. }
            | Request::SkillsWarnings { .. }
            | Request::SkillsSummaries { .. }
    )
}

pub fn mutates_credentials(request: &Request) -> bool {
    matches!(
        request,
        Request::AddPoolKey { .. }
            | Request::UpdatePoolKey { .. }
            | Request::ProviderFinish { .. }
            | Request::ProviderFinishLocalImport { .. }
            | Request::GrantProviderHostAndFinish { .. }
    )
}

pub fn model_refresh_target(request: &Request) -> Option<(Option<String>, Option<String>)> {
    match request {
        Request::AddPoolKey { plugin, .. } => Some((Some(plugin.clone()), None)),
        Request::UpdatePoolKey { plugin, req, .. } if req.secret.is_some() => {
            Some((Some(plugin.clone()), None))
        }
        Request::ProviderFinish {
            plugin, provider, ..
        }
        | Request::ProviderFinishLocalImport {
            plugin, provider, ..
        }
        | Request::GrantProviderHostAndFinish {
            plugin, provider, ..
        } => Some((Some(plugin.clone()), Some(provider.clone()))),
        _ => None,
    }
}

pub fn normalize_mcp_url(raw: &str) -> String {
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

pub fn find_installed_mcp_server<'a>(
    installed: &'a [McpServerInfo],
    candidate_id: Option<&str>,
    candidate_url: Option<&str>,
    registry_name: Option<&str>,
    candidate_canonical_slug: Option<&str>,
) -> Option<&'a McpServerInfo> {
    fn non_empty(o: Option<&str>) -> Option<&str> {
        o.map(str::trim).filter(|s| !s.is_empty())
    }
    let cand_id = non_empty(candidate_id);
    let cand_url = candidate_url
        .map(normalize_mcp_url)
        .filter(|s| !s.is_empty());
    let cand_reg = non_empty(registry_name);
    let cand_slug = candidate_canonical_slug
        .map(str::trim)
        .filter(|s| s.len() >= 3);
    installed.iter().find(|srv| {
        let srv_slug = non_empty(srv.canonical_slug.as_deref());
        let id_match = |cand: &str| {
            srv.id.eq_ignore_ascii_case(cand)
                || srv_slug.is_some_and(|ss| ss.eq_ignore_ascii_case(cand))
        };
        cand_id.is_some_and(id_match)
            || cand_url.as_deref().is_some_and(|curl| {
                let u = normalize_mcp_url(&srv.url);
                !u.is_empty() && u == curl
            })
            || cand_reg.is_some_and(|reg| {
                non_empty(
                    srv.source
                        .as_ref()
                        .and_then(|s| s.get("registry_name"))
                        .and_then(Value::as_str),
                )
                .is_some_and(|existing| existing.eq_ignore_ascii_case(reg))
            })
            || cand_slug.is_some_and(id_match)
    })
}

pub async fn ensure_hosts_granted(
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
                        let uri: tokio_tungstenite::tungstenite::http::Uri =
                            endpoint.trim().parse().ok()?;
                        let authority = uri.authority()?.as_str();
                        if uri.scheme_str() != Some("https") || authority.contains('@') {
                            return None;
                        }
                        return uri
                            .host()
                            .filter(|host| !host.is_empty())
                            .map(str::to_ascii_lowercase);
                    }
                }
                map.values().find_map(|v| visit(v, depth + 1))
            }
            Value::Array(items) => items.iter().find_map(|v| visit(v, depth + 1)),
            Value::String(raw) if raw.trim_start().starts_with(['{', '[']) => {
                zenpie_x::json::from_str::<Value>(raw)
                    .ok()
                    .and_then(|v| visit(&v, depth + 1))
            }
            _ => None,
        }
    }
    zenpie_x::json::from_str::<Value>(input)
        .ok()
        .and_then(|v| visit(&v, 0))
}

async fn provider_finish_with_consent(
    admin: &AdminClient,
    plugin: &str,
    provider: &str,
    req: ProviderFinishRequest,
) -> Result<Response, String> {
    if let Some(host) = external_idp_host(&req.input)
        && !admin
            .granted_hosts(plugin)
            .await
            .unwrap_or_default()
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
    admin
        .provider_finish(plugin, provider, &req)
        .await
        .map(|_| Response::Added(format!("已完成 {plugin}/{provider} 账号登录并保存密钥")))
        .map_err(|e| e.to_string())
}

pub async fn run(request: Request, admin: &AdminClient, reply: Reply) -> Option<String> {
    let result = match request {
        Request::McpSearch(mut req) => {
            req.cache_only = true;
            if let Ok(page) = admin.mcp_registry_search(&req).await
                && reply.send((false, Ok(Response::McpPage(page)))).is_err()
            {
                return None;
            }
            req.cache_only = false;
            admin
                .mcp_registry_search(&req)
                .await
                .map(Response::McpPage)
                .map_err(|e| e.to_string())
        }
        Request::McpPreview(req) => admin
            .mcp_registry_preview(&req)
            .await
            .map(Response::McpPreview)
            .map_err(|e| e.to_string()),
        Request::McpConfirm(req) => admin
            .mcp_registry_confirm(&req)
            .await
            .map(|added| {
                let msg = match added.tool_count {
                    Some(n) => format!("已添加 {}，连接正常（共 {n} 个工具）", added.id),
                    None => format!("已添加 {}，暂未读取到工具列表（可稍后重试）", added.id),
                };
                Response::Added(msg)
            })
            .map_err(|e| e.to_string()),
        Request::McpAddManual(req) => admin
            .add_mcp_server(&req)
            .await
            .map(Response::McpServerSaved)
            .map_err(|e| e.to_string()),
        Request::McpImportBatch(list) => {
            let (mut added_ids, mut errs) = (Vec::new(), Vec::new());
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
            let req = HubMcpPrepareAddRequest {
                plugin_id,
                values,
                secrets: secrets.iter().map(PreparedMcpSecret::to_dto).collect(),
                agents,
            };
            admin
                .hub_mcp_prepare_add(&req)
                .await
                .map(Response::McpServerSaved)
                .map_err(|e| e.to_string())
        }
        Request::McpPrepareAndUpdate {
            plugin_id,
            server_id,
            values,
            secrets,
        } => {
            let req = HubMcpPrepareUpdateRequest {
                plugin_id,
                server_id,
                values,
                secrets: secrets.iter().map(PreparedMcpSecret::to_dto).collect(),
            };
            admin
                .hub_mcp_prepare_update(&req)
                .await
                .map(Response::McpServerSaved)
                .map_err(|e| e.to_string())
        }
        Request::McpDeleteServer { id } => admin
            .delete_mcp_server(&id)
            .await
            .map(|_| Response::Added(format!("已移除 MCPs「{id}」并清理已保存的密钥")))
            .map_err(|e| e.to_string()),
        Request::McpOAuthAuthorize { server_id, req } => {
            mcp_oauth::run_oauth_authorize(admin, &server_id, &req).await
        }
        Request::GrantMcpOAuthHostsAndAuthorize {
            plugin_id,
            server_id,
            hosts,
            req,
        } => {
            mcp_oauth::run_grant_hosts_and_authorize(admin, &plugin_id, &server_id, &hosts, &req)
                .await
        }
        Request::McpOAuthFinish { server_id, req } => {
            mcp_oauth::run_oauth_finish(admin, &server_id, &req).await
        }
        Request::GrantMcpOAuthHostsAndFinish {
            plugin_id,
            server_id,
            hosts,
            req,
        } => {
            mcp_oauth::run_grant_hosts_and_finish(admin, &plugin_id, &server_id, &hosts, &req).await
        }
        Request::McpOAuthLogout { server_id } => {
            mcp_oauth::run_oauth_logout(admin, &server_id).await
        }
        Request::PluginUiAction {
            plugin_id,
            module,
            call,
        } => admin
            .plugin_ui_invoke_action(&plugin_id, &module, &call)
            .await
            .map(Response::PluginUiAction)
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
        } => provider_finish_with_consent(admin, &plugin, &provider, req).await,
        Request::ProviderFinishLocalImport {
            plugin,
            provider,
            req,
            session_id,
            source_id,
        } => {
            let body = ProviderFinishLocalImportRequest {
                req,
                session_id,
                source_id,
            };
            admin
                .provider_finish_local_import(&plugin, &provider, &body)
                .await
                .map(|_| Response::Added(format!("已完成 {plugin}/{provider} 账号登录并保存密钥")))
                .map_err(|e| e.to_string())
        }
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
        } => {
            let req = HubProviderStdSaveRequest {
                plugin_id,
                id: id.clone(),
                label,
                protocol,
                base_url,
            };
            admin
                .hub_provider_std_save(&req)
                .await
                .map(|_| Response::Added(format!("已保存自定义接口「{id}」")))
                .map_err(|e| e.to_string())
        }
        Request::DeleteProviderStdInstance { plugin_id, id } => {
            let req = HubProviderStdDeleteRequest {
                plugin_id,
                id: id.clone(),
            };
            admin
                .hub_provider_std_delete(&req)
                .await
                .map(|_| Response::Added(format!("已删除自定义接口「{id}」")))
                .map_err(|e| e.to_string())
        }
        Request::ValidateAndSaveRouterSettings {
            plugin_id,
            validate_call,
            next,
        } => {
            let req = HubRouterSaveRequest {
                plugin_id,
                validate_call,
                next,
            };
            admin
                .hub_router_save(&req)
                .await
                .map(|_| Response::Added("模型路线与默认模型已保存".into()))
                .map_err(|e| e.to_string())
        }
        Request::SkillsSearch { query, force } => admin
            .skills_search(&SkillsSearchRequest { query, force })
            .await
            .map(Response::SkillsPage)
            .map_err(|e| e.to_string()),
        Request::SkillsDiscover { repository, skill } => {
            match admin
                .skills_discover(&SkillsDiscoverRequest { repository, skill })
                .await
            {
                Ok(repo) if repo.candidates.len() == 1 => admin
                    .skills_review(&SkillsReviewRequest {
                        discovery_id: repo.session_id,
                        path: repo.candidates[0].clone(),
                    })
                    .await
                    .map(Response::SkillsReview)
                    .map_err(|e| e.to_string()),
                Ok(repo) => Ok(Response::SkillsCandidates(repo)),
                Err(e) => Err(e.to_string()),
            }
        }
        Request::SkillsReview { discovery_id, path } => admin
            .skills_review(&SkillsReviewRequest { discovery_id, path })
            .await
            .map(Response::SkillsReview)
            .map_err(|e| e.to_string()),
        Request::SkillsConfirm {
            plugin,
            review_id,
            agents,
        } => admin
            .skills_confirm(&SkillsConfirmRequest {
                plugin,
                review_id,
                agents,
            })
            .await
            .map(|v| {
                let id = v.get("id").and_then(Value::as_str).unwrap_or("技能");
                Response::Added(format!("{id} 已加入本机技能库"))
            })
            .map_err(|e| e.to_string()),
        Request::SkillsWarnings {
            discovery_id,
            skills,
        } => admin
            .skills_warnings(&SkillsWarningsRequest {
                discovery_id,
                skills,
            })
            .await
            .map(Response::SkillsWarnings)
            .map_err(|e| e.to_string()),
        Request::SkillsSummaries {
            discovery_id,
            paths,
        } => admin
            .skills_summaries(&SkillsSummariesRequest {
                discovery_id,
                paths,
            })
            .await
            .map(Response::SkillsSummaries)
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
