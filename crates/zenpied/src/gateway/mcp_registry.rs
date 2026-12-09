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
const MODULE: &str = "default";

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
        .append_pair("limit", "24")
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
    let short = !query.is_empty() && query.chars().filter(|c| !c.is_whitespace()).count() < 3;
    let url = search_url(
        if short { "" } else { &query },
        if short { None } else { req.cursor.as_deref() },
    );
    let result = if req.cache_only || short {
        s.mcp_catalog
            .read(&url, SEARCH_TTL, parse_search)
            .or_else(|| {
                if req.cursor.is_some() || query.is_empty() {
                    return None;
                }
                let mut cached =
                    s.mcp_catalog
                        .read(&search_url("", None), SEARCH_TTL, parse_search)?;
                cached.data.0.retain(|item| {
                    [&item.name, &item.title, &item.description]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&query))
                });
                cached.data.1 = None;
                Some(cached)
            })
    } else {
        Some(
            s.mcp_catalog
                .sync(&s.http, &url, SEARCH_TTL, req.force, parse_search)
                .await
                .map_err(registry_error)?,
        )
    };
    Ok(Json(
        result
            .map(|result| {
                let (mut items, mut next_cursor) = result.data;
                if short {
                    items.retain(|item| {
                        [&item.name, &item.title, &item.description]
                            .iter()
                            .any(|v| v.to_lowercase().contains(&query))
                    });
                    next_cursor = None;
                }
                api::SearchPage {
                    items,
                    next_cursor,
                    fetched_at: Some(result.fetched_at),
                    stale: result.stale,
                    offline: result.offline,
                }
            })
            .unwrap_or_default(),
    ))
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
        headers.push(api::HeaderField {
            name,
            description: clean_text(&header.description, 240),
            required: header.is_required,
            bearer: header
                .value
                .as_deref()
                .is_some_and(|v| v.starts_with("Bearer {") && v.ends_with('}')),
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
    let url = detail_url(&req)?;
    let result = s
        .mcp_catalog
        .sync(&s.http, &url, DETAIL_TTL, false, |body| {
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
    let url = detail_url(&req.record)?;
    let reviewed = s
        .mcp_catalog
        .read(&url, DETAIL_TTL, |body| parse_preview(&req.record, body))
        .ok_or_else(|| invalid("审阅缓存已失效，请重新打开服务详情"))?
        .data;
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
    if !s.plugin_infos().iter().any(|p| {
        p.id == req.plugin_id
            && matches!(p.state, PluginState::Active { .. })
            && p.slots.iter().any(|s| s.slot == "mcp")
    }) {
        return Err(invalid("MCP 总控插件已切换，请重新打开黄页"));
    }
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
    let supports_registry = capabilities
        .as_ref()
        .is_some_and(|value| value["registry_http"] == true);
    if !supports_registry && !req.headers.is_empty() {
        return Err(invalid("请更新 MCP Hub，以使用黄页声明的请求头"));
    }
    let id = s.mutate_config("mcp.registry_added", |cfg| {
        add_server(cfg, &s.key, &req, &reviewed, endpoint)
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
    let tool_count = if supports_registry {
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
) -> Result<String, GatewayError> {
    if !cfg.active_plugins.contains(&req.plugin_id) {
        return Err(GatewayError::Invalid("MCP 总控插件已切换".into()));
    }
    let mut settings = cfg.settings(&req.plugin_id, MODULE);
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
    let servers = settings["servers"].as_array().expect("已验证数组");
    if servers.iter().any(|record| {
        record["source"]["registry_name"] == req.record.name
            && record["source"]["version"] == req.record.version
            && record["url"] == req.url
    }) {
        return Err(GatewayError::Invalid("此服务版本与端点已添加".into()));
    }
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
        let Some(value) = req.headers.get(&field.name) else {
            continue;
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
        assert!(add_server(&mut cfg, &key, &req, &reviewed, endpoint).is_err());
    }
}
