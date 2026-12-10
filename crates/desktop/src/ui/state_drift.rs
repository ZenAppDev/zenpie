//! 同步 Diff 与外部漂移（Drift）决策状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责处理受管文件被外部手工修改后暂停覆盖的逐文件跳过/覆盖决策、演示模拟入口，
//! 以及 `⌘K` 命令面板的跨页直达动作；与 `state.rs` 主体解耦。

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui_kit::Context;
use zenpie_agent::FileChange;

use crate::agent_sync::AgentSyncPolicy;
use crate::session::Command;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore, StoreEvent, SyncDiffSession};

/// 外部漂移逐文件决议结果（实时模式回传后端重算预览所需的参数）。
pub type DriftReplanArgs = (String, AgentSyncPolicy, BTreeSet<String>, BTreeSet<String>);

impl DesktopModel {
    /// 清空本次同步会话中暂存的外部漂移（Drift）逐文件决议。
    pub fn clear_sync_drift_decisions(&mut self) {
        self.sync_drift_path = None;
        self.sync_drift_skip_paths.clear();
        self.sync_drift_overwrite_paths.clear();
    }

    /// 演示模式触发指定 Agent 的外部漂移（Drift）暂停态，用于验证逐文件跳过 / 覆盖流程。
    pub fn trigger_demo_sync_drift(&mut self, agent_or_plugin_id: &str) -> bool {
        if !self.is_demo() {
            return false;
        }
        let Some(agent) = self.find_agent(agent_or_plugin_id).cloned() else {
            return false;
        };
        let path = self
            .demo_drift_paths
            .get(&agent.plugin_id)
            .cloned()
            .or_else(|| agent.config_path.clone())
            .unwrap_or_else(|| format!("~/.{}/AGENTS.md", agent.agent_id));
        let message = format!("{path} 已被手动修改，已暂停自动覆盖");

        self.sync_drift_path = Some(path.clone());
        let mut session = SyncDiffSession::loading(
            agent.agent_id.clone(),
            agent.plugin_id.clone(),
            agent.name.clone(),
            false,
        );
        session.loading = false;
        session.drift_path = Some(path);
        session.error = Some(message.clone());
        self.sync_diff_modal = Some(session);
        self.show_toast(message, StatusTone::Warn);
        true
    }

    /// 针对当前漂移文件选择「保留本机手改（跳过此文件）」并立即触发重算预览。
    ///
    /// - 演示模式：立即剔除该文件并生成最新可确认的 `SyncDiffSession::ready`，返回 `None`；
    /// - 实时模式：将模态置为加载中并返回重算参数，由 `DesktopStore` 发送 `Command::PlanAgentSyncWithDrift`。
    pub fn resolve_sync_drift_skip(&mut self, path: &str) -> Option<DriftReplanArgs> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let modal = self.sync_diff_modal.as_ref()?.clone();
        self.sync_drift_overwrite_paths.remove(trimmed);
        self.sync_drift_skip_paths.insert(trimmed.to_string());
        self.sync_drift_path = None;

        let agent = self
            .find_agent(&modal.plugin_id)
            .or_else(|| self.find_agent(&modal.agent_id))
            .cloned();
        let policy = agent.as_ref().map(|a| a.policy.clone()).unwrap_or_default();

        if self.is_demo() {
            if let Some(agent) = agent {
                let mut preview = self.build_demo_preview(&agent, modal.is_unsync);
                preview.filter_out_paths(&self.sync_drift_skip_paths);
                self.sync_diff_modal = Some(SyncDiffSession::ready(
                    agent.agent_id.clone(),
                    agent.plugin_id.clone(),
                    agent.name.clone(),
                    preview,
                    modal.is_unsync,
                ));
            }
            self.show_toast(
                format!("已保留本机手改并跳过 {trimmed}"),
                StatusTone::Neutral,
            );
            return None;
        }

        if let Some(active) = self.sync_diff_modal.as_mut() {
            active.loading = true;
            active.applying = false;
            active.drift_path = None;
            active.error = None;
            active.preview = None;
            active.diff = None;
        }
        Some((
            modal.plugin_id,
            policy,
            self.sync_drift_skip_paths.clone(),
            self.sync_drift_overwrite_paths.clone(),
        ))
    }

    /// 针对当前漂移文件选择「仍用 ZenPie 覆盖此文件」并立即触发重算预览。
    ///
    /// - 演示模式：立即生成包含该文件覆盖 Diff 的 `SyncDiffSession::ready` 供用户核对后点击确认写入，返回 `None`；
    /// - 实时模式：将模态置为加载中并返回重算参数，由 `DesktopStore` 发送 `Command::PlanAgentSyncWithDrift`。
    pub fn resolve_sync_drift_overwrite(&mut self, path: &str) -> Option<DriftReplanArgs> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let modal = self.sync_diff_modal.as_ref()?.clone();
        self.sync_drift_skip_paths.remove(trimmed);
        self.sync_drift_overwrite_paths.insert(trimmed.to_string());
        self.sync_drift_path = None;

        let agent = self
            .find_agent(&modal.plugin_id)
            .or_else(|| self.find_agent(&modal.agent_id))
            .cloned();
        let policy = agent.as_ref().map(|a| a.policy.clone()).unwrap_or_default();

        if self.is_demo() {
            if let Some(agent) = agent {
                let mut preview = self.build_demo_preview(&agent, modal.is_unsync);
                preview.filter_out_paths(&self.sync_drift_skip_paths);
                if !preview.changes.iter().any(|c| c.path == trimmed) {
                    let real = PathBuf::from(trimmed.replace('~', "/Users/demo"));
                    let before = format!(
                        "# Local Notes\n\n<!-- zenpie:begin owner=\"{}\" sha256=\"{}\" -->\n# 本地手改规则（与上次同步不同）\n<!-- zenpie:end -->\n",
                        agent.plugin_id,
                        "0".repeat(64),
                    );
                    let after = format!(
                        "# Local Notes\n\n<!-- zenpie:begin owner=\"{}\" sha256=\"{}\" -->\n# ZenPie 全局受管规则（已确认覆盖）\n<!-- zenpie:end -->\n",
                        agent.plugin_id,
                        "1".repeat(64),
                    );
                    preview.changes.push(FileChange {
                        path: trimmed.to_string(),
                        real,
                        before: Some(before),
                        after: Some(after),
                    });
                    preview.digest = format!(
                        "demo-drift-overwrite-{}-{}",
                        agent.agent_id,
                        self.sync_drift_overwrite_paths.len()
                    );
                }
                self.sync_diff_modal = Some(SyncDiffSession::ready(
                    agent.agent_id.clone(),
                    agent.plugin_id.clone(),
                    agent.name.clone(),
                    preview,
                    modal.is_unsync,
                ));
            }
            self.show_toast(
                format!("已将 {trimmed} 纳入覆盖预览，请核对 Diff 后确认写入"),
                StatusTone::Warn,
            );
            return None;
        }

        if let Some(active) = self.sync_diff_modal.as_mut() {
            active.loading = true;
            active.applying = false;
            active.drift_path = None;
            active.error = None;
            active.preview = None;
            active.diff = None;
        }
        Some((
            modal.plugin_id,
            policy,
            self.sync_drift_skip_paths.clone(),
            self.sync_drift_overwrite_paths.clone(),
        ))
    }
}

impl DesktopStore {
    /// 演示模式触发外部漂移（Drift）冲突状态，方便验证逐文件决议横幅。
    pub fn trigger_demo_sync_drift(
        &mut self,
        agent_or_plugin_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let triggered = self.model.trigger_demo_sync_drift(agent_or_plugin_id);
        if triggered {
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
        triggered
    }

    /// 针对当前漂移文件选择「保留本机手改（跳过此文件）」并立即重新生成预览。
    pub fn skip_drifted_sync_file(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        let Some(_) = self.model.sync_diff_modal.as_ref() else {
            return false;
        };
        if let Some((plugin_id, policy, skip_paths, overwrite_paths)) =
            self.model.resolve_sync_drift_skip(path)
        {
            self.send_command(Command::PlanAgentSyncWithDrift {
                plugin_id,
                policy,
                skip_paths,
                overwrite_paths,
            });
        } else if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        true
    }

    /// 针对当前漂移文件选择「仍用 ZenPie 覆盖此文件」并立即重新生成覆盖预览。
    pub fn overwrite_drifted_sync_file(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        let Some(_) = self.model.sync_diff_modal.as_ref() else {
            return false;
        };
        if let Some((plugin_id, policy, skip_paths, overwrite_paths)) =
            self.model.resolve_sync_drift_overwrite(path)
        {
            self.send_command(Command::PlanAgentSyncWithDrift {
                plugin_id,
                policy,
                skip_paths,
                overwrite_paths,
            });
        } else if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        true
    }

    /// 清空当前同步漂移逐文件决议记录（模态关闭或应用成功后调用）。
    pub fn reset_sync_drift_decisions(&mut self, cx: &mut Context<Self>) {
        if self.model.sync_drift_path.is_some()
            || !self.model.sync_drift_skip_paths.is_empty()
            || !self.model.sync_drift_overwrite_paths.is_empty()
        {
            self.model.clear_sync_drift_decisions();
            cx.notify();
        }
    }

    /// 通过 `⌘K` 命令面板直接打开工作台请求记录抽屉。
    pub fn open_trace_drawer_command(&mut self, cx: &mut Context<Self>) {
        self.model.active_tab = NavTab::Workbench;
        self.model.system_drawer = None;
        self.model.trace_drawer_open = true;
        cx.notify();
    }

    /// 通过 `⌘K` 命令面板直接打开模型页高级路由抽屉。
    pub fn open_advanced_routing_command(&mut self, cx: &mut Context<Self>) {
        self.model.active_tab = NavTab::Models;
        self.model.system_drawer = None;
        self.model.models_drawer_pool = None;
        self.model.custom_provider_drawer = None;
        self.model.oauth_flow = None;
        self.model.advanced_routing_drawer_open = true;
        cx.notify();
    }

    /// 通过 `⌘K` 命令面板显式触发本机 Agent 配置目录只读探测。
    pub fn probe_local_agents_command(&mut self, cx: &mut Context<Self>) {
        self.model.active_tab = NavTab::Workbench;
        self.model.system_drawer = None;
        if self.model.is_demo() {
            if self.model.agents.is_empty() && !self.model.demo_unprobed_agents.is_empty() {
                let restored = std::mem::take(&mut self.model.demo_unprobed_agents);
                self.model.agents = restored;
                if self.model.selected_agent_id.is_none() {
                    self.model.selected_agent_id =
                        self.model.agents.first().map(|a| a.agent_id.clone());
                }
            }
            self.model.agents_probed_override = Some(true);
            let toast = self
                .model
                .show_toast("已检测本机 Agent 配置目录", StatusTone::Live);
            cx.emit(StoreEvent::ToastShown(toast));
        } else {
            self.model.agents_probed_override = Some(true);
            self.send_command(Command::ProbeLocalAgents);
            let toast = self
                .model
                .show_toast("正在只读检测本机 Agent 配置目录…", StatusTone::Neutral);
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
    }

    /// 显式退出应用时向实时会话下发停止本机网关命令（不经过演示模式）。
    pub fn shutdown_daemon_now(&mut self) {
        if !self.model.is_demo() {
            self.send_command(Command::ShutdownDaemon);
        }
    }
}
