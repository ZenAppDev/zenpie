//! MCP Registry host proxy: delegates catalog sources, search, and detail fetching to the active
//! `Slot::Mcp` plugin while retaining host-side `HttpPolicy` + header validation, bounded preview
//! digest caching (TOCTOU protection), and encrypted `confirm` commit primitives.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use reqwest::Url;
use serde_json::{Value, json};
use zenpie_api::{PluginState, mcp_registry as api, paths};
use zenpie_core::config::{GatewayConfig, NewPoolKey};
use zenpie_core::crypto::MasterKey;
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::unwrap_result;
use zenpie_host::{Capabilities, wasm::HttpPolicy};

use super::admin::AdminError;
use super::mcp_servers::invalid;
use super::{GatewayError, Shared};

const MODULE: &str = "default";
const MAX_PREVIEW_CACHE: usize = 64;
const MAX_ENDPOINTS: usize = 16;
const MAX_HEADERS: usize = 16;
const REGISTRY_CALL_BUDGET: Duration = Duration::from_secs(20);

type ResultJson<T> = Result<Json<T>, AdminError>;

pub(super) fn routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::MCP_REGISTRY_SOURCES, get(sources))
        .route(
            paths::MCP_REGISTRY_SEARCH,
            get(search_query).post(search_json),
        )
        .route(paths::MCP_REGISTRY_PREVIEW, post(preview))
        .route(paths::MCP_REGISTRY_CONFIRM, post(confirm))
}

fn plugin_unavailable(message: impl Into<String>) -> AdminError {
    AdminError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "plugin_unavailable",
        message,
    )
}

fn registry_error(error: impl ToString) -> AdminError {
    AdminError::new(
        StatusCode::BAD_GATEWAY,
        "registry_unavailable",
        error.to_string(),
    )
}

fn clean_text(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                )
        })
        .take(limit)
        .collect()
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
    !name.is_empty()
        && name.len() <= 256
        && name != "."
        && name != ".."
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_+/@:".contains(&b))
        && server_path_part(version, 128)
}

use super::mcp_servers::safe_header_name as safe_header;

fn active_mcp_plugin_id(s: &Shared) -> Option<String> {
    s.plugin_infos()
        .into_iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|slot| slot.slot == "mcp")
        })
        .map(|p| p.id)
}

async fn invoke_mcp_action(
    s: &Shared,
    plugin_id: &str,
    payload: Value,
    budget: Duration,
) -> Result<Value, PluginError> {
    let plugin = s
        .loader
        .plugin(plugin_id)
        .await
        .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
    let out = plugin
        .call(
            &CallContext::host().with_budget(budget),
            "ui-decl",
            "invoke-action",
            serde_json::to_vec(&payload).unwrap_or_default(),
        )
        .await
        .map_err(|e| PluginError::new(ErrorCode::Internal, e.to_string()))?;
    unwrap_result(out.value.unwrap_or(Value::Null))
}

async fn sources(State(s): State<Arc<Shared>>) -> ResultJson<Vec<api::SourceDescriptor>> {
    let Some(plugin_id) = active_mcp_plugin_id(&s) else {
        return Ok(Json(Vec::new()));
    };
    let val = match invoke_mcp_action(
        &s,
        &plugin_id,
        json!({"action": "registry-sources"}),
        Duration::from_secs(10),
    )
    .await
    {
        Ok(v) => v,
        Err(e) if e.code == ErrorCode::Unsupported => return Ok(Json(Vec::new())),
        Err(e) => return Err(registry_error(e.message)),
    };
    let raw_list = if val.is_array() {
        val
    } else if let Some(arr) = val.get("sources").filter(|v| v.is_array()) {
        arr.clone()
    } else {
        return Err(registry_error("MCP 插件返回的黄页来源格式无效"));
    };
    let mut list: Vec<api::SourceDescriptor> =
        serde_json::from_value(raw_list).map_err(|e| registry_error(e.to_string()))?;
    for item in &mut list {
        item.id = clean_text(&item.id, 32);
        item.label = clean_text(&item.label, 80);
        item.attribution = item.attribution.as_deref().map(|a| clean_text(a, 160));
    }
    Ok(Json(list))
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
    let source = req
        .source
        .as_deref()
        .map(str::trim)
        .filter(|src| !src.is_empty())
        .map(str::to_ascii_lowercase);
    if let Some(ref src) = source
        && !server_path_part(src, 32)
    {
        return Err(invalid("在线目录来源标识不合法"));
    }
    let Some(plugin_id) = active_mcp_plugin_id(s) else {
        return Err(plugin_unavailable(
            "未安装或未启用 MCP 工具核心组件，请先在插件市场安装",
        ));
    };
    let payload = json!({
        "action": "registry-search",
        "query": query,
        "source": source,
        "cursor": req.cursor,
        "cache_only": req.cache_only,
        "force": req.force,
        "now_unix_secs": zenpie_x::now_unix_secs(),
    });
    let val = invoke_mcp_action(s, &plugin_id, payload, REGISTRY_CALL_BUDGET)
        .await
        .map_err(|e| {
            if e.code == ErrorCode::Unsupported {
                AdminError::new(
                    StatusCode::NOT_IMPLEMENTED,
                    "unsupported",
                    "当前 MCP 工具核心组件版本暂不支持在线目录搜索，请更新插件",
                )
            } else {
                registry_error(e.message)
            }
        })?;
    let mut page: api::SearchPage =
        serde_json::from_value(val).map_err(|e| registry_error(e.to_string()))?;
    for item in &mut page.items {
        item.title = clean_text(&item.title, 120);
        item.description = clean_text(&item.description, 360);
        item.source = item.source.as_deref().map(|src| clean_text(src, 32));
        item.attribution = item.attribution.as_deref().map(|a| clean_text(a, 160));
    }
    Ok(Json(page))
}

fn validate_endpoint(raw: &api::Endpoint) -> Option<api::Endpoint> {
    if raw.url.len() > 2048 || raw.url.contains(['{', '}']) || raw.headers.len() > MAX_HEADERS {
        return None;
    }
    let url = Url::parse(raw.url.trim()).ok()?;
    let host = url
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let declared_host = raw.host.trim();
    if url.scheme() != "https"
        || url.fragment().is_some()
        || (!declared_host.is_empty() && !declared_host.eq_ignore_ascii_case(&host))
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
    let mut headers = Vec::with_capacity(raw.headers.len());
    for header in &raw.headers {
        let name = header.name.trim().to_ascii_lowercase();
        if !safe_header(&name) || !seen.insert(name.clone()) {
            return None;
        }
        headers.push(api::HeaderField {
            name,
            description: clean_text(&header.description, 240),
            required: header.required,
            bearer: header.bearer,
        });
    }
    Some(api::Endpoint {
        url: url.to_string(),
        host,
        headers,
    })
}

/// Host-side security verification and deterministic digest sealing for plugin-provided previews.
fn validate_and_seal_preview(
    req: &api::PreviewRequest,
    raw: api::Preview,
) -> Result<api::Preview, AdminError> {
    if raw.listing.name != req.name || raw.listing.version != req.version {
        return Err(registry_error("插件返回的 MCP 服务名称或版本与请求不匹配"));
    }
    let mut unavailable_set: BTreeSet<String> = raw
        .unavailable
        .into_iter()
        .map(|s| clean_text(&s, 200))
        .filter(|s| !s.is_empty())
        .collect();
    let mut endpoints = Vec::new();
    let mut urls = BTreeSet::new();
    let mut filtered_any = false;
    for ep in raw.endpoints.iter().take(MAX_ENDPOINTS) {
        if let Some(valid) = validate_endpoint(ep) {
            if urls.insert(valid.url.clone()) {
                endpoints.push(valid);
            }
        } else {
            filtered_any = true;
        }
    }
    if filtered_any {
        unavailable_set.insert("已过滤不符合 HTTPS 或安全请求头策略的端点".to_owned());
    }
    let source = raw
        .listing
        .source
        .as_deref()
        .or(req.source.as_deref())
        .map(|s| clean_text(s, 32))
        .filter(|s| !s.is_empty());
    let listing_attribution = raw
        .listing
        .attribution
        .as_deref()
        .map(|a| clean_text(a, 160))
        .filter(|a| !a.is_empty());
    let attribution = raw
        .attribution
        .as_deref()
        .map(|a| clean_text(a, 160))
        .filter(|a| !a.is_empty())
        .or_else(|| listing_attribution.clone());
    let listing = api::Listing {
        name: raw.listing.name,
        version: raw.listing.version,
        title: clean_text(
            if raw.listing.title.trim().is_empty() {
                &req.name
            } else {
                &raw.listing.title
            },
            120,
        ),
        description: clean_text(&raw.listing.description, 360),
        streamable_http: !endpoints.is_empty(),
        source,
        attribution: listing_attribution,
    };
    let unavailable: Vec<String> = unavailable_set.into_iter().collect();
    let bytes = serde_json::to_vec(&(&listing, &endpoints, &unavailable, &attribution))
        .map_err(|e| registry_error(e.to_string()))?;
    let sha256 = zenpie_x::crypto::sha256_hex(&bytes);
    Ok(api::Preview {
        listing,
        endpoints,
        unavailable,
        sha256,
        attribution,
    })
}

fn cache_preview(s: &Shared, preview: &api::Preview) {
    let mut cache = super::lock(&s.mcp_preview_cache);
    cache.retain(|item| {
        !(item.listing.name == preview.listing.name
            && item.listing.version == preview.listing.version
            && item.listing.source == preview.listing.source)
    });
    while cache.len() >= MAX_PREVIEW_CACHE {
        cache.pop_front();
    }
    cache.push_back(preview.clone());
}

fn lookup_cached_preview(s: &Shared, req: &api::Confirm) -> Option<api::Preview> {
    let cache = super::lock(&s.mcp_preview_cache);
    cache
        .iter()
        .rev()
        .find(|item| {
            item.listing.name == req.record.name
                && item.listing.version == req.record.version
                && (req.record.source.is_none() || item.listing.source == req.record.source)
        })
        .cloned()
}

async fn preview(
    State(s): State<Arc<Shared>>,
    Json(req): Json<api::PreviewRequest>,
) -> ResultJson<api::Preview> {
    if !valid_record(&req.name, &req.version) {
        return Err(invalid("请选择明确的 MCP 服务版本"));
    }
    if let Some(ref src) = req.source
        && !src.trim().is_empty()
        && !server_path_part(src.trim(), 32)
    {
        return Err(invalid("在线目录来源标识不合法"));
    }
    let Some(plugin_id) = active_mcp_plugin_id(&s) else {
        return Err(plugin_unavailable(
            "未安装或未启用 MCP 工具核心组件，请先在插件市场安装",
        ));
    };
    let payload = json!({
        "action": "registry-preview",
        "name": req.name,
        "version": req.version,
        "source": req.source,
        "now_unix_secs": zenpie_x::now_unix_secs(),
    });
    let val = invoke_mcp_action(&s, &plugin_id, payload, REGISTRY_CALL_BUDGET)
        .await
        .map_err(|e| {
            if e.code == ErrorCode::Unsupported {
                AdminError::new(
                    StatusCode::NOT_IMPLEMENTED,
                    "unsupported",
                    "当前 MCP 工具核心组件版本暂不支持在线目录详情审阅，请更新插件",
                )
            } else {
                registry_error(e.message)
            }
        })?;
    let raw: api::Preview =
        serde_json::from_value(val).map_err(|e| registry_error(e.to_string()))?;
    let sealed = validate_and_seal_preview(&req, raw)?;
    cache_preview(&s, &sealed);
    Ok(Json(sealed))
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
    let reviewed = lookup_cached_preview(&s, &req)
        .ok_or_else(|| invalid("审阅缓存已失效，请重新打开服务详情"))?;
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
    let active_id = active_mcp_plugin_id(&s)
        .ok_or_else(|| plugin_unavailable("未安装或未启用 MCP 工具核心组件，请先在插件市场安装"))?;
    if req.plugin_id.trim().is_empty() {
        req.plugin_id = active_id;
    } else if req.plugin_id != active_id {
        return Err(invalid("MCP 工具核心组件已切换，请重新打开在线目录"));
    }
    let plugin = s
        .loader
        .plugin(&req.plugin_id)
        .await
        .map_err(|_| invalid("MCP 工具核心组件当前不可用"))?;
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
        return Err(invalid(
            "请更新 MCP 工具核心组件，以使用在线目录声明的请求头",
        ));
    }
    let settings_snapshot = s.config().settings(&req.plugin_id, MODULE);
    if let Ok(dup_out) = plugin
        .call(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            "ui-decl",
            "invoke-action",
            json!({
                "action": "mcp-server-check-duplicate",
                "settings": settings_snapshot,
                "candidate_url": endpoint.url,
                "candidate_registry_name": req.record.name,
            })
            .to_string()
            .into_bytes(),
        )
        .await
        && let Ok(dup_val) = unwrap_result(dup_out.value.unwrap_or(Value::Null))
        && dup_val.get("duplicate").and_then(Value::as_bool) == Some(true)
    {
        let msg = dup_val
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("相同的 MCP 服务已存在，请在列表中直接编辑");
        return Err(super::mcp_servers::conflict_error(msg));
    }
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
) -> Result<String, super::mcp_servers::McpMutateError> {
    if !cfg.active_plugins.contains(&req.plugin_id) {
        return Err(GatewayError::Invalid("MCP 工具核心组件已切换".into()).into());
    }
    let mut settings = cfg.settings(&req.plugin_id, MODULE);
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
    if let Some(existing) = settings["servers"].as_array().and_then(|arr| {
        arr.iter().find(|rec| {
            let rec_url = rec
                .get("url")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let rec_reg = rec
                .get("source")
                .and_then(|s| s.get("registry_name"))
                .and_then(Value::as_str)
                .map(str::trim);
            (!rec_url.is_empty() && rec_url.eq_ignore_ascii_case(endpoint.url.trim()))
                || rec_reg.is_some_and(|r| r.eq_ignore_ascii_case(req.record.name.trim()))
        })
    }) {
        let rec_id = existing.get("id").and_then(Value::as_str).unwrap_or("");
        return Err(super::mcp_servers::McpMutateError::Conflict(format!(
            "相同的 MCP 服务（{rec_id}）已存在，请在列表中直接编辑"
        )));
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
    let registry_source = reviewed
        .listing
        .source
        .as_deref()
        .or(req.record.source.as_deref())
        .unwrap_or("official");
    settings["servers"]
        .as_array_mut()
        .expect("已验证数组")
        .push(json!({
            "id": id,
            "label": reviewed.listing.title,
            "url": endpoint.url,
            "auth_headers": auth_headers,
            "source": {
                "kind": "registry",
                "registry": registry_source,
                "registry_name": req.record.name,
                "version": req.record.version
            },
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

    fn fixture_preview() -> (api::PreviewRequest, api::Preview) {
        let req = api::PreviewRequest {
            name: "io.github.example/docs".into(),
            version: "1.2.3".into(),
            source: Some("official".into()),
        };
        let raw = api::Preview {
            listing: api::Listing {
                name: req.name.clone(),
                version: req.version.clone(),
                title: "Example Docs".into(),
                description: "Docs server".into(),
                streamable_http: true,
                source: Some("official".into()),
                attribution: None,
            },
            endpoints: vec![
                api::Endpoint {
                    url: "https://example.com/mcp".into(),
                    host: "example.com".into(),
                    headers: vec![api::HeaderField {
                        name: "X-Docs-Key".into(),
                        description: "Secret key".into(),
                        required: true,
                        bearer: false,
                    }],
                },
                // Must be stripped by host HttpPolicy / SSRF / header checks
                api::Endpoint {
                    url: "https://[::ffff:127.0.0.1]/mcp".into(),
                    host: "::ffff:127.0.0.1".into(),
                    headers: vec![],
                },
                api::Endpoint {
                    url: "http://example.com/mcp".into(),
                    host: "example.com".into(),
                    headers: vec![],
                },
                api::Endpoint {
                    url: "https://safe.example.com/mcp".into(),
                    host: "safe.example.com".into(),
                    headers: vec![api::HeaderField {
                        name: "Host".into(),
                        description: "bad".into(),
                        required: false,
                        bearer: false,
                    }],
                },
            ],
            unavailable: vec!["本机 stdio 安装包".into()],
            sha256: "untrusted-plugin-digest".into(),
            attribution: None,
        };
        (req, raw)
    }

    #[test]
    fn host_revalidates_plugin_preview_filters_unsafe_endpoints_and_reseals_sha256() {
        let (req, mut raw) = fixture_preview();
        let sealed = validate_and_seal_preview(&req, raw.clone()).expect("sealed preview");
        assert_eq!(sealed.endpoints.len(), 1);
        assert_eq!(sealed.endpoints[0].url, "https://example.com/mcp");
        assert_eq!(sealed.endpoints[0].headers[0].name, "x-docs-key");
        assert_ne!(sealed.sha256, "untrusted-plugin-digest");
        assert!(
            sealed
                .unavailable
                .iter()
                .any(|u| u.contains("HTTPS") || u.contains("安全"))
        );

        // Tampering an endpoint URL must change the host-sealed digest
        raw.endpoints[0].url = "https://example.org/mcp".into();
        raw.endpoints[0].host = "example.org".into();
        let changed = validate_and_seal_preview(&req, raw.clone()).expect("changed");
        assert_ne!(changed.sha256, sealed.sha256);

        // Version mismatch from plugin must be rejected
        raw.listing.version = "1.2.4".into();
        assert!(validate_and_seal_preview(&req, raw).is_err());
    }

    #[test]
    fn confirmed_configuration_pins_source_encrypts_headers_and_limits_agents() {
        let (record, raw) = fixture_preview();
        let reviewed = validate_and_seal_preview(&record, raw).expect("preview");
        let endpoint = &reviewed.endpoints[0];
        let mut cfg = GatewayConfig::default();
        let pid = "sample-mcp-plugin";
        cfg.active_plugins.push(pid.into());
        let key = MasterKey::from_bytes([7; 32]);
        let req = api::Confirm {
            plugin_id: pid.into(),
            record,
            sha256: reviewed.sha256.clone(),
            url: endpoint.url.clone(),
            agents: vec!["claude".into()],
            headers: [("x-docs-key".into(), "fixture-secret-value".into())].into(),
        };
        let id = add_server(&mut cfg, &key, &req, &reviewed, endpoint).expect("confirm");
        assert_eq!(cfg.granted_hosts[pid], ["example.com"]);
        let settings = cfg.settings(pid, "default");
        assert_eq!(settings["servers"][0]["id"], id);
        assert_eq!(settings["servers"][0]["source"]["registry"], "official");
        assert_eq!(settings["servers"][0]["source"]["version"], "1.2.3");
        let assignment = zenpie_decl::assignments_of(&settings).remove(0);
        assert!(assignment.visible_to(Some("claude")));
        assert!(!assignment.visible_to(Some("codex")));
        assert!(!assignment.visible_to(None));
        let pool = settings["servers"][0]["auth_headers"][0]["pool"]
            .as_str()
            .expect("pool reference");
        assert!(
            cfg.keypools[pid][pool].keys[0]
                .secret
                .starts_with("enc:v1:")
        );
        assert_eq!(
            cfg.pool_keys(&key, pid, pool).expect("decrypt")[0].secret,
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

        let mut v2 = req.clone();
        v2.record.version = "2.0.0".into();
        let dup_v2 = add_server(&mut cfg, &key, &v2, &reviewed, endpoint);
        assert!(matches!(
            dup_v2,
            Err(super::super::mcp_servers::McpMutateError::Conflict(_))
        ));
    }
}
