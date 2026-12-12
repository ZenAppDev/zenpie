//! `DesktopStore` 密钥池、模型策略、MCP/Skills Hub、二次确认危险动作与系统抽屉命令桥接。

use std::time::Duration;

use gpui_kit::{AsyncApp, Context};
use zenpie_api::{
    AddPeerRequest, ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, NewKeyRequest,
    PipelineConfig, ProtocolConfig, RouterConfigDto, SearchConfigDto, SyncConfigDto,
    SyncResolutionChoice, UpdatePeerRequest, ZoneProfile,
};
use zenpie_x::ota::ReleaseOffer;

use super::{DangerAction, DangerClickOutcome, DesktopStore, StoreEvent};
use crate::plugins::PluginHost;
use crate::prefs::DesktopPrefs;
use crate::session::Command;
use crate::ui::components::StatusTone;
use crate::updater::UpdatePreferences;

/// 危险按钮第一次点击后保持待确认的时长，与模型页「移除供应商」一致。
const DANGER_ARM_TIMEOUT_MS: u64 = 4_000;
/// 连通性测试等结果的上限，超时后按钮恢复可点。
const PROBE_TIMEOUT_MS: u64 = 10_000;

impl DesktopStore {
    // ---------------------------------------------------------------- 密钥池、模型与策略操作

    /// 切换密钥池路由策略（如 `"failover"` / `"round_robin"`）。
    pub fn set_pool_strategy(
        &mut self,
        plugin: &str,
        pool: &str,
        strategy: &str,
        cx: &mut Context<Self>,
    ) {
        if self.model.set_pool_strategy(plugin, pool, strategy) {
            if !self.model.is_demo() {
                self.send_command(Command::SetPoolStrategy {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    strategy: strategy.to_string(),
                });
            }
            cx.notify();
        }
    }

    /// 演示模式按需切换 Anthropic 主密钥 429 限流模拟（不污染默认启动态）。
    pub fn toggle_demo_429_simulation(&mut self, cx: &mut Context<Self>) {
        if self.model.toggle_demo_429_simulation() {
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
    }

    /// 按需刷新所有支持配额查询的供应商余额与滚动窗口。
    pub fn refresh_provider_quotas(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model.refresh_quotas_demo();
        } else {
            self.model.provider_quotas_loading = true;
            self.send_command(Command::RefreshProviderQuotas);
        }
        cx.notify();
    }

    /// 手动刷新供应商模型目录。
    pub fn refresh_provider_models(
        &mut self,
        plugin_id: Option<String>,
        provider_id: Option<String>,
        sync_routes: bool,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            self.model.refresh_models_demo();
        } else {
            self.model.provider_models_refreshing = true;
            self.send_command(Command::RefreshProviderModels {
                plugin_id,
                provider_id,
                sync_routes,
            });
        }
        cx.notify();
    }

    /// 启停指定供应商下的单个模型。
    pub fn set_provider_model_enabled(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(req) =
            self.model
                .set_provider_model_enabled(plugin_id, provider_id, model_id, enabled)
        {
            if !self.model.is_demo() {
                self.send_command(Command::UpdateProviderModelsSelection(req));
            }
            cx.notify();
        }
    }

    /// 保存全局及按 Agent 模型策略。
    pub fn save_model_policy(&mut self, policy: ModelPolicyDto, cx: &mut Context<Self>) {
        self.model.save_model_policy(policy.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveModelPolicy(policy));
        }
        cx.notify();
    }

    /// 保存协议转换配置。
    pub fn save_protocol(&mut self, config: ProtocolConfig, cx: &mut Context<Self>) {
        self.model.save_protocol(config.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveProtocol(config));
        }
        cx.notify();
    }

    /// 保存内置路由器配置。
    pub fn save_router_config(&mut self, config: RouterConfigDto, cx: &mut Context<Self>) {
        self.model.save_router_config(config.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveRouterConfig(config));
        }
        cx.notify();
    }

    /// 保存中间件管线配置。
    pub fn save_pipeline(&mut self, config: PipelineConfig, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SavePipeline(config));
        }
        self.model
            .show_toast("已保存中间件管线配置", StatusTone::Neutral);
        cx.notify();
    }

    // ---------------------------------------------------------------- MCP / Skills Hub 操作

    /// 启停内置 MCP Hub。
    pub fn set_mcp_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.model.set_mcp_enabled(enabled);
        if !self.model.is_demo() {
            self.send_command(Command::SetMcpEnabled(enabled));
        }
        cx.notify();
    }

    /// 启停内置 Skills Hub。
    pub fn set_skills_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.model.set_skills_enabled(enabled);
        if !self.model.is_demo() {
            self.send_command(Command::SetSkillsEnabled(enabled));
        }
        cx.notify();
    }

    /// 测试远程 MCP 服务连通性。
    pub fn test_mcp_server(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model.test_mcp_server_demo(id);
        } else {
            self.send_command(Command::TestMcpServer { id: id.to_string() });
            self.begin_probe(format!("mcp:{id}"), cx);
        }
        cx.notify();
    }

    /// 保存网关联网搜索源配置。
    pub fn save_search_config(&mut self, search: SearchConfigDto, cx: &mut Context<Self>) {
        self.model.save_search_config(search.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveMcpSearch(search));
        }
        cx.notify();
    }

    /// 更新全局推理期联网搜索策略（`Auto / NativeOnly / Emulate / Off`）。
    pub fn set_web_search_mode_flow(
        &mut self,
        mode: zenpie_api::WebSearchMode,
        cx: &mut Context<Self>,
    ) {
        self.model.web_search_policy.mode = mode;
        if let Some(status) = self.model.gateway_status.as_mut() {
            status.web_search_mode = mode;
        }
        let policy = self.model.web_search_policy.clone();
        if !self.model.is_demo() {
            self.send_command(Command::SaveWebSearchPolicy(policy));
        }
        self.emit_toast(
            format!(
                "联网搜索策略已设为「{}」",
                crate::ui::state::DesktopModel::web_search_mode_label(mode)
            ),
            StatusTone::Neutral,
            cx,
        );
        cx.notify();
    }

    /// 记下一次已发出的连通性测试，按钮显示“测试中…”；结果一直不回来时 10 秒后放开。
    pub(in crate::ui) fn begin_probe(&mut self, key: String, cx: &mut Context<Self>) {
        self.model.probing.insert(key.clone());
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(PROBE_TIMEOUT_MS))
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.model.probing.remove(&key) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- 二次确认不可逆危险动作

    /// 处理不可逆危险按钮点击：首次武装二次确认，再次点击同一动作立即执行。
    pub fn trigger_danger_action(
        &mut self,
        action: DangerAction,
        cx: &mut Context<Self>,
    ) -> DangerClickOutcome {
        let outcome = self.model.trigger_danger_action(action);
        match outcome {
            DangerClickOutcome::Confirmed(ref confirmed) => {
                self.execute_confirmed_danger(confirmed)
            }
            // 第一次点击只武装 4 秒，过后自动解除，避免很久之后的误点直接执行。
            DangerClickOutcome::Armed(ref armed) => {
                let armed = armed.clone();
                cx.spawn(async move |this, cx: &mut AsyncApp| {
                    cx.background_executor()
                        .timer(Duration::from_millis(DANGER_ARM_TIMEOUT_MS))
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        if s.model.is_danger_armed(&armed) {
                            s.model.clear_danger_confirm();
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        cx.notify();
        outcome
    }

    fn execute_confirmed_danger(&mut self, action: &DangerAction) {
        match action {
            DangerAction::RemovePoolKey {
                plugin,
                pool,
                key_id,
            } => {
                self.model.remove_pool_key(plugin, pool, *key_id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemovePoolKey {
                        plugin: plugin.clone(),
                        pool: pool.clone(),
                        key_id: *key_id,
                    });
                }
            }
            DangerAction::DeleteMcpServer { id } => {
                self.model.delete_mcp_server(id);
                if !self.model.is_demo() {
                    self.send_command(Command::DeleteMcpServer { id: id.clone() });
                }
            }
            DangerAction::DeleteRemoteNodeSkill { node_id, skill_id } => {
                if !self.model.is_demo() {
                    self.send_command(Command::DeleteRemoteNodeSkill {
                        node_id: node_id.clone(),
                        skill_id: skill_id.clone(),
                    });
                } else {
                    let full_id = crate::matrix::remote_skill_matrix_id(node_id, skill_id);
                    self.model
                        .matrix_rows
                        .retain(|r| r.assignment.id != full_id);
                    self.model
                        .capabilities_selected_ids
                        .retain(|s| s != &full_id);
                    self.model.capabilities_drawer_open = false;
                    self.model.show_toast(
                        format!("已从远程节点 {node_id} 移除技能 {skill_id}"),
                        StatusTone::Neutral,
                    );
                }
            }
            DangerAction::RemovePlugin { id, host } => {
                self.model
                    .local_plugins
                    .installed
                    .retain(|p| !(p.id == *id && p.host == *host));
                if !self.model.is_demo() {
                    self.send_command(Command::RemovePlugin {
                        id: id.clone(),
                        host: *host,
                    });
                }
                self.model
                    .show_toast(format!("已卸载插件 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemovePeer { id } => {
                self.model.peers.retain(|p| p.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemovePeer { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已移除节点 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemoveApiKey { id } => {
                self.model.api_keys.retain(|k| k.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemoveApiKey { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已吊销密钥 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemoveAdminKey { id } => {
                self.model.admin_keys.retain(|k| k.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemoveAdminKey { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已吊销管理密钥 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemoveZoneProfile { id } => {
                self.model.zone_profiles.retain(|z| z.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemoveZoneProfile { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已移除访问策略 {id}"), StatusTone::Neutral);
            }
            DangerAction::ShutdownDaemon => {
                if !self.model.is_demo() {
                    self.send_command(Command::ShutdownDaemon);
                }
                self.model
                    .show_toast("已发送网关停止指令", StatusTone::Warn);
            }
            DangerAction::RestartDaemon => {
                if !self.model.is_demo() {
                    self.send_command(Command::RestartDaemon);
                }
                self.model
                    .show_toast("正在重启本机网关", StatusTone::Neutral);
            }
        }
    }

    // ---------------------------------------------------------------- 系统抽屉操作（Plugins / Network / Logs / Sync / Federation / Updates / Prefs）

    /// 同步插件目录索引。
    pub fn sync_plugins(&mut self, force: bool, mark_seen: bool, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model
                .show_toast("演示模式下无需同步远端插件索引", StatusTone::Neutral);
        } else {
            self.model.catalog_syncing = true;
            self.send_command(Command::SyncPlugins { force, mark_seen });
        }
        cx.notify();
    }

    /// 启停指定插件。
    pub fn set_plugin_enabled(
        &mut self,
        id: String,
        host: PluginHost,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self
            .model
            .local_plugins
            .installed
            .iter_mut()
            .find(|p| p.id == id && p.host == host)
        {
            p.enabled = enabled;
        }
        if !self.model.is_demo() {
            self.send_command(Command::SetPluginEnabled { id, host, enabled });
        }
        cx.notify();
    }

    /// 切换独占槽位当前激活插件。
    pub fn switch_exclusive_plugin(
        &mut self,
        id: String,
        slot: String,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::SwitchExclusive { id, slot, host });
        }
        cx.notify();
    }

    /// 锁定或解除插件版本固定。
    pub fn set_plugin_pinned(
        &mut self,
        id: String,
        host: PluginHost,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::SetPluginPinned { id, host, pinned });
        }
        cx.notify();
    }

    /// 重载插件实例。
    pub fn reload_plugin(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::ReloadPlugin { id, host });
        }
        cx.notify();
    }

    /// 预览安装或更新插件。
    pub fn preview_plugin_update(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::PreviewUpdate { id, host });
        }
        cx.notify();
    }

    pub(in crate::ui) fn dispatch_preview_install(
        &mut self,
        id: String,
        source: Option<String>,
        host: PluginHost,
    ) {
        self.model.install_preview_request_id =
            self.model.install_preview_request_id.wrapping_add(1);
        let request_id = self.model.install_preview_request_id;
        self.model.install_preview_loading = Some(id.clone());
        self.send_command(Command::PreviewInstall {
            request_id,
            id,
            source,
            host,
        });
    }

    /// 预览安装索引目录插件。
    pub fn preview_plugin_install(
        &mut self,
        id: String,
        source: Option<String>,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.dispatch_preview_install(id, source, host);
        }
        cx.notify();
    }

    /// 确认应用已展示的插件权限审批模型。
    pub fn confirm_plugin_approval(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.model.pending_approval.take() {
            let confirmed_sha256 = dialog.new_combined_sha256.clone();
            if !self.model.is_demo() {
                self.send_command(Command::ConfirmApply {
                    dialog,
                    confirmed_sha256,
                    enable_after_install: true,
                });
            }
            cx.notify();
        }
    }

    /// 回退插件至上一版本快照。
    pub fn rollback_plugin(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::Rollback { id, host });
        }
        cx.notify();
    }

    /// 加载第三方声明式插件 UI。
    pub fn load_plugin_ui(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::LoadPluginUi(plugin_id));
        }
        cx.notify();
    }

    /// 调用第三方插件声明式动作。
    pub fn invoke_plugin_action(
        &mut self,
        plugin_id: String,
        action_id: String,
        payload: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::InvokePluginAction {
                plugin_id,
                action_id,
                payload,
            });
        }
        cx.notify();
    }

    /// 保存网络与代理配置。
    pub fn save_network_config(&mut self, config: NetworkConfigDto, cx: &mut Context<Self>) {
        self.model.network_config = config.clone();
        if !self.model.is_demo() {
            self.send_command(Command::SaveNetworkConfig(config));
        }
        self.model
            .show_toast("已保存网络代理配置", StatusTone::Neutral);
        cx.notify();
    }

    /// 探测网络代理连通性。
    pub fn test_network_proxy(
        &mut self,
        config: Option<NetworkConfigDto>,
        test_url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            let result = NetworkTestResultDto {
                test_url: test_url.unwrap_or_else(|| "https://api.github.com".into()),
                status: 200,
                latency_ms: 128,
                mode: self.model.network_config.mode.clone(),
                source: "direct".into(),
                effective_proxy: self.model.network_config.effective_proxy.clone(),
            };
            self.model.network_test_result = Some(Ok(result));
            self.model.mark_event_lit("network:proxy");
            self.model
                .show_toast("代理连接正常（HTTP 200，128ms）", StatusTone::Live);
        } else {
            self.model.network_testing = true;
            self.send_command(Command::TestNetworkProxy { config, test_url });
        }
        cx.notify();
    }

    /// 读取持久化日志文件尾部。
    pub fn load_log_tail(&mut self, file: String, lines: usize, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.model.log_tail_loading = true;
            self.send_command(Command::LoadLogTail { file, lines });
        }
        cx.notify();
    }

    /// 在系统文件管理器中打开日志目录。
    pub fn open_logs_dir(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::OpenLogsDir);
        }
        cx.notify();
    }

    /// 拉取远端 Git 同步仓库最新状态。
    pub fn sync_fetch(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncFetch);
        }
        cx.notify();
    }

    /// 执行 Git 同步拉取。
    pub fn sync_pull(&mut self, apply: bool, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncPull { apply });
        }
        cx.notify();
    }

    /// 执行 Git 同步推送。
    pub fn sync_push(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncPush { message });
        }
        cx.notify();
    }

    /// 裁决跨设备同步冲突。
    pub fn sync_resolve(
        &mut self,
        path: String,
        choice: SyncResolutionChoice,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncResolve { path, choice });
        }
        cx.notify();
    }

    /// 更新跨设备同步配置。
    pub fn sync_update_config(&mut self, cfg: SyncConfigDto, cx: &mut Context<Self>) {
        self.model.sync_status.config = cfg.clone();
        if !self.model.is_demo() {
            self.send_command(Command::SyncUpdateConfig(cfg));
        }
        cx.notify();
    }

    /// 探测指定远程节点连通性。
    pub fn probe_peer(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::ProbePeer { id });
        }
        cx.notify();
    }

    /// 新增远程节点。
    pub fn add_peer(&mut self, req: AddPeerRequest, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::AddPeer(req));
        }
        cx.notify();
    }

    /// 更新远程节点配置。
    pub fn update_peer(&mut self, id: String, req: UpdatePeerRequest, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::UpdatePeer { id, req });
        }
        cx.notify();
    }

    /// 创建推理 API Key。
    pub fn create_api_key(&mut self, req: NewKeyRequest, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::CreateApiKey(req));
        }
        cx.notify();
    }

    /// 创建管理面 Admin Key。
    pub fn create_admin_key(&mut self, label: String, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::CreateAdminKey { label });
        }
        cx.notify();
    }

    /// 新增安全域策略。
    pub fn add_zone_profile(&mut self, profile: ZoneProfile, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::AddZoneProfile(profile));
        }
        cx.notify();
    }

    /// 更新安全域策略。
    pub fn update_zone_profile(&mut self, profile: ZoneProfile, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::UpdateZoneProfile(profile));
        }
        cx.notify();
    }

    /// 设置开机自启。
    pub fn set_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.model.autostart = enabled;
        if !self.model.is_demo() {
            self.send_command(Command::SetAutostart(enabled));
        }
        cx.notify();
    }

    /// 切换「变更时自动同步已接入的本机 Agent」开关（按 `PRODUCT.md` 默认关闭，开启后持久化写入 `desktop.json`）。
    pub fn set_auto_sync_agents(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.model.prefs.auto_sync_agents == enabled {
            return;
        }
        self.model.prefs.auto_sync_agents = enabled;
        let prefs = self.model.prefs.clone();
        if !self.model.is_demo() {
            self.send_command(Command::SaveDesktopPrefs(prefs));
        }
        cx.notify();
    }

    /// 更新 OTA 偏好。
    pub fn set_update_prefs(&mut self, prefs: UpdatePreferences, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SetUpdatePrefs(prefs));
        }
        cx.notify();
    }

    /// 手动检查客户端新版本。
    pub fn ota_check(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model
                .show_toast("当前已是最新演示版本", StatusTone::Neutral);
        } else {
            self.send_command(Command::OtaCheck);
        }
        cx.notify();
    }

    /// 下载已发现的 OTA 发布包。
    pub fn ota_download(&mut self, offer: ReleaseOffer, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::OtaDownload(offer));
        }
        cx.notify();
    }

    /// 重启并应用已下载的 OTA 更新。
    pub fn ota_restart_and_apply(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::OtaRestartAndApply);
        }
        cx.notify();
    }

    /// 持久化保存桌面端偏好配置（主题、窗口几何等）。
    pub fn save_prefs(&mut self, prefs: DesktopPrefs, cx: &mut Context<Self>) {
        self.model.save_prefs(prefs.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveDesktopPrefs(prefs));
        }
        cx.notify();
    }

    /// 按 5% 步进调整全局界面字号缩放（`90%..=125%`）并持久化至 `desktop.json`。
    pub fn adjust_ui_scale_step(&mut self, delta_steps: i16, cx: &mut Context<Self>) -> u16 {
        use crate::prefs::{
            UI_SCALE_MAX_PERCENT, UI_SCALE_MIN_PERCENT, UI_SCALE_STEP_PERCENT,
            normalize_ui_scale_percent,
        };
        let cur = i32::from(normalize_ui_scale_percent(
            self.model.prefs.ui_scale_percent,
        ));
        let delta = i32::from(delta_steps) * i32::from(UI_SCALE_STEP_PERCENT);
        let next = (cur + delta).clamp(
            i32::from(UI_SCALE_MIN_PERCENT),
            i32::from(UI_SCALE_MAX_PERCENT),
        ) as u16;
        let next = normalize_ui_scale_percent(next);
        if next != self.model.prefs.ui_scale_percent {
            self.model.prefs.ui_scale_percent = next;
            if !self.model.is_demo() {
                self.send_command(Command::SaveDesktopPrefs(self.model.prefs.clone()));
            }
        }
        self.emit_toast(format!("界面字号 {next}%"), StatusTone::Neutral, cx);
        cx.notify();
        next
    }

    /// 将全局界面字号缩放重置为默认 `100%` 并持久化至 `desktop.json`。
    pub fn reset_ui_scale(&mut self, cx: &mut Context<Self>) -> u16 {
        let default_pct = crate::prefs::UI_SCALE_DEFAULT_PERCENT;
        if self.model.prefs.ui_scale_percent != default_pct {
            self.model.prefs.ui_scale_percent = default_pct;
            if !self.model.is_demo() {
                self.send_command(Command::SaveDesktopPrefs(self.model.prefs.clone()));
            }
        }
        self.emit_toast("界面字号已重置为 100%", StatusTone::Neutral, cx);
        cx.notify();
        default_pct
    }

    /// 清理可重建缓存目录。
    pub fn clear_cache(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::ClearCache);
        }
        self.model.show_toast("已清理本地缓存", StatusTone::Neutral);
        cx.notify();
    }

    /// 关闭窗口至系统托盘时优雅结束主窗口会话工作线程（不关闭本机网关）。
    pub fn close_for_tray(&mut self) {
        if !self.model.is_demo() {
            self.send_command(Command::CloseForTray);
        }
    }
}
