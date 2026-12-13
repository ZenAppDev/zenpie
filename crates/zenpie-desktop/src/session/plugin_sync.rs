//! 插件市场索引同步与常规插件（无需新增权限的插件）后台批量更新。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::client::AdminClient;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;

use super::Update;
use super::views::{live_agent_rows, push_runtime_views, snapshot};
use crate::matrix::Matrix;
use crate::plugins::{BatchUpdateOutcome, PluginCenter, is_safe_batch_update_candidate};

/// 纯本地推送插件管理双状态槽（严禁发起任何外网请求）。
pub(super) async fn push_plugins_local(
    plugins: &PluginCenter,
    mark_seen: bool,
    tx: &UnboundedSender<Update>,
) {
    if let Ok(local) = plugins.local_snapshot().await {
        let _ = tx.send(Update::LocalPlugins(local));
    }
    if let Ok(remote) = plugins.cached_catalog(mark_seen).await {
        let _ = tx.send(Update::RemoteCatalog(remote));
    }
}

#[derive(Clone)]
pub(super) struct PluginSyncContext {
    pub(super) plugins: PluginCenter,
    pub(super) admin: AdminClient,
    pub(super) local_host: Option<Arc<LocalHost>>,
    pub(super) matrix: Matrix,
    pub(super) config_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) tx: UnboundedSender<Update>,
    pub(super) auto_update_plugins: Arc<AtomicBool>,
    pub(super) batch_update_in_flight: Arc<AtomicBool>,
}

struct AtomicFlagGuard(Arc<AtomicBool>);

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) fn format_safe_plugin_update_notice(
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
                .unwrap_or_else(|| "部分插件更新失败已回退".into());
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

pub(super) async fn run_safe_plugin_updates(ctx: &PluginSyncContext, manual: bool) {
    if ctx.batch_update_in_flight.swap(true, Ordering::AcqRel) {
        if manual {
            let _ = ctx
                .tx
                .send(Update::Notice("正在后台更新常规插件，请稍候…".into()));
        }
        return;
    }
    let _guard = AtomicFlagGuard(Arc::clone(&ctx.batch_update_in_flight));
    match ctx.plugins.batch_update_unchanged_local().await {
        Ok(outcome) => {
            if !outcome.applied.is_empty() {
                if let Some(host) = ctx.local_host.as_deref() {
                    let _ = ctx.tx.send(Update::Agents(
                        live_agent_rows(host, &ctx.config_dir, &ctx.data_dir).await,
                    ));
                }
                push_plugins_local(&ctx.plugins, false, &ctx.tx).await;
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

pub(super) fn spawn_safe_plugin_updates(ctx: PluginSyncContext, manual: bool) {
    tokio::spawn(async move {
        run_safe_plugin_updates(&ctx, manual).await;
    });
}

pub(super) fn spawn_catalog_sync(ctx: PluginSyncContext, force: bool, mark_seen: bool) {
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
                    has_candidates = local.installed.iter().any(is_safe_batch_update_candidate);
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
