//! 目录发现与后台配置命令及纯数据辅助函数。
//!
//! 读取缓存与联网刷新分别发布，入库与凭据变更由各自宿主提交（凭据一律经网关加密入 KeyPool，明文不落盘）。

use std::path::PathBuf;
use std::sync::Arc;

use crate::client::AdminClient;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{
    AdoptExternalSkillRequest, AdoptExternalSkillResult, ExternalSkill, LocalHost,
    skills_discovery as skills,
};
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, McpAuthHeaderInput, McpServerInfo,
    ProviderAuthorizeRequest, ProviderFinishRequest, UpdateMcpServerRequest, UpdatePoolKeyRequest,
    mcp_registry as mcp,
};

mod search;
pub(crate) use search::*;

#[derive(Debug)]
pub(crate) enum Request {
    McpSearch(mcp::Search),
    McpPreview(mcp::PreviewRequest),
    McpConfirm(mcp::Confirm),
    /// 手动添加一个 Streamable HTTP MCP 服务。
    McpAddManual(AddMcpServerRequest),
    /// 批量导入从 `mcpServers` JSON 解析出的远程 MCP 服务。
    McpImportBatch(Vec<AddMcpServerRequest>),
    /// 修改已有 MCP 服务的名称、端点或鉴权请求头。
    McpUpdateServer {
        id: String,
        req: UpdateMcpServerRequest,
    },
    /// 向指定 `(plugin, pool)` 添加一把 Key。
    AddPoolKey {
        plugin: String,
        pool: String,
        req: AddPoolKeyRequest,
    },
    /// 原地修改或轮换一把 Key（轮换明文时自动重置健康状态）。
    UpdatePoolKey {
        plugin: String,
        pool: String,
        key_id: u64,
        req: UpdatePoolKeyRequest,
    },
    /// 订阅/OAuth 供应商登录第一步（取验证链接与设备码）。
    ProviderAuthorize {
        plugin: String,
        provider: String,
        method: String,
    },
    /// 订阅/OAuth 供应商登录第二步（轮询或提交回填码换取凭据写入 KeyPool）。
    ProviderFinish {
        plugin: String,
        provider: String,
        req: ProviderFinishRequest,
    },
    /// 保存 `mcp-hub` 联网搜索源配置（并自动授予自定义域名白名单，可选顺带写入首把 API 密钥）。
    SaveSearchSources {
        plugin_id: String,
        sources: Vec<SearchSourceDraft>,
        /// Optional `(pool_name, key_label, secret)` to store in the engine's KeyPool right after saving.
        initial_api_key: Option<(String, String, String)>,
    },
    /// 添加或更新 `provider-std` 自定义 OpenAI/Anthropic/Gemini 实例（并自动授予主机白名单）。
    SaveProviderStdInstance {
        id: String,
        label: String,
        protocol: String,
        base_url: String,
    },
    /// 删除 `provider-std` 中的自定义实例。
    DeleteProviderStdInstance {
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
        repository: Arc<skills::RepositorySkills>,
        path: String,
    },
    /// 检查本地技能目录（读取 `SKILL.md` 及同级文件）并生成只读审阅，确认后经 `SkillsConfirm` 导入。
    SkillsInspectLocal {
        path: PathBuf,
    },
    /// 用户显式触发的本机外部技能目录扫描（只读探测，绝不在启动或抽屉打开时自动调用）。
    SkillsScanExternal,
    /// 将用户勾选的本机外部技能批量纳管进 ZenPie 受管技能库。
    SkillsAdoptExternal {
        requests: Vec<AdoptExternalSkillRequest>,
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
    ExternalSkillsScanned(Vec<ExternalSkill>),
    ExternalSkillsAdopted(Vec<AdoptExternalSkillResult>),
    Added(String),
}

pub(crate) type Reply = UnboundedSender<(bool, Result<Response, String>)>;

/// 判断该请求是否修改了网关状态（供 `session.rs` 决定是否刷新运行态视图）。
pub(crate) fn is_mutating(request: &Request) -> bool {
    matches!(
        request,
        Request::McpConfirm(_)
            | Request::McpAddManual(_)
            | Request::McpImportBatch(_)
            | Request::McpUpdateServer { .. }
            | Request::AddPoolKey { .. }
            | Request::UpdatePoolKey { .. }
            | Request::ProviderFinish { .. }
            | Request::SaveSearchSources { .. }
            | Request::SaveProviderStdInstance { .. }
            | Request::DeleteProviderStdInstance { .. }
            | Request::SkillsAdoptExternal { .. }
            | Request::SkillsConfirm { .. }
    )
}

/// 判断该请求是否变更了 KeyPool 凭据（供 `session.rs` 自动刷新自适应配额与供应商模型目录）。
pub(crate) fn mutates_credentials(request: &Request) -> bool {
    matches!(
        request,
        Request::AddPoolKey { .. } | Request::UpdatePoolKey { .. } | Request::ProviderFinish { .. }
    )
}

/// 判断该请求完成后是否需要由桌面端异步刷新对应供应商的模型目录（仅添加 Key、轮换密文或 OAuth 登录完成时触发）。
pub(crate) fn model_refresh_target(request: &Request) -> Option<(Option<String>, Option<String>)> {
    match request {
        Request::AddPoolKey { plugin, .. } => Some((Some(plugin.clone()), None)),
        Request::UpdatePoolKey { plugin, req, .. } if req.secret.is_some() => {
            Some((Some(plugin.clone()), None))
        }
        Request::ProviderFinish {
            plugin, provider, ..
        } => Some((Some(plugin.clone()), Some(provider.clone()))),
        Request::SaveProviderStdInstance { id, .. } => {
            let pid = id.trim();
            if pid.is_empty() {
                None
            } else {
                Some((Some("provider-std".to_string()), Some(pid.to_string())))
            }
        }
        _ => None,
    }
}

/// 将 MCP 远程端点 URL 规范化用于前端去重比对（小写协议与主机、去掉默认端口与末尾 `/`、忽略 `#fragment`）。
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

/// 从 MCP 服务 ID、展示名或 Registry 名称（如 `io.github.upstash/context7`、`com.notion/mcp`）提取规范核心标识。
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

/// 在已安装的远程 MCP 列表中查找是否已存在同一服务（匹配规范 ID、规范 URL、Registry 名称或规范 slug）。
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

/// 从标准 `mcpServers` JSON 片段解析出可导入的 Streamable HTTP MCP 服务列表。
///
/// 支持 `{"mcpServers": { ... }}`、`{"servers": { ... }}` 或直接顶层对象 `{ "context7": { "url": "...", "headers": {...} } }`。
/// 自动识别 `Authorization: Bearer <token>` 并拆分为 `bearer: true`，对仅含 `command` 的本机 stdio 片段给出明确提示。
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
                "检测到仅含本机 stdio 命令的服务（{}），当前网关仅支持 Streamable HTTP（`url`）远程 MCP",
                skipped_stdio.join(", ")
            ));
        }
        return Err("未在 JSON 中找到包含 `url` 字段的远程 MCP 服务".into());
    }
    Ok(out)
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
                    Some(count) => format!("{} 已添加，连接正常（{count} 个工具）", added.id),
                    None => format!(
                        "{} 已添加，连接测试未通过或当前插件不支持测试连通",
                        added.id
                    ),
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
        Request::AddPoolKey { plugin, pool, req } => admin
            .add_pool_key(&plugin, &pool, &req)
            .await
            .map(|_| Response::Added(format!("已向 {plugin}/{pool} 添加密钥")))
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
                        format!("已更新 {plugin}/{pool} 密钥 {key_id} 并重置健康状态")
                    } else {
                        format!("已更新 {plugin}/{pool} 密钥 {key_id} 配置")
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
                                    Ok(_) => Ok(Response::Added("联网搜索源与密钥已保存".into())),
                                    Err(e) => Err(format!(
                                        "搜索源已保存，但写入密钥失败（可稍后重试）：{e}"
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
            id,
            label,
            protocol,
            base_url,
        } => {
            let current = admin
                .settings("provider-std", "default")
                .await
                .unwrap_or_else(|_| json!({}));
            match upsert_provider_std_instance(&current, &id, &label, &protocol, &base_url) {
                Ok((next, host_grant)) => {
                    let hosts: Vec<String> = host_grant.into_iter().collect();
                    match ensure_hosts_granted(admin, "provider-std", &hosts).await {
                        Ok(()) => admin
                            .put_settings("provider-std", "default", &next)
                            .await
                            .map(|_| {
                                Response::Added(format!(
                                    "已保存自定义供应商实例「{id}」并自动授权出站域名"
                                ))
                            })
                            .map_err(|e| e.to_string()),
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            }
        }
        Request::DeleteProviderStdInstance { id } => {
            let current = admin
                .settings("provider-std", "default")
                .await
                .unwrap_or_else(|_| json!({}));
            let next = remove_provider_std_instance(&current, &id);
            admin
                .put_settings("provider-std", "default", &next)
                .await
                .map(|_| Response::Added(format!("已移除自定义供应商实例「{id}」")))
                .map_err(|e| e.to_string())
        }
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
        Request::SkillsInspectLocal { path } => {
            tokio::task::spawn_blocking(move || skills::review_local_dir(&path))
                .await
                .map_err(|e| format!("读取本地技能目录失败：{e}"))
                .and_then(|res| res.map_err(|e| e.to_string()))
                .map(|review| Response::SkillsReview(Arc::new(review)))
        }
        Request::SkillsScanExternal => host
            .scan_external_skills()
            .map(Response::ExternalSkillsScanned)
            .map_err(|e| e.to_string()),
        Request::SkillsAdoptExternal { requests } => {
            if requests.is_empty() {
                Err("请至少选择一项待收编的外部技能".to_string())
            } else {
                let mut adopted = Vec::with_capacity(requests.len());
                let mut first_err: Option<String> = None;
                for req in requests {
                    match host.adopt_external_skill(req) {
                        Ok(res) => adopted.push(res),
                        Err(err) => {
                            if first_err.is_none() {
                                first_err = Some(err.to_string());
                            }
                        }
                    }
                }
                if adopted.is_empty() {
                    Err(first_err.unwrap_or_else(|| "收编外部技能失败".to_string()))
                } else {
                    Ok(Response::ExternalSkillsAdopted(adopted))
                }
            }
        }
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
        Ok(Response::ExternalSkillsAdopted(items)) => {
            Some(format!("已收编 {} 项本机技能至受管技能库", items.len()))
        }
        _ => None,
    };
    let _ = reply.send((true, result));
    added
}

#[cfg(test)]
mod tests;
