use std::collections::BTreeSet;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::Preview;
use zenpie_api::{PipelineConfig, ProtocolConfig, RefreshProviderModelsRequest};
use zenpie_x::autostart;
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use super::agent_autosync::{
    AutoResyncScope, spawn_auto_resync_local_agents, sync_zed_credentials_for_preview,
};
use super::types::{OtaBgEvent, Update};
use super::views::{
    live_agent_rows, manual_ota_check_feedback, ota_snapshot, push_agents_if_probed,
    push_runtime_views,
};
use super::worker::{CommandOutcome, SessionState};
use crate::agent_sync::AgentSyncPolicy;
use crate::updater::UpdatePreferences;

impl SessionState {
    pub(super) async fn cmd_set_pool_strategy(
        &self,
        plugin: String,
        pool: String,
        strategy: String,
        tx: &UnboundedSender<Update>,
    ) {
        match self
            .admin
            .set_pool_strategy(&plugin, &pool, &strategy)
            .await
        {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!(
                    "{plugin}/{pool} 策略已切为 {strategy}"
                )));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_remove_pool_key(
        &self,
        plugin: String,
        pool: String,
        key_id: u64,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.remove_pool_key(&plugin, &pool, key_id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!(
                    "已从 {plugin}/{pool} 移除密钥 {key_id}"
                )));
                push_runtime_views(&self.admin, &self.host, tx).await;
                if let Ok(quotas) = self.admin.provider_quotas_configured().await {
                    let _ = tx.send(Update::ProviderQuotas(quotas));
                }
                self.trigger_auto_resync(AutoResyncScope::models(), None, tx);
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) fn cmd_refresh_provider_models(
        &self,
        plugin_id: Option<String>,
        provider_id: Option<String>,
        sync_routes: bool,
        tx: &UnboundedSender<Update>,
    ) {
        let _ = tx.send(Update::ProviderModelsRefreshing(true));
        let m_admin = self.admin.clone();
        let m_host = self.host.clone();
        let m_autosync = self.make_auto_resync_ctx(tx);
        let m_tx = tx.clone();
        tokio::spawn(async move {
            let req = RefreshProviderModelsRequest {
                plugin_id,
                provider_id,
                sync_routes,
            };
            match m_admin.refresh_provider_models(&req).await {
                Ok(resp) => {
                    let total: usize = resp.providers.iter().map(|p| p.models.len()).sum();
                    let added_routes = resp.routes_added.len();
                    let msg = if added_routes > 0 {
                        format!("模型目录已刷新（共 {total} 个模型，新增 {added_routes} 条路由）")
                    } else {
                        format!("模型目录已刷新（共 {total} 个模型）")
                    };
                    let _ = m_tx.send(Update::ProviderModels(resp));
                    push_runtime_views(&m_admin, &m_host, &m_tx).await;
                    let _ = m_tx.send(Update::Notice(msg));
                    let _ = m_tx.send(Update::ProviderModelsRefreshing(false));
                    if let Some(ctx) = m_autosync {
                        spawn_auto_resync_local_agents(ctx, AutoResyncScope::models(), None);
                    }
                    return;
                }
                Err(e) => {
                    let _ = m_tx.send(Update::Error(format!("刷新上游模型目录失败：{e}")));
                }
            }
            let _ = m_tx.send(Update::ProviderModelsRefreshing(false));
        });
    }

    pub(super) fn cmd_test_mcp_server(&self, id: String, tx: &UnboundedSender<Update>) {
        let t_admin = self.admin.clone();
        let t_tx = tx.clone();
        tokio::spawn(async move {
            match t_admin.test_mcp_server(&id).await {
                Ok(res) => {
                    let msg = if res.ok {
                        match res.tool_count {
                            Some(n) => format!(
                                "MCP 服务「{id}」连接正常（{n} 个工具，{}ms）",
                                res.latency_ms
                            ),
                            None => format!("MCP 服务「{id}」连接正常（{}ms）", res.latency_ms),
                        }
                    } else {
                        format!(
                            "MCP 服务「{id}」连接失败：{}",
                            res.message.as_deref().unwrap_or("未知错误")
                        )
                    };
                    let _ = t_tx.send(Update::McpServerTested(res));
                    let _ = t_tx.send(Update::Notice(msg));
                }
                Err(e) => {
                    let _ = t_tx.send(Update::Error(format!("测试 MCP 服务「{id}」失败：{e}")));
                }
            }
        });
    }

    pub(super) async fn cmd_delete_mcp_server(&self, id: String, tx: &UnboundedSender<Update>) {
        match self.admin.delete_mcp_server(&id).await {
            Ok(_) => {
                if let Ok(update) = self.take_snapshot().await {
                    let _ = tx.send(update);
                }
                push_runtime_views(&self.admin, &self.host, tx).await;
                self.trigger_auto_resync(AutoResyncScope::mcp(), None, tx);
                let _ = tx.send(Update::Notice(format!(
                    "已移除 MCP 服务「{id}」并清理关联密钥"
                )));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_save_pipeline(
        &self,
        cfg: PipelineConfig,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_pipeline(&cfg).await {
            Ok(status) => {
                let _ = tx.send(Update::Pipeline(status));
                let _ = tx.send(Update::Notice("请求管线配置已更新".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_save_protocol(
        &self,
        cfg: ProtocolConfig,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_protocol(&cfg).await {
            Ok(status) => {
                let _ = tx.send(Update::Protocol(status));
                let _ = tx.send(Update::Notice("协议转换配置已更新".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_flush_observer(&self, id: String, tx: &UnboundedSender<Update>) {
        match self.admin.flush_observer(&id).await {
            Ok(res) => {
                let msg = if res.flushed {
                    format!(
                        "日志导出 {id} 已同步（累计送达 {} 条）",
                        res.delivered_events
                    )
                } else {
                    format!("日志导出 {id} 同步失败：{}", res.error.unwrap_or_default())
                };
                let _ = tx.send(Update::Notice(msg));
                if let Ok(p) = self.admin.pipeline().await {
                    let _ = tx.send(Update::Pipeline(p));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_save_global_rules(
        &self,
        content: String,
        tx: &UnboundedSender<Update>,
    ) {
        match crate::agent_sync::save_global_rules(&self.config_dir, &content) {
            Ok(snap) => {
                let _ = tx.send(Update::GlobalRules(snap));
                push_agents_if_probed(
                    self.current_prefs.agents_probed,
                    &self.host,
                    &self.config_dir,
                    &self.data_dir,
                    tx,
                );
                if let Ok(st) = self.admin.sync_status().await {
                    let _ = tx.send(Update::Sync(st));
                }
                self.trigger_auto_resync(AutoResyncScope::rules(), None, tx);
                let _ = tx.send(Update::Notice("已保存全局规则（AGENTS.md）".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    pub(super) async fn cmd_save_agent_sync_policy(
        &self,
        plugin_id: String,
        policy: AgentSyncPolicy,
        tx: &UnboundedSender<Update>,
    ) {
        self.invalidate_auto_sync();
        let _guard = self.agent_autosync_lock.lock().await;
        self.invalidate_auto_sync();
        match crate::agent_sync::save_agent_sync_policy(&self.config_dir, &plugin_id, policy) {
            Ok(_) => {
                push_agents_if_probed(
                    self.current_prefs.agents_probed,
                    &self.host,
                    &self.config_dir,
                    &self.data_dir,
                    tx,
                );
                self.trigger_auto_resync(AutoResyncScope::all(), Some(plugin_id.clone()), tx);
                let _ = tx.send(Update::Notice(format!(
                    "已保存 {plugin_id} 接管模式与同步维度"
                )));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    pub(super) async fn cmd_plan_agent_sync(
        &self,
        plugin_id: String,
        policy: AgentSyncPolicy,
        tx: &UnboundedSender<Update>,
    ) {
        let _ =
            crate::agent_sync::save_agent_sync_policy(&self.config_dir, &plugin_id, policy.clone());
        match crate::agent_sync::plan_agent_sync_with_policy_outcome(
            &self.admin,
            &self.host,
            &self.config_dir,
            &self.data_dir,
            &self.inference_url,
            &plugin_id,
            &policy,
        )
        .await
        {
            Ok(preview) => {
                let _ = tx.send(Update::AgentPreview { plugin_id, preview });
            }
            Err(crate::agent_sync::PlanSyncError::Drift { path, message }) => {
                let _ = tx.send(Update::AgentSyncDrift {
                    plugin_id,
                    path,
                    message,
                });
            }
            Err(crate::agent_sync::PlanSyncError::Other(e)) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    pub(super) async fn cmd_plan_agent_sync_with_drift(
        &self,
        plugin_id: String,
        policy: AgentSyncPolicy,
        skip_paths: BTreeSet<String>,
        overwrite_paths: BTreeSet<String>,
        tx: &UnboundedSender<Update>,
    ) {
        let drift_policy = zenpie_agent::DriftPolicy {
            skip_paths,
            overwrite_paths,
        };
        match crate::agent_sync::plan_agent_sync_with_policy_and_drift_outcome(
            &self.admin,
            &self.host,
            &self.config_dir,
            &self.data_dir,
            &self.inference_url,
            &plugin_id,
            &policy,
            &drift_policy,
        )
        .await
        {
            Ok(preview) => {
                let _ = tx.send(Update::AgentPreview { plugin_id, preview });
            }
            Err(crate::agent_sync::PlanSyncError::Drift { path, message }) => {
                let _ = tx.send(Update::AgentSyncDrift {
                    plugin_id,
                    path,
                    message,
                });
            }
            Err(crate::agent_sync::PlanSyncError::Other(e)) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    pub(super) async fn cmd_plan_agent_unsync(
        &self,
        plugin_id: String,
        tx: &UnboundedSender<Update>,
    ) {
        match crate::agent_sync::plan_agent_unsync(&self.host, &plugin_id, None, None).await {
            Ok(preview) => {
                let _ = tx.send(Update::AgentPreview { plugin_id, preview });
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    pub(super) async fn cmd_apply_agent_sync(
        &self,
        plugin_id: String,
        preview: Preview,
        tx: &UnboundedSender<Update>,
    ) {
        let digest = preview.digest.clone();
        match self.host.apply(&preview, &digest) {
            Ok(snap_id) => {
                let mut notice = format!("已写入 {plugin_id} 配置");
                if let Some(res) = sync_zed_credentials_for_preview(
                    &self.admin,
                    &self.data_dir,
                    &plugin_id,
                    &preview,
                    &self.inference_url,
                    true,
                    tx,
                )
                .await
                {
                    notice = match res {
                        Ok(crate::agent_sync::ZedCredentialSync::Write { .. }) => format!(
                            "已写入 {plugin_id} 配置，并已同步 Zed 系统钥匙串密钥（重启 Zed 即可看到全部 ZenPie 模型）"
                        ),
                        Ok(crate::agent_sync::ZedCredentialSync::Delete { .. }) => {
                            format!("{plugin_id} 已解除接管并清理 Zed 系统钥匙串密钥")
                        }
                        Err(err) => {
                            format!("已写入 {plugin_id} 配置，但同步 Zed 钥匙串密钥失败：{err}")
                        }
                    };
                }
                let _ = tx.send(Update::AgentSynced {
                    plugin_id: plugin_id.clone(),
                    snapshot: snap_id,
                });
                let _ = tx.send(Update::Agents(live_agent_rows(
                    &self.host,
                    &self.config_dir,
                    &self.data_dir,
                )));
                let _ = tx.send(Update::Notice(notice));
            }
            Err(zenpie_agent::HostError::Sync(zenpie_agent::SyncError::Drift(path))) => {
                let message = format!("{path} 已被手动修改，已暂停自动覆盖");
                let _ = tx.send(Update::AgentSyncDrift {
                    plugin_id,
                    path,
                    message,
                });
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_rollback_agent_sync(
        &self,
        plugin_id: String,
        snap_id: String,
        tx: &UnboundedSender<Update>,
    ) {
        self.invalidate_auto_sync();
        let _guard = self.agent_autosync_lock.lock().await;
        self.invalidate_auto_sync();
        match self.host.rollback(&snap_id) {
            Ok(()) => {
                let _ = tx.send(Update::Agents(live_agent_rows(
                    &self.host,
                    &self.config_dir,
                    &self.data_dir,
                )));
                let _ = tx.send(Update::Notice(format!(
                    "已将 {plugin_id} 还原至快照 {snap_id}"
                )));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) fn cmd_set_autostart(&self, enabled: bool, tx: &UnboundedSender<Update>) {
        let res = if enabled {
            autostart::enable(&self.autostart_cfg).map(|_| ())
        } else {
            autostart::disable(&self.autostart_cfg)
        };
        match res {
            Ok(()) => {
                let _ = tx.send(Update::Autostart(enabled));
                let _ = tx.send(Update::Notice(if enabled {
                    "已开启登录自启".into()
                } else {
                    "已关闭登录自启".into()
                }));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) fn cmd_set_update_prefs(
        &mut self,
        prefs: UpdatePreferences,
        tx: &UnboundedSender<Update>,
    ) {
        if let Some(u) = &mut self.updater {
            match u.set_prefs(prefs) {
                Ok(()) => {
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    let _ = tx.send(Update::Notice("更新偏好已保存".into()));
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
    }

    pub(super) fn cmd_set_update_channel(
        &mut self,
        channel: zenpie_x::ota::UpdateChannel,
        tx: &UnboundedSender<Update>,
    ) {
        if let Some(u) = &mut self.updater {
            match u.set_channel(channel) {
                Ok(()) => {
                    self.manual_check_in_flight = false;
                    self.pending_manual_download = false;
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    let _ = tx.send(Update::Notice("已切换发布通道".into()));
                }
                Err(e) => {
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
    }

    pub(super) fn cmd_ota_check(&mut self, tx: &UnboundedSender<Update>) {
        if let Some(u) = &mut self.updater {
            match u.begin_background_check() {
                Ok(Some((bg_client, bg_cfg, bg_cache))) => {
                    self.manual_check_in_flight = true;
                    let check_gen = u.channel_generation();
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    let bg_ota_tx = self.ota_bg_tx.clone();
                    tokio::spawn(async move {
                        let result = zenpie_x::ota::check_latest_cached(
                            &bg_client, &bg_cfg, &bg_cache, true,
                        )
                        .await;
                        let _ = bg_ota_tx.send(OtaBgEvent::Checked {
                            manual: true,
                            generation: check_gen,
                            result,
                        });
                    });
                }
                Ok(None) => {
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    if matches!(u.state(), UpdateState::Checking) {
                        self.manual_check_in_flight = true;
                    } else if let Some(feedback) = manual_ota_check_feedback(u.state(), false) {
                        let _ = tx.send(feedback);
                    }
                }
                Err(e) => {
                    let _ = tx.send(Update::Ota(ota_snapshot(u)));
                    let _ = tx.send(Update::Error(format!("检查更新失败：{e}")));
                }
            }
        } else {
            let _ = tx.send(Update::Error("更新器未初始化，无法检查更新".into()));
        }
    }

    pub(super) fn cmd_ota_download(&mut self, offer: ReleaseOffer, tx: &UnboundedSender<Update>) {
        if let Some(u) = &mut self.updater {
            if matches!(u.state(), UpdateState::Downloading { .. }) {
                self.pending_manual_download = true;
                let _ = tx.send(Update::Ota(ota_snapshot(u)));
            } else if let UpdateState::Ready(prep) = u.state() {
                let ready_ver = prep.version.clone();
                let _ = tx.send(Update::Ota(ota_snapshot(u)));
                let _ = tx.send(Update::Notice(format!(
                    "更新包 v{ready_ver} 已校验就绪，点击「重启并应用更新」"
                )));
            } else if offer.is_prerelease && !u.prefs().channel.allows_prereleases() {
                let _ = tx.send(Update::Ota(ota_snapshot(u)));
                let _ = tx.send(Update::Error(
                    "当前为稳定版通道，已阻止下载预发布版本".into(),
                ));
            } else {
                let version = offer.version.clone();
                let dl_gen = u.channel_generation();
                match u.begin_background_download(version.clone()) {
                    Ok((dl_client, dl_cfg, dl_data, dl_target)) => {
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        let bg_ota_tx = self.ota_bg_tx.clone();
                        tokio::spawn(async move {
                            let result = zenpie_x::ota::download_and_stage(
                                &dl_client, &dl_cfg, &offer, &dl_data, &dl_target,
                            )
                            .await;
                            let _ = bg_ota_tx.send(OtaBgEvent::Staged {
                                manual: true,
                                generation: dl_gen,
                                version,
                                result,
                            });
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Ota(ota_snapshot(u)));
                        let _ = tx.send(Update::Error(format!("无法开始下载更新：{e}")));
                    }
                }
            }
        } else {
            let _ = tx.send(Update::Error("更新器未初始化，无法下载更新".into()));
        }
    }

    pub(super) async fn cmd_ota_restart_and_apply(
        &mut self,
        tx: &UnboundedSender<Update>,
    ) -> CommandOutcome {
        if let Some(u) = &mut self.updater {
            if !u.is_ready() {
                let _ = tx.send(Update::Error("尚未下载就绪，无法重启更新".into()));
                return CommandOutcome::Continue;
            }
            match u.restart_to_apply(self.ctl.take()).await {
                Ok(armed) => {
                    armed.keep_until_exit();
                    self.restarting_for_update = true;
                    let _ = tx.send(Update::QuitApp);
                    return CommandOutcome::Break;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            }
        }
        CommandOutcome::Continue
    }
}
