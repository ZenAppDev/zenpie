//! Official MCP Registry：只读查询、固定版本审阅和经管理面确认的接入。

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{PluginState, mcp_registry as api, paths};
use zenpie_core::config::{GatewayConfig, NewPoolKey};
use zenpie_core::crypto::MasterKey;
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_host::bus::CallContext;
use zenpie_host::catalog_cache::{DETAIL_TTL, SEARCH_TTL};
use zenpie_host::discovery::DiscoveryError;
use zenpie_host::wasm::unwrap_result;
use zenpie_host::{Capabilities, wasm::HttpPolicy};

use super::admin::AdminError;
use super::{GatewayError, Shared};

const REGISTRY: &str = "https://registry.modelcontextprotocol.io/v0.1/servers";
const CURATED_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/ZenAppDev/zenpie-plugins/main/catalogs/mcp-curated.json";
const MAX_CURATED_SERVERS: usize = 256;
const MODULE: &str = "default";
const CURATED_VERSION: &str = "curated";

struct CuratedHeader {
    name: &'static str,
    description: &'static str,
    required: bool,
    bearer: bool,
}

struct CuratedServer {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    url: &'static str,
    host: &'static str,
    headers: &'static [CuratedHeader],
    keywords: &'static [&'static str],
}

const GITHUB_HEADERS: &[CuratedHeader] = &[CuratedHeader {
    name: "authorization",
    description: "GitHub Personal Access Token (PAT，粘贴原始 Token 即可，自动附带 Bearer 前缀)",
    required: true,
    bearer: true,
}];

const CONTEXT7_HEADERS: &[CuratedHeader] = &[CuratedHeader {
    name: "authorization",
    description: "Context7 API Key（选填，填写后可提升限额）",
    required: false,
    bearer: true,
}];

const OPTIONAL_BEARER_HEADERS: &[CuratedHeader] = &[CuratedHeader {
    name: "authorization",
    description: "API Key / 访问令牌（选填，自动附带 Bearer 前缀）",
    required: false,
    bearer: true,
}];

/// 精选官方 Streamable HTTP 远程 MCP 目录：
/// Official MCP Registry 按反向域名字母序分页，导致 `io.github.github/github-mcp-server` 等高频官方服务
/// 被大量 `io.github.*` 社区包淹没；此精选列表用于首屏展示、短词（1-2 字）检索与相关性置顶。
const CURATED_SERVERS: &[CuratedServer] = &[
    CuratedServer {
        name: "io.github.github/github-mcp-server",
        title: "GitHub",
        description: "GitHub 官方远程 MCP：仓库代码搜索、Issue、Pull Request、Actions 与 Release 管理",
        url: "https://api.githubcopilot.com/mcp/",
        host: "api.githubcopilot.com",
        headers: GITHUB_HEADERS,
        keywords: &["github", "gh", "git", "repo", "pr", "issue", "code"],
    },
    CuratedServer {
        name: "io.github.upstash/context7",
        title: "Context7",
        description: "Upstash Context7 官方文档 MCP：实时获取最新版开源库文档与代码示例",
        url: "https://mcp.context7.com/mcp",
        host: "mcp.context7.com",
        headers: CONTEXT7_HEADERS,
        keywords: &[
            "context7",
            "c7",
            "upstash",
            "docs",
            "documentation",
            "library",
        ],
    },
    CuratedServer {
        name: "app.linear/linear",
        title: "Linear",
        description: "Linear 官方远程 MCP：查询与管理 Issue、项目里程碑与团队任务",
        url: "https://mcp.linear.app/mcp",
        host: "mcp.linear.app",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["linear", "issue", "project", "tracker"],
    },
    CuratedServer {
        name: "com.notion/mcp",
        title: "Notion",
        description: "Notion 官方远程 MCP：检索、读取与更新工作区页面和数据库",
        url: "https://mcp.notion.com/mcp",
        host: "mcp.notion.com",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["notion", "wiki", "notes", "docs"],
    },
    CuratedServer {
        name: "com.figma.mcp/mcp",
        title: "Figma",
        description: "Figma 官方远程 MCP：读取设计稿节点、样式变量与组件结构",
        url: "https://mcp.figma.com/mcp",
        host: "mcp.figma.com",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["figma", "design", "ui", "prototype"],
    },
    CuratedServer {
        name: "com.cloudflare.mcp/mcp",
        title: "Cloudflare Docs",
        description: "Cloudflare 官方文档远程 MCP（免鉴权）：查询 Workers / Pages / R2 / D1 文档",
        url: "https://docs.mcp.cloudflare.com/mcp",
        host: "docs.mcp.cloudflare.com",
        headers: &[],
        keywords: &["cloudflare", "cf", "workers", "docs"],
    },
    CuratedServer {
        name: "com.supabase/mcp",
        title: "Supabase",
        description: "Supabase 官方远程 MCP：数据库 Schema、SQL 查询、Edge Functions 与项目管理",
        url: "https://mcp.supabase.com/mcp",
        host: "mcp.supabase.com",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["supabase", "db", "postgres", "database", "sql"],
    },
    CuratedServer {
        name: "com.stripe/mcp",
        title: "Stripe",
        description: "Stripe 官方远程 MCP：账单、支付、订阅与文档查询",
        url: "https://mcp.stripe.com",
        host: "mcp.stripe.com",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["stripe", "payment", "billing"],
    },
    CuratedServer {
        name: "com.vercel/vercel-mcp",
        title: "Vercel",
        description: "Vercel 官方远程 MCP：部署记录、日志、域名与项目配置查询",
        url: "https://mcp.vercel.com",
        host: "mcp.vercel.com",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["vercel", "deploy", "hosting", "nextjs"],
    },
    CuratedServer {
        name: "ai.exa/exa",
        title: "Exa",
        description: "Exa 官方远程 MCP：AI 语义网页搜索与代码上下文检索",
        url: "https://mcp.exa.ai/mcp",
        host: "mcp.exa.ai",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["exa", "search", "web", "ai"],
    },
    CuratedServer {
        name: "io.sentry/sentry",
        title: "Sentry",
        description: "Sentry 官方远程 MCP：线上异常、堆栈追踪与性能告警排查",
        url: "https://mcp.sentry.dev/mcp",
        host: "mcp.sentry.dev",
        headers: OPTIONAL_BEARER_HEADERS,
        keywords: &["sentry", "error", "monitoring", "trace"],
    },
    CuratedServer {
        name: "dev.devin/deepwiki",
        title: "DeepWiki",
        description: "DeepWiki 官方远程 MCP（免鉴权）：读取任意公开 GitHub 仓库的架构文档与问答",
        url: "https://mcp.deepwiki.com/mcp",
        host: "mcp.deepwiki.com",
        headers: &[],
        keywords: &["deepwiki", "github", "repo", "wiki", "code", "docs"],
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CuratedCatalogFile {
    #[serde(default = "curated_schema_v1")]
    schema_version: u32,
    #[serde(default)]
    servers: Vec<CuratedEntry>,
}

const fn curated_schema_v1() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CuratedEntryHeader {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    bearer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CuratedEntry {
    name: String,
    title: String,
    #[serde(default)]
    description: String,
    url: String,
    host: String,
    #[serde(default)]
    headers: Vec<CuratedEntryHeader>,
    #[serde(default)]
    keywords: Vec<String>,
}

impl CuratedEntry {
    fn from_static(s: &CuratedServer) -> Self {
        Self {
            name: s.name.to_string(),
            title: s.title.to_string(),
            description: s.description.to_string(),
            url: s.url.to_string(),
            host: s.host.to_string(),
            headers: s
                .headers
                .iter()
                .map(|h| CuratedEntryHeader {
                    name: h.name.to_string(),
                    description: h.description.to_string(),
                    required: h.required,
                    bearer: h.bearer,
                })
                .collect(),
            keywords: s.keywords.iter().map(|k| (*k).to_string()).collect(),
        }
    }

    fn listing(&self) -> api::Listing {
        api::Listing {
            name: self.name.clone(),
            version: CURATED_VERSION.to_string(),
            title: self.title.clone(),
            description: self.description.clone(),
            streamable_http: true,
        }
    }

    fn matches(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let hay = format!(
            "{} {} {} {} {}",
            self.name.to_ascii_lowercase(),
            self.title.to_ascii_lowercase(),
            self.description.to_ascii_lowercase(),
            self.url.to_ascii_lowercase(),
            self.keywords.join(" ").to_ascii_lowercase()
        );
        query.split_whitespace().all(|tok| hay.contains(tok))
    }

    fn preview(&self) -> api::Preview {
        let listing = self.listing();
        let endpoints = vec![api::Endpoint {
            url: self.url.clone(),
            host: self.host.clone(),
            headers: self
                .headers
                .iter()
                .map(|h| api::HeaderField {
                    name: h.name.clone(),
                    description: h.description.clone(),
                    required: h.required,
                    bearer: h.bearer,
                })
                .collect(),
        }];
        let unavailable: Vec<String> = Vec::new();
        let bytes = serde_json::to_vec(&(&listing, &endpoints, &unavailable)).unwrap_or_default();
        let sha256 = zenpie_host::package::sha256_hex(&bytes);
        api::Preview {
            listing,
            endpoints,
            unavailable,
            sha256,
        }
    }
}

fn compiled_curated_entries() -> Vec<CuratedEntry> {
    CURATED_SERVERS
        .iter()
        .map(CuratedEntry::from_static)
        .collect()
}

fn curated_catalog_url() -> Url {
    Url::parse(CURATED_CATALOG_URL).expect("官方精选 MCP 黄页 URL")
}

/// 校验并解析 GitHub 托管的 `catalogs/mcp-curated.json`：仅放行合法 HTTPS 端点、安全请求头且与 `host` 一致的条目。
fn parse_curated_catalog(body: &Value) -> Result<Vec<CuratedEntry>, DiscoveryError> {
    let parsed: CuratedCatalogFile =
        serde_json::from_value(body.clone()).map_err(|e| DiscoveryError::Index(e.to_string()))?;
    if parsed.schema_version != 1 {
        return Err(DiscoveryError::Index(format!(
            "不支持的精选 MCP 黄页版本 {}",
            parsed.schema_version
        )));
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in parsed.servers.into_iter().take(MAX_CURATED_SERVERS) {
        let name = raw.name.trim().to_string();
        if !valid_record(&name, "1.0.0") || !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let Ok(url) = Url::parse(raw.url.trim()) else {
            continue;
        };
        let Some(parsed_host) = url
            .host_str()
            .map(|h| h.trim_start_matches('[').trim_end_matches(']').to_owned())
        else {
            continue;
        };
        let declared_host = raw.host.trim();
        if url.scheme() != "https"
            || url.fragment().is_some()
            || (!declared_host.is_empty() && !declared_host.eq_ignore_ascii_case(&parsed_host))
            || parsed_host
                .trim_end_matches('.')
                .eq_ignore_ascii_case("localhost")
            || parsed_host.trim_end_matches('.').ends_with(".localhost")
            || HttpPolicy::default()
                .check(
                    url.as_str(),
                    &Capabilities::default(),
                    std::slice::from_ref(&parsed_host),
                )
                .is_err()
        {
            continue;
        }
        let mut hdr_seen = BTreeSet::new();
        let mut headers = Vec::new();
        let mut headers_ok = true;
        for h in raw.headers.into_iter().take(16) {
            let hname = h.name.trim().to_ascii_lowercase();
            if !safe_header(&hname) || !hdr_seen.insert(hname.clone()) {
                headers_ok = false;
                break;
            }
            headers.push(CuratedEntryHeader {
                name: hname,
                description: clean_text(&h.description, 240),
                required: h.required,
                bearer: h.bearer,
            });
        }
        if !headers_ok {
            continue;
        }
        let title = clean_text(raw.title.trim(), 120);
        if title.is_empty() {
            continue;
        }
        let description = clean_text(raw.description.trim(), 360);
        let keywords = raw
            .keywords
            .into_iter()
            .take(24)
            .map(|k| clean_text(k.trim(), 64).to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        out.push(CuratedEntry {
            name,
            title,
            description,
            url: url.to_string(),
            host: parsed_host,
            headers,
            keywords,
        });
    }
    if out.is_empty() {
        return Err(DiscoveryError::Index(
            "精选 MCP 黄页为空或全部条目未通过安全校验".into(),
        ));
    }
    Ok(out)
}

async fn load_curated_entries(s: &Shared, cache_only: bool, force: bool) -> Vec<CuratedEntry> {
    let url = curated_catalog_url();
    if cache_only {
        return s
            .mcp_catalog
            .read(&url, DETAIL_TTL, parse_curated_catalog)
            .map(|snap| snap.data)
            .unwrap_or_else(compiled_curated_entries);
    }
    let http = s.http_client();
    s.mcp_catalog
        .sync(&http, &url, DETAIL_TTL, force, parse_curated_catalog)
        .await
        .map(|snap| snap.data)
        .unwrap_or_else(|_| compiled_curated_entries())
}

fn curated_matches_in(entries: &[CuratedEntry], query: &str) -> Vec<api::Listing> {
    entries
        .iter()
        .filter(|s| s.matches(query))
        .map(CuratedEntry::listing)
        .collect()
}

fn curated_preview_in(entries: &[CuratedEntry], req: &api::PreviewRequest) -> Option<api::Preview> {
    if req.version != CURATED_VERSION {
        return None;
    }
    entries
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(&req.name))
        .map(CuratedEntry::preview)
}

#[cfg(test)]
fn curated_matches(query: &str) -> Vec<api::Listing> {
    curated_matches_in(&compiled_curated_entries(), query)
}

#[cfg(test)]
fn curated_preview(req: &api::PreviewRequest) -> Option<api::Preview> {
    curated_preview_in(&compiled_curated_entries(), req)
}

fn matches_listing_query(item: &api::Listing, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {}",
        item.name.to_lowercase(),
        item.title.to_lowercase(),
        item.description.to_lowercase()
    );
    query.split_whitespace().all(|tok| hay.contains(tok))
}

fn rank_registry_listings(items: &mut [api::Listing], query: &str) {
    if query.is_empty() {
        items.sort_by_key(|item| !item.streamable_http);
        return;
    }
    items.sort_by_key(|item| {
        let slug = super::mcp_servers::canonical_mcp_slug(&item.name);
        let title_low = item.title.to_lowercase();
        let tail_low = item
            .name
            .rsplit('/')
            .next()
            .unwrap_or(&item.name)
            .to_lowercase();
        let tier = if slug == query || title_low == query {
            0u8
        } else if title_low.contains(query) || tail_low.contains(query) {
            1u8
        } else {
            2u8
        };
        (tier, !item.streamable_http)
    });
}

fn merge_curated_and_registry(
    curated: Vec<api::Listing>,
    mut remote: Vec<api::Listing>,
    query: &str,
) -> Vec<api::Listing> {
    rank_registry_listings(&mut remote, query);
    let mut out = Vec::with_capacity(curated.len() + remote.len());
    let mut seen = BTreeSet::new();

    for c in curated {
        let key = c.name.to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        // 若 Official Registry 同次查询已返回该官方服务的最新版本号且支持 Streamable HTTP，则采用其最新条目并保留置顶顺序
        if let Some(pos) = remote
            .iter()
            .position(|r| r.name.eq_ignore_ascii_case(&c.name) && r.streamable_http)
        {
            out.push(remote.remove(pos));
        } else {
            out.push(c);
        }
    }

    for r in remote {
        let key = r.name.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(r);
        }
    }
    out
}

type ResultJson<T> = Result<Json<T>, AdminError>;

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(
            paths::MCP_REGISTRY_SEARCH,
            get(search_query).post(search_json),
        )
        .route(paths::MCP_REGISTRY_PREVIEW, post(preview))
        .route(paths::MCP_REGISTRY_CONFIRM, post(confirm))
}

fn invalid(message: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", message)
}

fn registry_error(error: DiscoveryError) -> AdminError {
    AdminError::new(
        StatusCode::BAD_GATEWAY,
        "registry_unavailable",
        error.to_string(),
    )
}

#[derive(Deserialize)]
struct SearchResponse {
    servers: Vec<Record>,
    metadata: Option<PageMetadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageMetadata {
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct Record {
    server: Server,
    #[serde(rename = "_meta", default)]
    meta: Value,
}

#[derive(Deserialize)]
struct Server {
    name: String,
    version: String,
    title: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    remotes: Vec<Remote>,
    #[serde(default)]
    packages: Vec<Value>,
}

#[derive(Deserialize)]
struct Remote {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    #[serde(default)]
    headers: Vec<Header>,
    #[serde(default)]
    variables: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Header {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    is_required: bool,
    value: Option<String>,
}

fn clean_text(text: &str, limit: usize) -> String {
    text.chars().filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}')).take(limit).collect()
}

impl Record {
    fn active(&self) -> bool {
        self.meta["io.modelcontextprotocol.registry/official"]["status"]
            .as_str()
            .is_none_or(|status| status == "active")
    }

    fn listing(&self) -> api::Listing {
        let s = &self.server;
        api::Listing {
            name: s.name.clone(),
            version: s.version.clone(),
            title: clean_text(
                s.title
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&s.name),
                120,
            ),
            description: clean_text(&s.description, 360),
            streamable_http: s.remotes.iter().any(|r| r.kind == "streamable-http"),
        }
    }
}

fn server_path_part(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
}

fn valid_record(name: &str, version: &str) -> bool {
    let Some((namespace, server)) = name.split_once('/') else {
        return false;
    };
    server_path_part(namespace, 128)
        && server_path_part(server, 128)
        && server_path_part(version, 128)
        && version != "latest"
}

fn search_url(query: &str, cursor: Option<&str>) -> Url {
    let mut url = Url::parse(REGISTRY).expect("官方 Registry URL");
    url.query_pairs_mut()
        .append_pair("limit", "30")
        .append_pair("version", "latest");
    if !query.is_empty() {
        url.query_pairs_mut().append_pair("search", query);
    }
    if let Some(cursor) = cursor {
        url.query_pairs_mut().append_pair("cursor", cursor);
    }
    url
}

fn parse_search(body: &Value) -> Result<(Vec<api::Listing>, Option<String>), DiscoveryError> {
    let result: SearchResponse =
        serde_json::from_value(body.clone()).map_err(|e| DiscoveryError::Index(e.to_string()))?;
    Ok((
        result
            .servers
            .iter()
            .filter(|r| r.active() && valid_record(&r.server.name, &r.server.version))
            .map(Record::listing)
            .collect(),
        result
            .metadata
            .and_then(|m| m.next_cursor)
            .filter(|c| c.len() <= 1024),
    ))
}

async fn search_query(
    State(s): State<Arc<Shared>>,
    Query(req): Query<api::Search>,
) -> ResultJson<api::SearchPage> {
    search(&s, req).await
}

async fn search_json(
    State(s): State<Arc<Shared>>,
    Json(req): Json<api::Search>,
) -> ResultJson<api::SearchPage> {
    search(&s, req).await
}

async fn search(s: &Shared, req: api::Search) -> ResultJson<api::SearchPage> {
    let query = req
        .query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if query.len() > 256 || req.cursor.as_ref().is_some_and(|c| c.len() > 1024) {
        return Err(invalid("搜索词或游标过长"));
    }
    // Official MCP Registry 上游对 < 3 字符的 `search` 参数返回 HTTP 422；
    // 对 1–2 字符短词，直接命中内置精选官方目录 + 本地过滤已缓存目录，零 422 报错且不设前端字数门槛。
    let upstream_rejects_short =
        !query.is_empty() && query.chars().filter(|c| !c.is_whitespace()).count() < 3;
    let curated = if req.cursor.is_none() {
        let entries =
            load_curated_entries(s, req.cache_only || upstream_rejects_short, req.force).await;
        curated_matches_in(&entries, &query)
    } else {
        Vec::new()
    };

    let url = search_url(
        if upstream_rejects_short { "" } else { &query },
        if upstream_rejects_short {
            None
        } else {
            req.cursor.as_deref()
        },
    );

    let remote_outcome = if req.cache_only || upstream_rejects_short {
        Ok(s.mcp_catalog
            .read(&url, SEARCH_TTL, parse_search)
            .or_else(|| {
                if req.cursor.is_some() || query.is_empty() {
                    return None;
                }
                let mut cached =
                    s.mcp_catalog
                        .read(&search_url("", None), SEARCH_TTL, parse_search)?;
                cached
                    .data
                    .0
                    .retain(|item| matches_listing_query(item, &query));
                cached.data.1 = None;
                Some(cached)
            }))
    } else {
        let http = s.http_client();
        match s
            .mcp_catalog
            .sync(&http, &url, SEARCH_TTL, req.force, parse_search)
            .await
        {
            Ok(res) => Ok(Some(res)),
            Err(err) => Err(err),
        }
    };

    match remote_outcome {
        Ok(Some(result)) => {
            let (mut remote_items, mut next_cursor) = result.data;
            if upstream_rejects_short {
                remote_items.retain(|item| matches_listing_query(item, &query));
                next_cursor = None;
            }
            let items = if req.cursor.is_none() {
                merge_curated_and_registry(curated, remote_items, &query)
            } else {
                rank_registry_listings(&mut remote_items, &query);
                remote_items
            };
            Ok(Json(api::SearchPage {
                items,
                next_cursor,
                fetched_at: Some(result.fetched_at),
                stale: result.stale,
                offline: result.offline,
            }))
        }
        Ok(None) => Ok(Json(api::SearchPage {
            items: curated,
            next_cursor: None,
            fetched_at: Some(zenpie_x::now_unix_secs()),
            stale: false,
            offline: false,
        })),
        Err(err) => {
            if !curated.is_empty() {
                Ok(Json(api::SearchPage {
                    items: curated,
                    next_cursor: None,
                    fetched_at: Some(zenpie_x::now_unix_secs()),
                    stale: true,
                    offline: true,
                }))
            } else {
                Err(registry_error(err))
            }
        }
    }
}

fn safe_header(name: &str) -> bool {
    HeaderName::from_bytes(name.as_bytes()).is_ok()
        && !matches!(
            name,
            "host"
                | "content-type"
                | "content-length"
                | "accept"
                | "connection"
                | "transfer-encoding"
                | "upgrade"
                | "te"
                | "trailer"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authorization"
                | "mcp-session-id"
                | "mcp-protocol-version"
        )
}

fn endpoint(remote: &Remote) -> Option<api::Endpoint> {
    if remote.kind != "streamable-http"
        || remote.url.len() > 2048
        || remote.url.contains(['{', '}'])
        || !remote.variables.is_null() && remote.variables.as_object().is_none_or(|v| !v.is_empty())
        || remote.headers.len() > 16
    {
        return None;
    }
    let url = Url::parse(&remote.url).ok()?;
    let host = url
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    if url.fragment().is_some()
        || host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
        || host.trim_end_matches('.').ends_with(".localhost")
    {
        return None;
    }
    HttpPolicy::default()
        .check(
            url.as_str(),
            &Capabilities::default(),
            std::slice::from_ref(&host),
        )
        .ok()?;
    let mut seen = BTreeSet::new();
    let mut headers = Vec::new();
    for header in &remote.headers {
        let name = header.name.to_ascii_lowercase();
        if !safe_header(&name) || !seen.insert(name.clone()) {
            return None;
        }
        let bearer = header
            .value
            .as_deref()
            .is_some_and(|v| v.starts_with("Bearer {") && v.ends_with('}'))
            || (name == "authorization"
                && header.value.is_none()
                && !header.description.to_ascii_lowercase().contains("basic"));
        headers.push(api::HeaderField {
            name,
            description: clean_text(&header.description, 240),
            required: header.is_required,
            bearer,
        });
    }
    Some(api::Endpoint {
        url: url.to_string(),
        host,
        headers,
    })
}

fn parse_preview(req: &api::PreviewRequest, body: &Value) -> Result<api::Preview, DiscoveryError> {
    let record: Record =
        serde_json::from_value(body.clone()).map_err(|e| DiscoveryError::Index(e.to_string()))?;
    if !record.active() || record.server.name != req.name || record.server.version != req.version {
        return Err(DiscoveryError::Index(
            "服务已停用，或 Registry 返回了其他版本".into(),
        ));
    }
    let mut unavailable = BTreeSet::new();
    let mut endpoints = Vec::new();
    let mut urls = BTreeSet::new();
    for remote in &record.server.remotes {
        if let Some(endpoint) = endpoint(remote) {
            if urls.insert(endpoint.url.clone()) {
                endpoints.push(endpoint);
            }
        } else {
            unavailable.insert(match remote.kind.as_str() {
                "sse" => "旧版 SSE 传输".to_owned(),
                "streamable-http" => "需配置 URL 变量或不符合 HTTPS 接入要求的端点".to_owned(),
                _ => "未识别的远程传输".to_owned(),
            });
        }
    }
    if !record.server.packages.is_empty() {
        unavailable.insert("本机 stdio 安装包".into());
    }
    let listing = record.listing();
    let unavailable: Vec<_> = unavailable.into_iter().collect();
    let bytes = serde_json::to_vec(&(&listing, &endpoints, &unavailable))
        .map_err(|e| DiscoveryError::Index(e.to_string()))?;
    let sha256 = zenpie_host::package::sha256_hex(&bytes);
    Ok(api::Preview {
        listing,
        endpoints,
        unavailable,
        sha256,
    })
}

fn detail_url(req: &api::PreviewRequest) -> Result<Url, AdminError> {
    if !valid_record(&req.name, &req.version) {
        return Err(invalid("请选择明确的 MCP 服务版本"));
    }
    let mut url = Url::parse(REGISTRY).expect("官方 Registry URL");
    url.path_segments_mut().expect("分层 HTTPS URL").extend([
        req.name.as_str(),
        "versions",
        req.version.as_str(),
    ]);
    Ok(url)
}

async fn preview(
    State(s): State<Arc<Shared>>,
    Json(req): Json<api::PreviewRequest>,
) -> ResultJson<api::Preview> {
    if req.version == CURATED_VERSION {
        let entries = load_curated_entries(&s, false, false).await;
        if let Some(curated) = curated_preview_in(&entries, &req) {
            return Ok(Json(curated));
        }
    }
    let url = detail_url(&req)?;
    let http = s.http_client();
    let result = s
        .mcp_catalog
        .sync(&http, &url, DETAIL_TTL, false, |body| {
            parse_preview(&req, body)
        })
        .await
        .map_err(registry_error)?;
    Ok(Json(result.data))
}

fn service_id(name: &str, used: impl Fn(&str) -> bool) -> String {
    let slug: String = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .chars()
        .take(28)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let base = format!("mcp-{}", slug.trim_matches('-'));
    if !used(&base) {
        return base;
    }
    (2..)
        .map(|n| format!("{base}-{n}"))
        .find(|candidate| !used(candidate))
        .expect("有可用 ID")
}

async fn confirm(
    State(s): State<Arc<Shared>>,
    Json(mut req): Json<api::Confirm>,
) -> ResultJson<api::Added> {
    let reviewed = if req.record.version == CURATED_VERSION {
        let entries = load_curated_entries(&s, true, false).await;
        curated_preview_in(&entries, &req.record)
            .ok_or_else(|| invalid("审阅缓存已失效，请重新打开服务详情"))?
    } else {
        let url = detail_url(&req.record)?;
        s.mcp_catalog
            .read(&url, DETAIL_TTL, |body| parse_preview(&req.record, body))
            .ok_or_else(|| invalid("审阅缓存已失效，请重新打开服务详情"))?
            .data
    };
    if req.sha256 != reviewed.sha256 {
        return Err(invalid("服务详情已变化，请重新审阅"));
    }
    let endpoint = reviewed
        .endpoints
        .iter()
        .find(|endpoint| endpoint.url == req.url)
        .ok_or_else(|| invalid("请选择已审阅的 HTTPS 端点"))?;
    if req.agents.len() > 64 || req.agents.iter().any(|a| !server_path_part(a, 64)) {
        return Err(invalid("Agent 选择不合法"));
    }
    req.agents.sort_unstable();
    req.agents.dedup();
    if req.headers.iter().any(|(name, value)| {
        value.len() > 4096
            || value.trim().is_empty()
            || HeaderValue::from_str(value).is_err()
            || !endpoint.headers.iter().any(|field| field.name == *name)
    }) {
        return Err(invalid("请求头值不合法或缺少对应的审阅字段"));
    }
    if let Some(field) = endpoint
        .headers
        .iter()
        .find(|field| field.required && !req.headers.contains_key(&field.name))
    {
        return Err(invalid(format!("请填写 {}", field.name)));
    }
    if req.plugin_id.trim().is_empty() {
        req.plugin_id = super::mcp_hub::BUILTIN_MCP_HUB_ID.to_string();
    }
    let external_active = s.plugin_infos().iter().any(|p| {
        p.id == req.plugin_id
            && matches!(p.state, PluginState::Active { .. })
            && p.slots.iter().any(|s| s.slot == "mcp")
    });
    let use_builtin = !external_active
        && req.plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID
        && s.uses_builtin_mcp();
    if !external_active && !use_builtin {
        return Err(invalid("MCP 总控插件已切换，请重新打开黄页"));
    }
    let (external_plugin, supports_registry) = if use_builtin {
        (None, true)
    } else {
        let plugin = s
            .loader
            .plugin(&req.plugin_id)
            .await
            .map_err(|_| invalid("MCP 总控插件当前不可用"))?;
        let capabilities = plugin
            .call(
                &CallContext::host().with_budget(Duration::from_secs(5)),
                "ui-decl",
                "invoke-action",
                br#"{"action":"registry-capabilities"}"#.to_vec(),
            )
            .await
            .ok()
            .and_then(|out| unwrap_result(out.value.unwrap_or(Value::Null)).ok());
        let supports = capabilities
            .as_ref()
            .is_some_and(|value| value["registry_http"] == true);
        if !supports && !req.headers.is_empty() {
            return Err(invalid("请更新 MCP Hub，以使用黄页声明的请求头"));
        }
        (Some(plugin), supports)
    };
    let mut conflict: Option<String> = None;
    let id = s
        .mutate_config("mcp.registry_added", |cfg| {
            add_server(cfg, &s.key, &req, &reviewed, endpoint).map_err(|e| match e {
                super::mcp_servers::McpMutateError::Conflict(msg) => {
                    conflict = Some(msg.clone());
                    GatewayError::Invalid(msg)
                }
                super::mcp_servers::McpMutateError::Other(err) => err,
            })
        })
        .map_err(|e| match conflict {
            Some(msg) => super::mcp_servers::conflict_error(msg),
            None => AdminError::from(e),
        })?;
    if !req.headers.is_empty() {
        let cfg = s.config();
        for (idx, field) in endpoint.headers.iter().enumerate() {
            if req.headers.contains_key(&field.name) {
                s.replace_keypool(&cfg, &req.plugin_id, &registry_pool(&id, idx))?;
            }
        }
    }
    s.emit(
        "plugin.settings_changed",
        json!({"id": req.plugin_id, "module": MODULE}),
    );
    let tool_count = if use_builtin {
        super::mcp_hub::test_server(&s, &id).await.ok()
    } else if let Some(plugin) = external_plugin
        && supports_registry
    {
        plugin
            .call(
                &CallContext::host().with_budget(Duration::from_secs(10)),
                "ui-decl",
                "invoke-action",
                json!({"action":"test-server", "server_id": id})
                    .to_string()
                    .into_bytes(),
            )
            .await
            .ok()
            .and_then(|out| unwrap_result(out.value.unwrap_or(Value::Null)).ok())
            .and_then(|value| value["tool_count"].as_u64())
            .and_then(|n| usize::try_from(n).ok())
    } else {
        None
    };
    Ok(Json(api::Added { id, tool_count }))
}

fn registry_pool(id: &str, idx: usize) -> String {
    format!("registry-{id}-{idx}")
}

fn add_server(
    cfg: &mut GatewayConfig,
    master_key: &MasterKey,
    req: &api::Confirm,
    reviewed: &api::Preview,
    endpoint: &api::Endpoint,
) -> Result<String, super::mcp_servers::McpMutateError> {
    let is_builtin = req.plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID && cfg.mcp.enabled;
    if !cfg.active_plugins.contains(&req.plugin_id) && !is_builtin {
        return Err(GatewayError::Invalid("MCP 总控插件已切换".into()).into());
    }
    let mut settings = if req.plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
        cfg.mcp_hub_settings_view()
    } else {
        cfg.settings(&req.plugin_id, MODULE)
    };
    if !settings.is_object() {
        return Err(GatewayError::Invalid("MCP 设置必须是 JSON 对象".into()).into());
    }
    for key in ["servers", "assignments"] {
        if settings.get(key).is_none() {
            settings[key] = json!([]);
        }
        if !settings[key].is_array() {
            return Err(GatewayError::Invalid(format!("MCP 设置 {key} 格式无效")).into());
        }
    }
    if let Some((_, msg)) = super::mcp_servers::find_duplicate_server(
        &settings,
        None,
        Some(&endpoint.url),
        Some(&req.record.name),
        None,
    ) {
        return Err(super::mcp_servers::McpMutateError::Conflict(msg));
    }
    let servers = settings["servers"].as_array().expect("已验证数组");
    let id = service_id(&req.record.name, |candidate| {
        servers.iter().any(|e| e["id"] == candidate)
            || settings["assignments"]
                .as_array()
                .is_some_and(|a| a.iter().any(|e| e["id"] == candidate))
            || cfg.keypools.get(&req.plugin_id).is_some_and(|p| {
                p.keys()
                    .any(|pool| pool.starts_with(&format!("registry-{candidate}-")))
            })
    });
    let mut auth_headers = Vec::new();
    for (idx, field) in endpoint.headers.iter().enumerate() {
        let Some(raw_value) = req.headers.get(&field.name) else {
            continue;
        };
        let value = if field.bearer {
            raw_value
                .trim()
                .strip_prefix("Bearer ")
                .or_else(|| raw_value.trim().strip_prefix("bearer "))
                .map(str::trim)
                .unwrap_or_else(|| raw_value.trim())
        } else {
            raw_value.trim()
        };
        let pool = registry_pool(&id, idx);
        cfg.add_pool_key(
            master_key,
            &req.plugin_id,
            &pool,
            NewPoolKey {
                label: &field.name,
                secret: value,
                priority: 0,
                weight: 1,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))?;
        auth_headers.push(json!({"name": field.name, "pool": pool, "bearer": field.bearer}));
    }
    settings["servers"].as_array_mut().expect("已验证数组").push(json!({
        "id": id, "label": reviewed.listing.title, "url": endpoint.url, "auth_headers": auth_headers,
        "source": {"kind": "registry", "registry": "official", "registry_name": req.record.name, "version": req.record.version},
    }));
    settings["assignments"]
        .as_array_mut()
        .expect("已验证数组")
        .push(json!(Assignment {
            id: id.clone(),
            label: reviewed.listing.title.clone(),
            enabled: true,
            targets: Targets::Specific {
                agents: req.agents.clone()
            },
            load_mode: LoadMode::Dynamic,
        }));
    let hosts = cfg.granted_hosts.entry(req.plugin_id.clone()).or_default();
    if !hosts
        .iter()
        .any(|host| host.eq_ignore_ascii_case(&endpoint.host))
    {
        hosts.push(endpoint.host.clone());
    }
    if req.plugin_id == super::mcp_hub::BUILTIN_MCP_HUB_ID {
        cfg.apply_mcp_hub_settings(&settings);
    }
    cfg.plugin_settings
        .entry(req.plugin_id.clone())
        .or_default()
        .insert(MODULE.into(), settings);
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (api::PreviewRequest, Value) {
        let record = api::PreviewRequest {
            name: "io.github.example/docs".into(),
            version: "1.2.3".into(),
        };
        let body = json!({"server": {"name": record.name, "version": record.version, "title": "Example Docs", "remotes": [
            {"type": "streamable-http", "url": "https://example.com/mcp", "headers": [{"name":"X-Docs-Key", "isSecret": true, "isRequired": true}]},
            {"type": "streamable-http", "url": "https://[::ffff:127.0.0.1]/mcp"},
            {"type": "streamable-http", "url": "https://{tenant}.example.com/mcp"},
            {"type": "sse", "url": "https://example.com/sse"}
        ], "packages": [{"registryType":"npm", "identifier":"example"}]}});
        (record, body)
    }

    #[test]
    fn preview_binds_version_and_keeps_only_supported_public_endpoints() {
        let (req, mut body) = fixture();
        assert!(
            detail_url(&req)
                .ok()
                .expect("url")
                .as_str()
                .ends_with("io.github.example%2Fdocs/versions/1.2.3")
        );
        let review = parse_preview(&req, &body).expect("preview");
        assert_eq!(review.endpoints.len(), 1);
        assert!(review.endpoints[0].headers[0].required);
        assert_eq!(review.unavailable.len(), 3);
        body["server"]["remotes"][0]["url"] = json!("https://example.org/mcp");
        assert_ne!(
            parse_preview(&req, &body).expect("changed endpoint").sha256,
            review.sha256
        );
        body["server"]["version"] = json!("1.2.4");
        assert!(parse_preview(&req, &body).is_err());
    }

    #[test]
    fn confirmed_configuration_pins_source_encrypts_headers_and_limits_agents() {
        let (record, body) = fixture();
        let reviewed = parse_preview(&record, &body).expect("preview");
        let endpoint = &reviewed.endpoints[0];
        let mut cfg = GatewayConfig::default();
        cfg.active_plugins.push("mcp-hub".into());
        let key = MasterKey::from_bytes([7; 32]);
        let req = api::Confirm {
            plugin_id: "mcp-hub".into(),
            record,
            sha256: reviewed.sha256.clone(),
            url: endpoint.url.clone(),
            agents: vec!["claude".into()],
            headers: [("x-docs-key".into(), "fixture-secret-value".into())].into(),
        };
        let id = add_server(&mut cfg, &key, &req, &reviewed, endpoint).expect("confirm");
        assert_eq!(cfg.granted_hosts["mcp-hub"], ["example.com"]);
        let settings = cfg.settings("mcp-hub", "default");
        assert_eq!(settings["servers"][0]["id"], id);
        assert_eq!(settings["servers"][0]["source"]["version"], "1.2.3");
        let assignment = zenpie_decl::assignments_of(&settings).remove(0);
        assert!(assignment.visible_to(Some("claude")));
        assert!(!assignment.visible_to(Some("codex")));
        assert!(!assignment.visible_to(None));
        let pool = settings["servers"][0]["auth_headers"][0]["pool"]
            .as_str()
            .expect("pool reference");
        assert!(
            cfg.keypools["mcp-hub"][pool].keys[0]
                .secret
                .starts_with("enc:v1:")
        );
        assert_eq!(
            cfg.pool_keys(&key, "mcp-hub", pool).expect("decrypt")[0].secret,
            "fixture-secret-value"
        );
        assert!(
            !serde_json::to_string(&cfg)
                .expect("serialize")
                .contains("fixture-secret-value")
        );
        let dup = add_server(&mut cfg, &key, &req, &reviewed, endpoint);
        assert!(matches!(
            dup,
            Err(super::super::mcp_servers::McpMutateError::Conflict(_))
        ));

        // 即使 Registry 发布新版本或 URL 仅差末尾斜杠，也必须识别为同一服务返回 Conflict
        let mut v2 = req.clone();
        v2.record.version = "2.0.0".into();
        let dup_v2 = add_server(&mut cfg, &key, &v2, &reviewed, endpoint);
        assert!(matches!(
            dup_v2,
            Err(super::super::mcp_servers::McpMutateError::Conflict(_))
        ));
    }

    #[test]
    fn curated_catalog_matches_short_queries_and_ranks_official_github_first() {
        // 1-2 字短词（无需 3 字门槛）可命中官方远程 MCP
        let gh_short = curated_matches("gh");
        assert!(
            gh_short
                .iter()
                .any(|l| l.name == "io.github.github/github-mcp-server")
        );
        assert!(
            curated_matches("db")
                .iter()
                .any(|l| l.name == "com.supabase/mcp")
        );
        assert!(curated_matches("ai").iter().any(|l| l.name == "ai.exa/exa"));

        // 搜索 "github" 时，即使 Official Registry 返回大量按字母排序的 io.github.* 噪音，
        // 官方 GitHub 远程 MCP 仍置顶返回，且可直接进入审阅与 Bearer 鉴权配置
        let noise = vec![
            api::Listing {
                name: "io.github.000takahashi/menzei-check".into(),
                version: "1.0.0".into(),
                title: "Menzei Check".into(),
                description: "unrelated".into(),
                streamable_http: true,
            },
            api::Listing {
                name: "ai.smithery/random-github".into(),
                version: "0.1.0".into(),
                title: "Random".into(),
                description: "stdio only".into(),
                streamable_http: false,
            },
        ];
        let merged = merge_curated_and_registry(curated_matches("github"), noise, "github");
        assert_eq!(merged[0].name, "io.github.github/github-mcp-server");
        assert!(merged[0].streamable_http);

        let gh_preview = curated_preview(&api::PreviewRequest {
            name: "io.github.github/github-mcp-server".into(),
            version: CURATED_VERSION.into(),
        })
        .expect("curated github preview");
        assert_eq!(
            gh_preview.endpoints[0].url,
            "https://api.githubcopilot.com/mcp/"
        );
        assert!(gh_preview.endpoints[0].headers[0].bearer);
    }

    #[test]
    fn parse_curated_catalog_validates_https_host_and_headers() {
        let valid = json!({
            "schema_version": 1,
            "servers": [
                {
                    "name": "io.example/docs-mcp",
                    "title": "Example Docs",
                    "description": "Official docs",
                    "url": "https://mcp.example.com/mcp",
                    "host": "mcp.example.com",
                    "headers": [
                        {"name": "Authorization", "description": "API Key", "required": true, "bearer": true}
                    ],
                    "keywords": ["Docs", "Example"]
                },
                {
                    "name": "io.bad/plain-http",
                    "title": "Plain HTTP",
                    "url": "http://mcp.example.com/mcp",
                    "host": "mcp.example.com"
                },
                {
                    "name": "io.bad/host-mismatch",
                    "title": "Mismatch",
                    "url": "https://a.example.com/mcp",
                    "host": "b.example.com"
                },
                {
                    "name": "io.bad/localhost",
                    "title": "Localhost",
                    "url": "https://localhost/mcp",
                    "host": "localhost"
                },
                {
                    "name": "io.bad/reserved-header",
                    "title": "Bad Header",
                    "url": "https://safe.example.com/mcp",
                    "host": "safe.example.com",
                    "headers": [{"name": "Host", "description": "bad"}]
                }
            ]
        });
        let entries = parse_curated_catalog(&valid).expect("valid curated catalog");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "io.example/docs-mcp");
        assert_eq!(entries[0].headers[0].name, "authorization");
        assert_eq!(entries[0].keywords, vec!["docs", "example"]);
        assert!(curated_matches_in(&entries, "docs").len() == 1);
        let prev = curated_preview_in(
            &entries,
            &api::PreviewRequest {
                name: "io.example/docs-mcp".into(),
                version: CURATED_VERSION.into(),
            },
        )
        .expect("preview");
        assert_eq!(prev.endpoints[0].url, "https://mcp.example.com/mcp");

        // 非法 schema_version 或全部被过滤时应返回错误以回退内置目录
        assert!(parse_curated_catalog(&json!({"schema_version": 2, "servers": []})).is_err());
        assert!(parse_curated_catalog(&json!({"schema_version": 1, "servers": []})).is_err());
    }
}
