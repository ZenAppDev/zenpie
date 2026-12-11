//! `DesktopStore` 初始化、通道消费、导航浮层、能力多选、工具分配与 Agent Sync Diff 命令桥接。

use gpui_kit::{AsyncApp, Context};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::{
    AssignmentToggleOutcome, BatchApplyReport, DesktopModel, DesktopStore, StoreEvent, StoreMode,
    SystemSection, ToastMessage,
};
use crate::agent_sync::AgentSyncPolicy;
use crate::demo::{DemoDataset, DemoMode};
use crate::matrix::{Capability, MatrixRow};
use crate::session::{self, Command, Update};
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;

impl DesktopStore {
    /// 启动实时模式状态仓库：连接本机双宿主 `session::connect()` 并在 GPUI 异步任务中消费 `Update`。
    pub fn connect_live(initial_tab: NavTab, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = session::connect();
        Self::from_live_channel(initial_tab, tx, rx, cx)
    }

    /// 启动离线演示模式状态仓库（零网关连接）。
    pub fn new_demo(mode: DemoMode, initial_tab: NavTab, _cx: &mut Context<Self>) -> Self {
        Self {
            model: DesktopModel::from_demo(mode, initial_tab),
            command_tx: None,
            _drain_task: None,
        }
    }

    /// 由指定 [`DemoDataset`] 构造离线演示状态仓库（用于单测或 `empty` / `single_item` 场景）。
    pub fn from_demo_dataset(
        dataset: DemoDataset,
        initial_tab: NavTab,
        _cx: &mut Context<Self>,
    ) -> Self {
        Self {
            model: DesktopModel::from_demo_dataset(dataset, initial_tab),
            command_tx: None,
            _drain_task: None,
        }
    }

    /// 使用注入的 `Command` / `Update` 通道构造实时模式仓库（供实时连接与无头单测共用）。
    pub(crate) fn from_live_channel(
        initial_tab: NavTab,
        command_tx: UnboundedSender<Command>,
        mut update_rx: UnboundedReceiver<Update>,
        cx: &mut Context<Self>,
    ) -> Self {
        let drain_task = cx.spawn(async move |this, cx: &mut AsyncApp| {
            while let Some(first) = update_rx.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = update_rx.try_recv() {
                    batch.push(more);
                }

                let keep_running = this
                    .update(cx, |store, cx| {
                        let mut emitted = Vec::new();
                        for update in batch {
                            if let Update::ZedCredentials(cred) = update {
                                let task = match cred.api_key {
                                    Some(secret) => cx.write_credentials(
                                        &cred.api_url,
                                        "Bearer",
                                        secret.as_bytes(),
                                    ),
                                    None => cx.delete_credentials(&cred.api_url),
                                };
                                cx.spawn(async move |this, cx| {
                                    if let Err(err) = task.await {
                                        let _ = this.update(cx, |store, cx| {
                                            store.emit_toast(
                                                format!(
                                                    "同步 Zed 系统钥匙串失败（可在 Zed LLM 设置中手动填入 API Key）：{err}"
                                                ),
                                                StatusTone::Warn,
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .detach();
                                continue;
                            }
                            let was_synced_in_modal = matches!(&update, Update::AgentSynced { .. })
                                && store.model.sync_diff_modal.is_some();
                            emitted.extend(store.model.apply_update(update));
                            if was_synced_in_modal
                                && store.model.sync_diff_modal.is_none()
                                && let Some((plugin_id, policy, is_unsync)) =
                                    store.model.advance_sync_diff_to_next_dirty_agent()
                            {
                                if is_unsync {
                                    store.send_command(Command::PlanAgentUnsync { plugin_id });
                                } else {
                                    store
                                        .send_command(Command::PlanAgentSync { plugin_id, policy });
                                }
                            }
                        }
                        for ev in emitted {
                            cx.emit(ev);
                        }
                        cx.notify();
                    })
                    .is_ok();

                if !keep_running {
                    break;
                }
            }
        });

        Self {
            model: DesktopModel::new_live(initial_tab),
            command_tx: Some(command_tx),
            _drain_task: Some(drain_task),
        }
    }

    /// 只读访问底层领域状态核心。
    pub fn model(&self) -> &DesktopModel {
        &self.model
    }

    /// 当前数据源模式。
    pub const fn mode(&self) -> StoreMode {
        self.model.mode()
    }

    pub(in crate::ui) fn send_command(&self, cmd: Command) {
        if let Some(tx) = &self.command_tx {
            let _ = tx.send(cmd);
        }
    }

    pub(in crate::ui) fn send_hub_request(
        &self,
        tag: impl Into<String>,
        request: crate::hub::Request,
    ) {
        self.send_command(Command::HubRequest {
            tag: tag.into(),
            request: Box::new(request),
        });
    }

    pub(in crate::ui) fn emit_toast(
        &mut self,
        message: impl Into<String>,
        tone: StatusTone,
        cx: &mut Context<Self>,
    ) -> ToastMessage {
        let toast = self.model.show_toast(message, tone);
        cx.emit(StoreEvent::ToastShown(toast.clone()));
        toast
    }

    // ---------------------------------------------------------------- 导航与浮层

    /// 切换顶层导航页签（同步退出运行控制台，并在切换至插件页时按需同步插件状态）。
    pub fn set_active_tab(&mut self, tab: NavTab, cx: &mut Context<Self>) {
        let changed = self.model.active_tab != tab
            || self.model.runtime_console_open
            || self.model.system_drawer.is_some();
        if changed {
            self.model.set_active_tab(tab);
            if tab == NavTab::Plugins && !self.model.is_demo() {
                self.send_command(Command::SyncPlugins {
                    force: false,
                    mark_seen: true,
                });
            }
            cx.notify();
        }
    }

    /// 双入口上下文总线：携带来源 Agent 跳至模型页或能力页并自动聚焦 44px 输入条。
    pub fn jump_to_intake_for_agent(
        &mut self,
        agent_id: &str,
        tab: NavTab,
        cx: &mut Context<Self>,
    ) {
        self.model.jump_to_intake_for_agent(agent_id, tab);
        cx.notify();
    }

    /// 消费指定页签的自动聚焦 44px 输入条标记。
    pub fn take_focus_intake_for(&mut self, tab: NavTab, cx: &mut Context<Self>) -> bool {
        let taken = self.model.take_focus_intake_for(tab);
        if taken {
            cx.notify();
        }
        taken
    }

    /// 消费双入口跳入时记录的来源 Agent ID。
    pub fn take_intake_origin_agent(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let taken = self.model.take_intake_origin_agent();
        if taken.is_some() {
            cx.notify();
        }
        taken
    }

    /// 设置或清除最近新增对象的高亮标识。
    pub fn set_newly_added_highlight(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.model.newly_added_highlight_id != id {
            self.model.set_newly_added_highlight(id);
            cx.notify();
        }
    }

    /// `⌘K` 粘贴识别直通：排队载荷并切至目标页签聚焦输入条。
    pub fn queue_paste_payload(
        &mut self,
        payload: String,
        target_tab: NavTab,
        cx: &mut Context<Self>,
    ) {
        self.model.queue_paste_payload(payload, target_tab);
        cx.notify();
    }

    /// 取出并消费排队待处理的粘贴配置载荷。
    pub fn take_queued_paste_payload(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let taken = self.model.take_queued_paste_payload();
        if taken.is_some() {
            cx.notify();
        }
        taken
    }

    /// 从任意页签立即为待写入 Agent 打开 `SyncDiffModal`（优先 `preferred_agent_id` → `intake_origin_agent` → `selected_agent_id` → 首个待写入 Agent）。
    pub fn open_pending_sync_diff(
        &mut self,
        preferred_agent_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((plugin_id, policy)) = self.model.open_pending_sync_diff(preferred_agent_id)
        else {
            return false;
        };
        if !self.model.is_demo() {
            let is_unsync = self
                .model
                .sync_diff_modal
                .as_ref()
                .is_some_and(|m| m.is_unsync);
            if is_unsync {
                self.send_command(Command::PlanAgentUnsync { plugin_id });
            } else {
                self.send_command(Command::PlanAgentSync { plugin_id, policy });
            }
        }
        cx.notify();
        true
    }

    /// 选中指定 Agent。
    pub fn select_agent(&mut self, agent_or_plugin_id: &str, cx: &mut Context<Self>) -> bool {
        let ok = self.model.select_agent(agent_or_plugin_id);
        if ok {
            cx.notify();
        }
        ok
    }

    /// 跨页跳转：切到模型页并打开目标密钥池抽屉（支持从工作台计量竖条或天体仪行星触发）。
    pub fn open_pool_in_models(&mut self, pool_id: &str, cx: &mut Context<Self>) {
        self.model.open_pool_in_models(pool_id);
        cx.notify();
    }

    /// 关闭模型页详情抽屉。
    pub fn close_models_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.models_drawer_pool.is_some() {
            self.model.close_models_drawer();
            cx.notify();
        }
    }

    /// 跨页跳转：从能力页点击「预览 Diff」选中对应 Agent、跳转工作台并开启同步 Diff 预览。
    pub fn open_agent_diff(&mut self, agent_or_plugin_id: &str, cx: &mut Context<Self>) {
        if let Some((plugin_id, policy)) = self.model.open_agent_diff(agent_or_plugin_id)
            && !self.model.is_demo()
        {
            self.send_command(Command::PlanAgentSync { plugin_id, policy });
        }
        cx.notify();
    }

    /// 打开次级系统抽屉并在实时模式下按需触发对应后端加载命令。
    pub fn open_system_drawer(&mut self, section: SystemSection, cx: &mut Context<Self>) {
        self.open_system_drawer_with_instant_swap(section, false, cx);
    }

    /// 打开次级系统抽屉，允许调用方指定 `0ms` 即时切换内容（供 `⌘K` 命令面板直达使用）。
    pub fn open_system_drawer_with_instant_swap(
        &mut self,
        section: SystemSection,
        instant_swap: bool,
        cx: &mut Context<Self>,
    ) {
        self.model
            .open_system_drawer_with_instant_swap(section, instant_swap);
        if !self.model.is_demo() {
            match section {
                SystemSection::Network => self.send_command(Command::LoadNetworkConfig),
                SystemSection::Sync => self.send_command(Command::SyncFetch),
                SystemSection::Federation | SystemSection::Updates => {}
            }
        }
        cx.notify();
    }

    /// 关闭次级系统抽屉。
    pub fn close_system_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.system_drawer.is_some() {
            self.model.close_system_drawer();
            cx.notify();
        }
    }

    /// 设置命令面板开关状态。
    pub fn set_command_palette_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.model.command_palette_open != open {
            self.model.set_command_palette_open(open);
            cx.notify();
        }
    }

    /// 切换命令面板开关状态。
    pub fn toggle_command_palette(&mut self, cx: &mut Context<Self>) {
        self.model.toggle_command_palette();
        cx.notify();
    }

    /// 严格按 `Topmost First` 顺序响应 `Esc`。
    pub fn handle_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let handled = self.model.handle_escape();
        if handled {
            cx.notify();
        }
        handled
    }

    /// 关闭底部提示条。
    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        if self.model.toast.is_some() {
            self.model.dismiss_toast();
            cx.notify();
        }
    }

    // ---------------------------------------------------------------- 能力页多选

    /// 单选能力行。
    pub fn select_single(&mut self, id: &str, cx: &mut Context<Self>) {
        self.model.select_single(id);
        cx.notify();
    }

    /// 单击能力列表行（打开或原地关闭抽屉）。
    pub fn click_capability_row(&mut self, id: &str, cx: &mut Context<Self>) {
        self.model.click_capability_row(id);
        cx.notify();
    }

    /// `⌘ + 单击` 增减多选。
    pub fn toggle_select(&mut self, id: &str, cx: &mut Context<Self>) {
        self.model.toggle_select(id);
        cx.notify();
    }

    /// `Shift + 单击` 按显示顺序范围选择。
    pub fn select_range(
        &mut self,
        target_id: &str,
        visible_order: &[String],
        cx: &mut Context<Self>,
    ) {
        self.model.select_range(target_id, visible_order);
        cx.notify();
    }

    /// 方向键 `↑↓` 移动选择。
    pub fn move_selection(
        &mut self,
        delta: isize,
        visible_order: &[String],
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let moved = self.model.move_selection(delta, visible_order);
        if moved.is_some() {
            cx.notify();
        }
        moved
    }

    /// 回车打开能力抽屉。
    pub fn open_capabilities_drawer(&mut self, cx: &mut Context<Self>) {
        self.model.open_capabilities_drawer();
        cx.notify();
    }

    /// 关闭能力抽屉。
    pub fn close_capabilities_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.capabilities_drawer_open {
            self.model.close_capabilities_drawer();
            cx.notify();
        }
    }

    /// 清空能力页选中态。
    pub fn clear_capabilities_selection(&mut self, cx: &mut Context<Self>) {
        self.model.clear_capabilities_selection();
        cx.notify();
    }

    // ---------------------------------------------------------------- 双向分配与批量分配

    /// 切换单个 `(agent_id, capability, tool_id)` 的分配状态，实时模式下同步发送 `Command::SaveMatrix`。
    pub fn toggle_tool_assignment(
        &mut self,
        agent_id: &str,
        capability: Capability,
        tool_id: &str,
        cx: &mut Context<Self>,
    ) -> AssignmentToggleOutcome {
        let outcome = self
            .model
            .toggle_tool_assignment(agent_id, capability, tool_id);
        if let AssignmentToggleOutcome::Toggled { ref row, .. } = outcome
            && !self.model.is_demo()
        {
            self.send_command(Command::SaveMatrix(row.clone()));
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        outcome
    }

    /// 对能力页当前选中的工具执行批量分配或批量移除，实时模式下按能力分组发送 `Command::SaveMatrixBatch`。
    pub fn batch_assign_selected_to_agent(
        &mut self,
        agent_id: &str,
        assign: bool,
        cx: &mut Context<Self>,
    ) -> BatchApplyReport {
        let report = self.model.batch_assign_selected_to_agent(agent_id, assign);
        if !self.model.is_demo() && !report.updated_rows.is_empty() {
            let mcp_rows: Vec<MatrixRow> = report
                .updated_rows
                .iter()
                .filter(|r| r.capability == Capability::Mcp)
                .cloned()
                .collect();
            let skill_rows: Vec<MatrixRow> = report
                .updated_rows
                .iter()
                .filter(|r| r.capability == Capability::Skills)
                .cloned()
                .collect();
            if !mcp_rows.is_empty() {
                self.send_command(Command::SaveMatrixBatch(mcp_rows));
            }
            if !skill_rows.is_empty() {
                self.send_command(Command::SaveMatrixBatch(skill_rows));
            }
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        report
    }

    // ---------------------------------------------------------------- Agent Sync Diff（Plan / Apply / Rollback）

    /// 预览写入指定 Agent 原生配置的 Diff（严禁跳过预览直接写盘）。
    pub fn plan_agent_sync(&mut self, agent_or_plugin_id: &str, cx: &mut Context<Self>) {
        if let Some((plugin_id, policy)) =
            self.model.begin_plan_agent_sync(agent_or_plugin_id, false)
            && !self.model.is_demo()
        {
            self.send_command(Command::PlanAgentSync { plugin_id, policy });
        }
        cx.notify();
    }

    /// 预览解绑指定 Agent 的 Diff。
    pub fn plan_agent_unsync(&mut self, agent_or_plugin_id: &str, cx: &mut Context<Self>) {
        if let Some((plugin_id, _)) = self.model.begin_plan_agent_sync(agent_or_plugin_id, true)
            && !self.model.is_demo()
        {
            self.send_command(Command::PlanAgentUnsync { plugin_id });
        }
        cx.notify();
    }

    /// 确认应用当前 `sync_diff_modal` 中的预览变更。
    pub fn apply_sync_diff(&mut self, cx: &mut Context<Self>) -> bool {
        if self.model.is_demo() {
            let applied = self.model.apply_current_sync_diff_demo().is_some();
            if applied {
                if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
            }
            return applied;
        }

        let Some(modal) = self.model.sync_diff_modal.as_mut() else {
            return false;
        };
        if !modal.is_ready_to_apply() {
            return false;
        }
        let Some(preview) = modal.preview.clone() else {
            return false;
        };
        let plugin_id = modal.plugin_id.clone();
        modal.applying = true;
        self.send_command(Command::ApplyAgentSync { plugin_id, preview });
        cx.notify();
        true
    }

    /// 一键回滚指定 Agent 至目标快照。
    pub fn rollback_agent_sync(
        &mut self,
        agent_or_plugin_id: &str,
        snapshot: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.model.is_demo() {
            let ok = self
                .model
                .rollback_agent_sync_demo(agent_or_plugin_id, snapshot.as_deref());
            if ok {
                if let Some(toast) = self.model.toast.clone() {
                    cx.emit(StoreEvent::ToastShown(toast));
                }
                cx.notify();
            }
            return ok;
        }

        let Some(agent) = self.model.find_agent(agent_or_plugin_id) else {
            return false;
        };
        let Some(snap) = snapshot.or_else(|| agent.last_snapshot.clone()) else {
            return false;
        };
        self.send_command(Command::RollbackAgentSync {
            plugin_id: agent.plugin_id.clone(),
            snapshot: snap,
        });
        cx.notify();
        true
    }

    /// 关闭同步 Diff 确认模态。
    pub fn close_sync_diff_modal(&mut self, cx: &mut Context<Self>) {
        if self.model.sync_diff_modal.is_some() {
            self.model.close_sync_diff_modal();
            cx.notify();
        }
    }

    /// 保存单个 Agent 的接管方式与同步策略。
    pub fn save_agent_sync_policy(
        &mut self,
        plugin_or_agent_id: &str,
        policy: AgentSyncPolicy,
        cx: &mut Context<Self>,
    ) {
        let plugin_id = self
            .model
            .find_agent(plugin_or_agent_id)
            .map_or_else(|| plugin_or_agent_id.to_string(), |a| a.plugin_id.clone());
        if self
            .model
            .save_agent_sync_policy(&plugin_id, policy.clone())
        {
            if !self.model.is_demo() {
                self.send_command(Command::SaveAgentSyncPolicy { plugin_id, policy });
            }
            cx.notify();
        }
    }

    /// 保存全局受管规则（`AGENTS.md`）。
    pub fn save_global_rules(&mut self, content: String, cx: &mut Context<Self>) {
        self.model.save_global_rules_local(content.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveGlobalRules { content });
        }
        cx.notify();
    }
}
