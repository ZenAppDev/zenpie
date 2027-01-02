use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::gateway::Json;
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use zenpie_api::{
    ClearCacheResult, ClearLogsResult, InFlightRequest, LogEntry, LogFileInfo, LogTailResponse,
    ModelPolicyDto, NetworkConfigDto, NetworkTestRequest, NetworkTestResultDto, NetworkZone,
    ObserverFlushResult, PipelineConfig, PipelineStatus, ProtocolConfig, ProtocolStatus,
    RequestTrace, RouterConfigDto, RouterStatus, StorageStats, UsageSummaryQuery, UsageTracesQuery,
    WebSearchPolicyDto, ZoneProfile,
};
use zenpie_core::config::{GatewayConfig, ZoneProfileRecord};
use zenpie_core::router::RouterConfig;
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_x::json::{Value, json};
use zenpie_x::proxy::{NetworkConfig, ProxyMode, ProxyTarget};

use super::{AdminError, AdminResult};
use crate::gateway::{GatewayError, Shared, federation, lock, pipeline, protocol, provider_models};

fn bad_req(msg: impl Into<String>) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg)
}

fn trim_non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

fn convert_json<S: Serialize, D: for<'de> Deserialize<'de>>(
    src: &S,
) -> Result<D, zenpie_x::json::JsonError> {
    let bytes = zenpie_x::json::to_vec(src)?;
    zenpie_x::json::from_slice(&bytes)
}

fn validate_effort(ctx: &str, effort: &str) -> Result<(), AdminError> {
    if !provider_models::is_canonical_effort(effort) {
        return Err(bad_req(format!(
            "{ctx} 的思考强度 `{effort}` 不合法，仅支持 {}",
            provider_models::EFFORT_ORDER.join(" / ")
        )));
    }
    Ok(())
}

pub(super) async fn logs(s: Arc<Shared>) -> Json<Vec<LogEntry>> {
    Json(s.logs.recent().into_iter().rev().take(500).collect())
}

pub(super) async fn list_log_files(s: Arc<Shared>) -> Json<Vec<LogFileInfo>> {
    Json(
        zenpie_x::logging::list_log_files(&s.dirs.logs)
            .into_iter()
            .map(|f| LogFileInfo {
                name: f.name,
                path: f.path.display().to_string(),
                size_bytes: f.size_bytes,
                modified_at: f.modified_at,
            })
            .collect(),
    )
}

#[derive(Debug, Deserialize)]
pub(super) struct LogTailQuery {
    file: String,
    #[serde(default)]
    lines: Option<usize>,
}

pub(super) async fn tail_log_file(s: Arc<Shared>, q: LogTailQuery) -> AdminResult<LogTailResponse> {
    let file = q.file.trim();
    if file.is_empty() {
        return Err(bad_req("缺少 file 查询参数"));
    }
    let raw = zenpie_x::logging::read_log_tail(
        &s.dirs.logs,
        std::path::Path::new(file),
        q.lines.unwrap_or(200).min(5000),
    )
    .map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => {
            AdminError::new(StatusCode::FORBIDDEN, "forbidden", e.to_string())
        }
        std::io::ErrorKind::NotFound => {
            AdminError::new(StatusCode::NOT_FOUND, "not_found", e.to_string())
        }
        _ => AdminError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            format!("读取日志文件失败：{e}"),
        ),
    })?;
    let content = pipeline::redact_observer_text(&s.keypools, &[], &raw);
    let lines = content.lines().count();
    Ok(Json(LogTailResponse {
        name: file.to_string(),
        lines,
        content,
    }))
}

pub(super) async fn clear_logs(s: Arc<Shared>) -> AdminResult<ClearLogsResult> {
    let summary = s
        .logs
        .clear()
        .map_err(|e| GatewayError::Config(format!("清理日志失败：{e}")))?;
    invalidate_storage_stats_cache();
    s.emit("logs.changed", json!(summary));
    s.emit(
        "storage.changed",
        json!({"freed_bytes": summary.freed_bytes}),
    );
    Ok(Json(ClearLogsResult {
        freed_bytes: summary.freed_bytes,
        removed_files: summary.removed_files,
        truncated_files: summary.truncated_files,
    }))
}

fn network_config_to_dto(cfg: &NetworkConfig, fallback_proxy: Option<&str>) -> NetworkConfigDto {
    let norm = cfg.normalized();
    let resolved = zenpie_x::proxy::resolve_proxy(&norm, fallback_proxy);
    let mut dto: NetworkConfigDto = convert_json(&norm).unwrap_or_default();
    dto.effective_proxy = resolved.summary_redacted();
    dto.effective_source = Some(resolved.source);
    dto
}

fn network_config_from_dto(dto: &NetworkConfigDto) -> Result<NetworkConfig, AdminError> {
    let cfg: NetworkConfig = convert_json(dto).map_err(|e| bad_req(e.to_string()))?;
    let cfg = cfg.normalized();
    cfg.validate().map_err(|e| bad_req(e.to_string()))?;
    Ok(cfg)
}

pub(super) async fn get_network(s: Arc<Shared>) -> AdminResult<NetworkConfigDto> {
    let dto = network_config_to_dto(&s.network.load(), s.config().net.proxy.as_deref());
    Ok(Json(dto))
}

pub(super) async fn put_network(
    s: Arc<Shared>,
    req: NetworkConfigDto,
) -> AdminResult<NetworkConfigDto> {
    let saved = s.apply_network_config(&network_config_from_dto(&req)?)?;
    Ok(Json(network_config_to_dto(
        &saved,
        s.config().net.proxy.as_deref(),
    )))
}

pub(super) async fn test_network(
    s: Arc<Shared>,
    req: Option<NetworkTestRequest>,
) -> AdminResult<NetworkTestResultDto> {
    let req = req.unwrap_or_default();
    let net_cfg = match &req.config {
        Some(dto) => network_config_from_dto(dto)?,
        None => (**s.network.load()).clone(),
    };
    let test_url = req
        .test_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .unwrap_or("https://api.github.com");
    let parsed_test = zenpie_x::url::Url::parse(test_url)
        .map_err(|_| bad_req("测试地址不是合法的 http/https 链接"))?;
    if !matches!(parsed_test.scheme(), "http" | "https") {
        return Err(bad_req("测试地址必须以 http:// 或 https:// 开头"));
    }
    if !parsed_test.username().is_empty() || parsed_test.password().is_some() {
        return Err(bad_req("测试地址不能包含用户名或密码"));
    }
    if !s.dev_network {
        let host = parsed_test
            .host_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if host.is_empty()
            || host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| !zenpie_core::net::public_destination(ip))
        {
            return Err(bad_req("测试地址不能指向本机或内网地址"));
        }
    }
    let has_override = req.target.is_some()
        || req
            .proxy_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty());
    let res = if has_override {
        let target: Option<ProxyTarget> = req.target.as_ref().and_then(|t| convert_json(t).ok());
        zenpie_x::proxy::test_proxy_target_connectivity(
            &net_cfg,
            target.as_ref(),
            req.proxy_url.as_deref(),
            test_url,
        )
        .await
    } else {
        let non_sys = req.config.is_some()
            && !matches!(
                net_cfg.default_target,
                ProxyTarget::System | ProxyTarget::Inherit
            );
        let gw_cfg = (!non_sys).then(|| s.config());
        let fallback = gw_cfg.as_deref().and_then(|c| c.net.proxy.as_deref());
        zenpie_x::proxy::test_proxy_connectivity_with_fallback(&net_cfg, fallback, test_url).await
    }
    .map_err(|msg| AdminError::new(StatusCode::BAD_GATEWAY, "proxy_test_failed", msg))?;
    let mode = match res.mode {
        ProxyMode::System => "system",
        ProxyMode::Custom => "custom",
        ProxyMode::Direct => "direct",
    };
    Ok(Json(NetworkTestResultDto {
        test_url: res.test_url,
        status: res.status,
        latency_ms: res.latency_ms,
        mode: mode.to_string(),
        source: res.source,
        effective_proxy: res.effective_proxy,
    }))
}

pub(super) async fn get_model_policy(s: Arc<Shared>) -> Json<ModelPolicyDto> {
    Json(s.config().model_policy.clone())
}

pub(super) async fn put_model_policy(
    s: Arc<Shared>,
    req: ModelPolicyDto,
) -> AdminResult<ModelPolicyDto> {
    let next = req.normalized();
    for (agent, effort) in &next.per_agent_reasoning_effort {
        validate_effort(&format!("Agent `{agent}`"), effort)?;
    }
    let out = next.clone();
    let mut edit = s.begin_config_edit("models.policy_updated");
    edit.config.model_policy = next;
    edit.commit()?;
    s.emit("models.policy_updated", json!({"source": "admin"}));
    Ok(Json(out))
}

static STORAGE_STATS_CACHE: OnceLock<Mutex<Option<(Instant, StorageStats)>>> = OnceLock::new();
const STORAGE_STATS_TTL: Duration = Duration::from_secs(30);

pub(super) fn invalidate_storage_stats_cache() {
    if let Some(cell) = STORAGE_STATS_CACHE.get() {
        *lock(cell) = None;
    }
}

pub(super) async fn storage_stats_cached(s: &Arc<Shared>) -> StorageStats {
    let cell = STORAGE_STATS_CACHE.get_or_init(|| Mutex::new(None));
    if let Some((at, stats)) = lock(cell).as_ref()
        && at.elapsed() < STORAGE_STATS_TTL
    {
        return stats.clone();
    }
    let dirs = s.dirs.clone();
    let computed = tokio::task::spawn_blocking(move || {
        let u = zenpie_x::storage_usage(&dirs);
        StorageStats {
            home_dir: u.home_dir.display().to_string(),
            source_bytes: u.source_bytes,
            cache_bytes: u.cache_bytes,
            logs_bytes: u.logs_bytes,
            state_bytes: u.state_bytes,
        }
    })
    .await
    .unwrap_or_default();
    *lock(cell) = Some((Instant::now(), computed.clone()));
    computed
}

pub(super) async fn storage_stats(s: Arc<Shared>) -> Json<StorageStats> {
    Json(storage_stats_cached(&s).await)
}

pub(super) async fn clear_cache(s: Arc<Shared>) -> AdminResult<ClearCacheResult> {
    let freed_bytes = zenpie_x::clear_cache(&s.dirs)
        .map_err(|e| GatewayError::Config(format!("清理缓存失败：{e}")))?;
    s.media.clear();
    s.provider_models.invalidate_all();
    s.quota_cache.invalidate();
    invalidate_storage_stats_cache();
    s.emit("storage.changed", json!({"freed_bytes": freed_bytes}));
    Ok(Json(ClearCacheResult { freed_bytes }))
}

#[derive(Deserialize)]
pub(super) struct RequestsQuery {
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

pub(super) async fn requests(s: Arc<Shared>, q: RequestsQuery) -> Json<Vec<RequestTrace>> {
    let rid = q.request_id.as_deref().filter(|r| !r.is_empty());
    Json(pipeline::usage_plugin::usage_list_request_traces(&s, rid, q.limit.unwrap_or(100)).await)
}

pub(super) async fn requests_inflight(s: Arc<Shared>) -> Json<Vec<InFlightRequest>> {
    Json(s.inflight.snapshot())
}

#[derive(Deserialize)]
pub(super) struct UsagePreviewQuery {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default, alias = "item")]
    item_name: Option<String>,
    #[serde(default)]
    tag: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct UsageBudgetQuery {
    #[serde(default)]
    tz_offset_mins: Option<i32>,
}

pub(super) async fn usage_summary(s: Arc<Shared>, q: UsageSummaryQuery) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_summary(&s, q).await)
}

pub(super) async fn usage_budget(s: Arc<Shared>, q: UsageBudgetQuery) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_budget(&s, q.tz_offset_mins).await)
}

pub(super) async fn usage_list_traces(s: Arc<Shared>, q: UsageTracesQuery) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_list_traces(&s, q).await)
}

pub(super) async fn usage_trace_detail(s: Arc<Shared>, id: String) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_trace_detail(&s, &id).await)
}

pub(super) async fn usage_trace_preview(
    s: Arc<Shared>,
    id: String,
    q: UsagePreviewQuery,
) -> Json<Value> {
    Json(
        pipeline::usage_plugin::usage_trace_preview(
            &s,
            &id,
            q.kind.as_deref(),
            q.item_name.as_deref(),
            q.tag.as_deref(),
        )
        .await,
    )
}

pub(super) async fn usage_clear(s: Arc<Shared>) -> Json<Value> {
    invalidate_storage_stats_cache();
    Json(pipeline::usage_plugin::usage_clear(&s).await)
}

pub(super) async fn router_status(s: Arc<Shared>) -> Json<RouterStatus> {
    let Some(active) = s.bus.active(Slot::Router) else {
        return Json(RouterStatus::default());
    };
    let plugin_id = Some(active.plugin_id);
    let payload = zenpie_x::json::to_vec(&json!({
        "route-ctx": { "op": "status", "now_ms": s.now_ms() }
    }))
    .unwrap_or_default();
    if let Ok(bytes) = s
        .bus
        .invoke(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            Slot::Router,
            "select-candidates",
            &payload,
        )
        .await
        && let Ok(val @ Value::Object(_)) = zenpie_x::json::from_slice::<Value>(&bytes)
        && let Ok(mut parsed) = zenpie_x::json::from_value::<RouterStatus>(val)
    {
        parsed.plugin_id = plugin_id;
        return Json(parsed);
    }
    Json(RouterStatus {
        plugin_id,
        ..RouterStatus::default()
    })
}

fn profile_view(p: &ZoneProfileRecord) -> ZoneProfile {
    ZoneProfile {
        id: p.id.clone(),
        label: p.label.clone(),
        allowed_zones: p
            .allowed_zones
            .iter()
            .map(|z| NetworkZone::parse_lossy(z))
            .collect(),
        allowed_envs: p.allowed_envs.clone(),
    }
}

fn profile_record(p: ZoneProfile) -> ZoneProfileRecord {
    let mut allowed_zones: Vec<String> = p
        .allowed_zones
        .iter()
        .map(|z| z.as_str().to_string())
        .collect();
    allowed_zones.dedup();
    ZoneProfileRecord {
        label: trim_non_empty(&p.label).unwrap_or_else(|| p.id.clone()),
        id: p.id,
        allowed_zones,
        allowed_envs: p
            .allowed_envs
            .into_iter()
            .filter_map(|e| trim_non_empty(&e))
            .collect(),
    }
}

pub(super) async fn list_zone_profiles(s: Arc<Shared>) -> Json<Vec<ZoneProfile>> {
    Json(s.config().zone_profiles.iter().map(profile_view).collect())
}

pub(super) async fn add_zone_profile(s: Arc<Shared>, req: ZoneProfile) -> AdminResult<ZoneProfile> {
    if !federation::valid_peer_id(&req.id) {
        return Err(bad_req(
            "访问范围规则标识只能包含小写字母、数字、- 与 _（且不能为 local）",
        ));
    }
    let record = profile_record(req);
    let view = profile_view(&record);
    let mut edit = s.begin_config_edit("zone_profile.added");
    if edit.config.zone_profiles.iter().any(|p| p.id == record.id) {
        return Err(GatewayError::Invalid(format!("访问范围规则 {} 已存在", record.id)).into());
    }
    edit.config.zone_profiles.push(record);
    edit.commit()?;
    Ok(Json(view))
}

pub(super) async fn update_zone_profile(
    s: Arc<Shared>,
    id: String,
    mut req: ZoneProfile,
) -> AdminResult<ZoneProfile> {
    req.id = id.clone();
    let record = profile_record(req);
    let view = profile_view(&record);
    let mut edit = s.begin_config_edit("zone_profile.updated");
    let Some(slot) = edit.config.zone_profiles.iter_mut().find(|p| p.id == id) else {
        return Err(GatewayError::NotFound(format!("访问范围规则 {id}")).into());
    };
    *slot = record;
    edit.commit()?;
    Ok(Json(view))
}

pub(super) async fn remove_zone_profile(s: Arc<Shared>, id: String) -> AdminResult<Value> {
    let mut edit = s.begin_config_edit("zone_profile.removed");
    let bound: Vec<String> = edit
        .config
        .api_keys
        .iter()
        .filter(|k| k.profile.as_deref() == Some(id.as_str()))
        .map(|k| k.label.clone())
        .collect();
    if !bound.is_empty() {
        return Err(GatewayError::Invalid(format!(
            "访问范围规则 {id} 仍被 {} 把 AI 调用密钥使用（{}），请先修改或删除这些密钥",
            bound.len(),
            bound.join("、")
        ))
        .into());
    }
    let before = edit.config.zone_profiles.len();
    edit.config.zone_profiles.retain(|p| p.id != id);
    if edit.config.zone_profiles.len() == before {
        return Err(GatewayError::NotFound(format!("访问范围规则 {id}")).into());
    }
    edit.commit()?;
    Ok(Json(json!({"ok": true})))
}

pub(super) async fn get_grants(s: Arc<Shared>, id: String) -> Json<Vec<String>> {
    Json(
        s.config()
            .granted_hosts
            .get(&id)
            .cloned()
            .unwrap_or_default(),
    )
}

#[derive(Deserialize)]
pub(super) struct GrantsReq {
    hosts: Vec<String>,
}

pub(super) async fn put_grants(s: Arc<Shared>, id: String, req: GrantsReq) -> AdminResult<Value> {
    let mut edit = s.begin_config_edit("plugin.granted_hosts");
    let hosts = crate::gateway::state::set_granted_hosts(&mut edit.config, &id, &req.hosts)?;
    edit.commit()?;
    Ok(Json(json!({"ok": true, "hosts": hosts})))
}

pub(super) async fn get_protocol(s: Arc<Shared>) -> Json<ProtocolStatus> {
    Json(s.protocol.status(&s).await)
}

pub(super) async fn put_protocol(
    s: Arc<Shared>,
    req: ProtocolConfig,
) -> AdminResult<ProtocolStatus> {
    let record = protocol::config_from_api(&req);
    record.validate().map_err(bad_req)?;
    {
        let mut edit = s.begin_config_edit("protocol.updated");
        edit.config.protocol = record;
        edit.commit()?;
    }
    s.emit("protocol.updated", json!({"source": "admin"}));
    Ok(Json(s.protocol.status(&s).await))
}

pub(super) fn router_to_dto(cfg: &RouterConfig) -> RouterConfigDto {
    let mut dto: RouterConfigDto = convert_json(cfg).unwrap_or_default();
    for r in &mut dto.routes {
        r.max_context_tokens = r.max_context_tokens.filter(|&v| v > 0);
    }
    dto
}

pub(super) async fn get_router(s: Arc<Shared>) -> Json<RouterConfigDto> {
    Json(router_to_dto(
        &crate::gateway::state::effective_router_config(&s),
    ))
}

pub(super) async fn put_router(s: Arc<Shared>, req: RouterConfigDto) -> AdminResult<Value> {
    let mut router_cfg: RouterConfig = convert_json(&req).map_err(|e| bad_req(e.to_string()))?;
    let active_router = s.bus.active(Slot::Router);
    let mut edit = s.begin_config_edit("router.updated");
    router_cfg.normalize();
    crate::gateway::state::heal_legacy_prefixed_candidates(
        &mut router_cfg,
        &edit.config,
        &s.provider_models,
    );
    let pids: Vec<&str> = active_router
        .as_ref()
        .map(|r| r.plugin_id.as_str())
        .into_iter()
        .collect();
    crate::gateway::state::apply_router_config(&mut edit.config, &pids, router_cfg)?;
    edit.commit()?;
    s.emit("router.changed", json!({"source": "admin"}));
    if let Some(active_router) = active_router {
        s.emit(
            "plugin.settings_changed",
            json!({"id": active_router.plugin_id, "module": "default"}),
        );
    }
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

fn web_search_policy_to_dto(cfg: &GatewayConfig) -> WebSearchPolicyDto {
    WebSearchPolicyDto {
        mode: cfg.web_search_mode,
        per_provider: cfg.provider_web_search_modes.clone(),
    }
}

pub(super) async fn get_web_search_policy(s: Arc<Shared>) -> Json<WebSearchPolicyDto> {
    Json(web_search_policy_to_dto(&s.config()))
}

pub(super) async fn put_web_search_policy(
    s: Arc<Shared>,
    req: WebSearchPolicyDto,
) -> AdminResult<WebSearchPolicyDto> {
    let mut sanitized = BTreeMap::new();
    for (key, mode) in req.per_provider {
        let trimmed = key.trim();
        if trimmed.is_empty() || trimmed.len() > 160 {
            return Err(bad_req("无效的供应商联网搜索策略键"));
        }
        sanitized.insert(trimmed.to_string(), mode);
    }
    let mut edit = s.begin_config_edit("web_search.policy_updated");
    edit.config.web_search_mode = req.mode;
    edit.config.provider_web_search_modes = sanitized.clone();
    let updated = web_search_policy_to_dto(&edit.config);
    edit.commit()?;
    s.emit(
        "web_search.policy_changed",
        json!({ "mode": updated.mode.as_str() }),
    );
    Ok(Json(updated))
}

pub(super) async fn get_pipeline(s: Arc<Shared>) -> Json<PipelineStatus> {
    Json(s.pipeline.status(&s))
}

fn ensure_plugin_slot(
    plugins: &BTreeMap<String, crate::gateway::state::PluginRecord>,
    plugin_id: &str,
    slot: Slot,
    label: &str,
) -> Result<(), AdminError> {
    let Some(rec) = plugins.get(plugin_id) else {
        return Err(bad_req(format!("{label} `{plugin_id}` 未安装")));
    };
    let ok = rec
        .candidate
        .as_ref()
        .is_some_and(|c| c.manifest.modules.iter().any(|m| m.slot == slot));
    if !ok {
        return Err(bad_req(format!(
            "插件 `{plugin_id}` 未声明 {} 槽位",
            slot.as_str()
        )));
    }
    Ok(())
}

pub(super) async fn put_pipeline(
    s: Arc<Shared>,
    req: PipelineConfig,
) -> AdminResult<PipelineStatus> {
    let record = pipeline::api_to_record(&req);
    record.validate().map_err(bad_req)?;
    {
        let plugins = lock(&s.plugins);
        for mw in &record.middlewares {
            ensure_plugin_slot(&plugins, &mw.plugin_id, Slot::Middleware, "请求处理插件")?;
        }
        for obs in &record.observers {
            ensure_plugin_slot(&plugins, &obs.plugin_id, Slot::Observer, "用量统计插件")?;
        }
    }
    {
        let mut edit = s.begin_config_edit("pipeline.updated");
        edit.config.pipeline = record;
        edit.commit()?;
    }
    s.pipeline.reconcile_observers(&s).await;
    s.emit("pipeline.updated", json!({"source": "admin"}));
    Ok(Json(s.pipeline.status(&s)))
}

pub(super) async fn flush_observer(s: Arc<Shared>, id: String) -> AdminResult<ObserverFlushResult> {
    s.pipeline
        .flush_observer(&id)
        .await
        .map(Json)
        .map_err(|msg| AdminError::new(StatusCode::NOT_FOUND, "not_found", msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::state::test_support::new_test_gateway;
    use zenpie_core::router::RouteGroupConfig;

    #[tokio::test]
    async fn put_router_and_put_grants_use_centralized_policy_helpers() {
        let gw = new_test_gateway("config-routes-b3-b4", false);
        {
            let mut edit = gw.shared.begin_config_edit("seed");
            edit.config.router.routes = vec![RouteGroupConfig {
                name: "keep-cz".into(),
                allow_cross_zone_fallback: true,
                ..Default::default()
            }];
            edit.commit().expect("seed");
        }

        let dto: RouterConfigDto = zenpie_x::json::from_value(json!({
            "routes": [
                {"name": "keep-cz", "allow_cross_zone_fallback": false, "candidates": []},
                {"name": "new-cz", "allow_cross_zone_fallback": true, "candidates": []}
            ],
            "aliases": {}
        }))
        .expect("dto");
        put_router(Arc::clone(&gw.shared), dto)
            .await
            .expect("put_router");
        let cfg = gw.shared.config();
        assert!(
            cfg.router
                .routes
                .iter()
                .find(|r| r.name == "keep-cz")
                .is_some_and(|r| r.allow_cross_zone_fallback)
        );
        assert!(
            cfg.router
                .routes
                .iter()
                .find(|r| r.name == "new-cz")
                .is_some_and(|r| !r.allow_cross_zone_fallback)
        );

        assert!(
            put_grants(
                Arc::clone(&gw.shared),
                "provider-a".into(),
                GrantsReq {
                    hosts: vec!["*.evil.com".into()]
                },
            )
            .await
            .is_err()
        );
        put_grants(
            Arc::clone(&gw.shared),
            "provider-a".into(),
            GrantsReq {
                hosts: vec!["API.Example.COM".into(), "api.example.com".into()],
            },
        )
        .await
        .expect("valid put_grants");
        assert_eq!(
            gw.shared.config().granted_hosts.get("provider-a"),
            Some(&vec!["api.example.com".to_string()])
        );
    }

    #[tokio::test]
    async fn put_router_heals_catalog_verified_legacy_and_preserves_same_prefix_models() {
        let gw = new_test_gateway("config-routes-normalize-peer", false);
        gw.shared.provider_models.seed_models_for_test(
            "provider-tencent",
            "tencent-intranet",
            &["gpt-6.3-astra"],
        );
        gw.shared.provider_models.seed_models_for_test(
            "provider-openrouter",
            "openrouter",
            &["openrouter/free", "anthropic/claude-sonnet-4"],
        );

        let dto: RouterConfigDto = zenpie_x::json::from_value(json!({
            "routes": [{
                "name": "gpt-astra-latest",
                "display_name": "OpenAI: GPT Astra Latest",
                "strategy": "failover",
                "candidates": [
                    {
                        "enabled": true,
                        "provider": "tencent-intranet",
                        "model": "tencent-intranet/gpt-6.3-astra"
                    },
                    {
                        "enabled": true,
                        "provider": "openrouter",
                        "model": "openrouter/free"
                    },
                    {
                        "enabled": true,
                        "provider": "openrouter",
                        "model": "openrouter/openrouter/free"
                    },
                    {
                        "enabled": true,
                        "provider": "peer:vm-us-0-5",
                        "model": "vm-us-0-5/codex/gpt-6.3-astra"
                    },
                    {
                        "enabled": true,
                        "target": "peer",
                        "peer_id": "alpha",
                        "model": "alpha/foo"
                    }
                ]
            }],
            "aliases": {}
        }))
        .expect("dto");

        put_router(Arc::clone(&gw.shared), dto)
            .await
            .expect("put_router");

        let cfg = gw.shared.config();
        let route = cfg
            .router
            .routes
            .iter()
            .find(|r| r.name == "gpt-astra-latest")
            .expect("route saved");
        assert_eq!(route.candidates.len(), 5);

        // Legacy pre-#320 local candidate verified against catalog is healed once.
        assert!(!route.candidates[0].is_peer());
        assert_eq!(route.candidates[0].target.as_deref(), Some("provider"));
        assert_eq!(
            route.candidates[0].plugin.as_deref(),
            Some("provider-tencent")
        );
        assert_eq!(
            route.candidates[0].provider.as_deref(),
            Some("tencent-intranet")
        );
        assert_eq!(route.candidates[0].model, "gpt-6.3-astra");

        // Canonical same-prefix upstream model ID (`openrouter/free`) MUST NOT be truncated.
        assert!(!route.candidates[1].is_peer());
        assert_eq!(route.candidates[1].provider.as_deref(), Some("openrouter"));
        assert_eq!(route.candidates[1].model, "openrouter/free");

        // Legacy double-prefixed `openrouter/openrouter/free` heals once to `openrouter/free`.
        assert!(!route.candidates[2].is_peer());
        assert_eq!(route.candidates[2].target.as_deref(), Some("provider"));
        assert_eq!(
            route.candidates[2].plugin.as_deref(),
            Some("provider-openrouter")
        );
        assert_eq!(route.candidates[2].provider.as_deref(), Some("openrouter"));
        assert_eq!(route.candidates[2].model, "openrouter/free");

        // Legacy `provider: "peer:<id>"` migrates cleanly.
        assert!(route.candidates[3].is_peer());
        assert_eq!(route.candidates[3].peer_id.as_deref(), Some("vm-us-0-5"));
        assert_eq!(route.candidates[3].provider, None);
        assert_eq!(route.candidates[3].model, "codex/gpt-6.3-astra");

        // Canonical peer candidate whose remote model starts with `<peer_id>/` stays intact.
        assert!(route.candidates[4].is_peer());
        assert_eq!(route.candidates[4].peer_id.as_deref(), Some("alpha"));
        assert_eq!(route.candidates[4].model, "alpha/foo");

        // Reloading / re-saving / reading effective config must be strictly idempotent.
        let reloaded = crate::gateway::state::effective_router_config(&gw.shared);
        let roundtrip_dto = router_to_dto(&reloaded);
        put_router(Arc::clone(&gw.shared), roundtrip_dto)
            .await
            .expect("second put_router");
        let after = gw.shared.config();
        let after_route = after
            .router
            .routes
            .iter()
            .find(|r| r.name == "gpt-astra-latest")
            .expect("route still saved");
        assert_eq!(after_route.candidates[1].model, "openrouter/free");
        assert_eq!(after_route.candidates[2].model, "openrouter/free");
        assert_eq!(after_route.candidates[4].model, "alpha/foo");
    }

    #[tokio::test]
    async fn put_router_never_truncates_same_prefix_model_when_catalog_empty() {
        let gw = new_test_gateway("config-routes-offline-same-prefix", false);
        let dto: RouterConfigDto = zenpie_x::json::from_value(json!({
            "routes": [{
                "name": "free-route",
                "candidates": [{
                    "enabled": true,
                    "provider": "openrouter",
                    "model": "openrouter/free"
                }]
            }],
            "aliases": {}
        }))
        .expect("dto");

        put_router(Arc::clone(&gw.shared), dto)
            .await
            .expect("put_router");

        let reloaded = crate::gateway::state::effective_router_config(&gw.shared);
        assert_eq!(reloaded.routes[0].candidates[0].model, "openrouter/free");
    }
}
