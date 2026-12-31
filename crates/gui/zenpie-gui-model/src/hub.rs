mod mcp_oauth;
mod provider_router;

use std::collections::HashMap;
use std::fmt;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, HubMcpPrepareAddRequest, HubMcpPrepareUpdateRequest,
    HubProviderStdDeleteRequest, HubProviderStdSaveRequest, McpOAuthAuthorizeRequest,
    McpOAuthAuthorizeResponse, McpOAuthFinishRequest, McpOAuthFinishResponse,
    McpOAuthLogoutResponse, McpServerInfo, PreparedMcpSecretDto, ProviderAuthorizeRequest,
    ProviderFinishLocalImportRequest, ProviderFinishRequest, RepositorySkillsDto, SearchPage,
    SkillReviewDto, SkillsConfirmRequest, SkillsDiscoverRequest, SkillsReviewRequest,
    SkillsSearchRequest, SkillsSummariesRequest, SkillsWarningsRequest, UpdatePoolKeyRequest,
    mcp_registry as mcp,
};
use zenpie_x::json::{Map, Value};

use crate::client::AdminClient;
use crate::i18n::{HostKey, Locale, current_locale, host_f, host_plural, host_t};

pub use provider_router::{
    CustomProviderPreset, CustomProviderPresetsMeta, ProviderStdInstance,
    describe_supports_custom_instances, parse_custom_provider_presets, provider_std_instances,
    upsert_provider_std_instance,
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
    SkillsWarnings(HashMap<String, Vec<String>>),
    SkillsSummaries(HashMap<String, String>),
    Added(String),
}

pub type Reply = UnboundedSender<(bool, Result<Response, String>)>;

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
            .map_err(|e| {
                let detail = e.to_string();
                host_f(HostKey::HubGrantHostsFailed, &[("detail", &detail)])
            })?;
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
                        let parsed = zenpie_x::url::Url::parse(endpoint.trim()).ok()?;
                        if parsed.scheme() != "https"
                            || !parsed.username().is_empty()
                            || parsed.password().is_some()
                        {
                            return None;
                        }
                        return parsed
                            .host_str()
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
        .map(|_| {
            Response::Added(host_f(
                HostKey::HubProviderLoggedIn,
                &[("plugin", plugin), ("provider", provider)],
            ))
        })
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
                    Some(n) => {
                        let count = n.to_string();
                        host_plural(
                            HostKey::HubMcpAddedWithToolsOne,
                            HostKey::HubMcpAddedWithToolsOther,
                            n as u64,
                            &[("id", &added.id), ("count", &count)],
                        )
                    }
                    None => host_f(HostKey::HubMcpAddedNoTools, &[("id", &added.id)]),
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
            let (name_sep, err_sep) = if current_locale() == Locale::ZhCn {
                ("、", "；")
            } else {
                (", ", "; ")
            };
            if added_ids.is_empty() {
                Err(errs.join(err_sep))
            } else if errs.is_empty() {
                let count = added_ids.len().to_string();
                let names = added_ids.join(name_sep);
                Ok(Response::Added(host_plural(
                    HostKey::HubMcpImportedOne,
                    HostKey::HubMcpImportedOther,
                    added_ids.len() as u64,
                    &[("count", &count), ("names", &names)],
                )))
            } else {
                let ok_count = added_ids.len().to_string();
                let names = added_ids.join(name_sep);
                let fail_count = errs.len().to_string();
                let errors = errs.join(err_sep);
                Ok(Response::Added(host_f(
                    HostKey::HubMcpImportedPartial,
                    &[
                        ("okCount", &ok_count),
                        ("names", &names),
                        ("failCount", &fail_count),
                        ("errors", &errors),
                    ],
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
            .map(|_| Response::Added(host_f(HostKey::HubMcpRemoved, &[("id", &id)])))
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
            .map(|_| {
                Response::Added(host_f(
                    HostKey::HubPoolKeySaved,
                    &[("plugin", &plugin), ("pool", &pool)],
                ))
            })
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
                    let key_id_s = key_id.to_string();
                    Response::Added(host_f(
                        if rotated {
                            HostKey::HubPoolKeyRotated
                        } else {
                            HostKey::HubPoolKeyUpdated
                        },
                        &[("plugin", &plugin), ("pool", &pool), ("keyId", &key_id_s)],
                    ))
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
                .map(|_| {
                    Response::Added(host_f(
                        HostKey::HubProviderLoggedIn,
                        &[("plugin", &plugin), ("provider", &provider)],
                    ))
                })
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
                .map(|_| {
                    Response::Added(host_f(
                        HostKey::HubProviderLoggedIn,
                        &[("plugin", &plugin), ("provider", &provider)],
                    ))
                })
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
                .map(|_| Response::Added(host_f(HostKey::HubCustomEndpointSaved, &[("id", &id)])))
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
                .map(|_| Response::Added(host_f(HostKey::HubCustomEndpointDeleted, &[("id", &id)])))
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
                let id = v
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| host_t(HostKey::HubSkillFallback));
                Response::Added(host_f(HostKey::HubSkillAdded, &[("id", id)]))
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
            .map(|m| Response::SkillsWarnings(m.into_iter().collect()))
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
            .map(|m| Response::SkillsSummaries(m.into_iter().collect()))
            .map_err(|e| e.to_string()),
    };
    let added = match &result {
        Ok(Response::Added(message)) => Some(message.clone()),
        Ok(Response::McpServerSaved(info)) => {
            Some(host_f(HostKey::HubMcpSaved, &[("label", &info.label)]))
        }
        _ => None,
    };
    let _ = reply.send((true, result));
    added
}
