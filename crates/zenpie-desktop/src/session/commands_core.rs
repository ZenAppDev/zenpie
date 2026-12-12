use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_api::{AddPeerRequest, NetworkZone, NewKeyRequest, UpdatePeerRequest};

use super::agent_autosync::{AutoResyncScope, spawn_auto_resync_local_agents};
use super::models::{save_builtin_mcp_assignments, snapshot};
use super::plugin_helpers::{
    ConfirmApplyNoticeArgs, PostProviderRefreshSpec, delete_remote_node_skill,
    execute_post_install_activation, format_confirm_apply_notice, hub_new_provider_target,
    is_installed_provider_plugin, is_provider_unconfigured, save_remote_node_skill_assignment,
    save_remote_node_skill_assignments_batch, spawn_provider_models_refresh_and_resync,
};
use super::types::{Command, Update};
use super::views::{
    probe_and_init_local_agents, push_agents_if_probed, push_plugins_local, push_runtime_views,
    spawn_catalog_sync,
};
use super::worker::{CommandOutcome, SessionState};
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::matrix::{Capability, Matrix, MatrixError, MatrixRow, split_remote_skill_id};
use crate::plugins::{
    ApprovalDialogModel, PluginCenter, PluginDrawerRequest, PluginDrawerResponse, PluginHost,
};
use crate::prefs::DesktopPrefs;

impl SessionState {
    pub(super) async fn cmd_hub_request(
        &self,
        tag: String,
        request: Box<crate::hub::Request>,
        tx: &UnboundedSender<Update>,
    ) {
        let is_mut = crate::hub::is_mutating(&request);
        let cred_mut = crate::hub::mutates_credentials(&request);
        let refresh_target = crate::hub::model_refresh_target(&request);
        let new_provider_target = hub_new_provider_target(&request);
        let resync_scope = AutoResyncScope::for_hub_request(&request);
        let is_save_std = matches!(
            *request,
            crate::hub::Request::SaveProviderStdInstance { .. }
        );
        let (hub_tx, mut hub_rx) = unbounded_channel();
        let forward_tx = tx.clone();
        let forward_tag = tag.clone();
        tokio::spawn(async move {
            while let Some((done, result)) = hub_rx.recv().await {
                let _ = forward_tx.send(Update::HubOutcome {
                    tag: forward_tag.clone(),
                    done,
                    result,
                });
            }
        });
        if matches!(*request, crate::hub::Request::SkillsConfirm { .. }) {
            if let Some(message) = crate::hub::run(*request, &self.admin, &self.host, hub_tx).await
            {
                if let Ok(update) = self.take_snapshot().await {
                    let _ = tx.send(update);
                }
                self.trigger_auto_resync(AutoResyncScope::skills(), None, tx);
                let _ = tx.send(Update::Notice(message));
            }
        } else {
            let (admin, host, matrix, managed_nodes, remote_cache, autosync_ctx, tx) = (
                self.admin.clone(),
                self.host.clone(),
                self.matrix.clone(),
                self.managed_nodes.clone(),
                Arc::clone(&self.remote_skills_cache),
                self.make_auto_resync_ctx(tx),
                tx.clone(),
            );
            tokio::spawn(async move {
                let was_unconfigured = if let Some((ref plugin, ref pool_or_prov)) =
                    new_provider_target
                {
                    is_provider_unconfigured(&admin, plugin, pool_or_prov.as_deref(), is_save_std)
                        .await
                } else {
                    false
                };
                if let Some(message) = crate::hub::run(*request, &admin, &host, hub_tx).await {
                    if is_mut {
                        if let Ok(update) =
                            snapshot(&admin, &host, &matrix, &managed_nodes, &remote_cache).await
                        {
                            let _ = tx.send(update);
                        }
                        push_runtime_views(&admin, &host, &tx).await;
                        if cred_mut && let Ok(quotas) = admin.provider_quotas_configured().await {
                            let _ = tx.send(Update::ProviderQuotas(quotas));
                        }
                        if let Some((plugin_id, provider_id)) = refresh_target {
                            spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
                                admin: admin.clone(),
                                host: host.clone(),
                                tx: tx.clone(),
                                plugin_id,
                                provider_id,
                                ensure_default_enabled: was_unconfigured
                                    .then_some(new_provider_target)
                                    .flatten(),
                                autosync_ctx,
                            });
                        } else if let Some(scope) = resync_scope
                            && let Some(ctx) = autosync_ctx
                        {
                            spawn_auto_resync_local_agents(ctx, scope, None);
                        }
                    }
                    let _ = tx.send(Update::Notice(message));
                }
            });
        }
    }

    pub(super) async fn cmd_probe_local_agents(&mut self, tx: &UnboundedSender<Update>) {
        let rows = probe_and_init_local_agents(&self.host, &self.config_dir, &self.data_dir);
        let detected_count = rows.len();
        self.current_prefs.agents_probed = true;
        if let Err(e) = self.current_prefs.save(&self.config_dir) {
            let _ = tx.send(Update::Error(format!("保存探测状态失败：{e}")));
        }
        let _ = tx.send(Update::DesktopPrefs(self.current_prefs.clone()));
        let _ = tx.send(Update::Agents(rows));
        if let Ok(s) = self.take_snapshot().await {
            let _ = tx.send(s);
        }
        let _ = tx.send(Update::Notice(format!(
            "已探测到 {detected_count} 个本机 Agent（新发现项默认不接管）"
        )));
    }

    pub(super) async fn cmd_save_matrix(&self, row: MatrixRow, tx: &UnboundedSender<Update>) {
        if row.capability == Capability::Skills
            && let Some((node_id, skill_id)) = split_remote_skill_id(&row.assignment.id)
        {
            match save_remote_node_skill_assignment(
                &self.managed_nodes,
                node_id,
                skill_id,
                &row.assignment,
            )
            .await
            {
                Ok(()) => {
                    let _ = tx.send(Update::Saved(row));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("保存远程技能分配失败：{e}")));
                }
            }
            return;
        }
        match self
            .matrix
            .set(row.capability, row.assignment.clone())
            .await
        {
            Ok(_) => {
                let _ = tx.send(Update::Saved(row));
                self.trigger_auto_resync(AutoResyncScope::all(), None, tx);
            }
            Err(MatrixError::NoHub("mcp")) if row.capability == Capability::Mcp => {
                match save_builtin_mcp_assignments(
                    &self.admin,
                    std::slice::from_ref(&row.assignment),
                )
                .await
                {
                    Ok(()) => {
                        let _ = tx.send(Update::Saved(row));
                        push_runtime_views(&self.admin, &self.host, tx).await;
                        self.trigger_auto_resync(AutoResyncScope::mcp(), None, tx);
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e));
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_delete_remote_node_skill(
        &self,
        node_id: String,
        skill_id: String,
        tx: &UnboundedSender<Update>,
    ) {
        match delete_remote_node_skill(&self.managed_nodes, &node_id, &skill_id).await {
            Ok(()) => {
                let _ = tx.send(Update::RemoteNodeSkillDeleted {
                    node_id: node_id.clone(),
                    skill_id: skill_id.clone(),
                });
                if let Ok(s) = self.take_snapshot().await {
                    let _ = tx.send(s);
                }
                let _ = tx.send(Update::Notice(format!(
                    "已从远程节点 {node_id} 移除技能 {skill_id}"
                )));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("移除远程技能 {skill_id} 失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_save_matrix_batch(
        &self,
        rows: Vec<MatrixRow>,
        tx: &UnboundedSender<Update>,
    ) {
        let Some(first) = rows.first() else {
            return;
        };
        let cap = first.capability;
        let mut local_rows = Vec::new();
        let mut remote_by_node: BTreeMap<String, Vec<(String, MatrixRow)>> = BTreeMap::new();
        for row in rows {
            if cap == Capability::Skills
                && let Some((node_id, skill_id)) = split_remote_skill_id(&row.assignment.id)
            {
                remote_by_node
                    .entry(node_id.to_string())
                    .or_default()
                    .push((skill_id.to_string(), row));
            } else {
                local_rows.push(row);
            }
        }

        let mut saved = Vec::new();
        if !local_rows.is_empty() {
            let assignments: Vec<_> = local_rows.iter().map(|r| r.assignment.clone()).collect();
            match self.matrix.set_batch(cap, &assignments).await {
                Ok(_) => {
                    saved.extend(local_rows);
                    self.trigger_auto_resync(AutoResyncScope::all(), None, tx);
                }
                Err(MatrixError::NoHub("mcp")) if cap == Capability::Mcp => {
                    match save_builtin_mcp_assignments(&self.admin, &assignments).await {
                        Ok(()) => {
                            saved.extend(local_rows);
                            push_runtime_views(&self.admin, &self.host, tx).await;
                            self.trigger_auto_resync(AutoResyncScope::mcp(), None, tx);
                        }
                        Err(e) => {
                            let _ = tx.send(Update::Error(e));
                        }
                    }
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        for (node_id, entries) in remote_by_node {
            let updates: Vec<_> = entries
                .iter()
                .map(|(skill_id, row)| (skill_id.clone(), row.assignment.clone()))
                .collect();
            match save_remote_node_skill_assignments_batch(&self.managed_nodes, &node_id, &updates)
                .await
            {
                Ok(()) => saved.extend(entries.into_iter().map(|(_, row)| row)),
                Err(e) => {
                    let _ = tx.send(Update::Error(format!(
                        "保存远程节点 {node_id} 技能分配失败：{e}"
                    )));
                }
            }
        }
        if !saved.is_empty() {
            let _ = tx.send(Update::SavedBatch(saved));
        }
    }

    pub(super) fn cmd_refresh_provider_quotas(&self, tx: &UnboundedSender<Update>) {
        if !self.quota_in_flight.swap(true, Ordering::AcqRel) {
            let _ = tx.send(Update::ProviderQuotasLoading(true));
            let q_admin = self.admin.clone();
            let q_tx = tx.clone();
            let q_guard = Arc::clone(&self.quota_in_flight);
            tokio::spawn(async move {
                match q_admin.provider_quotas_configured().await {
                    Ok(resp) => {
                        let _ = q_tx.send(Update::ProviderQuotas(resp));
                    }
                    Err(e) => {
                        let _ = q_tx.send(Update::Error(format!("查询供应商配额失败：{e}")));
                    }
                }
                let _ = q_tx.send(Update::ProviderQuotasLoading(false));
                q_guard.store(false, Ordering::Release);
            });
        }
    }

    pub(super) fn cmd_save_desktop_prefs(
        &mut self,
        prefs: DesktopPrefs,
        tx: &UnboundedSender<Update>,
    ) {
        self.auto_sync_enabled
            .store(prefs.auto_sync_agents, Ordering::Release);
        if !prefs.auto_sync_agents {
            self.invalidate_auto_sync();
        }
        self.current_prefs = prefs.clone();
        if let Err(e) = prefs.save(&self.config_dir) {
            let _ = tx.send(Update::Error(format!("保存桌面偏好失败：{e}")));
        }
    }

    pub(super) async fn cmd_clear_cache(&self, tx: &UnboundedSender<Update>) {
        match self.admin.clear_cache().await {
            Ok(res) => {
                let kib = res.freed_bytes.div_ceil(1024);
                let _ = tx.send(Update::Notice(format!("已清理缓存，释放 {kib} KiB")));
                push_runtime_views(&self.admin, &self.host, tx).await;
                let _ = push_plugins_local(&self.plugins, false, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    fn spawn_single_provider_refresh(
        &self,
        plugin_id: String,
        ensure_default_enabled: bool,
        tx: &UnboundedSender<Update>,
    ) {
        spawn_provider_models_refresh_and_resync(PostProviderRefreshSpec {
            admin: self.admin.clone(),
            host: self.host.clone(),
            tx: tx.clone(),
            plugin_id: Some(plugin_id.clone()),
            provider_id: None,
            ensure_default_enabled: ensure_default_enabled.then_some((plugin_id, None)),
            autosync_ctx: self.make_auto_resync_ctx(tx),
        });
    }

    async fn refresh_after_plugin_mutation(
        &self,
        tx: &UnboundedSender<Update>,
    ) -> Option<crate::plugins::LocalPluginsSnapshot> {
        push_agents_if_probed(
            self.current_prefs.agents_probed,
            &self.host,
            &self.config_dir,
            &self.data_dir,
            tx,
        );
        let local = push_plugins_local(&self.plugins, false, tx).await;
        if let Ok(s) = self.take_snapshot().await {
            let _ = tx.send(s);
        }
        push_runtime_views(&self.admin, &self.host, tx).await;
        self.trigger_auto_resync(AutoResyncScope::all(), None, tx);
        local
    }

    pub(super) async fn cmd_preview_update(
        &self,
        id: String,
        host: PluginHost,
        tx: &UnboundedSender<Update>,
    ) {
        match self.plugins.preview_update(&id, host).await {
            Ok(dialog) => {
                let _ = tx.send(Update::Approval(dialog));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) fn cmd_preview_install(
        &self,
        request_id: u64,
        id: String,
        source: Option<String>,
        host: PluginHost,
        tx: &UnboundedSender<Update>,
    ) {
        let plugins = self.plugins.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            match plugins.preview_install(&id, source.as_deref(), host).await {
                Ok(dialog) => {
                    let _ = tx.send(Update::InstallPreviewReady { request_id, dialog });
                }
                Err(e) => {
                    let _ = tx.send(Update::InstallPreviewFailed {
                        request_id,
                        error: e.to_string(),
                    });
                }
            }
        });
    }

    pub(super) async fn cmd_confirm_apply(
        &self,
        dialog: ApprovalDialogModel,
        confirmed_sha256: String,
        enable_after_install: bool,
        tx: &UnboundedSender<Update>,
    ) {
        let is_first_install = dialog.from_version.is_none();
        let auto_enable = is_first_install.then_some(enable_after_install);
        match self
            .plugins
            .confirm_and_apply_with_enable(&dialog, &confirmed_sha256, auto_enable)
            .await
        {
            Ok(res) => {
                let (enabled_provider, activation_err) = if res.applied && is_first_install {
                    execute_post_install_activation(&self.plugins, &dialog, enable_after_install)
                        .await
                } else {
                    (false, None)
                };
                let _ = self.refresh_after_plugin_mutation(tx).await;
                if enabled_provider && activation_err.is_none() {
                    self.spawn_single_provider_refresh(dialog.plugin_id.clone(), true, tx);
                }
                let msg = format_confirm_apply_notice(ConfirmApplyNoticeArgs {
                    dialog: &dialog,
                    applied: res.applied,
                    rolled_back: res.rolled_back.as_deref(),
                    enable_after_install,
                    enabled_provider,
                    activation_err: activation_err.as_deref(),
                });
                let _ = tx.send(Update::Notice(msg));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_plugin_lifecycle(&self, cmd: Command, tx: &UnboundedSender<Update>) {
        match cmd {
            Command::Rollback { id, host } => match self.plugins.rollback(&id, host).await {
                Ok(ver) => {
                    let _ = tx.send(Update::Notice(format!("{id} 已回退至 v{ver}")));
                    self.refresh_after_plugin_mutation(tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            },
            Command::RemovePlugin { id, host } => {
                match self.plugins.remove_plugin(&id, host).await {
                    Ok(()) => {
                        let _ = tx.send(Update::Notice(format!("已卸载插件 {id}")));
                        self.refresh_after_plugin_mutation(tx).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
            Command::SetPluginEnabled { id, host, enabled } => {
                match self.plugins.set_enabled(&id, host, enabled).await {
                    Ok(()) => {
                        let verb = if enabled { "已启用" } else { "已停用" };
                        let _ = tx.send(Update::Notice(format!("{verb}插件 {id}")));
                        let local = self.refresh_after_plugin_mutation(tx).await;
                        if enabled
                            && local
                                .as_ref()
                                .is_some_and(|snap| is_installed_provider_plugin(snap, &id))
                        {
                            self.spawn_single_provider_refresh(id, false, tx);
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
            Command::SwitchExclusive { id, slot, host } => {
                match self.plugins.switch_exclusive(&id, &slot, host).await {
                    Ok(()) => {
                        let _ =
                            tx.send(Update::Notice(format!("已将 {id} 设为 {slot} 的当前插件")));
                        self.refresh_after_plugin_mutation(tx).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
            Command::SetPluginPinned { id, host, pinned } => {
                match self.plugins.set_pinned(&id, host, pinned).await {
                    Ok(()) => {
                        let verb = if pinned {
                            "已锁定版本"
                        } else {
                            "已取消版本锁定"
                        };
                        let _ = tx.send(Update::Notice(format!("{id} {verb}")));
                        push_plugins_local(&self.plugins, false, tx).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
            Command::ReloadPlugin { id, host } => {
                match self.plugins.reload_plugin(&id, host).await {
                    Ok(()) => {
                        let _ = tx.send(Update::Notice(format!("已热重载插件 {id}")));
                        self.refresh_after_plugin_mutation(tx).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
            Command::ConfirmPlugin {
                id,
                host,
                expected_sha256,
            } => match self
                .plugins
                .confirm_plugin(&id, host, &expected_sha256)
                .await
            {
                Ok(()) => {
                    let _ = tx.send(Update::Notice(format!("已确认信任插件 {id}")));
                    self.refresh_after_plugin_mutation(tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            },
            _ => {}
        }
    }

    pub(super) async fn cmd_load_plugin_sources(&self, tx: &UnboundedSender<Update>) {
        match self.plugins.sources().await {
            Ok(sources) => {
                let _ = tx.send(Update::PluginSources(sources));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_add_plugin_source(
        &self,
        id: String,
        repository: String,
        index_url: Option<String>,
        tx: &UnboundedSender<Update>,
    ) {
        match self
            .plugins
            .add_source(&id, &repository, index_url.as_deref())
            .await
        {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!("已添加插件订阅源 {id}")));
                if let Ok(sources) = self.plugins.sources().await {
                    let _ = tx.send(Update::PluginSources(sources));
                }
                spawn_catalog_sync(self.plugins.clone(), tx.clone(), true, false);
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_remove_plugin_source(&self, id: String, tx: &UnboundedSender<Update>) {
        match self.plugins.remove_source(&id).await {
            Ok(()) => {
                let _ = tx.send(Update::Notice(format!("已移除插件订阅源 {id}")));
                if let Ok(sources) = self.plugins.sources().await {
                    let _ = tx.send(Update::PluginSources(sources));
                }
                push_plugins_local(&self.plugins, false, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_preview_install_plugin_repo(
        &self,
        repository: String,
        tx: &UnboundedSender<Update>,
    ) {
        match self.plugins.preview_install_repo(&repository).await {
            Ok(dialog) => {
                let _ = tx.send(Update::Approval(dialog));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_batch_safe_update_plugins(&self, tx: &UnboundedSender<Update>) {
        match self.plugins.batch_update_unchanged().await {
            Ok(outcome) => {
                let applied = outcome.applied.len();
                let needs_review = outcome.needs_individual_review.len();
                let msg = match (applied, needs_review) {
                    (0, 0) => "当前没有可用的安全插件更新".to_string(),
                    (a, 0) => format!("已安全更新 {a} 个无权限变更插件"),
                    (0, r) => format!("有 {r} 个插件涉及权限或架构变更，请逐项确认"),
                    (a, r) => {
                        format!("已安全更新 {a} 个插件；另有 {r} 个涉及权限变更，请逐项确认")
                    }
                };
                if let Some(first_review) = outcome.needs_individual_review.into_iter().next() {
                    let _ = tx.send(Update::Approval(first_review));
                }
                let _ = tx.send(Update::Notice(msg));
                self.refresh_after_plugin_mutation(tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_plugin_action(
        &self,
        request: Box<PluginDrawerRequest>,
        reply: tokio::sync::oneshot::Sender<Result<PluginDrawerResponse, String>>,
        tx: &UnboundedSender<Update>,
    ) {
        let out = match *request {
            PluginDrawerRequest::ListSources => self
                .plugins
                .sources()
                .await
                .map(PluginDrawerResponse::Sources)
                .map_err(|e| e.to_string()),
            PluginDrawerRequest::AddSource {
                id,
                repository,
                index_url,
            } => match self
                .plugins
                .add_source(&id, &repository, index_url.as_deref())
                .await
            {
                Ok(_) => {
                    let _ = tx.send(Update::Notice(format!("已添加插件订阅源 {id}")));
                    spawn_catalog_sync(self.plugins.clone(), tx.clone(), true, false);
                    self.plugins
                        .sources()
                        .await
                        .map(PluginDrawerResponse::Sources)
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            },
            PluginDrawerRequest::RemoveSource { id } => match self.plugins.remove_source(&id).await
            {
                Ok(()) => {
                    let _ = tx.send(Update::Notice(format!("已移除插件订阅源 {id}")));
                    push_plugins_local(&self.plugins, false, tx).await;
                    self.plugins
                        .sources()
                        .await
                        .map(PluginDrawerResponse::Sources)
                        .map_err(|e| e.to_string())
                }
                Err(e) => Err(e.to_string()),
            },
            PluginDrawerRequest::PreviewInstallRepo { repository } => {
                match self.plugins.preview_install_repo(&repository).await {
                    Ok(dialog) => {
                        let _ = tx.send(Update::Approval(dialog));
                        Ok(PluginDrawerResponse::PreviewReady)
                    }
                    Err(e) => Err(e.to_string()),
                }
            }
            PluginDrawerRequest::LoadDetail { id, host, module } => self
                .plugins
                .load_plugin_detail(&id, host, &module)
                .await
                .map(PluginDrawerResponse::Detail)
                .map_err(|e| e.to_string()),
            PluginDrawerRequest::SaveDetail {
                id,
                host,
                module,
                granted_hosts,
                settings,
            } => match self
                .plugins
                .save_plugin_detail(&id, host, &module, granted_hosts.as_deref(), &settings)
                .await
            {
                Ok(detail) => {
                    let _ = tx.send(Update::Notice(format!("已保存 {id} 权限与设置")));
                    if let Ok(s) = self.take_snapshot().await {
                        let _ = tx.send(s);
                    }
                    push_runtime_views(&self.admin, &self.host, tx).await;
                    Ok(PluginDrawerResponse::Detail(detail))
                }
                Err(e) => Err(e.to_string()),
            },
        };
        let _ = reply.send(out);
    }

    pub(super) async fn cmd_probe_peer(&self, id: String, tx: &UnboundedSender<Update>) {
        match self.admin.probe_peer(&id).await {
            Ok(info) => {
                let health_label = match info.health {
                    zenpie_api::PeerHealth::Online => "连接正常",
                    zenpie_api::PeerHealth::Degraded => "连接降级",
                    zenpie_api::PeerHealth::Unreachable => "连接失败",
                    _ => "状态未知",
                };
                let _ = tx.send(Update::Notice(format!("节点 {} {health_label}", info.name)));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_pair_remote_uri(
        &mut self,
        raw_uri: String,
        tx: &UnboundedSender<Update>,
    ) {
        let parsed = match crate::federation::uri::parse_pairing_uri(&raw_uri) {
            Ok(p) => p,
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
                return;
            }
        };

        let mut zone = parsed.zone;
        let mut inference_url = parsed.inference_url.clone();
        let mut api_key = parsed.api_key.clone();

        // 若配对串含管理密钥：先直连 /api/v1/status 校验连通并写入本机 NodeStore（ADR-0005 钥匙串隔离），
        // 若未附带推理调用密钥，自动签发一把本机转发专用调用密钥，随后接入本机远程节点列表。
        if let Some(ref adm_key) = parsed.admin_key {
            let remote_client =
                match crate::client::AdminClient::new(parsed.admin_url.clone(), adm_key.clone()) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("初始化远程管理客户端失败：{e}")));
                        return;
                    }
                };
            match tokio::time::timeout(Duration::from_secs(6), remote_client.status()).await {
                Ok(Ok(status)) => {
                    if status.zone != NetworkZone::Local {
                        zone = status.zone;
                    }
                    let reachable = crate::federation::uri::resolve_reachable_inference_url(
                        &parsed.admin_url,
                        &status.inference_addr,
                    );
                    if !reachable.is_empty() {
                        inference_url = reachable;
                    }
                }
                Ok(Err(e)) => {
                    let _ = tx.send(Update::Error(format!(
                        "连接远程节点 {} 失败：{e}",
                        parsed.name
                    )));
                    return;
                }
                Err(_) => {
                    let _ = tx.send(Update::Error(
                        "连接远程节点超时（6 秒），请检查服务器地址、端口（默认 3626）与防火墙"
                            .into(),
                    ));
                    return;
                }
            }

            let record = crate::federation::DesktopNodeRecord {
                id: parsed.id.clone(),
                name: parsed.name.clone(),
                zone,
                env: None,
                inference_url: inference_url.clone(),
                admin_url: Some(parsed.admin_url.clone()),
                admin_key: Some(adm_key.clone()),
            };
            let data_dir = self.data_dir.clone();
            match tokio::task::spawn_blocking(move || {
                crate::federation::DesktopNodeStore::in_data_dir(data_dir).upsert(record)
            })
            .await
            {
                Ok(Ok(updated_nodes)) => {
                    self.managed_nodes = updated_nodes;
                }
                Ok(Err(e)) => {
                    let _ = tx.send(Update::Error(format!("保存远程节点管理密钥失败：{e}")));
                    return;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(format!("保存远程节点管理密钥失败：{e}")));
                    return;
                }
            }

            if api_key.is_none()
                && let Ok(issued) = remote_client
                    .add_api_key(&NewKeyRequest {
                        label: "desktop-local-forwarding".into(),
                        agent: None,
                        models: Vec::new(),
                        allowed_zones: Vec::new(),
                        allowed_envs: Vec::new(),
                        profile: None,
                    })
                    .await
            {
                api_key = Some(issued.secret);
            }
        }

        let existing_peers = self.admin.peers().await.unwrap_or_default();
        let peer_exists = existing_peers.iter().any(|p| p.id == parsed.id);
        let allow_http = parsed.allow_insecure_http || inference_url.starts_with("http://");

        let save_res = if peer_exists {
            self.admin
                .update_peer(
                    &parsed.id,
                    &UpdatePeerRequest {
                        name: Some(parsed.name.clone()),
                        zone: Some(zone),
                        env: None,
                        inference_url: Some(inference_url),
                        admin_url: Some(parsed.admin_url.clone()),
                        api_key,
                        proxy: None,
                        enabled: Some(true),
                        allow_insecure_http: Some(allow_http),
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        } else if let Some(secret) = api_key {
            self.admin
                .add_peer(&AddPeerRequest {
                    id: parsed.id.clone(),
                    name: parsed.name.clone(),
                    zone: Some(zone),
                    env: None,
                    inference_url,
                    admin_url: Some(parsed.admin_url.clone()),
                    api_key: secret,
                    proxy: None,
                    extra_roots: Vec::new(),
                    allow_insecure_http: allow_http,
                    enabled: true,
                })
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        } else {
            Err("配对串未提供推理或管理密钥，请在「远程节点」表单补全访问密钥".into())
        };

        match save_res {
            Ok(()) => {
                let _ = self.admin.probe_peer(&parsed.id).await;
                let _ = tx.send(Update::Notice(format!(
                    "已配对远程节点 {}（{}）",
                    parsed.name, parsed.id
                )));
                if let Ok(s) = self.take_snapshot().await {
                    let _ = tx.send(s);
                }
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("配对远程节点失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_add_peer(&self, req: AddPeerRequest, tx: &UnboundedSender<Update>) {
        match self.admin.add_peer(&req).await {
            Ok(info) => {
                let _ = tx.send(Update::Notice(format!(
                    "已添加远程节点 {}（{}）",
                    info.name, info.id
                )));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_update_peer(
        &self,
        id: String,
        req: UpdatePeerRequest,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.update_peer(&id, &req).await {
            Ok(info) => {
                let _ = tx.send(Update::Notice(format!(
                    "已更新远程节点 {}（{}）",
                    info.name, info.id
                )));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_remove_peer(&mut self, id: String, tx: &UnboundedSender<Update>) {
        match self.admin.remove_peer(&id).await {
            Ok(_) => {
                let data_dir = self.data_dir.clone();
                let remove_id = id.clone();
                if let Ok(Ok(updated)) = tokio::task::spawn_blocking(move || {
                    crate::federation::DesktopNodeStore::in_data_dir(data_dir).remove(&remove_id)
                })
                .await
                {
                    self.managed_nodes = updated;
                } else {
                    self.managed_nodes.retain(|n| n.id != id);
                }
                self.remote_skills_cache.lock().await.remove(&id);
                if let Ok(s) = self.take_snapshot().await {
                    let _ = tx.send(s);
                }
                let _ = tx.send(Update::Notice(format!("已移除远程节点 {id}")));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_restart_daemon(
        &mut self,
        tx: &UnboundedSender<Update>,
    ) -> CommandOutcome {
        let _ = tx.send(Update::Notice("正在等待当前请求结束并重启网关…".into()));
        if let Some(c) = self.ctl.take() {
            let _ = c.stop().await;
        } else {
            let _ = self.admin.shutdown().await;
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        match DaemonCtl::start(&DaemonOptions::new(self.daemon_path.clone())).await {
            Ok(new_ctl) => {
                self.inference_url = new_ctl.inference_url().to_string();
                self.admin = new_ctl.admin().clone();
                self.ctl = Some(new_ctl);
                self.matrix = Matrix::new(self.admin.clone(), Some(self.host.clone()));
                self.plugins = PluginCenter::new(
                    self.admin.clone(),
                    Some(self.host.clone()),
                    self.data_dir.clone(),
                    self.cache_dir.clone(),
                );
                let _ = tx.send(Update::SseConnected(false));
                if let Ok(s) = self.take_snapshot().await {
                    let _ = tx.send(s);
                }
                let _ = push_plugins_local(&self.plugins, false, tx).await;
                push_runtime_views(&self.admin, &self.host, tx).await;
                let _ = tx.send(Update::Notice("本机网关已重启".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::SseConnected(false));
                let _ = tx.send(Update::Error(format!("重启本机网关失败：{e}")));
            }
        }
        CommandOutcome::ResetStream
    }

    pub(super) async fn cmd_shutdown_daemon(
        &mut self,
        tx: &UnboundedSender<Update>,
    ) -> CommandOutcome {
        let res = if let Some(c) = self.ctl.take() {
            c.stop().await.map_err(|e| e.to_string())
        } else {
            self.admin
                .shutdown()
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        match res {
            Ok(()) => {
                let _ = tx.send(Update::SseConnected(false));
                let _ = tx.send(Update::Notice("本机网关已停止".into()));
                CommandOutcome::ResetStream
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("停止本机网关失败：{e}")));
                CommandOutcome::Continue
            }
        }
    }
}
