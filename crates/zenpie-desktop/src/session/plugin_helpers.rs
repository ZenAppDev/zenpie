use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::LocalHost;
use zenpie_api::{
    ProviderModelFetchStatus, ProviderModelsResponse, RefreshProviderModelsRequest,
    UpdateProviderModelsSelectionRequest,
};
use zenpie_decl::Assignment;

use super::agent_autosync::{AutoResyncContext, AutoResyncScope, auto_resync_local_agents};
use super::types::Update;
use super::views::push_runtime_views;
use crate::client::AdminClient;
use crate::federation::DesktopNodeRecord;
use crate::matrix::{MatrixRow, remote_skill_matrix_id, rows_from_remote_skills};
use crate::plugins::{EXCLUSIVE_SLOTS, LocalPluginsSnapshot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PostInstallActivationPlan {
    Noop { is_provider: bool },
    SwitchExclusive { slot: String },
    Enable { is_provider: bool },
    Disable,
}

pub(super) fn plan_post_install_activation(
    local: &LocalPluginsSnapshot,
    plugin_id: &str,
    enable_after_install: bool,
) -> PostInstallActivationPlan {
    let Some(row) = local.installed.iter().find(|r| r.id == plugin_id) else {
        return PostInstallActivationPlan::Noop { is_provider: false };
    };
    let is_provider = row.slots.iter().any(|s| s == "provider");
    if !enable_after_install {
        return if row.active || row.enabled {
            PostInstallActivationPlan::Disable
        } else {
            PostInstallActivationPlan::Noop { is_provider: false }
        };
    }
    if let Some(slot) = row
        .slots
        .iter()
        .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()))
    {
        return if row.active && row.enabled {
            PostInstallActivationPlan::Noop { is_provider }
        } else {
            PostInstallActivationPlan::SwitchExclusive { slot: slot.clone() }
        };
    }
    if row.active && row.enabled {
        PostInstallActivationPlan::Noop { is_provider }
    } else {
        PostInstallActivationPlan::Enable { is_provider }
    }
}

pub(super) fn is_installed_provider_plugin(local: &LocalPluginsSnapshot, plugin_id: &str) -> bool {
    local
        .installed
        .iter()
        .find(|r| r.id == plugin_id)
        .is_some_and(|r| r.slots.iter().any(|s| s == "provider"))
}

pub(super) fn hub_new_provider_target(
    request: &crate::hub::Request,
) -> Option<(String, Option<String>)> {
    use crate::hub::Request;
    match request {
        Request::AddPoolKey { plugin, pool, .. } => Some((plugin.clone(), Some(pool.clone()))),
        Request::ProviderFinish {
            plugin, provider, ..
        } => Some((plugin.clone(), Some(provider.clone()))),
        Request::SaveProviderStdInstance { id, .. } => {
            let id = id.trim();
            if id.is_empty() {
                None
            } else {
                Some(("provider-std".to_string(), Some(id.to_string())))
            }
        }
        _ => None,
    }
}

pub(super) async fn is_provider_unconfigured(
    admin: &AdminClient,
    plugin: &str,
    pool_opt: Option<&str>,
    is_save_std: bool,
) -> bool {
    if is_save_std {
        let Ok(val) = admin.settings("provider-std", "default").await else {
            return false;
        };
        let Some(target) = pool_opt else {
            return false;
        };
        return !val
            .get("providers")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| {
                arr.iter()
                    .any(|item| item.get("id").and_then(|s| s.as_str()) == Some(target))
            });
    }
    let Ok(pools) = admin.keypools().await else {
        return false;
    };
    !pools
        .iter()
        .any(|p| p.plugin == plugin && pool_opt.is_none_or(|t| p.pool == t) && !p.keys.is_empty())
}

pub(super) fn providers_needing_default_models_enabled(
    resp: &ProviderModelsResponse,
    target_plugin: &str,
    target_pool_or_provider: Option<&str>,
) -> Vec<(String, String)> {
    resp.providers
        .iter()
        .filter(|entry| {
            entry.plugin_id == target_plugin
                && target_pool_or_provider.is_none_or(|t| entry.provider_id == t || entry.pool == t)
                && entry.status == ProviderModelFetchStatus::Ok
                && !entry.models.is_empty()
                && entry.enabled_count == 0
        })
        .map(|entry| (entry.plugin_id.clone(), entry.provider_id.clone()))
        .collect()
}

pub(super) struct PostProviderRefreshSpec {
    pub(super) admin: AdminClient,
    pub(super) host: Arc<LocalHost>,
    pub(super) tx: UnboundedSender<Update>,
    pub(super) plugin_id: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) ensure_default_enabled: Option<(String, Option<String>)>,
    pub(super) autosync_ctx: Option<AutoResyncContext>,
}

pub(super) fn spawn_provider_models_refresh_and_resync(spec: PostProviderRefreshSpec) {
    let expected_epoch = spec
        .autosync_ctx
        .as_ref()
        .map(|ctx| ctx.epoch.load(Ordering::Acquire));
    tokio::spawn(async move {
        let req = RefreshProviderModelsRequest {
            plugin_id: spec.plugin_id,
            provider_id: spec.provider_id,
            sync_routes: true,
        };
        if let Ok(mut resp) = spec.admin.refresh_provider_models(&req).await {
            if let Some((target_plugin, target_pool)) = spec.ensure_default_enabled {
                let to_enable = providers_needing_default_models_enabled(
                    &resp,
                    &target_plugin,
                    target_pool.as_deref(),
                );
                for (plugin_id, provider_id) in to_enable {
                    let sel_req = UpdateProviderModelsSelectionRequest {
                        plugin_id,
                        provider_id,
                        mode: "all".into(),
                        enabled: Vec::new(),
                        disabled: Vec::new(),
                    };
                    if let Ok(updated) = spec.admin.put_provider_models_selection(&sel_req).await {
                        resp = updated;
                    }
                }
            }
            let _ = spec.tx.send(Update::ProviderModels(resp));
            push_runtime_views(&spec.admin, &spec.host, &spec.tx).await;
        }
        if let (Some(ctx), Some(epoch)) = (spec.autosync_ctx, expected_epoch) {
            auto_resync_local_agents(&ctx, AutoResyncScope::models(), None, epoch).await;
        }
    });
}

fn admin_client_for_record(rec: &DesktopNodeRecord) -> Result<AdminClient, String> {
    let url = rec
        .admin_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("远程节点 {} 未配置管理地址", rec.name))?;
    let key = rec
        .admin_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("远程节点 {} 未配置管理密钥", rec.name))?;
    AdminClient::new(url.to_string(), key.to_string()).map_err(|e| e.to_string())
}

fn admin_client_for_node(
    nodes: &[DesktopNodeRecord],
    node_id: &str,
) -> Result<AdminClient, String> {
    let rec = nodes
        .iter()
        .find(|n| n.id == node_id)
        .ok_or_else(|| format!("未找到远程节点 {node_id}"))?;
    admin_client_for_record(rec)
}

pub(super) async fn fetch_remote_node_skills_cached(
    managed_nodes: &[DesktopNodeRecord],
    cache: &tokio::sync::Mutex<HashMap<String, Vec<MatrixRow>>>,
) -> Vec<MatrixRow> {
    let mut handles = Vec::new();
    let active_ids: Vec<String> = managed_nodes.iter().map(|r| r.id.clone()).collect();
    for rec in managed_nodes {
        let Ok(client) = admin_client_for_record(rec) else {
            continue;
        };
        let node_id = rec.id.clone();
        handles.push((
            node_id.clone(),
            tokio::spawn(async move {
                let res =
                    tokio::time::timeout(Duration::from_secs(2), client.remote_skills()).await;
                let Ok(Ok(resp)) = res else {
                    return None;
                };
                Some(
                    rows_from_remote_skills(&node_id, &resp)
                        .into_iter()
                        .map(|mut row| {
                            row.assignment.id =
                                remote_skill_matrix_id(&node_id, &row.assignment.id);
                            row
                        })
                        .collect::<Vec<_>>(),
                )
            }),
        ));
    }

    let mut guard = cache.lock().await;
    guard.retain(|id, _| active_ids.iter().any(|active| active == id));
    for (node_id, handle) in handles {
        if let Ok(Some(rows)) = handle.await {
            guard.insert(node_id, rows);
        }
    }
    let mut merged = Vec::new();
    for id in &active_ids {
        if let Some(rows) = guard.get(id) {
            merged.extend(rows.iter().cloned());
        }
    }
    merged
}

pub(super) async fn save_remote_node_skill_assignments_batch(
    managed_nodes: &[DesktopNodeRecord],
    node_id: &str,
    updates: &[(String, Assignment)],
) -> Result<(), String> {
    let client = admin_client_for_node(managed_nodes, node_id)?;
    let current = client.remote_skills().await.map_err(|e| e.to_string())?;
    let mut list = current.assignments;
    for (skill_id, assignment) in updates {
        let mut clean = assignment.clone();
        clean.id = skill_id.clone();
        match list.iter_mut().find(|a| a.id == *skill_id) {
            Some(existing) => *existing = clean,
            None => list.push(clean),
        }
    }
    client
        .put_remote_skill_assignments(list)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(super) async fn save_remote_node_skill_assignment(
    managed_nodes: &[DesktopNodeRecord],
    node_id: &str,
    skill_id: &str,
    assignment: &Assignment,
) -> Result<(), String> {
    save_remote_node_skill_assignments_batch(
        managed_nodes,
        node_id,
        &[(skill_id.to_string(), assignment.clone())],
    )
    .await
}

pub(super) struct ConfirmApplyNoticeArgs<'a> {
    pub(super) dialog: &'a crate::plugins::ApprovalDialogModel,
    pub(super) applied: bool,
    pub(super) rolled_back: Option<&'a str>,
    pub(super) enable_after_install: bool,
    pub(super) enabled_provider: bool,
    pub(super) activation_err: Option<&'a str>,
}

pub(super) fn format_confirm_apply_notice(args: ConfirmApplyNoticeArgs<'_>) -> String {
    let is_first_install = args.dialog.from_version.is_none();
    if !args.applied {
        return format!(
            "{} 更新失败已回退至 v{}",
            args.dialog.plugin_id,
            args.rolled_back.unwrap_or_default()
        );
    }
    if let Some(err) = args.activation_err {
        if args.enable_after_install {
            format!(
                "{} 已安装 v{}，但启用失败：{err}",
                args.dialog.plugin_id, args.dialog.to_version
            )
        } else {
            format!(
                "{} 已安装 v{}，但保持未启用状态失败：{err}",
                args.dialog.plugin_id, args.dialog.to_version
            )
        }
    } else if args.enabled_provider {
        format!(
            "{} 已安装并启用，请前往模型页填写密钥或登录",
            args.dialog.plugin_id
        )
    } else if is_first_install && args.enable_after_install {
        format!(
            "{} 已安装并启用 v{}",
            args.dialog.plugin_id, args.dialog.to_version
        )
    } else if is_first_install {
        format!(
            "{} 已安装 v{}（未启用）",
            args.dialog.plugin_id, args.dialog.to_version
        )
    } else {
        format!(
            "{} 已更新至 v{}",
            args.dialog.plugin_id, args.dialog.to_version
        )
    }
}

pub(super) async fn execute_post_install_activation(
    plugins: &crate::plugins::PluginCenter,
    dialog: &crate::plugins::ApprovalDialogModel,
    enable_after_install: bool,
) -> (bool, Option<String>) {
    let local = match plugins.local_snapshot().await {
        Ok(snap) => snap,
        Err(e) => return (false, Some(format!("读取安装后插件状态失败：{e}"))),
    };
    if !local.installed.iter().any(|r| r.id == dialog.plugin_id) {
        return (false, Some("未在宿主插件列表中找到刚安装的插件".into()));
    }
    match plan_post_install_activation(&local, &dialog.plugin_id, enable_after_install) {
        PostInstallActivationPlan::SwitchExclusive { slot } => {
            let err = plugins
                .switch_exclusive(&dialog.plugin_id, &slot, dialog.host)
                .await
                .err()
                .map(|e| e.to_string());
            (false, err)
        }
        PostInstallActivationPlan::Enable { is_provider } => {
            let err = plugins
                .set_enabled(&dialog.plugin_id, dialog.host, true)
                .await
                .err()
                .map(|e| e.to_string());
            (is_provider && err.is_none(), err)
        }
        PostInstallActivationPlan::Disable => {
            let err = plugins
                .set_enabled(&dialog.plugin_id, dialog.host, false)
                .await
                .err()
                .map(|e| e.to_string());
            (false, err)
        }
        PostInstallActivationPlan::Noop { is_provider } => {
            (enable_after_install && is_provider, None)
        }
    }
}

pub(super) async fn delete_remote_node_skill(
    managed_nodes: &[DesktopNodeRecord],
    node_id: &str,
    skill_id: &str,
) -> Result<(), String> {
    let client = admin_client_for_node(managed_nodes, node_id)?;
    client
        .delete_remote_skill(skill_id)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{InstalledPluginRow, PluginHost};
    use serde_json::Value;

    fn plugin_row(id: &str, slots: &[&str], active: bool, enabled: bool) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            slots: slots.iter().map(|s| (*s).to_string()).collect(),
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled,
            active,
            state_label: if active {
                "运行中".into()
            } else {
                "未启用".into()
            },
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    #[test]
    fn post_install_activation_handles_exclusive_provider_and_install_only() {
        let local = LocalPluginsSnapshot {
            installed: vec![
                plugin_row("mcp-hub", &["mcp"], false, false),
                plugin_row("provider-zenmux", &["provider"], true, true),
                plugin_row("tools-web-search", &["tools"], false, false),
            ],
            exclusive_slots: Vec::new(),
            update_count: 0,
        };

        assert_eq!(
            plan_post_install_activation(&local, "mcp-hub", true),
            PostInstallActivationPlan::SwitchExclusive { slot: "mcp".into() }
        );
        assert_eq!(
            plan_post_install_activation(&local, "provider-zenmux", false),
            PostInstallActivationPlan::Disable
        );
        assert_eq!(
            plan_post_install_activation(&local, "provider-zenmux", true),
            PostInstallActivationPlan::Noop { is_provider: true }
        );
        assert_eq!(
            plan_post_install_activation(&local, "tools-web-search", true),
            PostInstallActivationPlan::Enable { is_provider: false }
        );
        assert_eq!(
            plan_post_install_activation(&local, "tools-web-search", false),
            PostInstallActivationPlan::Noop { is_provider: false }
        );
    }
}
