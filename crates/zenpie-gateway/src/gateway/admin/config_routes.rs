//! 管理面系统配置路由：日志、网络代理、模型策略、存储、路由、访问范围规则、协议与处理管线。

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    InFlightRequest, LogFileInfo, LogTailResponse, ModelPolicyDto, NetworkConfigDto,
    NetworkScopeRoutesDto, NetworkTestRequest, NetworkTestResultDto, NetworkZone,
    ObserverFlushResult, PipelineConfig, PipelineStatus, ProtocolConfig, ProtocolStatus,
    ProxyProfileDto, ProxyTargetDto, RequestTrace, RouterCandidateDto, RouterConfigDto,
    RouterRouteDto, RouterStatus, WebSearchMode, WebSearchPolicyDto, ZoneProfile,
};
use zenpie_core::config::{
    GatewayConfig, ModelPolicyConfig, WebSearchMode as CoreWebSearchMode, ZoneProfileRecord,
};
use zenpie_core::router::{RouteCandidateConfig, RouteGroupConfig, RouterConfig};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;

use super::{AdminError, AdminResult};
use crate::gateway::{GatewayError, Shared, federation, lock, pipeline, protocol, provider_models};

/// 最近的插件与网关日志（已打码，含重启 JSONL 回填，09-persistence-and-caching.md），供「用量与日志」页。
pub(super) async fn logs(State(s): State<Arc<Shared>>) -> Json<Vec<zenpie_api::LogEntry>> {
    let entries: Vec<zenpie_api::LogEntry> = s.logs.recent().into_iter().rev().take(500).collect();
    Json(entries)
}

/// `GET /api/v1/logs/files`：列出 `~/.zenpie/logs/` 下的持久化诊断与审计日志文件。
pub(super) async fn list_log_files(State(s): State<Arc<Shared>>) -> Json<Vec<LogFileInfo>> {
    let files = zenpie_x::logging::list_log_files(&s.dirs.logs)
        .into_iter()
        .map(|f| LogFileInfo {
            name: f.name,
            path: f.path.display().to_string(),
            size_bytes: f.size_bytes,
            modified_at: f.modified_at,
        })
        .collect();
    Json(files)
}

#[derive(Debug, Deserialize)]
pub(super) struct LogTailQuery {
    file: String,
    #[serde(default)]
    lines: Option<usize>,
}

/// `GET /api/v1/logs/tail?file=<name>&lines=<N>`：严格目录禁闭校验下读取单个日志文件尾部内容。
pub(super) async fn tail_log_file(
    State(s): State<Arc<Shared>>,
    Query(q): Query<LogTailQuery>,
) -> AdminResult<LogTailResponse> {
    let file = q.file.trim();
    if file.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "缺少 file 查询参数",
        ));
    }
    let max_lines = q.lines.unwrap_or(200).min(5000);
    let raw = zenpie_x::logging::read_log_tail(&s.dirs.logs, std::path::Path::new(file), max_lines)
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
    let lines = if content.is_empty() {
        0
    } else {
        content.lines().count()
    };
    Ok(Json(LogTailResponse {
        name: file.to_string(),
        lines,
        content,
    }))
}

/// `POST /api/v1/logs/clear`：清空运行期日志缓冲并清理 `~/.zenpie/logs/` 下的日志文件（活动句柄原地截断归零）。
pub(super) async fn clear_logs(
    State(s): State<Arc<Shared>>,
) -> AdminResult<zenpie_api::ClearLogsResult> {
    let summary = s
        .logs
        .clear()
        .map_err(|e| GatewayError::Config(format!("清理日志失败：{e}")))?;
    s.emit(
        "logs.changed",
        json!({
            "freed_bytes": summary.freed_bytes,
            "removed_files": summary.removed_files,
            "truncated_files": summary.truncated_files,
        }),
    );
    s.emit(
        "storage.changed",
        json!({"freed_bytes": summary.freed_bytes}),
    );
    Ok(Json(zenpie_api::ClearLogsResult {
        freed_bytes: summary.freed_bytes,
        removed_files: summary.removed_files,
        truncated_files: summary.truncated_files,
    }))
}

fn proxy_mode_to_str(mode: zenpie_x::proxy::ProxyMode) -> &'static str {
    match mode {
        zenpie_x::proxy::ProxyMode::System => "system",
        zenpie_x::proxy::ProxyMode::Custom => "custom",
        zenpie_x::proxy::ProxyMode::Direct => "direct",
    }
}

fn proxy_target_to_dto(target: &zenpie_x::proxy::ProxyTarget) -> ProxyTargetDto {
    match target {
        zenpie_x::proxy::ProxyTarget::Inherit => ProxyTargetDto::Inherit,
        zenpie_x::proxy::ProxyTarget::Direct => ProxyTargetDto::Direct,
        zenpie_x::proxy::ProxyTarget::System => ProxyTargetDto::System,
        zenpie_x::proxy::ProxyTarget::Profile(id) => ProxyTargetDto::Profile(id.clone()),
    }
}

fn proxy_target_from_dto(target: &ProxyTargetDto) -> zenpie_x::proxy::ProxyTarget {
    match target {
        ProxyTargetDto::Inherit => zenpie_x::proxy::ProxyTarget::Inherit,
        ProxyTargetDto::Direct => zenpie_x::proxy::ProxyTarget::Direct,
        ProxyTargetDto::System => zenpie_x::proxy::ProxyTarget::System,
        ProxyTargetDto::Profile(id) => zenpie_x::proxy::ProxyTarget::Profile(id.clone()),
    }
}

fn network_config_to_dto(
    cfg: &zenpie_x::proxy::NetworkConfig,
    fallback_proxy: Option<&str>,
) -> NetworkConfigDto {
    let norm = cfg.normalized();
    let resolved = zenpie_x::proxy::resolve_proxy(&norm, fallback_proxy);
    NetworkConfigDto {
        default_target: proxy_target_to_dto(&norm.default_target),
        proxies: norm
            .proxies
            .into_iter()
            .map(|p| ProxyProfileDto {
                id: p.id,
                name: p.name,
                url: p.url,
                no_proxy: p.no_proxy,
            })
            .collect(),
        no_proxy: norm.no_proxy,
        scopes: NetworkScopeRoutesDto {
            ota_update: proxy_target_to_dto(&norm.scopes.ota_update),
            git_sync: proxy_target_to_dto(&norm.scopes.git_sync),
            plugin_registry: proxy_target_to_dto(&norm.scopes.plugin_registry),
            mcp_and_tools: proxy_target_to_dto(&norm.scopes.mcp_and_tools),
        },
        provider_routes: norm
            .provider_routes
            .iter()
            .map(|(k, v)| (k.clone(), proxy_target_to_dto(v)))
            .collect(),
        agent_routes: norm
            .agent_routes
            .iter()
            .map(|(k, v)| (k.clone(), proxy_target_to_dto(v)))
            .collect(),
        plugin_routes: norm
            .plugin_routes
            .iter()
            .map(|(k, v)| (k.clone(), proxy_target_to_dto(v)))
            .collect(),
        effective_source: Some(resolved.source.clone()),
        effective_proxy: resolved.summary_redacted(),
    }
}

fn network_config_from_dto(
    dto: &NetworkConfigDto,
) -> Result<zenpie_x::proxy::NetworkConfig, AdminError> {
    let cfg = zenpie_x::proxy::NetworkConfig {
        default_target: proxy_target_from_dto(&dto.default_target),
        proxies: dto
            .proxies
            .iter()
            .map(|p| zenpie_x::proxy::ProxyProfile {
                id: p.id.clone(),
                name: p.name.clone(),
                url: p.url.clone(),
                no_proxy: p.no_proxy.clone(),
            })
            .collect(),
        no_proxy: dto.no_proxy.clone(),
        scopes: zenpie_x::proxy::NetworkScopeRoutes {
            ota_update: proxy_target_from_dto(&dto.scopes.ota_update),
            git_sync: proxy_target_from_dto(&dto.scopes.git_sync),
            plugin_registry: proxy_target_from_dto(&dto.scopes.plugin_registry),
            mcp_and_tools: proxy_target_from_dto(&dto.scopes.mcp_and_tools),
        },
        provider_routes: dto
            .provider_routes
            .iter()
            .map(|(k, v)| (k.clone(), proxy_target_from_dto(v)))
            .collect(),
        agent_routes: dto
            .agent_routes
            .iter()
            .map(|(k, v)| (k.clone(), proxy_target_from_dto(v)))
            .collect(),
        plugin_routes: dto
            .plugin_routes
            .iter()
            .map(|(k, v)| (k.clone(), proxy_target_from_dto(v)))
            .collect(),
    }
    .normalized();
    cfg.validate()
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", e.to_string()))?;
    Ok(cfg)
}

/// `GET /api/v1/network`：读取 `~/.zenpie/config/network.toml` 及当前脱敏生效代理摘要。
pub(super) async fn get_network(State(s): State<Arc<Shared>>) -> AdminResult<NetworkConfigDto> {
    let cfg = zenpie_x::proxy::load_network_config(&s.dirs)
        .map_err(|e| GatewayError::Config(format!("读取 network.toml 失败：{e}")))?;
    let gw_cfg = s.config();
    Ok(Json(network_config_to_dto(
        &cfg,
        gw_cfg.net.proxy.as_deref(),
    )))
}

/// `PUT /api/v1/network`：原子保存 `~/.zenpie/config/network.toml` 并无锁热替换网关与插件出站 HTTP 客户端。
pub(super) async fn put_network(
    State(s): State<Arc<Shared>>,
    Json(req): Json<NetworkConfigDto>,
) -> AdminResult<NetworkConfigDto> {
    let net_cfg = network_config_from_dto(&req)?;
    let saved = s.apply_network_config(&net_cfg)?;
    let gw_cfg = s.config();
    Ok(Json(network_config_to_dto(
        &saved,
        gw_cfg.net.proxy.as_deref(),
    )))
}

/// `POST /api/v1/network/test`：使用指定或当前代理配置探测目标 URL 连通性。
pub(super) async fn test_network(
    State(s): State<Arc<Shared>>,
    req: Option<Json<NetworkTestRequest>>,
) -> AdminResult<NetworkTestResultDto> {
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let net_cfg = match &req.config {
        Some(dto) => network_config_from_dto(dto)?,
        None => zenpie_x::proxy::load_network_config(&s.dirs)
            .map_err(|e| GatewayError::Config(format!("读取 network.toml 失败：{e}")))?,
    };
    let test_url = req
        .test_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .unwrap_or("https://api.github.com");
    if !(test_url.starts_with("http://") || test_url.starts_with("https://")) {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "测试地址必须以 http:// 或 https:// 开头",
        ));
    }
    let res = if req.target.is_some()
        || req
            .proxy_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
    {
        let target = req.target.as_ref().map(proxy_target_from_dto);
        zenpie_x::proxy::test_proxy_target_connectivity(
            &net_cfg,
            target.as_ref(),
            req.proxy_url.as_deref(),
            test_url,
        )
        .await
    } else {
        let has_explicit_non_system = req.config.is_some()
            && !matches!(
                net_cfg.default_target,
                zenpie_x::proxy::ProxyTarget::System | zenpie_x::proxy::ProxyTarget::Inherit
            );
        let gw_cfg = (!has_explicit_non_system).then(|| s.config());
        let fallback = gw_cfg.as_deref().and_then(|c| c.net.proxy.as_deref());
        zenpie_x::proxy::test_proxy_connectivity_with_fallback(&net_cfg, fallback, test_url).await
    }
    .map_err(|msg| AdminError::new(StatusCode::BAD_GATEWAY, "proxy_test_failed", msg))?;
    Ok(Json(NetworkTestResultDto {
        test_url: res.test_url,
        status: res.status,
        latency_ms: res.latency_ms,
        mode: proxy_mode_to_str(res.mode).to_string(),
        source: res.source,
        effective_proxy: res.effective_proxy,
    }))
}

fn model_policy_to_dto(policy: &ModelPolicyConfig) -> ModelPolicyDto {
    ModelPolicyDto {
        global_max_context_tokens: policy.global_max_context_tokens,
        per_agent_max_context_tokens: policy.per_agent_max_context_tokens.clone(),
        per_agent_reasoning_effort: policy.per_agent_reasoning_effort.clone(),
    }
}

/// `GET /api/v1/models/policy`：读取全局与按 Agent 的上下文上限及默认思考强度策略。
pub(super) async fn get_model_policy(State(s): State<Arc<Shared>>) -> Json<ModelPolicyDto> {
    Json(model_policy_to_dto(&s.config().model_policy))
}

/// `PUT /api/v1/models/policy`：更新全局与按 Agent 的上下文上限及默认思考强度策略。
pub(super) async fn put_model_policy(
    State(s): State<Arc<Shared>>,
    Json(req): Json<ModelPolicyDto>,
) -> AdminResult<ModelPolicyDto> {
    let next = ModelPolicyConfig {
        global_max_context_tokens: req.global_max_context_tokens,
        per_agent_max_context_tokens: req.per_agent_max_context_tokens,
        per_agent_reasoning_effort: req.per_agent_reasoning_effort,
    }
    .normalized();
    for (agent, effort) in &next.per_agent_reasoning_effort {
        if !provider_models::is_canonical_effort(effort) {
            return Err(AdminError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                format!(
                    "Agent `{agent}` 的思考强度 `{effort}` 不合法，仅支持 {}",
                    provider_models::EFFORT_ORDER.join(" / ")
                ),
            ));
        }
    }
    let out = model_policy_to_dto(&next);
    s.mutate_config("models.policy_updated", |cfg| {
        cfg.model_policy = next;
        Ok(())
    })?;
    s.emit("models.policy_updated", json!({"source": "admin"}));
    Ok(Json(out))
}

/// `GET /api/v1/storage`：统计 `~/.zenpie/` 目录与各类空间占用（09-persistence-and-caching.md 的「目录分工」一节）。
pub(super) async fn storage_stats(State(s): State<Arc<Shared>>) -> Json<zenpie_api::StorageStats> {
    let u = zenpie_x::storage_usage(&s.dirs);
    Json(zenpie_api::StorageStats {
        home_dir: u.home_dir.display().to_string(),
        source_bytes: u.source_bytes,
        cache_bytes: u.cache_bytes,
        logs_bytes: u.logs_bytes,
        state_bytes: u.state_bytes,
    })
}

/// `POST /api/v1/storage/clear-cache`：仅清空 `cache/` 可重建文件，保留 `config/`、`data/`、`state/`（09-persistence-and-caching.md 的「目录分工」一节）。
pub(super) async fn clear_cache(
    State(s): State<Arc<Shared>>,
) -> AdminResult<zenpie_api::ClearCacheResult> {
    let freed_bytes = zenpie_x::clear_cache(&s.dirs)
        .map_err(|e| GatewayError::Config(format!("清理缓存失败：{e}")))?;
    s.media.clear();
    s.provider_models.clear();
    s.quota_cache.invalidate();
    s.emit("storage.changed", json!({"freed_bytes": freed_bytes}));
    Ok(Json(zenpie_api::ClearCacheResult { freed_bytes }))
}

#[derive(Deserialize)]
pub(super) struct RequestsQuery {
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /api/v1/requests?request_id=&limit=`：代理至活跃 `usage-recorder` 插件返回本节点请求追踪列表；
/// 未启用插件时返回空列表（宿主零历史环形缓冲）。
pub(super) async fn requests(
    State(s): State<Arc<Shared>>,
    Query(q): Query<RequestsQuery>,
) -> Json<Vec<RequestTrace>> {
    let rid = q.request_id.as_deref().filter(|r| !r.is_empty());
    Json(pipeline::usage_plugin::usage_list_request_traces(&s, rid, q.limit.unwrap_or(100)).await)
}

/// `GET /api/v1/requests/inflight`：返回当前瞬态在途请求列表（供实时流转图与托盘冷启动水合）。
pub(super) async fn requests_inflight(State(s): State<Arc<Shared>>) -> Json<Vec<InFlightRequest>> {
    Json(s.inflight.snapshot())
}

#[derive(Deserialize)]
pub(super) struct UsageSummaryQuery {
    #[serde(default)]
    range: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct UsagePreviewQuery {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    item_name: Option<String>,
    #[serde(default)]
    tag: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct UsageFlowMetricsQuery {
    #[serde(default)]
    window_secs: Option<u64>,
}

/// `GET /api/v1/usage/status`：返回用量记录插件可用状态与能力清单。
pub(super) async fn usage_status(State(s): State<Arc<Shared>>) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_status(&s).await)
}

/// `GET /api/v1/usage/summary`：按时间范围与维度返回聚合用量、费用与缓存命中率。
pub(super) async fn usage_summary(
    State(s): State<Arc<Shared>>,
    Query(q): Query<UsageSummaryQuery>,
) -> Json<Value> {
    Json(
        pipeline::usage_plugin::usage_summary(
            &s,
            q.range.as_deref(),
            q.agent.as_deref(),
            q.provider.as_deref(),
            q.model.as_deref(),
        )
        .await,
    )
}

/// `GET /api/v1/usage/traces`：分页筛选历史追踪列表。
pub(super) async fn usage_list_traces(
    State(s): State<Arc<Shared>>,
    Query(q): Query<pipeline::usage_plugin::UsageTracesQuery>,
) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_list_traces(&s, q).await)
}

/// `GET /api/v1/usage/traces/{id}`：获取单条请求的完整追踪与 8 分区 `context_breakdown`。
pub(super) async fn usage_trace_detail(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_trace_detail(&s, &id).await)
}

/// `GET /api/v1/usage/traces/{id}/preview`：按需拉取内存易失脱敏提示词预览片段。
pub(super) async fn usage_trace_preview(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Query(q): Query<UsagePreviewQuery>,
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

/// `GET /api/v1/usage/flow-metrics`：获取实时流转图所需的近期窗口流量指标。
pub(super) async fn usage_flow_metrics(
    State(s): State<Arc<Shared>>,
    Query(q): Query<UsageFlowMetricsQuery>,
) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_flow_metrics(&s, q.window_secs).await)
}

/// `POST /api/v1/usage/clear`：清空用量记录插件中存储的历史汇总与追踪记录。
pub(super) async fn usage_clear(State(s): State<Arc<Shared>>) -> Json<Value> {
    Json(pipeline::usage_plugin::usage_clear(&s).await)
}

/// `GET /api/v1/router/status`：只读查询独占路由插件的动态决策延迟窗口、熔断状态与亲和统计。
pub(crate) async fn router_status(State(s): State<Arc<Shared>>) -> Json<RouterStatus> {
    let Some(active) = s.bus.active(Slot::Router) else {
        return Json(RouterStatus::default());
    };
    let plugin_id = Some(active.plugin_id);
    let payload = serde_json::to_vec(&json!({
        "route-ctx": {
            "op": "status",
            "now_ms": s.now_ms(),
        }
    }))
    .unwrap_or_default();
    let out = s
        .bus
        .invoke(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            Slot::Router,
            "select-candidates",
            &payload,
        )
        .await;
    if let Ok(bytes) = out
        && let Ok(val @ Value::Object(_)) = serde_json::from_slice::<Value>(&bytes)
        && let Ok(mut parsed) = serde_json::from_value::<RouterStatus>(val)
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
    let mut zones: Vec<String> = p
        .allowed_zones
        .iter()
        .map(|z| z.as_str().to_string())
        .collect();
    zones.dedup();
    ZoneProfileRecord {
        label: if p.label.trim().is_empty() {
            p.id.clone()
        } else {
            p.label.trim().to_string()
        },
        id: p.id,
        allowed_zones: zones,
        allowed_envs: p
            .allowed_envs
            .into_iter()
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
            .collect(),
    }
}

pub(super) async fn list_zone_profiles(State(s): State<Arc<Shared>>) -> Json<Vec<ZoneProfile>> {
    Json(s.config().zone_profiles.iter().map(profile_view).collect())
}

pub(super) async fn add_zone_profile(
    State(s): State<Arc<Shared>>,
    Json(req): Json<ZoneProfile>,
) -> AdminResult<ZoneProfile> {
    if !federation::valid_peer_id(&req.id) {
        return Err(GatewayError::Invalid(
            "访问范围规则标识只能包含小写字母、数字、- 与 _（且不能为 local）".into(),
        )
        .into());
    }
    let record = profile_record(req);
    let view = profile_view(&record);
    s.mutate_config("zone_profile.added", |cfg| {
        if cfg.zone_profiles.iter().any(|p| p.id == record.id) {
            return Err(GatewayError::Invalid(format!(
                "访问范围规则 {} 已存在",
                record.id
            )));
        }
        cfg.zone_profiles.push(record);
        Ok(())
    })?;
    Ok(Json(view))
}

pub(super) async fn update_zone_profile(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(mut req): Json<ZoneProfile>,
) -> AdminResult<ZoneProfile> {
    req.id = id.clone();
    let record = profile_record(req);
    let view = profile_view(&record);
    s.mutate_config("zone_profile.updated", |cfg| {
        let Some(slot) = cfg.zone_profiles.iter_mut().find(|p| p.id == id) else {
            return Err(GatewayError::NotFound(format!("访问范围规则 {id}")));
        };
        *slot = record;
        Ok(())
    })?;
    Ok(Json(view))
}

pub(super) async fn remove_zone_profile(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<Value> {
    s.mutate_config("zone_profile.removed", |cfg| {
        let bound: Vec<&str> = cfg
            .api_keys
            .iter()
            .filter(|k| k.profile.as_deref() == Some(id.as_str()))
            .map(|k| k.label.as_str())
            .collect();
        if !bound.is_empty() {
            return Err(GatewayError::Invalid(format!(
                "访问范围规则 {id} 仍被 {} 把 AI 调用密钥使用（{}），请先修改或删除这些密钥",
                bound.len(),
                bound.join("、")
            )));
        }
        let before = cfg.zone_profiles.len();
        cfg.zone_profiles.retain(|p| p.id != id);
        if cfg.zone_profiles.len() == before {
            return Err(GatewayError::NotFound(format!("访问范围规则 {id}")));
        }
        Ok(())
    })?;
    Ok(Json(json!({"ok": true})))
}

pub(super) async fn get_grants(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> Json<Vec<String>> {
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

/// 用户为插件授权额外主机（原生界面添加自建服务时调用）。主机名格式与清单白名单相同。
pub(super) async fn put_grants(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
    Json(req): Json<GrantsReq>,
) -> AdminResult<Value> {
    let mut hosts: Vec<String> = req
        .hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    if let Some(bad) = hosts.iter().find(|h| !zenpie_host::valid_allow_host(h)) {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!("主机名 {bad} 不合法：只写主机名，不带 scheme、端口或路径"),
        ));
    }
    hosts.sort();
    hosts.dedup();
    s.mutate_config("plugin.granted_hosts", |cfg| {
        if hosts.is_empty() {
            cfg.granted_hosts.remove(&id);
        } else {
            cfg.granted_hosts.insert(id.clone(), hosts.clone());
        }
        Ok(())
    })?;
    Ok(Json(json!({"ok": true, "hosts": hosts})))
}

pub(super) async fn get_protocol(State(s): State<Arc<Shared>>) -> Json<ProtocolStatus> {
    Json(s.protocol.status(&s).await)
}

pub(super) async fn put_protocol(
    State(s): State<Arc<Shared>>,
    Json(req): Json<ProtocolConfig>,
) -> AdminResult<ProtocolStatus> {
    let record = protocol::config_from_api(&req);
    record
        .validate()
        .map_err(|msg| AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg))?;
    s.mutate_config("protocol.updated", |cfg| {
        cfg.protocol = record;
        Ok(())
    })?;
    s.emit("protocol.updated", json!({"source": "admin"}));
    Ok(Json(s.protocol.status(&s).await))
}

pub(super) fn router_to_dto(cfg: &RouterConfig) -> RouterConfigDto {
    RouterConfigDto {
        routes: cfg
            .routes
            .iter()
            .map(|r| RouterRouteDto {
                enabled: r.enabled,
                name: r.name.clone(),
                display_name: r.display_name.clone(),
                max_context_tokens: r.max_context_tokens.filter(|&v| v > 0),
                strategy: r.strategy.clone(),
                allow_protocol_translation: r.allow_protocol_translation,
                auto_discovered: r.auto_discovered,
                decision: r.decision.clone(),
                reasoning_efforts: r.reasoning_efforts.clone(),
                candidates: r
                    .candidates
                    .iter()
                    .map(|c| RouterCandidateDto {
                        enabled: c.enabled,
                        id: c.id.clone(),
                        description: c.description.clone(),
                        supports_images: c.supports_images,
                        target: c.target.clone(),
                        plugin: c.plugin.clone(),
                        provider: c.provider.clone(),
                        pool: c.pool.clone(),
                        peer_id: c.peer_id.clone(),
                        model: c.model.clone(),
                        protocol: c.protocol.clone(),
                        protocols: c.protocols.clone(),
                        allow_protocol_translation: c.allow_protocol_translation,
                    })
                    .collect(),
            })
            .collect(),
        aliases: cfg.aliases.clone(),
        default_route: cfg.default_route.clone(),
        disabled_direct_models: cfg.disabled_direct_models.clone(),
    }
}

pub(super) fn router_from_dto(dto: RouterConfigDto) -> RouterConfig {
    RouterConfig {
        routes: dto
            .routes
            .into_iter()
            .map(|r| RouteGroupConfig {
                enabled: r.enabled,
                name: r.name,
                display_name: r
                    .display_name
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
                max_context_tokens: r.max_context_tokens.filter(|&v| v > 0),
                strategy: r.strategy,
                allow_protocol_translation: r.allow_protocol_translation,
                auto_discovered: r.auto_discovered,
                decision: r.decision,
                reasoning_efforts: provider_models::normalize_effort_list(&r.reasoning_efforts),
                candidates: r
                    .candidates
                    .into_iter()
                    .map(|c| RouteCandidateConfig {
                        enabled: c.enabled,
                        id: c.id,
                        description: c.description,
                        supports_images: c.supports_images,
                        target: c.target,
                        plugin: c.plugin,
                        provider: c.provider,
                        pool: c.pool,
                        peer_id: c.peer_id,
                        model: c.model,
                        protocol: c.protocol,
                        protocols: c.protocols,
                        allow_protocol_translation: c.allow_protocol_translation,
                    })
                    .collect(),
            })
            .collect(),
        aliases: dto.aliases,
        default_route: dto.default_route,
        disabled_direct_models: dto
            .disabled_direct_models
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    }
}

pub(super) async fn get_router(State(s): State<Arc<Shared>>) -> Json<RouterConfigDto> {
    let effective = crate::gateway::state::effective_router_config(&s);
    Json(router_to_dto(&effective))
}

pub(super) fn validate_router_dto(dto: &RouterConfigDto) -> Result<(), AdminError> {
    for route in &dto.routes {
        for raw in &route.reasoning_efforts {
            let effort = raw.trim();
            if !provider_models::is_canonical_effort(effort) {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!(
                        "路由 `{}` 的思考强度 `{}` 不合法，仅支持 {}",
                        route.name,
                        effort,
                        provider_models::EFFORT_ORDER.join(" / ")
                    ),
                ));
            }
        }
    }
    Ok(())
}

pub(super) async fn put_router(
    State(s): State<Arc<Shared>>,
    Json(req): Json<RouterConfigDto>,
) -> AdminResult<Value> {
    validate_router_dto(&req)?;
    let router_cfg = router_from_dto(req);
    s.mutate_config("router.updated", |cfg| {
        cfg.router = router_cfg;
        Ok(())
    })?;
    s.emit("router.changed", json!({"source": "admin"}));
    if let Some(active_router) = s.bus.active(Slot::Router) {
        s.emit(
            "plugin.settings_changed",
            json!({"id": active_router.plugin_id, "module": "default"}),
        );
    }
    Ok(Json(json!({"ok": true, "revision": s.revision()})))
}

pub(crate) fn api_web_search_mode(mode: CoreWebSearchMode) -> WebSearchMode {
    match mode {
        CoreWebSearchMode::Auto => WebSearchMode::Auto,
        CoreWebSearchMode::NativeOnly => WebSearchMode::NativeOnly,
        CoreWebSearchMode::Emulate => WebSearchMode::Emulate,
        CoreWebSearchMode::Off => WebSearchMode::Off,
    }
}

fn core_web_search_mode(mode: WebSearchMode) -> CoreWebSearchMode {
    match mode {
        WebSearchMode::Auto => CoreWebSearchMode::Auto,
        WebSearchMode::NativeOnly => CoreWebSearchMode::NativeOnly,
        WebSearchMode::Emulate => CoreWebSearchMode::Emulate,
        WebSearchMode::Off => CoreWebSearchMode::Off,
        _ => CoreWebSearchMode::Auto,
    }
}

fn web_search_policy_to_dto(cfg: &GatewayConfig) -> WebSearchPolicyDto {
    WebSearchPolicyDto {
        mode: api_web_search_mode(cfg.web_search_mode),
        per_provider: cfg
            .provider_web_search_modes
            .iter()
            .map(|(k, v)| (k.clone(), api_web_search_mode(*v)))
            .collect(),
    }
}

pub(super) async fn get_web_search_policy(
    State(s): State<Arc<Shared>>,
) -> Json<WebSearchPolicyDto> {
    let cfg = s.config();
    Json(web_search_policy_to_dto(&cfg))
}

pub(super) async fn put_web_search_policy(
    State(s): State<Arc<Shared>>,
    Json(req): Json<WebSearchPolicyDto>,
) -> AdminResult<WebSearchPolicyDto> {
    let mut sanitized = std::collections::BTreeMap::new();
    for (key, mode) in req.per_provider {
        let trimmed = key.trim();
        if trimmed.is_empty() || trimmed.len() > 160 {
            return Err(AdminError::new(
                StatusCode::BAD_REQUEST,
                "invalid_input",
                "无效的供应商联网搜索策略键",
            ));
        }
        sanitized.insert(trimmed.to_string(), core_web_search_mode(mode));
    }
    let global_mode = core_web_search_mode(req.mode);
    let updated = s.mutate_config("web_search.policy_updated", |cfg| {
        cfg.web_search_mode = global_mode;
        cfg.provider_web_search_modes = sanitized.clone();
        Ok(web_search_policy_to_dto(cfg))
    })?;
    s.emit(
        "web_search.policy_changed",
        json!({ "mode": updated.mode.as_str() }),
    );
    Ok(Json(updated))
}

pub(super) async fn get_pipeline(State(s): State<Arc<Shared>>) -> Json<PipelineStatus> {
    Json(s.pipeline.status(&s))
}

pub(super) async fn put_pipeline(
    State(s): State<Arc<Shared>>,
    Json(req): Json<PipelineConfig>,
) -> AdminResult<PipelineStatus> {
    let record = pipeline::api_to_record(&req);
    record
        .validate()
        .map_err(|msg| AdminError::new(StatusCode::BAD_REQUEST, "invalid_input", msg))?;

    // 校验引用的插件均已安装且声明了匹配的槽位（10-middleware-and-observer.md）
    {
        let plugins = lock(&s.plugins);
        for mw in &record.middlewares {
            let Some(rec) = plugins.get(&mw.plugin_id) else {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("请求处理插件 `{}` 未安装", mw.plugin_id),
                ));
            };
            let declares_mw = rec.candidate.as_ref().is_some_and(|c| {
                c.manifest
                    .modules
                    .iter()
                    .any(|m| m.slot == zenpie_host::Slot::Middleware)
            });
            if !declares_mw {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("插件 `{}` 未声明 middleware 槽位", mw.plugin_id),
                ));
            }
        }
        for obs in &record.observers {
            let Some(rec) = plugins.get(&obs.plugin_id) else {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("用量统计插件 `{}` 未安装", obs.plugin_id),
                ));
            };
            let declares_obs = rec.candidate.as_ref().is_some_and(|c| {
                c.manifest
                    .modules
                    .iter()
                    .any(|m| m.slot == zenpie_host::Slot::Observer)
            });
            if !declares_obs {
                return Err(AdminError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_input",
                    format!("插件 `{}` 未声明 observer 槽位", obs.plugin_id),
                ));
            }
        }
    }

    s.mutate_config("pipeline.updated", |cfg| {
        cfg.pipeline = record;
        Ok(())
    })?;
    s.pipeline.reconcile_observers(&s).await;
    s.emit("pipeline.updated", json!({"source": "admin"}));
    Ok(Json(s.pipeline.status(&s)))
}

pub(super) async fn flush_observer(
    State(s): State<Arc<Shared>>,
    Path(id): Path<String>,
) -> AdminResult<ObserverFlushResult> {
    let res = s
        .pipeline
        .flush_observer(&id)
        .await
        .map_err(|msg| AdminError::new(StatusCode::NOT_FOUND, "not_found", msg))?;
    Ok(Json(res))
}
