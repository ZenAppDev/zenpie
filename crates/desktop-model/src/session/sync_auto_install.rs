use tokio::sync::mpsc::UnboundedSender;

use super::Update;
use super::agent_autosync::AutoResyncScope;
use super::commands::{
    PostInstallActivationPlan, PostProviderRefreshSpec, plan_post_install_activation,
    plugin_model_refresh_target, refresh_after_plugin_mutation,
    spawn_provider_models_refresh_and_resync,
};
use super::worker::WorkspaceRuntime;
use crate::plugins::{PluginHost, is_local_only_slot_rejection};

pub(super) async fn auto_install_pending_sync_plugins(
    rt: &mut WorkspaceRuntime,
    pending: &[String],
    tx: &UnboundedSender<Update>,
) -> Vec<String> {
    if pending.is_empty() {
        return Vec::new();
    }
    let catalog = rt.plugins.cached_catalog(false).await.ok();
    let mut installed_ids: Vec<String> = Vec::new();
    let mut remaining = Vec::new();
    for id in pending {
        let already_installed = rt
            .plugins
            .local_snapshot()
            .await
            .ok()
            .is_some_and(|snapshot| snapshot.installed.iter().any(|row| row.id == *id));
        if already_installed {
            continue;
        }
        let host = catalog
            .as_ref()
            .and_then(|snapshot| {
                snapshot
                    .catalog
                    .iter()
                    .find(|row| row.entry.id == *id)
                    .map(|row| row.host)
            })
            .unwrap_or(PluginHost::Gateway);
        let dialog = match rt.plugins.preview_install(id, None, host).await {
            Ok(dialog) => dialog,
            Err(err)
                if host == PluginHost::Gateway
                    && is_local_only_slot_rejection(&err.to_string()) =>
            {
                match rt
                    .plugins
                    .preview_install(id, None, PluginHost::Local)
                    .await
                {
                    Ok(dialog) => dialog,
                    Err(_) => {
                        remaining.push(id.clone());
                        continue;
                    }
                }
            }
            Err(_) => {
                remaining.push(id.clone());
                continue;
            }
        };
        let sha = dialog.new_combined_sha256.clone();
        let apply_enable = dialog.from_version.is_none().then_some(true);
        match rt
            .plugins
            .confirm_and_apply_with_enable(&dialog, &sha, apply_enable)
            .await
        {
            Ok(res) if res.applied => {
                let mut activated = true;
                if dialog.from_version.is_none()
                    && let Ok(local) = rt.plugins.local_snapshot().await
                {
                    match plan_post_install_activation(&local, &dialog.plugin_id, true) {
                        PostInstallActivationPlan::SwitchExclusive { slot } => {
                            if rt
                                .plugins
                                .switch_exclusive(&dialog.plugin_id, &slot, dialog.host)
                                .await
                                .is_err()
                            {
                                activated = false;
                            }
                        }
                        PostInstallActivationPlan::Enable { .. } => {
                            if rt
                                .plugins
                                .set_enabled(&dialog.plugin_id, dialog.host, true)
                                .await
                                .is_err()
                            {
                                activated = false;
                            }
                        }
                        PostInstallActivationPlan::Disable => {
                            let _ = rt
                                .plugins
                                .set_enabled(&dialog.plugin_id, dialog.host, false)
                                .await;
                        }
                        PostInstallActivationPlan::Noop { .. } => {}
                    }
                }
                if activated {
                    installed_ids.push(dialog.plugin_id.clone());
                } else {
                    remaining.push(id.clone());
                }
            }
            _ => {
                rt.plugins
                    .discard_staged(&dialog.plugin_id, dialog.host)
                    .await;
                remaining.push(id.clone());
            }
        }
    }
    if !installed_ids.is_empty() {
        let local_after = refresh_after_plugin_mutation(rt, tx).await;
        let changed: Vec<&str> = installed_ids.iter().map(String::as_str).collect();
        let target = local_after
            .as_ref()
            .and_then(|local| plugin_model_refresh_target(local, &changed));
        if let Some((plugin_id, provider_id)) = target {
            spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
                admin: rt.admin.clone(),
                active_host: rt.active_local_host_arc(),
                data_dir: rt.data_dir.clone(),
                tx: tx.clone(),
                plugin_id,
                provider_id,
                autosync_ctx: rt.make_auto_resync_ctx(tx),
                scope: AutoResyncScope::models(),
            });
        }
    }
    remaining
}
