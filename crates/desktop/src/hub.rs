//! 两个黄页抽屉及原生配置抽屉的后台命令与纯数据辅助函数。
//!
//! 读取缓存与联网刷新分别发布，入库与凭据变更由各自宿主提交（凭据一律经网关加密入 KeyPool，明文不落盘）。

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, skills_discovery as skills};
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, McpAuthHeaderInput, McpServerInfo,
    ProviderAuthorizeRequest, ProviderFinishRequest, SearchConfigDto, SearchSourceDto,
    UpdateMcpServerRequest, UpdatePoolKeyRequest, mcp_registry as mcp,
};
use zenpie_client::AdminClient;

/// `mcp-hub` 联网搜索源的可编辑草稿模型（映射至 `settings.search.sources[]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchSourceDraft {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) base_url: String,
    pub(crate) pool: Option<String>,
    pub(crate) enabled: bool,
}

impl SearchSourceDraft {
    pub(crate) fn supports_extract(&self) -> bool {
        matches!(self.kind.as_str(), "anysearch" | "tavily" | "exa")
    }

    pub(crate) fn allows_anonymous(&self) -> bool {
        matches!(self.kind.as_str(), "anysearch" | "searxng")
    }

    pub(crate) fn effective_pool(&self) -> Option<&str> {
        self.pool
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

/// `router-core` 路由候选项草稿模型（本机 `provider` 或单跳 `peer`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RouterCandidateDraft {
    /// `false` = 本机 provider 插件，`true` = 对等节点 `peer`。
    pub(crate) is_peer: bool,
    pub(crate) plugin: String,
    pub(crate) provider: String,
    pub(crate) pool: String,
    pub(crate) peer_id: String,
    pub(crate) model: String,
    /// 逗号分隔或单协议（如 `openai` / `anthropic` / `gemini`；空按默认处理）。
    pub(crate) protocols: Vec<String>,
}

/// `router-core` 一条模型路由组的草稿模型。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RouterRouteDraft {
    pub(crate) name: String,
    pub(crate) strategy: String,
    pub(crate) allow_cross_zone_fallback: bool,
    pub(crate) candidates: Vec<RouterCandidateDraft>,
}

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
    /// 删除一个远程 MCP 服务。
    McpDeleteServer {
        id: String,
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
    /// 保存 `mcp-hub` 联网搜索源配置（并自动授予自定义域名白名单）。
    SaveSearchSources {
        plugin_id: String,
        sources: Vec<SearchSourceDraft>,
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
    /// 保存 `router-core` 路由表 / `default_route` / `aliases`。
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

/// 判断该请求是否修改了网关状态（供 `session.rs` 决定是否刷新运行态视图）。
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
                "检测到仅含本机 stdio 命令的服务（{}），当前网关仅支持 Streamable HTTP (`url`) 远程 MCP",
                skipped_stdio.join(", ")
            ));
        }
        return Err("未在 JSON 中找到包含 `url` 字段的远程 MCP 服务".into());
    }
    Ok(out)
}

/// 默认联网搜索源基础地址。
pub(crate) fn default_search_base_url(kind: &str) -> &'static str {
    match kind {
        "anysearch" => "https://api.anysearch.com",
        "tavily" => "https://api.tavily.com",
        "brave" => "https://api.search.brave.com",
        "exa" => "https://api.exa.ai",
        _ => "",
    }
}

/// 从 `mcp-hub` 设置解析联网搜索源草稿列表（保留已停用项以便界面开关）。
pub(crate) fn search_sources_from_settings(settings: &Value) -> Vec<SearchSourceDraft> {
    settings
        .pointer("/search/sources")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let obj = match item {
                        Value::String(id) => json!({"id": id}),
                        Value::Object(_) => item.clone(),
                        _ => return None,
                    };
                    let id = obj.get("id")?.as_str()?.trim().to_string();
                    if id.is_empty() {
                        return None;
                    }
                    let kind = obj
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|k| !k.is_empty())
                        .unwrap_or(&id)
                        .to_ascii_lowercase();
                    let base_url = obj
                        .get("base_url")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|u| !u.is_empty())
                        .unwrap_or_else(|| default_search_base_url(&kind))
                        .to_string();
                    let pool = match obj.get("pool") {
                        Some(Value::Null) => None,
                        Some(Value::String(p)) => {
                            let p = p.trim();
                            (!p.is_empty()).then(|| p.to_string())
                        }
                        _ if kind == "searxng" => None,
                        _ => Some(id.clone()),
                    };
                    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    Some(SearchSourceDraft {
                        id,
                        kind,
                        base_url,
                        pool,
                        enabled,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 将搜索源草稿写回 `mcp-hub` 设置，完整保留 `servers`、`assignments` 等其它字段。
pub(crate) fn apply_search_sources_to_settings(
    settings: &Value,
    sources: &[SearchSourceDraft],
) -> Value {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let arr: Vec<Value> = sources
        .iter()
        .map(|src| {
            let mut obj = Map::new();
            obj.insert("id".into(), json!(src.id.trim()));
            obj.insert("kind".into(), json!(src.kind.trim()));
            let base = src.base_url.trim();
            if !base.is_empty() && base != default_search_base_url(&src.kind) {
                obj.insert("base_url".into(), json!(base));
            }
            match src.effective_pool() {
                Some(p) => {
                    obj.insert("pool".into(), json!(p));
                }
                None => {
                    obj.insert("pool".into(), Value::Null);
                }
            }
            if !src.enabled {
                obj.insert("enabled".into(), json!(false));
            }
            Value::Object(obj)
        })
        .collect();
    let search_obj = next
        .as_object_mut()
        .expect("object")
        .entry("search")
        .or_insert_with(|| json!({}));
    if !search_obj.is_object() {
        *search_obj = json!({});
    }
    search_obj["sources"] = Value::Array(arr);
    next
}

/// Convert [`SearchSourceDraft`] entries to the built-in MCP Hub [`SearchConfigDto`].
pub(crate) fn search_sources_to_dto(sources: &[SearchSourceDraft]) -> SearchConfigDto {
    SearchConfigDto {
        sources: sources
            .iter()
            .filter(|src| !src.id.trim().is_empty())
            .map(|src| {
                let kind = src.kind.trim().to_ascii_lowercase();
                let base = src.base_url.trim();
                let base_url = (!base.is_empty() && base != default_search_base_url(&kind))
                    .then(|| base.to_string());
                SearchSourceDto {
                    id: src.id.trim().to_string(),
                    kind,
                    base_url,
                    pool: src.effective_pool().map(ToString::to_string),
                    enabled: src.enabled,
                }
            })
            .collect(),
    }
}

/// Extract custom (non-default) search source hostnames requiring runtime `granted_hosts` approval.
pub(crate) fn custom_search_hosts(sources: &[SearchSourceDraft]) -> Vec<String> {
    let mut hosts = Vec::new();
    for src in sources {
        let base = src.base_url.trim();
        if !base.is_empty()
            && base != default_search_base_url(&src.kind)
            && let Some(host) = host_from_url(base)
            && !hosts.iter().any(|h: &String| h.eq_ignore_ascii_case(&host))
        {
            hosts.push(host);
        }
    }
    hosts
}

/// Extract custom (non-default) hostnames from a [`SearchConfigDto`] for `granted_hosts` approval.
pub(crate) fn custom_search_dto_hosts(cfg: &SearchConfigDto) -> Vec<String> {
    let mut hosts = Vec::new();
    for src in &cfg.sources {
        let Some(base) = src.base_url.as_deref().map(str::trim) else {
            continue;
        };
        let kind = if src.kind.trim().is_empty() {
            src.id.trim().to_ascii_lowercase()
        } else {
            src.kind.trim().to_ascii_lowercase()
        };
        if !base.is_empty()
            && base != default_search_base_url(&kind)
            && let Some(host) = host_from_url(base)
            && !hosts.iter().any(|h: &String| h.eq_ignore_ascii_case(&host))
        {
            hosts.push(host);
        }
    }
    hosts
}

/// 从 URL 提取小写主机名（供自动更新 `granted_hosts` 白名单）。
pub(crate) fn host_from_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    let host = host.trim().to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// 向 `provider-std` `default` 设置新增或更新自定义上游实例，返回 `(新设置, 需授权的主机名)`。
pub(crate) fn upsert_provider_std_instance(
    settings: &Value,
    id: &str,
    label: &str,
    protocol: &str,
    base_url: &str,
) -> Result<(Value, Option<String>), String> {
    let id = id.trim().to_ascii_lowercase();
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("实例 ID 不能为空且仅允许小写字母、数字与 `-` / `_`".into());
    }
    let base_url = base_url.trim();
    let host = host_from_url(base_url)
        .ok_or_else(|| "Base URL 必须以 https:// 或 http:// 开头".to_string())?;
    let label = if label.trim().is_empty() {
        id.clone()
    } else {
        label.trim().to_string()
    };
    let protocol = match protocol.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai",
    };

    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let entry = json!({
        "id": id,
        "label": label,
        "protocol": protocol,
        "base_url": base_url,
    });
    let instances = next
        .as_object_mut()
        .expect("object")
        .entry("instances")
        .or_insert_with(|| json!([]));
    if !instances.is_array() {
        *instances = json!([]);
    }
    if let Some(arr) = instances.as_array_mut() {
        if let Some(slot) = arr
            .iter_mut()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            *slot = entry;
        } else {
            arr.push(entry);
        }
    }
    Ok((next, Some(host)))
}

/// 从 `provider-std` `default` 设置移除一个自定义实例。
pub(crate) fn remove_provider_std_instance(settings: &Value, id: &str) -> Value {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    if let Some(arr) = next.get_mut("instances").and_then(Value::as_array_mut) {
        arr.retain(|item| item.get("id").and_then(Value::as_str) != Some(id));
    }
    next
}

/// 从 `router-core` `default` 设置解析路由组列表。
pub(crate) fn router_routes_from_settings(settings: &Value) -> Vec<RouterRouteDraft> {
    settings
        .get("routes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    let name = r.get("name")?.as_str()?.trim().to_string();
                    if name.is_empty() {
                        return None;
                    }
                    let strategy = r
                        .get("strategy")
                        .and_then(Value::as_str)
                        .unwrap_or("failover")
                        .to_string();
                    let allow_cross_zone_fallback = r
                        .get("allow_cross_zone_fallback")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let candidates = r
                        .get("candidates")
                        .and_then(Value::as_array)
                        .map(|cands| {
                            cands
                                .iter()
                                .map(|c| {
                                    let is_peer = c.get("target").and_then(Value::as_str)
                                        == Some("peer")
                                        || c.get("plugin").and_then(Value::as_str) == Some("peer");
                                    let mut protocols = Vec::new();
                                    if let Some(ps) = c.get("protocols").and_then(Value::as_array) {
                                        for p in ps {
                                            if let Some(s) = p.as_str() {
                                                protocols.push(s.to_string());
                                            }
                                        }
                                    } else if let Some(p) =
                                        c.get("protocol").and_then(Value::as_str)
                                    {
                                        protocols.push(p.to_string());
                                    }
                                    RouterCandidateDraft {
                                        is_peer,
                                        plugin: c
                                            .get("plugin")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        provider: c
                                            .get("provider")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        pool: c
                                            .get("pool")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        peer_id: c
                                            .get("peer_id")
                                            .and_then(Value::as_str)
                                            .or_else(|| {
                                                is_peer
                                                    .then(|| {
                                                        c.get("provider").and_then(Value::as_str)
                                                    })
                                                    .flatten()
                                            })
                                            .unwrap_or_default()
                                            .to_string(),
                                        model: c
                                            .get("model")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        protocols,
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(RouterRouteDraft {
                        name,
                        strategy,
                        allow_cross_zone_fallback,
                        candidates,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 从 `router-core` `default` 设置解析别名表。
pub(crate) fn router_aliases_from_settings(settings: &Value) -> BTreeMap<String, String> {
    settings
        .get("aliases")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// 将路由组、默认路由与别名写回 `router-core` 设置（保留未知扩展字段）。
pub(crate) fn apply_router_settings(
    settings: &Value,
    routes: &[RouterRouteDraft],
    default_route: Option<&str>,
    aliases: &BTreeMap<String, String>,
) -> Value {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let routes_json: Vec<Value> = routes
        .iter()
        .map(|r| {
            let cands: Vec<Value> = r
                .candidates
                .iter()
                .map(|c| {
                    let mut obj = Map::new();
                    if c.is_peer {
                        obj.insert("target".into(), json!("peer"));
                        obj.insert("peer_id".into(), json!(c.peer_id.trim()));
                        if !c.model.trim().is_empty() {
                            obj.insert("model".into(), json!(c.model.trim()));
                        }
                    } else {
                        obj.insert("plugin".into(), json!(c.plugin.trim()));
                        obj.insert("provider".into(), json!(c.provider.trim()));
                        if !c.pool.trim().is_empty() && c.pool.trim() != c.provider.trim() {
                            obj.insert("pool".into(), json!(c.pool.trim()));
                        }
                        if !c.model.trim().is_empty() {
                            obj.insert("model".into(), json!(c.model.trim()));
                        }
                        if c.protocols.len() == 1 {
                            obj.insert("protocol".into(), json!(c.protocols[0]));
                        } else if c.protocols.len() > 1 {
                            obj.insert("protocols".into(), json!(c.protocols));
                        }
                    }
                    Value::Object(obj)
                })
                .collect();
            let mut obj = Map::new();
            obj.insert("name".into(), json!(r.name.trim()));
            obj.insert(
                "strategy".into(),
                json!(if r.strategy == "round_robin" {
                    "round_robin"
                } else {
                    "failover"
                }),
            );
            if r.allow_cross_zone_fallback {
                obj.insert("allow_cross_zone_fallback".into(), json!(true));
            }
            obj.insert("candidates".into(), Value::Array(cands));
            Value::Object(obj)
        })
        .collect();
    let aliases_map: Map<String, Value> = aliases
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        .map(|(k, v)| (k.trim().to_string(), json!(v.trim())))
        .collect();
    if let Some(obj) = next.as_object_mut() {
        obj.insert("routes".into(), Value::Array(routes_json));
        obj.insert("aliases".into(), Value::Object(aliases_map));
        match default_route.map(str::trim).filter(|s| !s.is_empty()) {
            Some(def) => {
                obj.insert("default_route".into(), json!(def));
            }
            None => {
                obj.remove("default_route");
            }
        }
    }
    next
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
            .map_err(|e| format!("授予出站域名白名单失败：{e}"))?;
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
                    Some(count) => format!("{} 已添加，连通测试读取到 {count} 个工具", added.id),
                    None => format!("{} 已添加，连通测试未通过或当前插件未提供探活", added.id),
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
            .map(|_| Response::Added(format!("已移除 MCP 服务「{id}」并清理关联凭据池")))
            .map_err(|e| e.to_string()),
        Request::AddPoolKey { plugin, pool, req } => admin
            .add_pool_key(&plugin, &pool, &req)
            .await
            .map(|_| Response::Added(format!("已向 {plugin}/{pool} 添加凭据")))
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
                        format!("已轮换 {plugin}/{pool} 凭据 #{key_id} 并重置健康状态")
                    } else {
                        format!("已更新 {plugin}/{pool} 凭据 #{key_id} 配置")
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
            .map(|_| Response::Added(format!("已完成 {plugin}/{provider} 账号登录并加密保存凭据")))
            .map_err(|e| e.to_string()),
        Request::SaveSearchSources { plugin_id, sources } => {
            let custom_hosts = custom_search_hosts(&sources);
            match ensure_hosts_granted(admin, &plugin_id, &custom_hosts).await {
                Ok(()) => {
                    if plugin_id == "mcp-hub" {
                        let dto = search_sources_to_dto(&sources);
                        admin
                            .put_mcp_search(&dto)
                            .await
                            .map(|_| Response::Added("联网搜索源配置已保存".into()))
                            .map_err(|e| e.to_string())
                    } else {
                        let current = admin
                            .settings(&plugin_id, "default")
                            .await
                            .unwrap_or_else(|_| json!({}));
                        let next = apply_search_sources_to_settings(&current, &sources);
                        admin
                            .put_settings(&plugin_id, "default", &next)
                            .await
                            .map(|_| Response::Added("联网搜索源配置已保存".into()))
                            .map_err(|e| e.to_string())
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
                .map(|_| Response::Added(format!("已删除自定义供应商实例「{id}」")))
                .map_err(|e| e.to_string())
        }
        Request::SaveRouterSettings(next) => admin
            .put_settings("router-core", "default", &next)
            .await
            .map(|_| Response::Added("模型路由与默认模型配置已保存".into()))
            .map_err(|e| e.to_string()),
        Request::SkillsSearch { query, force } => {
            if let Ok(page) = host.cached_skill_search(&query)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mcp_servers_json_extracts_custom_and_bearer_headers() {
        let raw = r#"{
            "mcpServers": {
                "context7": {
                    "url": "https://mcp.context7.com/mcp",
                    "headers": {
                        "CONTEXT7_API_KEY": "ctx7sk-abc"
                    }
                },
                "github": {
                    "httpUrl": "https://api.githubcopilot.com/mcp",
                    "headers": {
                        "Authorization": "Bearer ghp_secret_99"
                    }
                },
                "local-stdio": {
                    "command": "npx",
                    "args": ["-y", "demo"]
                }
            }
        }"#;
        let parsed = parse_mcp_servers_json(raw, Some("mcp-hub".into()), vec!["claude".into()])
            .expect("parse");
        assert_eq!(parsed.len(), 2);
        let ctx7 = parsed
            .iter()
            .find(|s| s.id.as_deref() == Some("context7"))
            .expect("ctx7");
        assert_eq!(ctx7.auth_headers.len(), 1);
        assert_eq!(ctx7.auth_headers[0].name, "CONTEXT7_API_KEY");
        assert!(!ctx7.auth_headers[0].bearer);
        assert_eq!(ctx7.auth_headers[0].secret.as_deref(), Some("ctx7sk-abc"));

        let gh = parsed
            .iter()
            .find(|s| s.id.as_deref() == Some("github"))
            .expect("gh");
        assert_eq!(gh.auth_headers[0].name, "Authorization");
        assert!(gh.auth_headers[0].bearer);
        assert_eq!(gh.auth_headers[0].secret.as_deref(), Some("ghp_secret_99"));

        let stdio_only = r#"{"mcpServers":{"x":{"command":"uvx"}}}"#;
        assert!(parse_mcp_servers_json(stdio_only, None, vec![]).is_err());
    }

    #[test]
    fn search_sources_and_router_settings_roundtrip() {
        let initial = json!({
            "servers": [{"id": "context7", "url": "https://mcp.context7.com/mcp"}],
            "search": {"sources": ["anysearch", {"id": "tavily", "kind": "tavily", "enabled": false}]}
        });
        let list = search_sources_from_settings(&initial);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "anysearch");
        assert!(list[0].enabled);
        assert_eq!(list[1].id, "tavily");
        assert!(!list[1].enabled);
        let next = apply_search_sources_to_settings(&initial, &list);
        assert_eq!(next["servers"], initial["servers"]);
        assert_eq!(search_sources_from_settings(&next), list);

        let r0 = json!({
            "routes": [
                {
                    "name": "MiniMax-M4",
                    "strategy": "failover",
                    "candidates": [{"plugin": "provider-minimax", "provider": "minimax-cn", "model": "MiniMax-M4"}]
                }
            ],
            "aliases": {"fast": "MiniMax-M4"},
            "default_route": "MiniMax-M4"
        });
        let routes = router_routes_from_settings(&r0);
        let aliases = router_aliases_from_settings(&r0);
        assert_eq!(routes.len(), 1);
        assert_eq!(aliases.get("fast").map(String::as_str), Some("MiniMax-M4"));
        let r1 = apply_router_settings(&r0, &routes, Some("MiniMax-M4"), &aliases);
        assert_eq!(router_routes_from_settings(&r1), routes);
        assert_eq!(r1["default_route"], "MiniMax-M4");
    }

    #[test]
    fn upsert_provider_std_instance_validates_and_extracts_host() {
        let (next, host) = upsert_provider_std_instance(
            &json!({}),
            "deepseek",
            "DeepSeek",
            "openai",
            "https://api.deepseek.com/v1",
        )
        .expect("upsert");
        assert_eq!(host.as_deref(), Some("api.deepseek.com"));
        assert_eq!(next["instances"][0]["id"], "deepseek");
        let after = remove_provider_std_instance(&next, "deepseek");
        assert!(after["instances"].as_array().expect("arr").is_empty());
    }

    #[test]
    fn mcp_dedup_matches_url_canonical_id_and_registry_slug() {
        assert_eq!(
            normalize_mcp_url("HTTPS://MCP.Context7.com:443/mcp/"),
            "https://mcp.context7.com/mcp"
        );
        assert_eq!(canonical_mcp_slug("io.github.upstash/context7"), "context7");
        assert_eq!(canonical_mcp_slug("upstash/context7-mcp"), "context7");
        assert_eq!(canonical_mcp_slug("com.notion/mcp"), "notion");

        let installed = vec![McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "context7".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.com/mcp".into(),
            auth_pool: None,
            auth_headers: vec![],
            source: Some(json!({"kind": "manual"})),
        }];
        // 搜索黄页命中 io.github.upstash/context7
        assert!(
            find_installed_mcp_server(
                &installed,
                None,
                None,
                Some("io.github.upstash/context7"),
                Some("Context7")
            )
            .is_some()
        );
        // 手动添加相同地址（大小写与末尾斜杠不同）
        assert!(
            find_installed_mcp_server(
                &installed,
                None,
                Some("https://MCP.CONTEXT7.COM/mcp/"),
                None,
                None
            )
            .is_some()
        );
        // 粘贴 JSON 含规范等价 ID mcp-context7
        assert!(
            find_installed_mcp_server(
                &installed,
                Some("mcp-context7"),
                Some("https://other.example.com/mcp"),
                None,
                None
            )
            .is_some()
        );
        // 不相关服务不误判
        assert!(
            find_installed_mcp_server(
                &installed,
                Some("github"),
                Some("https://api.githubcopilot.com/mcp"),
                Some("com.github/github-mcp-server"),
                Some("GitHub")
            )
            .is_none()
        );
    }

    #[test]
    fn search_sources_to_dto_and_custom_hosts_extraction() {
        let sources = vec![
            SearchSourceDraft {
                id: "anysearch".into(),
                kind: "anysearch".into(),
                base_url: "https://api.anysearch.com".into(),
                pool: None,
                enabled: true,
            },
            SearchSourceDraft {
                id: "my-searx".into(),
                kind: "searxng".into(),
                base_url: "https://search.corp.example:8443/search".into(),
                pool: None,
                enabled: true,
            },
        ];
        let dto = search_sources_to_dto(&sources);
        assert_eq!(dto.sources.len(), 2);
        assert_eq!(dto.sources[0].base_url, None);
        assert_eq!(
            dto.sources[1].base_url.as_deref(),
            Some("https://search.corp.example:8443/search")
        );
        assert_eq!(
            custom_search_hosts(&sources),
            vec!["search.corp.example".to_string()]
        );
        assert_eq!(
            custom_search_dto_hosts(&dto),
            vec!["search.corp.example".to_string()]
        );
    }
}
