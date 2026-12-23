use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::client::AdminClient;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;
use zenpie_api::RefreshProviderModelsRequest;

use super::Update;
use super::agent_autosync::{AutoResyncContext, AutoResyncScope, spawn_auto_resync_local_agents};
use super::commands::{
    PostProviderRefreshSpec, plugin_model_refresh_target, spawn_provider_models_refresh_and_resync,
};
use super::views::{live_agent_rows, push_runtime_views, snapshot};
use crate::matrix::Matrix;
use crate::plugins::{
    BatchUpdateOutcome, LocalPluginsSnapshot, PluginCenter, is_safe_auto_update_candidate,
};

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

pub fn batch_update_model_refresh_target(
    local: &LocalPluginsSnapshot,
    outcome: &BatchUpdateOutcome,
) -> Option<(Option<String>, Option<String>)> {
    let applied_ids: Vec<&str> = outcome
        .applied
        .iter()
        .filter(|res| res.applied)
        .filter_map(|res| res.id.as_deref())
        .collect();
    plugin_model_refresh_target(local, &applied_ids)
}

#[derive(Clone)]
pub struct PluginSyncContext {
    pub plugins: PluginCenter,
    pub admin: AdminClient,
    pub local_host: Option<Arc<LocalHost>>,
    pub matrix: Matrix,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub tx: UnboundedSender<Update>,
    pub auto_update_plugins: Arc<AtomicBool>,
    pub batch_update_in_flight: Arc<AtomicBool>,
    pub autosync_ctx: Option<AutoResyncContext>,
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
                (None, None) => "插件".into(),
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
            "已更新"
        } else {
            "已自动更新"
        };
        let preview = if succeeded_labels.len() <= 3 {
            succeeded_labels.join("、")
        } else {
            format!("{} 等", succeeded_labels[..3].join("、"))
        };
        let mut msg = format!("{verb} {} 个常规插件（{preview}）", succeeded_labels.len());
        if review_count > 0 {
            msg.push_str(&format!(
                "；另有 {review_count} 个插件涉及高风险权限变更需手动确认"
            ));
        }
        if failed_count > 0 {
            msg.push_str(&format!("；{failed_count} 个更新失败已跳过"));
        }
        return Some(msg);
    }

    if review_count > 0 {
        let mut msg = format!("{review_count} 个插件涉及高风险权限变更需手动确认，未自动应用");
        if failed_count > 0 {
            msg.push_str(&format!("；另有 {failed_count} 个检查或更新失败"));
        }
        return Some(msg);
    }

    if failed_count > 0 {
        if manual {
            let detail = outcome
                .failed
                .first()
                .map(|(id, err)| format!("{id}：{err}"))
                .unwrap_or_else(|| "部分插件更新失败，已恢复原版本".into());
            return Some(format!(
                "常规插件更新失败（共 {failed_count} 项，例如 {detail}）"
            ));
        }
        return None;
    }

    if manual {
        Some("当前没有可一键更新的常规插件（已锁定或涉及新增权限的插件需手动确认）".into())
    } else {
        None
    }
}

pub async fn run_safe_plugin_updates(ctx: &PluginSyncContext, manual: bool) {
    if ctx.batch_update_in_flight.swap(true, Ordering::AcqRel) {
        if manual {
            let _ = ctx
                .tx
                .send(Update::Notice("正在后台更新常规插件，请稍候…".into()));
        }
        return;
    }
    let _ = ctx.tx.send(Update::SafePluginUpdatesRunning(true));
    let _guard = BatchUpdateGuard {
        flag: Arc::clone(&ctx.batch_update_in_flight),
        tx: ctx.tx.clone(),
    };
    match ctx
        .plugins
        .batch_update_unchanged_local_with_mode(manual)
        .await
    {
        Ok(outcome) => {
            if !outcome.applied.is_empty() {
                if let Some(host) = ctx.local_host.as_deref() {
                    let _ = ctx.tx.send(Update::Agents(
                        live_agent_rows(host, &ctx.config_dir, &ctx.data_dir).await,
                    ));
                }
                let local = push_plugins_local_snapshot(&ctx.plugins, false, &ctx.tx).await;
                if let Ok(s) = snapshot(&ctx.admin, ctx.local_host.as_deref(), &ctx.matrix).await {
                    let _ = ctx.tx.send(s);
                }
                push_runtime_views(
                    &ctx.admin,
                    ctx.local_host.as_deref(),
                    &ctx.data_dir,
                    &ctx.tx,
                )
                .await;

                let target = local
                    .as_ref()
                    .and_then(|local| batch_update_model_refresh_target(local, &outcome));
                if let Some((plugin_id, provider_id)) = target {
                    spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
                        admin: ctx.admin.clone(),
                        active_host: ctx.local_host.clone(),
                        data_dir: ctx.data_dir.clone(),
                        tx: ctx.tx.clone(),
                        plugin_id,
                        provider_id,
                        autosync_ctx: ctx.autosync_ctx.clone(),
                        scope: AutoResyncScope::all(),
                    });
                } else if let Some(autosync_ctx) = ctx.autosync_ctx.clone() {
                    spawn_auto_resync_local_agents(autosync_ctx, AutoResyncScope::all(), None);
                }
            }
            if let Some(msg) = format_safe_plugin_update_notice(&outcome, manual) {
                let _ = ctx.tx.send(Update::Notice(msg));
            }
        }
        Err(e) => {
            if manual {
                let _ = ctx
                    .tx
                    .send(Update::Error(format!("常规插件批量更新失败：{e}")));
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
        let mut has_candidates = false;
        match res {
            Ok(remote) => {
                let offline_sources: Vec<String> = remote
                    .sources
                    .iter()
                    .filter(|s| s.outcome == "offline" || s.error.is_some())
                    .map(|s| match &s.error {
                        Some(err) => format!("{}（{}）", s.source, err),
                        None => s.source.clone(),
                    })
                    .collect();
                let remote_for_icons = remote.clone();
                let _ = ctx.tx.send(Update::RemoteCatalog(remote));
                {
                    let plugins = ctx.plugins.clone();
                    let tx = ctx.tx.clone();
                    tokio::spawn(async move {
                        if let Some(icons) = plugins.sync_catalog_icons(&remote_for_icons).await {
                            let _ = tx.send(Update::CatalogIcons(icons));
                        }
                    });
                }
                if let Ok(local) = ctx.plugins.local_snapshot().await {
                    let now = zenpie_x::now_unix_secs();
                    has_candidates = local
                        .installed
                        .iter()
                        .any(|row| is_safe_auto_update_candidate(&ctx.data_dir, row, now));
                    let _ = ctx.tx.send(Update::LocalPlugins(local));
                }
                if force && !offline_sources.is_empty() {
                    let _ = ctx.tx.send(Update::Notice(format!(
                        "无法连接插件来源（{}），当前展示本地缓存，请检查网络或代理设置",
                        offline_sources.join("、")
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
        if has_candidates && ctx.auto_update_plugins.load(Ordering::Acquire) {
            run_safe_plugin_updates(&ctx, false).await;
        }
    });
}
