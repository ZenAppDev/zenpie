//! 供应商模型目录自动与手动刷新引擎（SWR 磁盘缓存、SingleFlight 去重、30m TTL 与仅增量路由同步）。
//!
//! Core Wasm 插件运行在 `wasm32-unknown-unknown` 沙箱中，没有系统时钟（ 03-plugin-abi.md
//! 因此本模块在宿主侧统一承担：
//! 1. **磁盘 SWR 缓存**：持久化至 `~/.zenpie/cache/provider-models.json`，支持零阻塞首帧读取，
//!    文件损坏自动自愈；上游失败或离线时保留最近一次成功目录（`stale = true`），绝不清空可用模型。
//! 2. **定时自动刷新（30m TTL + 插件版本检测）**：后台在启动 3 秒后执行首次非阻塞检查，随后每 5 分钟轮询
//!    「已配置 Key 且缓存缺失、超过 30m TTL 或所属 `provider` 插件已升级」的活跃供应商，
//!    并在活跃 `model-catalog` 工具插件版本变化或远端目录刷新时重新富化已缓存条目；未配置凭据时零网络请求。
//! 3. **写接口保持上游零副作用**：网关的添加/轮换 KeyPool、OAuth `finish` 与插件启停/热更新写接口绝不隐式并发拉取上游，
//!    避免与紧随其后的 OAuth 换 token 或推理请求产生竞态；桌面端 GUI 在用户绑定凭据、完成登录或变更 `provider`/`tools` 插件后显式发起异步刷新。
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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsResponse,
    RefreshProviderModelsRequest, UpdateProviderModelsSelectionRequest, paths,
};
use zenpie_core::config::{ModelSelectionMode, ProviderModelSelection};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::unwrap_result;
use zenpie_x::now_unix_secs;

pub(crate) use self::reasoning::{
    EFFORT_ORDER, clamp_effort, is_canonical_effort, normalize_effort_list,
};
pub(crate) use self::routes_sync::{
    active_provider_plugins, effective_entry_pool, has_configured_key, normalize_provider_models,
    protected_provider_plugins, prune_inactive_plugin_routes, prune_unconfigured_pool_routes,
    sync_cached_routes,
};
use self::routes_sync::{
    apply_initial_catalog_policy, classify_models_error, sync_routes_for_entries,
    sync_routes_with_router_for_plugins,
};
pub(crate) use self::store::{
    AUTO_REFRESH_INITIAL_DELAY, ProviderMeta, ProviderModelsStore, RefreshFilter,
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
    if s.safe_mode {
        return store.snapshot(now_unix_secs());
    }
    let cfg = s.config();
    let active_set = active_provider_plugins(s);
    let retained_set = protected_provider_plugins(s, &cfg, &BTreeSet::new());
    let evicted = store.retain_plugins(&retained_set);
    for (plugin_id, provider_id) in &evicted {
        s.emit(
            "provider.models_updated",
            json!({
                "plugin_id": plugin_id,
                "provider_id": provider_id,
                "count": 0,
                "removed": true,
            }),
        );
    }
    let plugin_versions: BTreeMap<String, String> = s
        .plugin_infos()
        .into_iter()
        .map(|info| (info.id, info.version))
        .collect();

    let explicit_target = filter.plugin_id.is_some() && filter.provider_id.is_some();

    let filtered_plugins: Vec<String> = active_set
        .iter()
        .filter(|id| {
            filter
                .plugin_id
                .as_deref()
                .is_none_or(|want| want == id.as_str())
        })
        .cloned()
        .collect();

    // 1. 并发枚举各活跃 provider 插件导出的 provider 描述符（经磁盘元数据缓存，不唤醒未配置休眠插件）
    let list_futs = filtered_plugins.into_iter().map(|plugin_id| {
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
    let listed = futures_util::future::join_all(list_futs).await;
    struct FetchedProvider {
        plugin_id: String,
        provider_id: String,
        label: String,
        pool: String,
        is_aggregator: bool,
        protocols: Vec<String>,
        had_prior_models: bool,
        latency_ms: u64,
        outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
    }
    let mut aggregator_map: BTreeMap<(String, String), bool> = BTreeMap::new();
    let mut tasks = Vec::new();
    let mut has_configured_provider = false;
    for item in listed.into_iter().flatten() {
        let (plugin_id, descriptors) = item;
        for desc in descriptors {
            let is_aggregator = desc
                .kind
                .as_deref()
                .is_some_and(|k| k.eq_ignore_ascii_case("aggregator"));
            aggregator_map.insert((plugin_id.clone(), desc.id.clone()), is_aggregator);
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
            if configured {
                has_configured_provider = true;
            }
            let current_version = plugin_versions.get(&plugin_id).map(String::as_str);
            if !filter.force
                && !store.is_stale_for_version(&plugin_id, &desc.id, now, current_version)
            {
                continue;
            }
            let had_prior_models = store.has_cached_models(&plugin_id, &desc.id);
            let s = Arc::clone(s);
            let plugin_id = plugin_id.clone();
            tasks.push(async move {
                let model_protocols = desc.model_protocols();
                let flight_key = format!("{plugin_id}/{}", desc.id);
                let res = store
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
                                        &s.call_ctx_for_scope(
                                            PROVIDER_MODELS_BUDGET,
                                            zenpie_x::proxy::ProxyScope::Inference {
                                                agent_id: None,
                                                plugin_id: &plugin_id,
                                                provider_id: Some(&desc.id),
                                            },
                                        ),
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
                            Ok(out) => match unwrap_result(out.value.unwrap_or(Value::Null)) {
                                Ok(val) => Ok(normalize_provider_models(&val, &model_protocols)),
                                Err(e) => {
                                    let redacted =
                                        redact_observer_text(&s.keypools, &[], &e.message);
                                    let status = classify_models_error(Some(e.code.as_wit()));
                                    Err((status, redacted))
                                }
                            },
                            Err(e) => {
                                let redacted =
                                    redact_observer_text(&s.keypools, &[], &e.to_string());
                                Err((ProviderModelFetchStatus::Error, redacted))
                            }
                        };
                        Ok((latency_ms, outcome))
                    })
                    .await;
                let (latency_ms, outcome) = match res {
                    Ok(pair) => pair,
                    Err(msg) => (0, Err((ProviderModelFetchStatus::Error, msg))),
                };
                FetchedProvider {
                    plugin_id,
                    provider_id: desc.id,
                    label: desc.name,
                    pool: desc.pool,
                    is_aggregator,
                    protocols: model_protocols,
                    had_prior_models,
                    latency_ms,
                    outcome,
                }
            });
        }
    }

    // 未配置任何供应商凭据时，自动刷新（force == false）严禁触发远端目录拉取，保持严格零外网请求。
    let should_refresh_catalog = filter.force || has_configured_provider;
    let (mut fetched, mut catalog_refreshed) =
        tokio::join!(futures_util::future::join_all(tasks), async {
            if should_refresh_catalog {
                catalog_plugin::refresh_catalog_if_stale(
                    s,
                    &store.catalog_refresh_flight,
                    now,
                    filter.force && !explicit_target,
                )
                .await
            } else {
                false
            }
        });
    let active_catalog = if should_refresh_catalog {
        catalog_plugin::discover_catalog_plugin(s)
            .await
            .and_then(|cat| {
                plugin_versions
                    .get(&cat.plugin_id)
                    .filter(|v| !v.is_empty())
                    .map(|ver| (cat.plugin_id, ver.clone()))
            })
    } else {
        None
    };
    let catalog_version_changed = active_catalog
        .as_ref()
        .is_some_and(|(pid, ver)| store.catalog_plugin_changed(pid, ver));

    // 2. 单次批量模型目录富化（替代每供应商重复探测与 N 次 Wasm 调用）；
    //    若新拉取的模型出现未精确命中目录索引（has_catalog_misses）或发现新模型 ID，且本次尚未拉取远端目录，
    //    额外触发一次受插件冷却与 ETag 保护的条件目录检查；若远端目录实际更新则立即重富化。
    let has_new_models = fetched.iter().any(|fp| {
        fp.outcome
            .as_ref()
            .is_ok_and(|models| store.has_new_model_ids(&fp.plugin_id, &fp.provider_id, models))
    });
    let has_catalog_misses = {
        let mut batch: Vec<catalog_plugin::EnrichRequest<'_>> = fetched
            .iter_mut()
            .filter_map(|fp| {
                let models = fp.outcome.as_mut().ok()?;
                (!models.is_empty()).then_some(catalog_plugin::EnrichRequest {
                    plugin_id: &fp.plugin_id,
                    provider_id: &fp.provider_id,
                    is_aggregator: fp.is_aggregator,
                    default_protocols: &fp.protocols,
                    models: models.as_mut_slice(),
                })
            })
            .collect();
        if !batch.is_empty() {
            catalog_plugin::enrich_batch(s, &mut batch).await
        } else {
            false
        }
    };
    if (has_catalog_misses || has_new_models)
        && !catalog_refreshed
        && catalog_plugin::refresh_catalog_if_stale(
            s,
            &store.catalog_refresh_flight,
            now_unix_secs(),
            true,
        )
        .await
    {
        catalog_refreshed = true;
        let mut batch: Vec<catalog_plugin::EnrichRequest<'_>> = fetched
            .iter_mut()
            .filter_map(|fp| {
                let models = fp.outcome.as_mut().ok()?;
                (!models.is_empty()).then_some(catalog_plugin::EnrichRequest {
                    plugin_id: &fp.plugin_id,
                    provider_id: &fp.provider_id,
                    is_aggregator: fp.is_aggregator,
                    default_protocols: &fp.protocols,
                    models: models.as_mut_slice(),
                })
            })
            .collect();
        if !batch.is_empty() {
            let _ = catalog_plugin::enrich_batch(s, &mut batch).await;
        }
    }

    let fetched_now = now_unix_secs();
    let mut newly_discovered: Vec<(String, String, Vec<ProviderModelItem>)> = Vec::new();
    let mut enriched_in_fetch = BTreeSet::new();
    let mut fetched_any_ok = false;
    for fp in fetched {
        if fp.outcome.is_ok() {
            enriched_in_fetch.insert((fp.plugin_id.clone(), fp.provider_id.clone()));
            fetched_any_ok = true;
        }
        let current_version = plugin_versions.get(&fp.plugin_id).map(String::as_str);
        let (entry, changed) = store.record_result_with_version(
            ProviderMeta {
                plugin_id: &fp.plugin_id,
                provider_id: &fp.provider_id,
                label: &fp.label,
                pool: &fp.pool,
                protocols: &fp.protocols,
            },
            current_version,
            fp.outcome,
            fp.latency_ms,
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
        if !fp.had_prior_models && entry.status == ProviderModelFetchStatus::Ok {
            newly_discovered.push((fp.plugin_id, fp.provider_id, entry.models));
        }
    }

    if !newly_discovered.is_empty() {
        let active_router = s.bus.active(Slot::Router).map(|a| a.plugin_id);
        let mut preview_cfg = (*s.config()).clone();
        if apply_initial_catalog_policy(
            &mut preview_cfg,
            active_router.as_deref(),
            &newly_discovered,
        ) > 0
            && let Err(e) = s.mutate_config("provider.models_initial_allowlist", |cfg| {
                apply_initial_catalog_policy(cfg, active_router.as_deref(), &newly_discovered);
                Ok(())
            })
        {
            tracing::warn!(error = %e, "写入首次发现供应商默认 allowlist 失败");
        }
    }

    let mut enriched_cached_any = false;
    if filter.plugin_id.is_none()
        && (catalog_refreshed || (catalog_version_changed && !explicit_target))
    {
        let mut cached = store.cached_entries_for_enrichment(&active_set, &enriched_in_fetch);
        if !cached.is_empty() {
            enriched_cached_any = true;
            let mut batch: Vec<catalog_plugin::EnrichRequest<'_>> = cached
                .iter_mut()
                .map(|entry| {
                    let is_agg = aggregator_map
                        .get(&(entry.plugin_id.clone(), entry.provider_id.clone()))
                        .copied()
                        .unwrap_or(false);
                    catalog_plugin::EnrichRequest {
                        plugin_id: &entry.plugin_id,
                        provider_id: &entry.provider_id,
                        is_aggregator: is_agg,
                        default_protocols: &entry.protocols,
                        models: &mut entry.models,
                    }
                })
                .collect();
            let _ = catalog_plugin::enrich_batch(s, &mut batch).await;
            let updated = cached
                .into_iter()
                .map(|e| (e.plugin_id, e.provider_id, e.models))
                .collect();
            let enriched_changed = store.apply_enriched_entries(updated, now_unix_secs());
            for (plugin_id, provider_id, count, fetched_at) in enriched_changed {
                s.emit(
                    "provider.models_updated",
                    json!({
                        "plugin_id": plugin_id,
                        "provider_id": provider_id,
                        "count": count,
                        "added": Vec::<String>::new(),
                        "removed": Vec::<String>::new(),
                        "fetched_at": fetched_at,
                    }),
                );
            }
        }
    }
    if catalog_version_changed
        && (fetched_any_ok || enriched_cached_any)
        && let Some((cat_pid, cat_ver)) = active_catalog
    {
        store.record_catalog_plugin(&cat_pid, &cat_ver, now_unix_secs());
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

/// 网关后台事件驱动模型目录刷新循环：
/// - 启动 3 秒后执行首次非阻塞扫描；
/// - 响应 `keypool.changed` / `plugin.state_changed` / `plugin.reloaded` / `plugin.updated` /
///   `plugin.rolled_back` / `plugin.settings_changed` / `storage.changed` / `sync.imported` 立即增量刷新；
/// - 无已绑 Key 活跃供应商时纯事件挂起（零定时轮询）；有活跃供应商时精确休眠至最早过期的 Fresh TTL 时刻。
pub(crate) async fn auto_refresh_loop(s: Arc<Shared>, store: Arc<ProviderModelsStore>) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    tokio::select! {
        () = &mut stop => return,
        () = tokio::time::sleep(AUTO_REFRESH_INITIAL_DELAY) => {}
    }

    loop {
        let notified = s.models_wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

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

        let active_plugins = active_provider_plugins(&s);
        let next_delay = store.next_refresh_delay(now_unix_secs(), &active_plugins, &s.config());
        match next_delay {
            None => tokio::select! {
                () = &mut stop => return,
                () = &mut notified => {}
            },
            Some(delay) => tokio::select! {
                () = &mut stop => return,
                () = tokio::time::sleep(delay) => {}
                () = &mut notified => {}
            },
        }
    }
}

#[cfg(test)]
pub(crate) async fn auto_refresh_loop_with_schedule(
    s: Arc<Shared>,
    store: Arc<ProviderModelsStore>,
    initial_delay: std::time::Duration,
    poll_interval: std::time::Duration,
) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    let mut tick =
        tokio::time::interval_at(tokio::time::Instant::now() + initial_delay, poll_interval);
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

/// 管理面路由：`GET /api/v1/providers/models`（零阻塞读缓存）、`POST /api/v1/providers/models/refresh`
/// （默认强刷，传 `?force=false` 时执行 SWR 保鲜检查）与 `PUT /api/v1/providers/models/selection`
/// （按供应商启用/停用模型，并在存在活跃 `Slot::Router` 插件时同步路由）。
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

#[derive(Debug, Default, Deserialize)]
struct RefreshProviderModelsQuery {
    #[serde(default)]
    force: Option<bool>,
}

/// 解析 `POST /api/v1/providers/models/refresh` 的可选 `?force=` 查询参数与请求体为 `RefreshFilter`。
///
/// 缺省 `force = true` 保持手动强刷向后兼容；传入 `?force=false` 时按 SWR 规则仅刷新缺失/过期/版本变更项。
pub(super) fn build_refresh_filter(
    force_query: Option<bool>,
    req: RefreshProviderModelsRequest,
) -> RefreshFilter {
    RefreshFilter {
        plugin_id: req.plugin_id.filter(|v| !v.trim().is_empty()),
        provider_id: req.provider_id.filter(|v| !v.trim().is_empty()),
        sync_routes: req.sync_routes,
        force: force_query.unwrap_or(true),
    }
}

async fn refresh_provider_models(
    State(s): State<Arc<Shared>>,
    Query(query): Query<RefreshProviderModelsQuery>,
    req: Option<Json<RefreshProviderModelsRequest>>,
) -> Json<ProviderModelsResponse> {
    let req = req.map(|Json(r)| r).unwrap_or_default();
    let filter = build_refresh_filter(query.force, req);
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
        let added = if let Some(router_id) = active_router.as_deref() {
            let (added, _) = sync_routes_with_router_for_plugins(
                cfg,
                Some(router_id),
                &entries,
                &active_plugins,
            );
            added
        } else {
            Vec::new()
        };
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
