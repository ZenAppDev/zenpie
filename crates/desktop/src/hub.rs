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

/// Built-in WebSearch engine catalog metadata (shared by `matrix.rs` and `key_sheet.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchKindSpec {
    pub(crate) kind: &'static str,
    pub(crate) display_name: &'static str,
    pub(crate) option_label: &'static str,
    pub(crate) default_base_url: &'static str,
    pub(crate) supports_extract: bool,
    pub(crate) allows_anonymous: bool,
    /// Whether users commonly add multiple independent instances of this engine (e.g. self-hosted SearXNG).
    pub(crate) multi_instance: bool,
}

/// Authoritative list of WebSearch engine kinds supported by the MCP Hub (`Slot::Mcp`).
pub(crate) const SEARCH_KIND_SPECS: [SearchKindSpec; 5] = [
    SearchKindSpec {
        kind: "anysearch",
        display_name: "AnySearch",
        option_label: "AnySearch（支持免密钥搜索与网页抓取）",
        default_base_url: "https://api.anysearch.com",
        supports_extract: true,
        allows_anonymous: true,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "tavily",
        display_name: "Tavily",
        option_label: "Tavily（支持搜索与网页抓取）",
        default_base_url: "https://api.tavily.com",
        supports_extract: true,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "exa",
        display_name: "Exa",
        option_label: "Exa（支持搜索与网页抓取）",
        default_base_url: "https://api.exa.ai",
        supports_extract: true,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "brave",
        display_name: "Brave Search",
        option_label: "Brave Search（仅搜索）",
        default_base_url: "https://api.search.brave.com",
        supports_extract: false,
        allows_anonymous: false,
        multi_instance: false,
    },
    SearchKindSpec {
        kind: "searxng",
        display_name: "SearXNG",
        option_label: "SearXNG（自建实例）",
        default_base_url: "",
        supports_extract: false,
        allows_anonymous: true,
        multi_instance: true,
    },
];

pub(crate) fn search_kind_spec(kind: &str) -> Option<&'static SearchKindSpec> {
    SEARCH_KIND_SPECS
        .iter()
        .find(|spec| spec.kind.eq_ignore_ascii_case(kind.trim()))
}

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
        search_kind_spec(&self.kind).is_some_and(|s| s.supports_extract)
    }

    pub(crate) fn allows_anonymous(&self) -> bool {
        search_kind_spec(&self.kind).is_some_and(|s| s.allows_anonymous)
    }

    pub(crate) fn effective_pool(&self) -> Option<&str> {
        self.pool
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }

    /// KeyPool name to display & bind keys against: preserves explicit `None` only for engines that
    /// support anonymous access (`anysearch` / `searxng`), falling back to `self.id` for key-required
    /// engines so cards never falsely report anonymous mode or hide the Add Key action.
    pub(crate) fn required_or_effective_pool(&self) -> Option<&str> {
        self.effective_pool().or_else(|| {
            (!self.allows_anonymous())
                .then_some(self.id.trim())
                .filter(|s| !s.is_empty())
        })
    }
}

/// `router-core` 路由候选项草稿模型（本机 `provider` 或单跳 `peer`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RouterCandidateDraft {
    pub(crate) id: Option<String>,
    pub(crate) description: Option<String>,
    /// 仅显式写了 `supports_images` 时为 `Some`，写回时原样保留。
    pub(crate) supports_images: Option<bool>,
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
    pub(crate) auto_discovered: bool,
    pub(crate) decision: Option<Value>,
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
    search_kind_spec(kind).map_or("", |s| s.default_base_url)
}

/// Whether `kind` is already configured in `existing` (optionally ignoring `ignore_index` when editing).
pub(crate) fn is_search_kind_added(
    existing: &[SearchSourceDraft],
    kind: &str,
    ignore_index: Option<usize>,
) -> bool {
    existing.iter().enumerate().any(|(i, s)| {
        ignore_index != Some(i)
            && (s.kind.eq_ignore_ascii_case(kind) || s.id.eq_ignore_ascii_case(kind))
    })
}

/// Indices into [`SEARCH_KIND_SPECS`] that may be selected in Add (`edit_index = None`) or Edit mode.
///
/// Already-added single-instance cloud engines (`anysearch`, `tavily`, `exa`, `brave`) are excluded
/// in Add mode so users never see already-added engines presented as fresh defaults; multi-instance
/// engines (`searxng`) remain selectable with an auto-suffixed unique ID.
pub(crate) fn selectable_search_kinds(
    existing: &[SearchSourceDraft],
    edit_index: Option<usize>,
) -> Vec<usize> {
    let editing_kind = edit_index
        .and_then(|i| existing.get(i))
        .map(|s| s.kind.as_str());
    SEARCH_KIND_SPECS
        .iter()
        .enumerate()
        .filter_map(|(idx, spec)| {
            let is_current = editing_kind.is_some_and(|k| k.eq_ignore_ascii_case(spec.kind));
            if is_current
                || spec.multi_instance
                || !is_search_kind_added(existing, spec.kind, edit_index)
            {
                Some(idx)
            } else {
                None
            }
        })
        .collect()
}

/// Display names of single-instance built-in engines that are already present in `existing`.
pub(crate) fn already_added_single_instance_names(
    existing: &[SearchSourceDraft],
    ignore_index: Option<usize>,
) -> Vec<&'static str> {
    SEARCH_KIND_SPECS
        .iter()
        .filter(|spec| {
            !spec.multi_instance && is_search_kind_added(existing, spec.kind, ignore_index)
        })
        .map(|spec| spec.display_name)
        .collect()
}

/// Choose the initial `SEARCH_KIND_SPECS` index when opening the Add Search Source sheet.
///
/// Honors `preset_kind` only when it is selectable; otherwise picks the first unadded built-in
/// engine, falling back to `searxng` once all single-instance cloud engines are already added.
pub(crate) fn default_add_search_kind_index(
    existing: &[SearchSourceDraft],
    preset_kind: Option<&str>,
) -> usize {
    let selectable = selectable_search_kinds(existing, None);
    if let Some(pk) = preset_kind
        && let Some(idx) = SEARCH_KIND_SPECS
            .iter()
            .position(|s| s.kind.eq_ignore_ascii_case(pk))
        && selectable.contains(&idx)
    {
        return idx;
    }
    selectable
        .first()
        .copied()
        .unwrap_or(SEARCH_KIND_SPECS.len() - 1)
}

/// Generate a guaranteed non-colliding lowercase source ID (e.g. `tavily`, `searxng`, `searxng-2`).
pub(crate) fn next_unique_search_source_id(existing: &[SearchSourceDraft], kind: &str) -> String {
    let base = kind.trim().to_ascii_lowercase();
    let base = if base.is_empty() {
        "search".to_string()
    } else {
        base
    };
    if !existing.iter().any(|s| s.id.eq_ignore_ascii_case(&base)) {
        return base;
    }
    for n in 2usize..=999 {
        let candidate = format!("{base}-{n}");
        if !existing
            .iter()
            .any(|s| s.id.eq_ignore_ascii_case(&candidate))
        {
            return candidate;
        }
    }
    format!("{base}-custom")
}

/// Default KeyPool name for a newly selected search engine kind & ID.
pub(crate) fn default_search_pool_for(kind: &str, id: &str) -> String {
    if kind.eq_ignore_ascii_case("searxng") {
        String::new()
    } else {
        id.trim().to_string()
    }
}

/// Validate form inputs and build a normalized [`SearchSourceDraft`] for Add or Edit mode.
///
/// Enforces non-empty whitespace-free IDs, case-insensitive ID uniqueness across both Add and Edit,
/// duplicate single-instance engine protection, required SearXNG URL, valid `http(s)://` URL host,
/// and non-empty KeyPool defaults for key-required engines (`tavily` / `exa` / `brave`).
pub(crate) fn validate_and_build_search_source(
    existing: &[SearchSourceDraft],
    edit_index: Option<usize>,
    raw_kind: &str,
    raw_id: &str,
    raw_base_url: &str,
    raw_pool: &str,
    enabled: bool,
) -> Result<SearchSourceDraft, String> {
    let kind = raw_kind.trim().to_ascii_lowercase();
    let id = raw_id.trim().to_string();
    let base_url_trimmed = raw_base_url.trim().to_string();
    let pool_trimmed = raw_pool.trim().to_string();

    if id.is_empty() {
        return Err("搜索源标识不能为空".into());
    }
    if id.chars().any(char::is_whitespace) {
        return Err("搜索源标识不能包含空格".into());
    }
    if existing
        .iter()
        .enumerate()
        .any(|(i, s)| edit_index != Some(i) && s.id.eq_ignore_ascii_case(&id))
    {
        return Err(format!("搜索源标识「{id}」已存在，请更换唯一名称"));
    }

    if let Some(spec) = search_kind_spec(&kind)
        && !spec.multi_instance
        && is_search_kind_added(existing, spec.kind, edit_index)
    {
        return Err(format!(
            "内置引擎「{}」已添加，请在列表中直接编辑该引擎",
            spec.display_name
        ));
    }

    if kind == "searxng" && base_url_trimmed.is_empty() {
        return Err("SearXNG 必须填写自建实例地址".into());
    }

    let base_url = if base_url_trimmed.is_empty() {
        default_search_base_url(&kind).to_string()
    } else if let Some(rest) = base_url_trimmed
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .map(|_| &base_url_trimmed[8..])
    {
        format!("https://{rest}")
    } else if let Some(rest) = base_url_trimmed
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("http://"))
        .map(|_| &base_url_trimmed[7..])
    {
        format!("http://{rest}")
    } else {
        base_url_trimmed
    };
    if base_url.chars().any(char::is_whitespace) || host_from_url(&base_url).is_none() {
        return Err("接口地址必须以 http:// 或 https:// 开头并包含有效主机名".into());
    }

    let allows_anon = search_kind_spec(&kind).is_some_and(|s| s.allows_anonymous);
    let pool = if !pool_trimmed.is_empty() {
        Some(pool_trimmed)
    } else if allows_anon {
        None
    } else {
        // Key-required engines (Tavily / Exa / Brave) always stay bound to a KeyPool so users can add keys.
        Some(id.clone())
    };

    Ok(SearchSourceDraft {
        id,
        kind,
        base_url,
        pool,
        enabled,
    })
}

/// Bind an optional initial API key when adding a non-SearXNG search source.
///
/// If the user entered an API key for an anonymous-capable cloud engine (such as AnySearch) while
/// leaving the KeyPool input empty, automatically binds `draft.pool` to `draft.id` so the pasted
/// key is persisted instead of silently dropped.
pub(crate) fn prepare_search_source_with_initial_key(
    mut draft: SearchSourceDraft,
    is_add: bool,
    raw_secret: Option<&str>,
) -> (SearchSourceDraft, Option<(String, String, String)>) {
    if !is_add || draft.kind.eq_ignore_ascii_case("searxng") {
        return (draft, None);
    }
    let Some(secret) = raw_secret.map(str::trim).filter(|s| !s.is_empty()) else {
        return (draft, None);
    };
    let pool = draft
        .required_or_effective_pool()
        .map(ToString::to_string)
        .unwrap_or_else(|| draft.id.clone());
    draft.pool = Some(pool.clone());
    let label = format!("{} 默认密钥", draft.id);
    (draft, Some((pool, label, secret.to_string())))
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

/// `provider-std` 未配置 `instances` 时自带的实例（与插件 `builtin()` 保持一致）。
///
/// 插件一旦读到非空的 `instances` 就只认其中的实例，所以桌面端第一次写入时要把它们一并写入，
/// 否则用户添加一个自定义中转后，原本可用的内置供应商会从插件里消失。
const PROVIDER_STD_BUILTINS: [(&str, &str, &str); 3] = [
    ("openai", "openai", "https://api.openai.com"),
    ("anthropic", "anthropic", "https://api.anthropic.com"),
    (
        "gemini",
        "gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai",
    ),
];

/// `provider-std` `default` 设置里的一个上游实例（桌面端展示与编辑用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderStdInstance {
    pub(crate) id: String,
    pub(crate) label: String,
    /// 插件设置中的 `kind`：`openai` / `anthropic` / `gemini`。
    pub(crate) protocol: String,
    pub(crate) base_url: String,
}

impl ProviderStdInstance {
    /// 是否是桌面端代为写入的内置实例（同 ID、同协议、同地址），这类实例不算用户自定义的中转。
    pub(crate) fn is_builtin_default(&self) -> bool {
        PROVIDER_STD_BUILTINS.iter().any(|(id, kind, base)| {
            self.id == *id && self.protocol == *kind && self.base_url == *base
        })
    }
}

fn normalize_std_protocol(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai",
    }
}

fn std_instance_entry(label: &str, protocol: &str, base_url: &str) -> Value {
    json!({"kind": protocol, "base_url": base_url, "label": label})
}

/// 读取 `provider-std` 的上游实例。
///
/// 插件契约是以实例 ID 为键的对象，每项带 `kind` 与 `base_url`；旧版桌面端曾写成
/// `[{id, label, protocol, base_url}]` 数组，这里同样读出来，供升级后的界面照常展示。
pub(crate) fn provider_std_instances(settings: &Value) -> Vec<ProviderStdInstance> {
    let text = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let build = |id: &str, v: &Value, protocol_key: &str| {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        let label = text(v, "label");
        Some(ProviderStdInstance {
            id: id.to_string(),
            label: if label.is_empty() {
                id.to_string()
            } else {
                label
            },
            protocol: normalize_std_protocol(&text(v, protocol_key)).to_string(),
            base_url: text(v, "base_url"),
        })
    };
    match settings.get("instances") {
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(id, v)| build(id, v, "kind"))
            .collect(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| build(&text(v, "id"), v, "protocol"))
            .collect(),
        _ => Vec::new(),
    }
}

/// 把旧版桌面端写入的数组格式 `instances` 迁移成插件认的对象格式；无需迁移时返回 `None`。
///
/// 数组格式下插件读不到任何自定义实例、只用内置实例，因此迁移时先写入内置实例再写入原有中转，
/// 迁移后两者都继续可用。
pub(crate) fn migrate_provider_std_settings(settings: &Value) -> Option<Value> {
    if !settings.get("instances").is_some_and(Value::is_array) {
        return None;
    }
    let legacy = provider_std_instances(settings);
    let mut next = settings.clone();
    let mut map = Map::new();
    seed_provider_std_builtins(&mut map);
    for inst in legacy {
        map.insert(
            inst.id,
            std_instance_entry(&inst.label, &inst.protocol, &inst.base_url),
        );
    }
    next["instances"] = Value::Object(map);
    Some(next)
}

fn seed_provider_std_builtins(map: &mut Map<String, Value>) {
    for (id, kind, base) in PROVIDER_STD_BUILTINS {
        map.insert(id.to_string(), std_instance_entry(id, kind, base));
    }
}

/// 取出对象格式的 `instances`（旧数组先迁移）；为空时先写入内置实例，保证新增中转后内置供应商仍在。
fn provider_std_instance_map(settings: &Value) -> (Value, Map<String, Value>) {
    let mut next = match migrate_provider_std_settings(settings) {
        Some(migrated) => migrated,
        None if settings.is_object() => settings.clone(),
        None => json!({}),
    };
    let mut map = match next.get_mut("instances").map(Value::take) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if map.is_empty() {
        seed_provider_std_builtins(&mut map);
    }
    (next, map)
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
    let protocol = normalize_std_protocol(protocol);

    let (mut next, mut map) = provider_std_instance_map(settings);
    map.insert(id, std_instance_entry(&label, protocol, base_url));
    next["instances"] = Value::Object(map);
    Ok((next, Some(host)))
}

/// 从 `provider-std` `default` 设置移除一个自定义实例。
pub(crate) fn remove_provider_std_instance(settings: &Value, id: &str) -> Value {
    let (mut next, mut map) = provider_std_instance_map(settings);
    map.remove(id);
    next["instances"] = Value::Object(map);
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
                    let auto_discovered = r
                        .get("auto_discovered")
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
                                        id: c.get("id").and_then(Value::as_str).map(str::to_string),
                                        description: c
                                            .get("description")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                        supports_images: c
                                            .get("supports_images")
                                            .and_then(Value::as_bool),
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
                    let decision = r.get("decision").filter(|v| !v.is_null()).cloned();
                    Some(RouterRouteDraft {
                        name,
                        strategy,
                        allow_cross_zone_fallback,
                        auto_discovered,
                        decision,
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
                    if let Some(id) = &c.id {
                        obj.insert("id".into(), json!(id));
                    }
                    if let Some(desc) = &c.description {
                        obj.insert("description".into(), json!(desc));
                    }
                    if let Some(images) = c.supports_images {
                        obj.insert("supports_images".into(), json!(images));
                    }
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
            if r.auto_discovered {
                obj.insert("auto_discovered".into(), json!(true));
            }
            if let Some(decision) = &r.decision {
                obj.insert("decision".into(), decision.clone());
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
        Request::SaveSearchSources {
            plugin_id,
            sources,
            initial_api_key,
        } => {
            let custom_hosts = custom_search_hosts(&sources);
            match ensure_hosts_granted(admin, &plugin_id, &custom_hosts).await {
                Ok(()) => {
                    let has_external_mcp = admin.plugins().await.ok().is_some_and(|plugins| {
                        plugins.iter().any(|p| {
                            p.id == plugin_id
                                && matches!(p.state, zenpie_api::PluginState::Active { .. })
                                && p.slots.iter().any(|s| s.slot == "mcp")
                        })
                    });
                    let save_res = if !has_external_mcp && plugin_id == "mcp-hub" {
                        let dto = search_sources_to_dto(&sources);
                        admin.put_mcp_search(&dto).await
                    } else {
                        let current = admin
                            .settings(&plugin_id, "default")
                            .await
                            .unwrap_or_else(|_| json!({}));
                        let next = apply_search_sources_to_settings(&current, &sources);
                        admin.put_settings(&plugin_id, "default", &next).await
                    };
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
                                        "搜索源已保存，但写入 API 密钥失败（可在卡片内重试）：{e}"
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

        let decision_cfg = json!({
            "enabled": true,
            "kind": "systemone",
            "model": "jev-latest",
            "min_confidence": 0.6
        });
        let r0 = json!({
            "routes": [
                {
                    "name": "MiniMax-M4",
                    "strategy": "failover",
                    "decision": decision_cfg,
                    "candidates": [{
                        "id": "mm-primary",
                        "description": "Primary MiniMax candidate",
                        "plugin": "provider-minimax",
                        "provider": "minimax-cn",
                        "model": "MiniMax-M4"
                    }]
                },
                {
                    "name": "baidu/ernie-5.5-flash-preview",
                    "strategy": "failover",
                    "auto_discovered": true,
                    "candidates": [{
                        "plugin": "provider-zenmux",
                        "provider": "zenmux-builder",
                        "model": "baidu/ernie-5.5-flash-preview"
                    }]
                }
            ],
            "aliases": {"fast": "MiniMax-M4"},
            "default_route": "MiniMax-M4"
        });
        let routes = router_routes_from_settings(&r0);
        let aliases = router_aliases_from_settings(&r0);
        assert_eq!(routes.len(), 2);
        assert!(!routes[0].auto_discovered);
        assert!(routes[1].auto_discovered);
        assert_eq!(routes[0].decision.as_ref(), Some(&decision_cfg));
        assert_eq!(routes[0].candidates[0].id.as_deref(), Some("mm-primary"));
        assert_eq!(
            routes[0].candidates[0].description.as_deref(),
            Some("Primary MiniMax candidate")
        );
        assert_eq!(aliases.get("fast").map(String::as_str), Some("MiniMax-M4"));
        let r1 = apply_router_settings(&r0, &routes, Some("MiniMax-M4"), &aliases);
        assert_eq!(router_routes_from_settings(&r1), routes);
        assert!(r1["routes"][0].get("auto_discovered").is_none());
        assert_eq!(r1["routes"][1]["auto_discovered"], true);
        assert_eq!(r1["routes"][0]["decision"], decision_cfg);
        assert_eq!(r1["routes"][0]["candidates"][0]["id"], "mm-primary");
        assert_eq!(
            r1["routes"][0]["candidates"][0]["description"],
            "Primary MiniMax candidate"
        );
        assert_eq!(r1["default_route"], "MiniMax-M4");
    }

    /// provider-std 解析 `instances` 的规则（zenpie-plugins `providers/std/src/lib.rs` 的 `instances()`）：
    /// 只认非空对象，键是实例 ID，`kind` 缺省为 `openai`；不是对象或为空时只有内置的三个实例。
    fn plugin_instances(settings: &Value) -> Vec<(String, String, String)> {
        match settings.get("instances").and_then(Value::as_object) {
            Some(map) if !map.is_empty() => map
                .iter()
                .map(|(id, v)| {
                    let field = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
                    (
                        id.clone(),
                        field("kind").unwrap_or_else(|| "openai".into()),
                        field("base_url").unwrap_or_default(),
                    )
                })
                .collect(),
            _ => PROVIDER_STD_BUILTINS
                .iter()
                .map(|(id, kind, base)| (id.to_string(), kind.to_string(), base.to_string()))
                .collect(),
        }
    }

    fn has(list: &[(String, String, String)], id: &str, kind: &str, base: &str) -> bool {
        list.iter()
            .any(|(i, k, b)| i == id && k == kind && b == base)
    }

    #[test]
    fn upsert_provider_std_instance_validates_and_extracts_host() {
        let (next, host) = upsert_provider_std_instance(
            &json!({}),
            "deepseek",
            "DeepSeek",
            "openai",
            "https://api.deepseek.com",
        )
        .expect("upsert");
        assert_eq!(host.as_deref(), Some("api.deepseek.com"));
        assert_eq!(next["instances"]["deepseek"]["kind"], "openai");
        assert_eq!(next["instances"]["deepseek"]["label"], "DeepSeek");
        let after = remove_provider_std_instance(&next, "deepseek");
        assert!(after["instances"].get("deepseek").is_none());
        assert!(upsert_provider_std_instance(&json!({}), "Bad Id", "", "openai", "x").is_err());
    }

    #[test]
    fn provider_std_instance_added_from_ui_is_seen_by_plugin_and_keeps_builtins() {
        let (next, _) = upsert_provider_std_instance(
            &json!({}),
            "relay",
            "Relay",
            "anthropic",
            "https://relay.example.com/api",
        )
        .expect("upsert");
        let seen = plugin_instances(&next);
        assert!(has(
            &seen,
            "relay",
            "anthropic",
            "https://relay.example.com/api"
        ));
        // 第一次写入时内置实例一并写入，插件里原有的内置供应商不会消失
        assert!(has(&seen, "openai", "openai", "https://api.openai.com"));
        assert!(has(
            &seen,
            "anthropic",
            "anthropic",
            "https://api.anthropic.com"
        ));
        assert_eq!(seen.len(), 4);
        // 界面的「自定义接口」只列用户加的中转
        let custom: Vec<_> = provider_std_instances(&next)
            .into_iter()
            .filter(|i| !i.is_builtin_default())
            .map(|i| i.id)
            .collect();
        assert_eq!(custom, ["relay"]);
    }

    #[test]
    fn provider_std_upsert_keeps_instances_configured_elsewhere() {
        let current = json!({"instances": {
            "relay-openai": {"kind": "openai", "base_url": "https://relay.example.com/api"}
        }});
        let (next, _) = upsert_provider_std_instance(
            &current,
            "relay-anthropic",
            "",
            "anthropic",
            "https://relay.example.com/api",
        )
        .expect("upsert");
        let seen = plugin_instances(&next);
        assert!(has(
            &seen,
            "relay-openai",
            "openai",
            "https://relay.example.com/api"
        ));
        assert!(has(
            &seen,
            "relay-anthropic",
            "anthropic",
            "https://relay.example.com/api"
        ));
        // 已有显式配置时不额外写入内置实例
        assert_eq!(seen.len(), 2);
        assert_eq!(
            next["instances"]["relay-anthropic"]["label"],
            "relay-anthropic"
        );
    }

    #[test]
    fn provider_std_legacy_array_is_read_and_migrated() {
        let legacy = json!({
            "other": 1,
            "instances": [
                {"id": "corp-gw", "label": "Corp", "protocol": "anthropic", "base_url": "https://gw.example.com"},
                {"id": "deepseek", "label": "DeepSeek", "protocol": "openai", "base_url": "https://api.deepseek.com"}
            ]
        });
        // 插件读不到数组里的中转（只剩内置实例），升级前的界面也只认数组
        assert!(!has(
            &plugin_instances(&legacy),
            "corp-gw",
            "anthropic",
            "https://gw.example.com"
        ));
        let read = provider_std_instances(&legacy);
        assert_eq!(read.len(), 2);
        assert_eq!(read[0].id, "corp-gw");
        assert_eq!(read[0].label, "Corp");
        assert_eq!(read[0].protocol, "anthropic");

        let migrated = migrate_provider_std_settings(&legacy).expect("array needs migration");
        assert_eq!(migrated["other"], 1);
        let seen = plugin_instances(&migrated);
        assert!(has(&seen, "corp-gw", "anthropic", "https://gw.example.com"));
        assert!(has(&seen, "deepseek", "openai", "https://api.deepseek.com"));
        assert!(has(&seen, "gemini", "gemini", PROVIDER_STD_BUILTINS[2].2));
        assert_eq!(seen.len(), 5);
        // 迁移后的对象格式不再迁移；没有 instances 时也不动
        assert!(migrate_provider_std_settings(&migrated).is_none());
        assert!(migrate_provider_std_settings(&json!({})).is_none());

        // 在旧数组上直接保存或删除也会先迁移，原有中转不会丢
        let (saved, _) =
            upsert_provider_std_instance(&legacy, "new", "", "openai", "https://n.example.com")
                .expect("upsert");
        assert!(has(
            &plugin_instances(&saved),
            "corp-gw",
            "anthropic",
            "https://gw.example.com"
        ));
        let removed = remove_provider_std_instance(&legacy, "deepseek");
        let seen = plugin_instances(&removed);
        assert!(has(&seen, "corp-gw", "anthropic", "https://gw.example.com"));
        assert!(!seen.iter().any(|(id, _, _)| id == "deepseek"));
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

    #[test]
    fn selectable_search_kinds_hides_added_single_instance_engines_and_dedups_ids() {
        let mk = |id: &str, kind: &str| SearchSourceDraft {
            id: id.into(),
            kind: kind.into(),
            base_url: default_search_base_url(kind).into(),
            pool: Some(id.into()),
            enabled: true,
        };

        // Empty: all 5 kinds selectable, defaults to anysearch.
        assert_eq!(selectable_search_kinds(&[], None), vec![0, 1, 2, 3, 4]);
        assert_eq!(default_add_search_kind_index(&[], None), 0);
        assert!(already_added_single_instance_names(&[], None).is_empty());

        // AnySearch + Tavily already added: only Exa, Brave, SearXNG remain selectable.
        let partial = vec![mk("anysearch", "anysearch"), mk("tavily", "tavily")];
        assert_eq!(selectable_search_kinds(&partial, None), vec![2, 3, 4]);
        assert_eq!(default_add_search_kind_index(&partial, None), 2);
        // Preset for already-added single-instance engine is ignored in Add mode.
        assert_eq!(default_add_search_kind_index(&partial, Some("tavily")), 2);
        assert_eq!(
            already_added_single_instance_names(&partial, None),
            vec!["AnySearch", "Tavily"]
        );

        // Edit mode for Tavily (index 1): keeps Tavily selectable while excluding AnySearch.
        assert_eq!(selectable_search_kinds(&partial, Some(1)), vec![1, 2, 3, 4]);

        // All 4 single-instance cloud engines + 1 SearXNG already added:
        // only SearXNG remains selectable, and next unique ID auto-increments to `searxng-2`.
        let all_five = vec![
            mk("anysearch", "anysearch"),
            mk("tavily", "tavily"),
            mk("exa", "exa"),
            mk("brave", "brave"),
            SearchSourceDraft {
                id: "searxng".into(),
                kind: "searxng".into(),
                base_url: "https://searx.example.com".into(),
                pool: None,
                enabled: true,
            },
        ];
        assert_eq!(selectable_search_kinds(&all_five, None), vec![4]);
        assert_eq!(default_add_search_kind_index(&all_five, None), 4);
        assert_eq!(
            next_unique_search_source_id(&all_five, "searxng"),
            "searxng-2"
        );
    }

    #[test]
    fn validate_and_build_search_source_enforces_uniqueness_urls_and_required_pool() {
        let existing = vec![
            SearchSourceDraft {
                id: "tavily".into(),
                kind: "tavily".into(),
                base_url: "https://api.tavily.com".into(),
                pool: Some("tavily".into()),
                enabled: true,
            },
            SearchSourceDraft {
                id: "searxng".into(),
                kind: "searxng".into(),
                base_url: "https://searx.example.com".into(),
                pool: None,
                enabled: true,
            },
        ];

        // Case-insensitive duplicate ID rejected on Add.
        assert!(
            validate_and_build_search_source(
                &existing,
                None,
                "searxng",
                "Tavily",
                "https://searx2.example.com",
                "",
                true
            )
            .is_err()
        );
        // Case-insensitive duplicate ID rejected on Edit (renaming index 1 to "TAVILY").
        assert!(
            validate_and_build_search_source(
                &existing,
                Some(1),
                "searxng",
                "TAVILY",
                "https://searx.example.com",
                "",
                true
            )
            .is_err()
        );
        // Duplicate single-instance built-in rejected on Add.
        assert!(
            validate_and_build_search_source(
                &existing,
                None,
                "tavily",
                "tavily-2",
                "https://api.tavily.com",
                "tavily-2",
                true
            )
            .is_err()
        );
        // Invalid URL rejected.
        assert!(
            validate_and_build_search_source(
                &existing,
                None,
                "searxng",
                "searxng-2",
                "not-a-url",
                "",
                true
            )
            .is_err()
        );
        // Additional SearXNG instance with unique ID succeeds and keeps anonymous `pool: None`.
        let searx2 = validate_and_build_search_source(
            &existing,
            None,
            "searxng",
            "searxng-2",
            "https://searx2.example.com",
            "",
            true,
        )
        .expect("second searxng valid");
        assert_eq!(searx2.id, "searxng-2");
        assert_eq!(searx2.pool, None);

        // Key-required engine (`exa`) with blank pool defaults pool to its ID so Add Key stays available.
        let exa = validate_and_build_search_source(&existing, None, "exa", "exa", "", "", true)
            .expect("exa valid");
        assert_eq!(exa.base_url, "https://api.exa.ai");
        assert_eq!(exa.pool.as_deref(), Some("exa"));
        assert_eq!(exa.required_or_effective_pool(), Some("exa"));

        // Anonymous engine (`anysearch`) with blank pool stays `None` when no key is pasted.
        let anon = validate_and_build_search_source(
            &existing,
            None,
            "anysearch",
            "anysearch",
            "",
            "",
            true,
        )
        .expect("anysearch valid");
        assert_eq!(anon.pool, None);
        assert_eq!(anon.required_or_effective_pool(), None);

        // Pasting an initial API key on AnySearch automatically binds its KeyPool instead of dropping the key.
        let (bound_anysearch, key_binding) =
            prepare_search_source_with_initial_key(anon, true, Some("  as-live-secret  "));
        assert_eq!(bound_anysearch.pool.as_deref(), Some("anysearch"));
        assert_eq!(
            key_binding,
            Some((
                "anysearch".to_string(),
                "anysearch 默认密钥".to_string(),
                "as-live-secret".to_string()
            ))
        );

        // Switching to SearXNG never submits a hidden initial API key.
        let (searx_unchanged, searx_key) =
            prepare_search_source_with_initial_key(searx2, true, Some("stray-secret"));
        assert_eq!(searx_unchanged.pool, None);
        assert_eq!(searx_key, None);
    }
}
