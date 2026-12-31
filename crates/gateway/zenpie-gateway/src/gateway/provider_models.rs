mod catalog_plugin;
mod reasoning;
mod routes_sync;
mod store;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use crate::gateway::Json;
use axum::http::StatusCode;
use serde::Deserialize;
use zenpie_api::{
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsResponse,
    RefreshProviderModelsRequest, UpdateProviderCustomModelsRequest,
    UpdateProviderModelsSelectionRequest,
};
use zenpie_core::config::{ModelSelectionMode, ProviderModelSelection};
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::unwrap_result;
use zenpie_x::json::{Value, json};
use zenpie_x::now_unix_secs;

pub(crate) use self::catalog_plugin::query_catalog_pricing;
pub(crate) use self::reasoning::{
    EFFORT_ORDER, clamp_effort, is_canonical_effort, normalize_effort_list,
};
pub(crate) use self::routes_sync::{
    active_provider_plugins, allows_anonymous_auth, effective_entry_pool, has_configured_key,
    is_provider_configured, mirror_router_settings, normalize_provider_models,
    protected_provider_plugins, prune_inactive_plugin_routes, prune_unconfigured_pool_routes,
    store_router_config, sync_cached_routes,
};
use self::routes_sync::{
    apply_initial_catalog_policy, classify_models_error, sync_routes_for_entries,
    sync_routes_with_router_for_plugins,
};
pub(crate) use self::store::{
    AUTO_REFRESH_INITIAL_DELAY, ProviderModelsStore, RefreshFilter, entry_has_usable_models,
};
use self::store::{PROVIDER_LIST_BUDGET, PROVIDER_MODELS_BUDGET};
use super::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};
use super::admin::{AdminError, AdminResult, parse_provider_descriptors};
use super::pipeline::redact_observer_text;
use super::{Shared, shutdown_signal};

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
        .map(|info| {
            let stamp = info
                .sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(info.version.as_str())
                .to_string();
            (info.id, stamp)
        })
        .collect();

    let explicit_target = filter.plugin_id.is_some() && filter.provider_id.is_some();

    let list_futs = active_set
        .iter()
        .filter(|id| {
            filter
                .plugin_id
                .as_deref()
                .is_none_or(|want| want == id.as_str())
        })
        .cloned()
        .map(|plugin_id| {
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
        is_aggregator: Option<bool>,
        protocols: Vec<String>,
        had_prior_models: bool,
        latency_ms: u64,
        outcome: Result<Vec<ProviderModelItem>, (ProviderModelFetchStatus, String)>,
    }
    let mut aggregator_map: BTreeMap<(String, String), Option<bool>> = BTreeMap::new();
    let mut tasks = Vec::new();
    for item in listed.into_iter().flatten() {
        let (plugin_id, descriptors) = item;
        let anonymous_ids: BTreeSet<String> = descriptors
            .iter()
            .filter(|desc| allows_anonymous_auth(&desc.auth))
            .map(|desc| desc.id.clone())
            .collect();
        store.set_plugin_anonymous_providers(&plugin_id, anonymous_ids);
        for desc in descriptors {
            let is_aggregator = desc.kind.as_deref().and_then(|k| {
                if k.eq_ignore_ascii_case("aggregator") {
                    Some(true)
                } else if k.eq_ignore_ascii_case("direct") || k.eq_ignore_ascii_case("official") {
                    Some(false)
                } else {
                    None
                }
            });
            aggregator_map.insert((plugin_id.clone(), desc.id.clone()), is_aggregator);
            if filter
                .provider_id
                .as_deref()
                .is_some_and(|want| want != desc.id)
            {
                continue;
            }
            let allows_anonymous = allows_anonymous_auth(&desc.auth);
            let configured = is_provider_configured(&cfg, &plugin_id, &desc.pool, allows_anonymous);
            if !configured && !explicit_target {
                store.remove_entry(&plugin_id, &desc.id);
                continue;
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
                        s.provider_oauth
                            .ensure_pool_fresh_before_call(&s, &plugin_id, &desc.id, &desc.pool)
                            .await;
                        let args = zenpie_x::json::to_vec(&json!({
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

    let should_refresh_catalog = filter.force || !tasks.is_empty();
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

    for fp in &mut fetched {
        let needs_seed = match &fp.outcome {
            Ok(models) => models.is_empty(),
            Err((status, _)) => matches!(
                status,
                ProviderModelFetchStatus::Unsupported | ProviderModelFetchStatus::Error
            ),
        };
        if needs_seed
            && let Some(seed) = catalog_plugin::query_catalog_provider_models(
                s,
                &fp.plugin_id,
                &fp.provider_id,
                &fp.protocols,
            )
            .await
        {
            fp.outcome = Ok(seed);
        }
        let custom_ids = cfg.provider_custom_models(&fp.plugin_id, &fp.provider_id);
        if !custom_ids.is_empty() {
            let make_item = |id: String, protocols: &[String]| ProviderModelItem {
                id: id.clone(),
                name: id,
                protocols: if protocols.is_empty() {
                    vec!["openai".into()]
                } else {
                    protocols.to_vec()
                },
                ..ProviderModelItem::default()
            };
            match &mut fp.outcome {
                Ok(models) => {
                    for id in custom_ids {
                        if !models.iter().any(|m| m.id == id) {
                            models.push(make_item(id, &fp.protocols));
                        }
                    }
                }
                Err((status, _)) if *status != ProviderModelFetchStatus::Unconfigured => {
                    let items = custom_ids
                        .into_iter()
                        .map(|id| make_item(id, &fp.protocols))
                        .collect();
                    fp.outcome = Ok(items);
                }
                Err(_) => {}
            }
        }
    }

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
    let mut batch_inputs = Vec::with_capacity(fetched.len());
    let mut prior_flags = Vec::with_capacity(fetched.len());
    for fp in fetched {
        if fp.outcome.is_ok() {
            enriched_in_fetch.insert((fp.plugin_id.clone(), fp.provider_id.clone()));
            fetched_any_ok = true;
        }
        prior_flags.push(fp.had_prior_models);
        let current_version = plugin_versions.get(&fp.plugin_id).cloned();
        batch_inputs.push(store::BatchRecordInput {
            plugin_id: fp.plugin_id,
            provider_id: fp.provider_id,
            label: fp.label,
            pool: fp.pool,
            protocols: fp.protocols,
            plugin_version: current_version,
            outcome: fp.outcome,
            latency_ms: fp.latency_ms,
        });
    }
    let recorded = store.record_results_with_version(batch_inputs, fetched_now);
    for ((entry, changed), had_prior_models) in recorded.into_iter().zip(prior_flags) {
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
        if !had_prior_models && entry.status == ProviderModelFetchStatus::Ok {
            newly_discovered.push((entry.plugin_id, entry.provider_id, entry.models));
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
        {
            {
                let mut edit = s.begin_config_edit("provider.models_initial_allowlist");
                apply_initial_catalog_policy(
                    &mut edit.config,
                    active_router.as_deref(),
                    &newly_discovered,
                );
                if let Err(e) = edit.commit() {
                    tracing::warn!(error = %e, "写入首次发现供应商默认 allowlist 失败");
                }
            }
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
                        .flatten();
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
        match sync_routes_for_entries(s, &active_set) {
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

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["providers", "models"] => match method {
            "GET" => DispatchMatch::Handled(get_provider_models_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["providers", "models", "refresh"] => match method {
            "POST" => DispatchMatch::Handled(refresh_provider_models_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["providers", "models", "selection"] => match method {
            "PUT" => DispatchMatch::Handled(update_provider_models_selection_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["providers", "models", "custom"] => match method {
            "PUT" => DispatchMatch::Handled(update_provider_custom_models_route(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
}

async fn get_provider_models_route(req: &RpcRequest) -> RpcResult {
    finish_admin(Ok(get_provider_models_impl(req.shared())))
}

async fn refresh_provider_models_route(req: &RpcRequest) -> RpcResult {
    let query: RefreshProviderModelsQuery = req.query()?;
    let body: Option<RefreshProviderModelsRequest> = req.opt_json()?;
    finish_admin(Ok(
        refresh_provider_models_impl(req.shared(), query, body).await
    ))
}

async fn update_provider_models_selection_route(req: &RpcRequest) -> RpcResult {
    let body: UpdateProviderModelsSelectionRequest = req.json()?;
    finish_admin(update_provider_models_selection_impl(req.shared(), body).await)
}

async fn update_provider_custom_models_route(req: &RpcRequest) -> RpcResult {
    let body: UpdateProviderCustomModelsRequest = req.json()?;
    finish_admin(update_provider_custom_models_impl(req.shared(), body).await)
}

fn get_provider_models_impl(s: Arc<Shared>) -> Json<ProviderModelsResponse> {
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

async fn refresh_provider_models_impl(
    s: Arc<Shared>,
    query: RefreshProviderModelsQuery,
    req: Option<RefreshProviderModelsRequest>,
) -> Json<ProviderModelsResponse> {
    let req = req.unwrap_or_default();
    let filter = build_refresh_filter(query.force, req);
    Json(refresh_models(&s, &s.provider_models, filter).await)
}

async fn update_provider_models_selection_impl(
    s: Arc<Shared>,
    req: UpdateProviderModelsSelectionRequest,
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
    let mut edit = s.begin_config_edit("provider.models_selection_updated");
    edit.config
        .set_model_selection(&plugin_id, &provider_id, selection.clone());
    if let Some(router_id) = active_router.as_deref() {
        sync_routes_with_router_for_plugins(&mut edit.config, Some(router_id), &active_plugins);
    }
    edit.commit()?;
    let snap = s.provider_models.snapshot_for_active_plugins(
        now_unix_secs(),
        &s.config(),
        &active_plugins,
    );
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

async fn update_provider_custom_models_impl(
    s: Arc<Shared>,
    req: UpdateProviderCustomModelsRequest,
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
    let mut next_custom = Vec::new();
    for item in req.models {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !next_custom.iter().any(|s| s == trimmed) {
            next_custom.push(trimmed.to_string());
        }
    }
    let prev_custom = s.config().provider_custom_models(&plugin_id, &provider_id);
    let added_custom: Vec<String> = next_custom
        .iter()
        .filter(|id| !prev_custom.iter().any(|p| p == *id))
        .cloned()
        .collect();
    let removed_custom: Vec<String> = prev_custom
        .iter()
        .filter(|id| !next_custom.iter().any(|n| n == *id))
        .cloned()
        .collect();

    let protocols = s.provider_models.entry_protocols(&plugin_id, &provider_id);
    let mut added_items: Vec<ProviderModelItem> = added_custom
        .iter()
        .map(|id| ProviderModelItem {
            id: id.clone(),
            name: id.clone(),
            protocols: protocols.clone(),
            ..ProviderModelItem::default()
        })
        .collect();
    if !added_items.is_empty() {
        let mut batch = [catalog_plugin::EnrichRequest {
            plugin_id: &plugin_id,
            provider_id: &provider_id,
            is_aggregator: None,
            default_protocols: &protocols,
            models: added_items.as_mut_slice(),
        }];
        let _ = catalog_plugin::enrich_batch(&s, &mut batch).await;
    }
    let active_plugins = active_provider_plugins(&s);
    let active_router = s.bus.active(Slot::Router).map(|a| a.plugin_id);
    let mut edit = s.begin_config_edit("provider.custom_models_updated");
    {
        let cfg = &mut edit.config;
        cfg.set_provider_custom_models(&plugin_id, &provider_id, next_custom.clone());
        if !added_custom.is_empty() && cfg.has_model_selection(&plugin_id, &provider_id) {
            let mut sel = cfg.model_selection(&plugin_id, &provider_id);
            if sel.mode == ModelSelectionMode::Allowlist {
                for id in &added_custom {
                    if !sel.enabled.iter().any(|e| e == id) {
                        sel.enabled.push(id.clone());
                    }
                    sel.disabled.retain(|d| d != id);
                }
                cfg.set_model_selection(&plugin_id, &provider_id, sel.normalized());
            }
        }
        if let Some(router_id) = active_router.as_deref() {
            sync_routes_with_router_for_plugins(cfg, Some(router_id), &active_plugins);
        }
    }
    edit.commit()?;
    s.provider_models.apply_custom_models(
        &plugin_id,
        &provider_id,
        added_items,
        &removed_custom,
        now_unix_secs(),
    );
    let snap = s.provider_models.snapshot_for_active_plugins(
        now_unix_secs(),
        &s.config(),
        &active_plugins,
    );
    s.emit(
        "provider.models_updated",
        json!({
            "plugin_id": plugin_id,
            "provider_id": provider_id,
            "custom_models": next_custom,
        }),
    );
    Ok(Json(snap))
}
