use std::collections::BTreeSet;
use std::time::Duration;

use crate::gateway::Json;
use axum::http::{HeaderValue, StatusCode};
use zenpie_api::{McpAuthHeaderInput, mcp_registry as api};
use zenpie_host::bus::ErrorCode;
use zenpie_host::{Capabilities, wasm::HttpPolicy};
use zenpie_x::json::json;
use zenpie_x::url::Url;

use super::Shared;
use super::admin::AdminError;
use super::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};
use super::mcp_servers::{
    MODULE, RegistryUpsertCommit, active_mcp_plugin_id, commit_registry_upsert,
    extract_registry_header_secrets_and_meta, invalid, invoke_mcp_ui_action, map_action_err,
    map_plan_rejection, pool_snapshot_lists, safe_header_name as safe_header, strip_bearer_prefix,
};

const MAX_PREVIEW_CACHE: usize = 64;
const MAX_ENDPOINTS: usize = 16;
const MAX_HEADERS: usize = 16;
const REGISTRY_CALL_BUDGET: Duration = Duration::from_secs(20);

type ResultJson<T> = Result<Json<T>, AdminError>;

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["mcp", "registries", "search"] => match method {
            "GET" => DispatchMatch::Handled(search_query(req).await),
            "POST" => DispatchMatch::Handled(search_json(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["mcp", "registries", "preview"] => match method {
            "POST" => DispatchMatch::Handled(preview(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["mcp", "registries", "confirm"] => match method {
            "POST" => DispatchMatch::Handled(confirm(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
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

async fn search_query(req: &RpcRequest) -> RpcResult {
    let body: api::Search = req.query()?;
    finish_admin(search(&req.shared(), body).await)
}

async fn search_json(req: &RpcRequest) -> RpcResult {
    let body: api::Search = req.json()?;
    finish_admin(search(&req.shared(), body).await)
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
    let val = invoke_mcp_ui_action(s, &plugin_id, payload, REGISTRY_CALL_BUDGET)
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
        zenpie_x::json::from_value(val).map_err(|e| registry_error(e.to_string()))?;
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
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| !zenpie_core::net::public_destination(ip))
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
    let canonical_slug = raw
        .listing
        .canonical_slug
        .as_deref()
        .map(|s| clean_text(s, 64))
        .filter(|s| !s.is_empty());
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
        canonical_slug,
    };
    let unavailable: Vec<String> = unavailable_set.into_iter().collect();
    let bytes = zenpie_x::json::to_vec(&(&listing, &endpoints, &unavailable, &attribution))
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

fn cache_preview(s: &Shared, preview: &api::Preview, oauth_first: bool) {
    let mut cache = super::lock(&s.mcp_preview_cache);
    cache.retain(|(item, _)| {
        !(item.listing.name == preview.listing.name
            && item.listing.version == preview.listing.version
            && item.listing.source == preview.listing.source)
    });
    while cache.len() >= MAX_PREVIEW_CACHE {
        cache.pop_front();
    }
    cache.push_back((preview.clone(), oauth_first));
}

fn lookup_cached_preview(s: &Shared, req: &api::Confirm) -> Option<(api::Preview, bool)> {
    let cache = super::lock(&s.mcp_preview_cache);
    cache
        .iter()
        .rev()
        .find(|(item, _)| {
            item.listing.name == req.record.name
                && item.listing.version == req.record.version
                && (req.record.source.is_none() || item.listing.source == req.record.source)
        })
        .cloned()
}

async fn preview(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: api::PreviewRequest = req.json()?;
    if !valid_record(&body.name, &body.version) {
        return Err(invalid("请选择明确的 MCP 服务版本"));
    }
    if let Some(ref src) = body.source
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
        "name": body.name,
        "version": body.version,
        "source": body.source,
        "now_unix_secs": zenpie_x::now_unix_secs(),
    });
    let val = invoke_mcp_ui_action(&s, &plugin_id, payload, REGISTRY_CALL_BUDGET)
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
    let oauth_first = val
        .get("auth_mode")
        .and_then(zenpie_x::json::Value::as_str)
        .is_some_and(|m| m.eq_ignore_ascii_case("oauth"))
        || val
            .get("oauth_supported")
            .and_then(zenpie_x::json::Value::as_bool)
            .unwrap_or(false);
    let raw: api::Preview =
        zenpie_x::json::from_value(val).map_err(|e| registry_error(e.to_string()))?;
    let sealed = validate_and_seal_preview(&body, raw)?;
    cache_preview(&s, &sealed, oauth_first);
    finish_admin(Ok(Json(sealed)))
}

async fn confirm(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let mut body: api::Confirm = req.json()?;
    let (reviewed, preview_oauth_first) = lookup_cached_preview(&s, &body)
        .ok_or_else(|| invalid("审阅缓存已失效，请重新打开服务详情"))?;
    if body.sha256 != reviewed.sha256 {
        return Err(invalid("服务详情已变化，请重新审阅"));
    }
    let endpoint = reviewed
        .endpoints
        .iter()
        .find(|endpoint| endpoint.url == body.url)
        .ok_or_else(|| invalid("请选择已审阅的 HTTPS 端点"))?;
    if body.agents.len() > 64 || body.agents.iter().any(|a| !server_path_part(a, 64)) {
        return Err(invalid("Agent 选择不合法"));
    }
    body.agents.sort_unstable();
    body.agents.dedup();
    if body.headers.iter().any(|(name, value)| {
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
        .find(|field| field.required && !body.headers.contains_key(&field.name))
    {
        return Err(invalid(format!("请填写 {}", field.name)));
    }
    let active_id = active_mcp_plugin_id(&s)
        .ok_or_else(|| plugin_unavailable("未安装或未启用 MCP 工具核心组件，请先在插件市场安装"))?;
    if body.plugin_id.trim().is_empty() {
        body.plugin_id = active_id;
    } else if body.plugin_id != active_id {
        return Err(invalid("MCP 工具核心组件已切换，请重新打开在线目录"));
    }

    let capabilities = invoke_mcp_ui_action(
        &s,
        &body.plugin_id,
        json!({"action": "registry-capabilities"}),
        Duration::from_secs(5),
    )
    .await
    .ok();
    let supports_registry = capabilities
        .as_ref()
        .is_some_and(|value| value["registry_http"] == true);
    if !supports_registry && !body.headers.is_empty() {
        return Err(invalid(
            "请更新 MCP 工具核心组件，以使用在线目录声明的请求头",
        ));
    }

    let mut header_inputs = Vec::new();
    for field in &endpoint.headers {
        let Some(raw_value) = body.headers.get(&field.name) else {
            continue;
        };
        let value = if field.bearer {
            strip_bearer_prefix(raw_value)
        } else {
            raw_value.trim()
        };
        header_inputs.push(McpAuthHeaderInput {
            name: field.name.clone(),
            bearer: field.bearer,
            pool: None,
            secret: Some(value.to_string()),
            label: Some(field.name.clone()),
        });
    }
    let (header_slots, header_meta) = extract_registry_header_secrets_and_meta(&header_inputs)?;
    let enable_oauth = preview_oauth_first && header_inputs.is_empty();

    let cfg0 = s.config();
    let settings0 = cfg0.settings(&body.plugin_id, MODULE);
    let (existing_pools, pools_with_keys) = pool_snapshot_lists(&cfg0, &body.plugin_id);
    let registry_source = reviewed
        .listing
        .source
        .as_deref()
        .or(body.record.source.as_deref())
        .unwrap_or("official");

    let mut upsert_call = json!({
        "action": "mcp-server-prepare-upsert",
        "mode": "add",
        "settings": settings0,
        "existing_pools": existing_pools,
        "pools_with_keys": pools_with_keys,
        "allow_local": false,
        "label": reviewed.listing.title,
        "url": endpoint.url,
        "auth_headers": header_meta,
        "agents": body.agents,
        "load_mode": "dynamic",
        "source": {
            "kind": "registry",
            "registry": registry_source,
            "registry_name": body.record.name,
            "version": body.record.version,
        },
    });
    if enable_oauth {
        upsert_call["oauth"] = json!({"enabled": true});
    }
    let plan = invoke_mcp_ui_action(&s, &body.plugin_id, upsert_call, REGISTRY_CALL_BUDGET)
        .await
        .map_err(map_action_err)?;
    map_plan_rejection(&plan)?;

    let master_key = s.key.clone();
    let plugin_id = body.plugin_id.clone();
    let host = endpoint.host.as_str();
    let res = {
        let mut edit = s.begin_config_edit("mcp.registry_added");
        let res = commit_registry_upsert(
            &mut edit.config,
            &RegistryUpsertCommit {
                master_key: &master_key,
                plugin_id: &plugin_id,
                expected_settings: &settings0,
                plan: &plan,
                header_slots: &header_slots,
                env_slots: &[],
                oauth_secret_slot: None,
                validated_host: Some(host),
            },
        )?;
        edit.commit()?;
        res
    };
    let id = res.id;
    s.rebuild_keypools()?;
    s.emit(
        "plugin.settings_changed",
        json!({"id": plugin_id, "module": MODULE}),
    );
    if !header_slots.is_empty() {
        s.emit("keypool.changed", json!({"plugin": plugin_id}));
    }
    s.invalidate_mcp_catalog_cache();
    let tool_count = if supports_registry && !enable_oauth {
        invoke_mcp_ui_action(
            &s,
            &plugin_id,
            json!({
                "action": "test-server",
                "server_id": id,
                "now_unix_secs": s.now_ms() / 1000,
            }),
            Duration::from_secs(10),
        )
        .await
        .ok()
        .and_then(|value| value["tool_count"].as_u64())
        .and_then(|n| usize::try_from(n).ok())
    } else {
        None
    };
    finish_admin(Ok(Json(api::Added { id, tool_count })))
}
