use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::RefreshProviderModelsRequest;

use super::Update;
use super::views::{push_runtime_views, snapshot};
use crate::client::AdminClient;
use crate::i18n::{HostKey, host_f, host_t};
use crate::matrix::Matrix;
use crate::plugins::{BatchUpdateOutcome, LocalPluginsSnapshot, PluginCenter};

pub async fn push_plugins_local(
    plugins: &PluginCenter,
    mark_seen: bool,
    tx: &UnboundedSender<Update>,
) {
    if let Ok(snap) = plugins.local_snapshot().await {
        let _ = tx.send(Update::LocalPlugins(snap));
    }
    push_cached_catalog(plugins, mark_seen, tx).await;
}

pub async fn push_plugins_local_snapshot(
    plugins: &PluginCenter,
    mark_seen: bool,
    tx: &UnboundedSender<Update>,
) -> Option<LocalPluginsSnapshot> {
    let local = plugins.local_snapshot().await.ok();
    if let Some(snap) = &local {
        let _ = tx.send(Update::LocalPlugins(snap.clone()));
    }
    push_cached_catalog(plugins, mark_seen, tx).await;
    local
}

async fn push_cached_catalog(
    plugins: &PluginCenter,
    mark_seen: bool,
    tx: &UnboundedSender<Update>,
) {
    if let Ok(remote) = plugins.cached_catalog(mark_seen).await {
        let _ = tx.send(Update::RemoteCatalog(remote));
    }
}

#[derive(Clone)]
pub struct PluginSyncContext {
    pub plugins: PluginCenter,
    pub admin: AdminClient,
    pub matrix: Matrix,
    pub tx: UnboundedSender<Update>,
    pub batch_update_in_flight: Arc<AtomicBool>,
}

pub const MODEL_FRESH_THROTTLE: Duration = Duration::from_secs(30);

pub type ModelsFreshStamp = Arc<Mutex<Option<Instant>>>;

pub fn should_ensure_models_fresh(
    last_checked: Option<Instant>,
    now: Instant,
    throttle: Duration,
) -> bool {
    last_checked.is_none_or(|ts| now.saturating_duration_since(ts) >= throttle)
}

pub fn mark_models_fresh_checked(stamp: &ModelsFreshStamp, at: Instant) {
    if let Ok(mut guard) = stamp.lock() {
        *guard = Some(at);
    }
}

pub fn invalidate_models_fresh_stamp(stamp: &ModelsFreshStamp) {
    if let Ok(mut guard) = stamp.lock() {
        *guard = None;
    }
}

fn read_models_fresh_stamp(stamp: &ModelsFreshStamp) -> Option<Instant> {
    stamp.lock().ok().and_then(|g| *g)
}

pub fn spawn_ensure_provider_models_fresh(
    admin: AdminClient,
    tx: UnboundedSender<Update>,
    in_flight: Arc<AtomicU64>,
    stamp: ModelsFreshStamp,
    workspace_gen: Arc<AtomicU64>,
    expected_gen: u64,
) -> bool {
    let now = Instant::now();
    if !should_ensure_models_fresh(read_models_fresh_stamp(&stamp), now, MODEL_FRESH_THROTTLE) {
        return false;
    }
    if in_flight.swap(expected_gen, Ordering::AcqRel) == expected_gen {
        return false;
    }
    tokio::spawn(async move {
        let _guard = GenFlagGuard(in_flight, expected_gen);
        let req = RefreshProviderModelsRequest {
            plugin_id: None,
            provider_id: None,
            sync_routes: true,
        };
        match admin.ensure_provider_models_fresh(&req).await {
            Ok(resp) => {
                if workspace_gen.load(Ordering::Acquire) != expected_gen {
                    return;
                }
                mark_models_fresh_checked(&stamp, Instant::now());
                let _ = tx.send(Update::ProviderModels(resp));
            }
            Err(e) => {
                tracing::debug!(error = %e, "background provider models SWR refresh failed");
            }
        }
    });
    true
}

struct GenFlagGuard(Arc<AtomicU64>, u64);

impl Drop for GenFlagGuard {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(self.1, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

struct BatchUpdateGuard {
    flag: Arc<AtomicBool>,
    tx: UnboundedSender<Update>,
}

impl Drop for BatchUpdateGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
        let _ = self.tx.send(Update::SafePluginUpdatesRunning(false));
    }
}

pub fn format_safe_plugin_update_notice(
    outcome: &BatchUpdateOutcome,
    manual: bool,
) -> Option<String> {
    let mut succeeded_labels = Vec::new();
    let mut rolled_back_count = 0usize;
    for res in &outcome.applied {
        if res.applied {
            let label = match (&res.id, &res.version) {
                (Some(id), Some(ver)) => format!("{id} v{ver}"),
                (Some(id), None) => id.clone(),
                (None, Some(ver)) => format!("v{ver}"),
                (None, None) => host_t(HostKey::PsyncPluginFallback).into(),
            };
            succeeded_labels.push(label);
        } else {
            rolled_back_count += 1;
        }
    }
    let review_count = outcome.needs_individual_review.len();
    let failed_count = rolled_back_count + outcome.failed.len();

    if !succeeded_labels.is_empty() {
        let verb = if manual {
            host_t(HostKey::PsyncUpdatedVerb)
        } else {
            host_t(HostKey::PsyncAutoUpdatedVerb)
        };
        let sep = host_t(HostKey::AddBundlePlatformSep);
        let preview = if succeeded_labels.len() <= 3 {
            succeeded_labels.join(sep)
        } else {
            let items = succeeded_labels[..3].join(sep);
            host_f(HostKey::PsyncPreviewMore, &[("items", &items)])
        };
        let count_s = succeeded_labels.len().to_string();
        let mut msg = host_f(
            HostKey::PsyncUpdatedSummary,
            &[("verb", verb), ("count", &count_s), ("preview", &preview)],
        );
        if review_count > 0 {
            let r = review_count.to_string();
            msg.push_str(&host_f(HostKey::PsyncReviewSuffix, &[("count", &r)]));
        }
        if failed_count > 0 {
            let f = failed_count.to_string();
            msg.push_str(&host_f(HostKey::PsyncFailedSkippedSuffix, &[("count", &f)]));
        }
        return Some(msg);
    }
    if review_count > 0 {
        let r = review_count.to_string();
        let mut msg = host_f(HostKey::PsyncReviewOnly, &[("count", &r)]);
        if failed_count > 0 {
            let f = failed_count.to_string();
            msg.push_str(&host_f(HostKey::PsyncFailedSuffix, &[("count", &f)]));
        }
        return Some(msg);
    }
    if failed_count > 0 {
        if manual {
            let detail = outcome
                .failed
                .first()
                .map(|(id, err)| format!("{id}: {err}"))
                .unwrap_or_else(|| host_t(HostKey::PsyncPartialRollback).into());
            let f = failed_count.to_string();
            return Some(host_f(
                HostKey::PsyncBatchFailed,
                &[("count", &f), ("detail", &detail)],
            ));
        }
        return None;
    }
    if manual {
        Some(host_t(HostKey::PsyncNoneAvailable).into())
    } else {
        None
    }
}

pub async fn run_safe_plugin_updates(ctx: &PluginSyncContext, manual: bool) {
    if ctx.batch_update_in_flight.swap(true, Ordering::AcqRel) {
        if manual {
            let _ = ctx
                .tx
                .send(Update::Notice(host_t(HostKey::PsyncUpdatingBg).into()));
        }
        return;
    }
    let _ = ctx.tx.send(Update::SafePluginUpdatesRunning(true));
    let _guard = BatchUpdateGuard {
        flag: Arc::clone(&ctx.batch_update_in_flight),
        tx: ctx.tx.clone(),
    };
    match ctx.plugins.batch_update_unchanged_local().await {
        Ok(outcome) => {
            if !outcome.applied.is_empty() {
                let _ = push_plugins_local_snapshot(&ctx.plugins, false, &ctx.tx).await;
                if let Ok(s) = snapshot(&ctx.admin, &ctx.matrix).await {
                    let _ = ctx.tx.send(s);
                }
                push_runtime_views(&ctx.admin, &ctx.tx).await;
            }
            if let Some(msg) = format_safe_plugin_update_notice(&outcome, manual) {
                let _ = ctx.tx.send(Update::Notice(msg));
            }
        }
        Err(e) => {
            if manual {
                let detail = e.to_string();
                let _ = ctx.tx.send(Update::Error(host_f(
                    HostKey::PsyncBatchError,
                    &[("detail", &detail)],
                )));
            } else {
                tracing::warn!("automatic safe plugin update check failed: {e}");
            }
        }
    }
}

pub fn spawn_safe_plugin_updates(ctx: PluginSyncContext, manual: bool) {
    tokio::spawn(async move {
        run_safe_plugin_updates(&ctx, manual).await;
    });
}

pub fn spawn_catalog_sync(ctx: PluginSyncContext, force: bool, mark_seen: bool) {
    let _ = ctx.tx.send(Update::CatalogSyncing(true));
    tokio::spawn(async move {
        let res = ctx.plugins.sync_catalog(None, force, mark_seen).await;
        match res {
            Ok(remote) => {
                let offline_sources: Vec<String> = remote
                    .sources
                    .iter()
                    .filter(|s| s.outcome == "offline" || s.error.is_some())
                    .map(|s| match &s.error {
                        Some(err) => format!("{} ({})", s.source, err),
                        None => s.source.clone(),
                    })
                    .collect();
                let _ = ctx.tx.send(Update::RemoteCatalog(remote));
                if let Ok(local) = ctx.plugins.local_snapshot().await {
                    let _ = ctx.tx.send(Update::LocalPlugins(local));
                }
                if force && !offline_sources.is_empty() {
                    let sources = offline_sources.join(host_t(HostKey::AddBundlePlatformSep));
                    let _ = ctx.tx.send(Update::Notice(host_f(
                        HostKey::PsyncOfflineSources,
                        &[("sources", &sources)],
                    )));
                }
            }
            Err(e) => {
                if force {
                    let _ = ctx.tx.send(Update::Error(e.to_string()));
                }
            }
        }
        let _ = ctx.tx.send(Update::CatalogSyncing(false));
    });
}
