//! 供应商模型目录自动与手动刷新引擎（SWR 磁盘缓存、SingleFlight 去重、30m TTL 与仅增量路由同步）。
//!
//! Core Wasm 插件运行在 `wasm32-unknown-unknown` 沙箱中，没有系统时钟（ 03-plugin-abi.md
//! 因此本模块在宿主侧统一承担：
//! 1. **磁盘 SWR 缓存**：持久化至 `~/.zenpie/cache/provider-models.json`，支持零阻塞首帧读取，
//!    文件损坏自动自愈；上游失败或离线时保留最近一次成功目录（`stale = true`），绝不清空可用模型。
//! 2. **定时自动刷新（30m TTL）**：后台按 5 分钟周期轮询「已配置 Key 且缓存缺失或过期」的活跃 `provider` 插件
//!    （首次轮询在启动满一个周期后执行），未配置凭据时零网络请求。
//! 3. **写接口保持上游零副作用**：网关的添加/轮换 KeyPool、OAuth `finish` 与插件启停/热更新写接口绝不隐式并发拉取上游，
//!    避免与紧随其后的 OAuth 换 token 或推理请求产生竞态；桌面端 GUI 在用户绑定凭据或完成登录后显式发起异步刷新。
//! 4. **手动强制刷新**：绕过 TTL 并发拉取单个或全部已配置供应商，单供应商超时（15s）与报错局部隔离。
//! 5. **仅增量路由同步（Option A）**：发现新模型时仅向当前活跃的 `Slot::Router` 插件追加尚不存在的路由条目，
//!    绝不覆盖或删除用户自定义路由与别名。

mod catalog_plugin;
mod reasoning;
mod routes_sync;
mod store;
#[cfg(test)]
mod tests_reasoning;
#[cfg(test)]
mod tests_sync;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};
use zenpie_api::{
    PluginState, ProviderModelFetchStatus, ProviderModelsResponse, RefreshProviderModelsRequest,
    UpdateProviderModelsSelectionRequest, paths,
};
use zenpie_core::config::{ModelSelectionMode, ProviderModelSelection};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_x::now_unix_secs;

pub(crate) use self::reasoning::{
    EFFORT_ORDER, clamp_effort, is_canonical_effort, normalize_effort_list,
};
use self::routes_sync::{
    AUTO_ENABLE_MODEL_LIMIT, apply_initial_large_catalog_policy, classify_models_error,
    sync_routes_for_entries, sync_routes_with_router_for_plugins, unwrap_plugin_result,
};
pub(crate) use self::routes_sync::{
    active_provider_plugins, effective_entry_pool, has_configured_key, normalize_provider_models,
    prune_unconfigured_pool_routes,
};
pub(crate) use self::store::{
    AUTO_REFRESH_POLL_INTERVAL, ProviderMeta, ProviderModelsStore, RefreshFilter,
};
use self::store::{PROVIDER_LIST_BUDGET, PROVIDER_MODELS_BUDGET};
use super::admin::{AdminError, AdminResult, parse_provider_descriptors};
use super::pipeline::redact_observer_text;
use super::{Shared, shutdown_signal};

/// 并发刷新全部（或筛选后的）活跃 `provider` 插件模型目录。
///
/// - `filter.force == false`（自动刷新）：跳过未绑 Key 或尚未超过 Fresh TTL 的供应商，做到空闲零请求。
/// - `filter.force == true`（手动刷新）：绕过 TTL 强制拉取目标供应商；若未指定具体供应商，
///   仅拉取已绑 Key 的供应商（显式指定 `(plugin_id, provider_id)` 时即使未绑 Key 也执行尝试并回报明确提示）。
pub(crate) async fn refresh_models(
    s: &Arc<Shared>,
    store: &ProviderModelsStore,
    filter: RefreshFilter,
) -> ProviderModelsResponse {
    let cfg = s.config();
    let mut provider_plugins: Vec<(String, String)> = s
        .plugin_infos()
        .into_iter()
        .filter(|info| {
            matches!(info.state, PluginState::Active { .. })
                && info.slots.iter().any(|sl| sl.slot == "provider")
        })
        .map(|info| (info.id, info.name))
        .collect();
    provider_plugins.sort_by(|a, b| a.0.cmp(&b.0));

    let active_set: BTreeSet<String> = provider_plugins.iter().map(|(id, _)| id.clone()).collect();
    store.retain_plugins(&active_set);

    let explicit_target = filter.plugin_id.is_some() && filter.provider_id.is_some();

    let filtered_plugins: Vec<(String, String)> = provider_plugins
        .into_iter()
        .filter(|(id, _)| filter.plugin_id.as_deref().is_none_or(|want| want == id))
        .collect();

    // 1. 并发枚举各活跃 provider 插件导出的 provider 描述符（经磁盘元数据缓存，不唤醒未配置休眠插件）
    let list_futs = filtered_plugins.into_iter().map(|(plugin_id, _)| {
        let s = Arc::clone(s);
        async move {
            let raw = s
                .loader
                .call_cached_metadata(
                    &plugin_id,
                    &CallContext::host().with_budget(PROVIDER_LIST_BUDGET),
                    "provider",
                    "list-providers",
                    b"{}",
                )
                .await
                .ok()?;
            Some((plugin_id, parse_provider_descriptors(&raw)))
        }
    });

    let now = now_unix_secs();
    let (listed, catalog_refreshed) = tokio::join!(
        futures_util::future::join_all(list_futs),
        catalog_plugin::refresh_catalog_if_stale(
            s,
            &store.catalog_refresh_flight,
            now,
            filter.force && !explicit_target,
        ),
    );
    let mut tasks = Vec::new();
    let mut refreshed_keys = BTreeSet::new();
    for item in listed.into_iter().flatten() {
        let (plugin_id, descriptors) = item;
        for desc in descriptors {
            if filter
                .provider_id
                .as_deref()
                .is_some_and(|want| want != desc.id)
            {
                continue;
            }
            let configured = has_configured_key(&cfg, &plugin_id, &desc.pool);
            if !configured && !explicit_target {
                store.remove_entry(&plugin_id, &desc.id);
                continue;
            }
            if !filter.force && !store.is_stale(&plugin_id, &desc.id, now) {
                continue;
            }
            refreshed_keys.insert((plugin_id.clone(), desc.id.clone()));
            let had_prior_models = store.has_cached_models(&plugin_id, &desc.id);
            let s = Arc::clone(s);
            let plugin_id = plugin_id.clone();
            tasks.push(async move {
                let model_protocols = desc.model_protocols();
                let flight_key = format!("{plugin_id}/{}", desc.id);
                let run_res = store
                    .flights
                    .run_str(&flight_key, async {
                        let args = serde_json::to_vec(&json!({
                            "provider-id": desc.id,
                            "cred": { "pool": desc.pool },
                        }))
                        .unwrap_or_default();
                        let t0 = Instant::now();
                        let call_res = match s.loader.plugin(&plugin_id).await {
                            Ok(plugin) => {
                                plugin
                                    .call(
                                        &CallContext::host().with_budget(PROVIDER_MODELS_BUDGET),
                                        "provider",
                                        "models",
                                        args,
                                    )
                                    .await
                            }
                            Err(e) => Err(zenpie_host::wasm::CallError::Trap(e.to_string())),
                        };
                        let latency_ms = t0.elapsed().as_millis() as u64;
                        let outcome = match call_res {
                            Ok(out) => match unwrap_plugin_result(out.value.unwrap_or(Value::Null))
                            {
                                Ok(val) => {
                                    let mut normalized =
                                        normalize_provider_models(&val, &model_protocols);
                                    catalog_plugin::enrich_provider_models(
                                        &s,
                                        &plugin_id,
                                        &desc.id,
                                        &model_protocols,
                                        &mut normalized,
                                    )
                                    .await;
                                    Ok(normalized)
                                }
                                Err((code, msg)) => {
                                    let redacted = redact_observer_text(&s.keypools, &[], &msg);
                                    let status = classify_models_error(code.as_deref(), &redacted);
                                    Err((status, redacted))
                                }
                            },
                            Err(e) => {
                                let redacted =
                                    redact_observer_text(&s.keypools, &[], &e.to_string());
                                Err((ProviderModelFetchStatus::Error, redacted))
                            }
                        };
                        let fetched_now = now_unix_secs();
                        let (entry, changed) = store.record_result(
                            ProviderMeta {
                                plugin_id: &plugin_id,
                                provider_id: &desc.id,
                                label: &desc.name,
                                pool: &desc.pool,
                                protocols: &model_protocols,
                            },
                            outcome,
                            latency_ms,
                            fetched_now,
                        );
                        if changed {
                            s.emit(
                                "provider.models_updated",
                                json!({
                                    "plugin_id": entry.plugin_id,
                                    "provider_id": entry.provider_id,
                                    "count": entry.models.len(),
                                    "added": entry.added,
                                    "removed": entry.removed,
                                    "fetched_at": entry.fetched_at,
                                }),
                            );
                        }
                        Ok(entry)
                    })
                    .await;
                if !had_prior_models
                    && let Ok(entry) = run_res
                    && entry.status == ProviderModelFetchStatus::Ok
                    && entry.models.len() > AUTO_ENABLE_MODEL_LIMIT
                {
                    return Some((plugin_id, desc.id, entry.models.len()));
                }
                None
            });
        }
    }

    let newly_discovered: Vec<(String, String, usize)> = futures_util::future::join_all(tasks)
        .await
        .into_iter()
        .flatten()
        .collect();

    if !newly_discovered.is_empty() {
        let active_router = s.bus.active(Slot::Router).map(|a| a.plugin_id);
        let mut preview_cfg = s.config();
        if apply_initial_large_catalog_policy(
            &mut preview_cfg,
            active_router.as_deref(),
            &newly_discovered,
        ) > 0
            && let Err(e) = s.mutate_config("provider.models_initial_allowlist", |cfg| {
                apply_initial_large_catalog_policy(
                    cfg,
                    active_router.as_deref(),
                    &newly_discovered,
                );
                Ok(())
            })
        {
            tracing::warn!(error = %e, "写入首次大目录供应商默认 allowlist 失败");
        }
    }

    if catalog_refreshed && !explicit_target {
        let mut cached = store.cached_entries_for_enrichment(&active_set, &refreshed_keys);
        if !cached.is_empty() {
            let mut batch: Vec<catalog_plugin::EnrichRequest<'_>> = cached
                .iter_mut()
                .map(|entry| catalog_plugin::EnrichRequest {
                    plugin_id: &entry.plugin_id,
                    provider_id: &entry.provider_id,
                    default_protocols: &entry.protocols,
                    models: &mut entry.models,
                })
                .collect();
            catalog_plugin::enrich_batch(s, &mut batch).await;
            let updated = cached
                .into_iter()
                .map(|e| (e.plugin_id, e.provider_id, e.models))
                .collect();
            store.apply_enriched_entries(updated, now_unix_secs());
        }
    }

    let mut snap = store.snapshot_for_active_plugins(now_unix_secs(), &s.config(), &active_set);
    if filter.sync_routes && s.bus.active(Slot::Router).is_some() {
        match sync_routes_for_entries(s, &snap.providers, &active_set) {
            Ok(added) if !added.is_empty() => {
                snap.routes_added = added;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "增量同步新发现模型至 Slot::Router 失败");
            }
        }
    }
    snap
}

/// 网关后台定时自动刷新循环（首次检查在一个周期后执行，仅在存在已绑 Key 且过期的供应商时发出请求，随关停信号优雅退出）。
pub(crate) async fn auto_refresh_loop(s: Arc<Shared>, store: Arc<ProviderModelsStore>) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + AUTO_REFRESH_POLL_INTERVAL,
        AUTO_REFRESH_POLL_INTERVAL,
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = &mut stop => break,
            _ = tick.tick() => {
                let _ = refresh_models(
                    &s,
                    &store,
                    RefreshFilter {
                        plugin_id: None,
                        provider_id: None,
                        sync_routes: true,
                        force: false,
                    },
                )
                .await;
            }
        }
    }
}

/// 管理面路由：`GET /api/v1/providers/models`（零阻塞读缓存）、`POST /api/v1/providers/models/refresh`（手动强刷）
/// 与 `PUT /api/v1/providers/models/selection`（按供应商启用/停用模型并同步内置路由）。
pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::PROVIDERS_MODELS, get(get_provider_models))
        .route(
            paths::PROVIDERS_MODELS_REFRESH,
            post(refresh_provider_models),
        )
        .route(
            paths::PROVIDERS_MODELS_SELECTION,
            put(update_provider_models_selection),
        )
}

async fn get_provider_models(State(s): State<Arc<Shared>>) -> Json<ProviderModelsResponse> {
    let active_plugins = active_provider_plugins(&s);
    Json(s.provider_models.snapshot_for_active_plugins(
        now_unix_secs(),
        &s.config(),
        &active_plugins,
    ))
}

async fn refresh_provider_models(
    State(s): State<Arc<Shared>>,
    req: Option<Json<RefreshProviderModelsRequest>>,
) -> Json<ProviderModelsResponse> {
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let filter = RefreshFilter {
        plugin_id: req.plugin_id.filter(|v| !v.trim().is_empty()),
        provider_id: req.provider_id.filter(|v| !v.trim().is_empty()),
        sync_routes: req.sync_routes,
        force: true,
    };
    Json(refresh_models(&s, &s.provider_models, filter).await)
}

async fn update_provider_models_selection(
    State(s): State<Arc<Shared>>,
    Json(req): Json<UpdateProviderModelsSelectionRequest>,
) -> AdminResult<ProviderModelsResponse> {
    let plugin_id = req.plugin_id.trim().to_string();
    let provider_id = req.provider_id.trim().to_string();
    if plugin_id.is_empty() || provider_id.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "plugin_id 与 provider_id 不能为空",
        ));
    }
    let Some(mode) = ModelSelectionMode::parse(&req.mode) else {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            format!("无效的 mode `{}`，仅支持 all 或 allowlist", req.mode),
        ));
    };
    let selection = ProviderModelSelection {
        mode,
        enabled: req.enabled,
        disabled: req.disabled,
    }
    .normalized();
    let active_plugins = active_provider_plugins(&s);
    let active_router = s.bus.active(Slot::Router).map(|a| a.plugin_id);
    let entries = s.provider_models.snapshot(now_unix_secs()).providers;
    let added = s.mutate_config("provider.models_selection_updated", |cfg| {
        cfg.set_model_selection(&plugin_id, &provider_id, selection.clone());
        let (added, _) = sync_routes_with_router_for_plugins(
            cfg,
            active_router.as_deref(),
            &entries,
            &active_plugins,
        );
        Ok(added)
    })?;
    let mut snap = s.provider_models.snapshot_for_active_plugins(
        now_unix_secs(),
        &s.config(),
        &active_plugins,
    );
    snap.routes_added = added;
    let enabled_count = snap
        .providers
        .iter()
        .find(|e| e.plugin_id == plugin_id && e.provider_id == provider_id)
        .map_or(0, |e| e.enabled_count);
    s.emit(
        "provider.models_updated",
        json!({
            "plugin_id": plugin_id,
            "provider_id": provider_id,
            "selection_mode": selection.mode.as_str(),
            "enabled_count": enabled_count,
        }),
    );
    Ok(Json(snap))
}
