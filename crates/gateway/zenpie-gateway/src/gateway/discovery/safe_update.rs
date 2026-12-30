use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use zenpie_api::{
    ApplyUpdateResult, BatchUpdateFailedItem, BatchUpdateReviewItem, CacheMode, PluginSyncRequest,
    PluginUpdateStatus, SafeBatchUpdateResult,
};
use zenpie_host::discovery::InstallState;
use zenpie_x::json::json;

use crate::gateway::{GatewayError, Shared};

const INITIAL_PLUGIN_SYNC_DELAY: Duration = Duration::from_secs(5);
const PERIODIC_PLUGIN_SYNC_INTERVAL: Duration = Duration::from_secs(15 * 60);

pub(crate) async fn run_safe_batch_update(
    s: &Arc<Shared>,
) -> Result<SafeBatchUpdateResult, GatewayError> {
    run_safe_batch_update_with_mode(s, CacheMode::ForceRefresh, false).await
}

pub(crate) async fn run_safe_batch_update_with_mode(
    s: &Arc<Shared>,
    mode: CacheMode,
    background: bool,
) -> Result<SafeBatchUpdateResult, GatewayError> {
    let _guard = if background {
        match s.plugin_update_lock.try_lock() {
            Ok(g) => g,
            Err(_) => {
                return Ok(SafeBatchUpdateResult {
                    applied: Vec::new(),
                    needs_individual_review: Vec::new(),
                    failed: Vec::new(),
                });
            }
        }
    } else {
        s.plugin_update_lock.lock().await
    };
    let mut applied = Vec::new();
    let mut needs_individual_review = Vec::new();
    let mut failed = Vec::new();
    let updates = s.check_updates_unified(mode).await?;
    for status in updates {
        let PluginUpdateStatus::UpdateAvailable { id, latest, .. } = status else {
            continue;
        };
        let now = zenpie_x::now_unix_secs();
        if background && InstallState::is_auto_update_suppressed(&s.dirs.data, &id, &latest, now) {
            continue;
        }
        match s.preview_unified(&id, None).await {
            Ok(diff) => {
                if diff.requires_individual_confirmation || diff.kind_escalated {
                    s.discard_staged_unified(&id);
                    InstallState::record_auto_update_manual_review(&s.dirs.data, &id, &latest);
                    needs_individual_review.push(BatchUpdateReviewItem {
                        id,
                        version: latest,
                        reason: "需要确认新增权限或插件类型变化".into(),
                    });
                } else {
                    match s
                        .apply_staged_unified(&id, &diff.new_combined_sha256, None)
                        .await
                    {
                        Ok(res) => {
                            let ok = res
                                .get("applied")
                                .and_then(zenpie_x::json::Value::as_bool)
                                .unwrap_or(false);
                            let item = ApplyUpdateResult {
                                applied: ok,
                                id: Some(id.clone()),
                                version: res
                                    .get("version")
                                    .and_then(zenpie_x::json::Value::as_str)
                                    .map(str::to_string),
                                rolled_back: res
                                    .get("rolled_back")
                                    .and_then(zenpie_x::json::Value::as_str)
                                    .map(str::to_string),
                                reason: res
                                    .get("reason")
                                    .and_then(zenpie_x::json::Value::as_str)
                                    .map(str::to_string),
                            };
                            if ok {
                                InstallState::clear_auto_update_suppression(&s.dirs.data, &id);
                            } else {
                                InstallState::record_auto_update_failure(
                                    &s.dirs.data,
                                    &id,
                                    &latest,
                                    now,
                                );
                            }
                            applied.push(item);
                        }
                        Err(e) => {
                            InstallState::record_auto_update_failure(
                                &s.dirs.data,
                                &id,
                                &latest,
                                now,
                            );
                            failed.push(BatchUpdateFailedItem {
                                id,
                                error: e.to_string(),
                            });
                        }
                    }
                }
            }
            Err(e) => {
                InstallState::record_auto_update_failure(&s.dirs.data, &id, &latest, now);
                failed.push(BatchUpdateFailedItem {
                    id,
                    error: e.to_string(),
                });
            }
        }
    }
    if background && !needs_individual_review.is_empty() && applied.is_empty() {
        s.emit(
            "plugin.updates_checked",
            json!({ "needs_review": needs_individual_review.len() }),
        );
    }
    Ok(SafeBatchUpdateResult {
        applied,
        needs_individual_review,
        failed,
    })
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

async fn run_background_plugin_sync_pass(shared: &Arc<Shared>) {
    if shared.safe_mode || !shared.ota.sync_prefs_from_disk().auto_update_plugins {
        return;
    }
    let req = PluginSyncRequest {
        source: None,
        force: false,
        mark_seen: false,
    };
    if let Err(e) = shared.sync_indexes(&req).await {
        tracing::debug!(error = %e, "background plugin index sync failed");
    }
    if shared.local_host_enabled || shared.has_event_subscribers() {
        shared.sync_catalog_icons_now().await;
    }
    if let Err(e) = run_safe_batch_update_with_mode(shared, CacheMode::CacheOnly, true).await {
        tracing::warn!(error = %e, "background plugin auto-update failed");
    }
}

pub(crate) async fn background_plugin_sync_loop(
    shared: Arc<Shared>,
    mut shutdown: watch::Receiver<bool>,
) {
    if shared.local_host_enabled || shared.has_event_subscribers() {
        let _ = shared.warm_cached_catalog_icons();
    }
    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + INITIAL_PLUGIN_SYNC_DELAY,
        PERIODIC_PLUGIN_SYNC_INTERVAL,
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = wait_shutdown(&mut shutdown) => break,
            _ = tick.tick() => {
                run_background_plugin_sync_pass(&shared).await;
            }
            () = shared.plugin_sync_wake.notified() => {
                run_background_plugin_sync_pass(&shared).await;
            }
        }
    }
}
