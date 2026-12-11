//! 跨页导航、运行控制台、全局暂存台与 Harness 排序的 `DesktopStore` GPUI 副作用分发。

use gpui_kit::Context;

use crate::matrix::Capability;
use crate::prefs::WorkbenchToolsViewMode;
use crate::session::Command;
use crate::ui::state::{DesktopStore, RuntimeConsoleTab, StoreEvent};

impl DesktopStore {
    /// 切换工作台能力区三档视图并持久化至 `DesktopPrefs`。
    pub fn set_workbench_tools_view(
        &mut self,
        mode: WorkbenchToolsViewMode,
        cx: &mut Context<Self>,
    ) {
        if self.model.set_workbench_tools_view(mode) {
            if !self.model.is_demo() {
                self.send_command(Command::SaveDesktopPrefs(self.model.prefs().clone()));
            }
            cx.notify();
        }
    }

    /// 拖拽重排工作台侧栏 Harness 顺序，同步天体仪与全应用 `AgentStrip` 并持久化。
    pub fn reorder_agent(
        &mut self,
        dragged_id: &str,
        target_id: &str,
        place_after: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let moved = self.model.reorder_agent(dragged_id, target_id, place_after);
        if moved {
            if !self.model.is_demo() {
                self.send_command(Command::SaveDesktopPrefs(self.model.prefs().clone()));
            }
            cx.notify();
        }
        moved
    }

    /// 键盘微调 Harness 顺序（`⌥↑` / `⌥↓`）并持久化。
    pub fn move_agent_by_offset(
        &mut self,
        agent_id: &str,
        delta: isize,
        cx: &mut Context<Self>,
    ) -> bool {
        let moved = self.model.move_agent_by_offset(agent_id, delta);
        if moved {
            if !self.model.is_demo() {
                self.send_command(Command::SaveDesktopPrefs(self.model.prefs().clone()));
            }
            cx.notify();
        }
        moved
    }

    /// 恢复 Harness 默认发现顺序并持久化。
    pub fn reset_agent_order(&mut self, cx: &mut Context<Self>) -> bool {
        let reset = self.model.reset_agent_order();
        if reset {
            if !self.model.is_demo() {
                self.send_command(Command::SaveDesktopPrefs(self.model.prefs().clone()));
            }
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
        reset
    }

    /// 打开全画布「运行控制台」，实时模式下按需拉取日志列表。
    pub fn open_runtime_console(
        &mut self,
        tab: RuntimeConsoleTab,
        focus_request_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.model.open_runtime_console(tab, focus_request_id);
        if !self.model.is_demo() && tab == RuntimeConsoleTab::Logs {
            self.send_command(Command::LoadLogFiles);
        }
        cx.notify();
    }

    /// 切换运行控制台页内二级页签（`请求记录 | 运行日志`）。
    pub fn set_runtime_console_tab(&mut self, tab: RuntimeConsoleTab, cx: &mut Context<Self>) {
        if self.model.runtime_console_tab() != tab {
            self.model.set_runtime_console_tab(tab);
            if !self.model.is_demo() && tab == RuntimeConsoleTab::Logs {
                self.send_command(Command::LoadLogFiles);
            }
            cx.notify();
        }
    }

    /// 切换全画布运行控制台开关。
    pub fn toggle_runtime_console(&mut self, cx: &mut Context<Self>) {
        self.model.toggle_runtime_console();
        if !self.model.is_demo()
            && self.model.is_runtime_console_open()
            && self.model.runtime_console_tab() == RuntimeConsoleTab::Logs
        {
            self.send_command(Command::LoadLogFiles);
        }
        cx.notify();
    }

    /// 关闭运行控制台并原路返回。
    pub fn close_runtime_console(&mut self, cx: &mut Context<Self>) {
        if self.model.is_runtime_console_open() {
            self.model.close_runtime_console();
            cx.notify();
        }
    }

    /// 取出并消费运行控制台待定位聚焦的请求 ID。
    pub fn take_focused_trace_request_id(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let taken = self.model.take_focused_trace_request_id();
        if taken.is_some() {
            cx.notify();
        }
        taken
    }

    /// 响应 `⌘[` 或 `← 返回`，还原上一页面上下文。
    pub fn navigate_back(&mut self, cx: &mut Context<Self>) -> bool {
        let ok = self.model.navigate_back();
        if ok {
            cx.notify();
        }
        ok
    }

    /// 钻取到能力页并打开目标能力详情抽屉（记录返回栈）。
    pub fn open_capability_in_capabilities(&mut self, capability_id: &str, cx: &mut Context<Self>) {
        self.model.open_capability_in_capabilities(capability_id);
        cx.notify();
    }

    /// 钻取到工作台并选中指定 Agent（记录返回栈）。
    pub fn open_agent_in_workbench(&mut self, agent_or_plugin_id: &str, cx: &mut Context<Self>) {
        self.model.open_agent_in_workbench(agent_or_plugin_id);
        cx.notify();
    }

    /// 演示模式同步追加合成追踪记录。
    #[expect(
        clippy::too_many_arguments,
        reason = "Preserves public DesktopStore synthetic-trace API called by shell.rs"
    )]
    pub fn record_demo_synthetic_trace(
        &mut self,
        request_id: String,
        agent_label: String,
        target: String,
        provider: String,
        latency_ms: u64,
        is_tool: bool,
        is_warn: bool,
        started_at_ms: u64,
        cx: &mut Context<Self>,
    ) {
        self.model.record_demo_synthetic_trace(
            request_id,
            agent_label,
            target,
            provider,
            latency_ms,
            is_tool,
            is_warn,
            started_at_ms,
        );
        cx.notify();
    }

    /// 单击插件页插件行（打开或原地关闭 468px 详情抽屉，并按需拉取声明式配置界面）。
    pub fn click_plugin_row(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        self.model.click_plugin_row(plugin_id);
        if self.model.plugins_drawer_id() == Some(plugin_id) && !self.model.is_demo() {
            self.send_command(Command::LoadPluginUi(plugin_id.to_string()));
        }
        cx.notify();
    }

    /// 关闭插件页详情、订阅源或官方目录抽屉。
    pub fn close_plugin_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.plugins_drawer_id().is_some()
            || self.model.is_plugin_sources_drawer_open()
            || self.model.is_plugin_catalog_drawer_open()
        {
            self.model.close_plugin_drawer();
            cx.notify();
        }
    }

    /// 切换指定 Agent 是否同步全局指令（`AGENTS.md`）。
    pub fn toggle_agent_global_rules_sync(
        &mut self,
        agent_or_plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((plugin_id, policy, _)) = self
            .model
            .toggle_agent_global_rules_sync(agent_or_plugin_id)
        else {
            return false;
        };
        if !self.model.is_demo() {
            self.send_command(Command::SaveAgentSyncPolicy { plugin_id, policy });
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        true
    }

    /// 清除最近一次落盘完成态通知。
    pub fn clear_last_applied_sync(&mut self, cx: &mut Context<Self>) {
        if self.model.last_applied_sync().is_some() {
            self.model.clear_last_applied_sync();
            cx.notify();
        }
    }

    /// 一键撤销全部未写入原生配置文件的内存暂存变更。
    pub fn discard_all_staged_changes(&mut self, cx: &mut Context<Self>) {
        let (rows, policies) = self.model.discard_all_staged_changes();
        if !self.model.is_demo() {
            let mcp_rows: Vec<_> = rows
                .iter()
                .filter(|r| r.capability == Capability::Mcp)
                .cloned()
                .collect();
            let skill_rows: Vec<_> = rows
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
            for (plugin_id, policy) in policies {
                self.send_command(Command::SaveAgentSyncPolicy { plugin_id, policy });
            }
            self.send_command(Command::SaveGlobalRules {
                content: self.model.global_rules().content.clone(),
            });
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
    }
}
