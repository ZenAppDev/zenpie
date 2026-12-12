//! `DesktopModel` 导航与跨页上下文跳转、能力页多选与键盘导航、双向工具分配与批量操作。

use super::helpers::{apply_agent_visibility, sync_mcp_config_assignment};
use super::{
    AssignmentToggleOutcome, BatchApplyReport, DesktopModel, RuntimeConsoleTab, SystemSection,
};
use crate::agent_sync::AgentSyncPolicy;
use crate::demo::{EligibilityResult, SkippedAssignment, normalize_agent_id};
use crate::matrix::Capability;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;

impl DesktopModel {
    // ---------------------------------------------------------------- 导航与跨页上下文跳转

    /// 单抽屉互斥底座：关闭所有右侧抽屉（含系统抽屉与三页全部详情/配置/接入抽屉），
    /// 保证任意时刻全应用最多只展开一个右侧抽屉，杜绝双抽屉叠加遮挡。
    pub(in crate::ui) fn invalidate_install_preview(&mut self) {
        self.install_preview_request_id = self.install_preview_request_id.wrapping_add(1);
        self.install_preview_loading = None;
    }

    pub(in crate::ui) fn close_all_right_drawers(&mut self) {
        self.system_drawer = None;
        self.models_drawer_pool = None;
        self.advanced_routing_drawer_open = false;
        self.custom_provider_drawer = None;
        self.oauth_flow = None;
        self.capabilities_drawer_open = false;
        self.search_drawer_open = false;
        self.intake_drawer = None;
        self.trace_drawer_open = false;
        self.plugins_drawer_id = None;
        self.plugin_sources_drawer_open = false;
        self.plugin_catalog_drawer_open = false;
        self.invalidate_install_preview();
        self.pending_danger_confirm = None;
    }

    /// 切换顶层页签（保留各页上下文，不清空另一页选中态；自动退出运行控制台并清空旧返回栈）。
    pub fn set_active_tab(&mut self, tab: NavTab) {
        self.active_tab = tab;
        self.runtime_console_open = false;
        self.system_drawer = None;
        self.pending_danger_confirm = None;
        self.nav_back_stack.clear();
    }

    /// 双入口上下文总线：从指定 Agent 跳往 `Models` 或 `Capabilities` 并请求聚焦其 44px 智能输入条。
    pub fn jump_to_intake_for_agent(&mut self, agent_id: &str, tab: NavTab) {
        let norm = normalize_agent_id(agent_id);
        self.intake_origin_agent = (!norm.is_empty()).then_some(norm);
        self.focus_intake_tab = Some(tab);
        self.close_all_right_drawers();
        self.runtime_console_open = false;
        self.command_palette_open = false;
        self.active_tab = tab;
    }

    /// `⌘K` 粘贴识别直通：排队粘贴内容并切换到目标页签聚焦输入条。
    pub fn queue_paste_payload(&mut self, payload: String, target_tab: NavTab) {
        self.queued_paste_payload = Some(payload);
        self.focus_intake_tab = Some(target_tab);
        self.close_all_right_drawers();
        self.runtime_console_open = false;
        self.command_palette_open = false;
        self.active_tab = target_tab;
    }

    /// 按优先级挑选待同步 Agent：`preferred_agent_id` → `intake_origin_agent` → `selected_agent_id` → 首个待写入 Agent。
    pub fn resolve_pending_sync_agent_id(
        &self,
        preferred_agent_id: Option<&str>,
    ) -> Option<String> {
        let dirty = self.dirty_agents_summary();
        let is_dirty = |raw: &str| -> Option<String> {
            let norm = normalize_agent_id(raw);
            dirty
                .iter()
                .find(|d| d.agent_id == norm)
                .map(|d| d.agent_id.clone())
        };

        preferred_agent_id
            .and_then(is_dirty)
            .or_else(|| self.intake_origin_agent.as_deref().and_then(is_dirty))
            .or_else(|| self.selected_agent_id.as_deref().and_then(is_dirty))
            .or_else(|| dirty.first().map(|d| d.agent_id.clone()))
    }

    /// 从任意页签立即为待写入 Agent 开启 `SyncDiffModal`（不强切页签，直接就地弹出确认面板）。
    pub fn open_pending_sync_diff(
        &mut self,
        preferred_agent_id: Option<&str>,
    ) -> Option<(String, AgentSyncPolicy)> {
        let target_id = self.resolve_pending_sync_agent_id(preferred_agent_id)?;
        let is_unsync = self
            .dirty_agents_summary()
            .into_iter()
            .find(|d| d.agent_id == target_id)
            .is_some_and(|d| d.is_unsync);
        self.command_palette_open = false;
        self.system_drawer = None;
        self.pending_danger_confirm = None;
        let _ = self.select_agent(&target_id);
        self.begin_plan_agent_sync(&target_id, is_unsync)
    }

    /// 在工作台选中指定 Agent（支持短 id 或插件 id）。
    pub fn select_agent(&mut self, agent_or_plugin_id: &str) -> bool {
        let Some(agent) = self.find_agent(agent_or_plugin_id) else {
            return false;
        };
        self.selected_agent_id = Some(agent.agent_id.clone());
        true
    }

    /// 跨页跳转（Interaction Convention #8）：点击工作台计量竖条或天体仪密钥池行星后，
    /// 切换到 `NavTab::Models` 并直接打开该供应商密钥池的详情抽屉。
    pub fn open_pool_in_models(&mut self, pool_id: &str) {
        if self.active_tab != NavTab::Models || self.runtime_console_open {
            self.push_nav_return();
        }
        let preserved_oauth = self
            .oauth_flow
            .as_ref()
            .is_some_and(|flow| flow.provider == pool_id)
            .then(|| self.oauth_flow.take())
            .flatten();
        self.close_all_right_drawers();
        self.runtime_console_open = false;
        self.active_tab = NavTab::Models;
        self.models_drawer_pool = Some(pool_id.to_string());
        self.oauth_flow = preserved_oauth;
    }

    /// 关闭模型页详情抽屉。
    pub fn close_models_drawer(&mut self) {
        self.models_drawer_pool = None;
        self.pending_danger_confirm = None;
    }

    /// 跨页跳转（Interaction Convention #8）：在能力页点击「预览 Diff」时，
    /// 选中对应 Agent、跳转至工作台并打开同步确认 Diff 模态。
    ///
    /// 返回 Live 模式需要发给后端的 `(plugin_id, policy)`；演示模式已同步就绪 `sync_diff_modal`。
    pub fn open_agent_diff(
        &mut self,
        agent_or_plugin_id: &str,
    ) -> Option<(String, AgentSyncPolicy)> {
        let norm = normalize_agent_id(agent_or_plugin_id);
        self.active_tab = NavTab::Workbench;
        self.system_drawer = None;
        self.command_palette_open = false;
        self.pending_danger_confirm = None;
        let _ = self.select_agent(&norm);
        self.begin_plan_agent_sync(&norm, false)
    }

    /// 打开指定次级系统抽屉（不新增顶层页签，并互斥关闭其它右侧抽屉）。
    pub fn open_system_drawer(&mut self, section: SystemSection) {
        self.close_all_right_drawers();
        self.system_drawer = Some(section);
        self.system_drawer_instant_swap = false;
        self.command_palette_open = false;
    }

    /// 打开指定次级系统抽屉并控制内容切换是否为 `0ms` 即时直切（供 `⌘K` 键盘直达使用）。
    pub fn open_system_drawer_with_instant_swap(
        &mut self,
        section: SystemSection,
        instant_swap: bool,
    ) {
        self.close_all_right_drawers();
        self.system_drawer = Some(section);
        self.system_drawer_instant_swap = instant_swap;
        self.command_palette_open = false;
    }

    /// 关闭次级系统抽屉。
    pub fn close_system_drawer(&mut self) {
        self.system_drawer = None;
        self.system_drawer_instant_swap = false;
        self.pending_danger_confirm = None;
    }

    /// 设置命令面板开关状态。
    pub fn set_command_palette_open(&mut self, open: bool) {
        self.command_palette_open = open;
    }

    /// 切换命令面板开关状态。
    pub fn toggle_command_palette(&mut self) {
        self.command_palette_open = !self.command_palette_open;
    }

    /// 严格按 `DESIGN.md` `The Topmost First Rule` 响应 `Esc`：
    /// 1. 命令面板 → 2. 危险二次确认 → 3. 同步 Diff 确认模态（或权限审批框）→ 4. 系统抽屉 → 5. 当前页详情抽屉。
    ///
    /// 返回 `true` 表示本层已消费 `Esc`，返回 `false` 表示当前无浮层可关。
    pub fn handle_escape(&mut self) -> bool {
        if self.command_palette_open {
            self.command_palette_open = false;
            return true;
        }
        if self.pending_danger_confirm.is_some() {
            self.pending_danger_confirm = None;
            return true;
        }
        if self.sync_diff_modal.is_some() {
            self.sync_diff_modal = None;
            return true;
        }
        if self.pending_approval.is_some() {
            self.pending_approval = None;
            return true;
        }
        if self.system_drawer.is_some() {
            self.system_drawer = None;
            return true;
        }
        if self.runtime_console_open {
            if self.runtime_console_tab == RuntimeConsoleTab::Traces
                && self.expanded_trace_id.is_some()
            {
                self.expanded_trace_id = None;
                return true;
            }
            self.close_runtime_console();
            return true;
        }
        // 关闭当前页可见详情抽屉；若当前页无抽屉但另一页有遗留抽屉时不误关隐藏上下文，
        // 仅针对当前激活页签关闭对应抽屉。
        match self.active_tab {
            NavTab::Models => {
                if self.oauth_flow.is_some() {
                    self.oauth_flow = None;
                    return true;
                }
                if self.custom_provider_drawer.is_some() {
                    self.custom_provider_drawer = None;
                    return true;
                }
                if self.advanced_routing_drawer_open {
                    self.advanced_routing_drawer_open = false;
                    return true;
                }
                if self.models_drawer_pool.is_some() {
                    self.models_drawer_pool = None;
                    return true;
                }
            }
            NavTab::Capabilities => {
                if self.intake_drawer.is_some() {
                    self.intake_drawer = None;
                    return true;
                }
                if self.search_drawer_open {
                    self.search_drawer_open = false;
                    return true;
                }
                if self.capabilities_drawer_open {
                    self.capabilities_drawer_open = false;
                    return true;
                }
            }
            NavTab::Workbench => {
                if self.trace_drawer_open {
                    self.trace_drawer_open = false;
                    return true;
                }
            }
            NavTab::Plugins => {
                if self.plugin_sources_drawer_open {
                    self.plugin_sources_drawer_open = false;
                    return true;
                }
                if self.plugin_catalog_drawer_open {
                    self.plugin_catalog_drawer_open = false;
                    return true;
                }
                if self.plugins_drawer_id.is_some() {
                    self.plugins_drawer_id = None;
                    return true;
                }
            }
        }
        false
    }

    // ---------------------------------------------------------------- 能力页多选与键盘导航

    /// 判断指定工具是否在能力页处于选中态。
    pub fn is_capability_selected(&self, id: &str) -> bool {
        self.capabilities_selected_ids.iter().any(|x| x == id)
    }

    /// 能力页当前是否处于多选批量模式（选中 ≥ 2 项）。
    pub fn is_capabilities_batch_mode(&self) -> bool {
        self.capabilities_selected_ids.len() > 1
    }

    /// 单选一项并更新 Shift 范围锚点（不主动改变抽屉开关状态）。
    pub fn select_single(&mut self, id: &str) {
        self.capabilities_selected_ids.clear();
        self.capabilities_selected_ids.push(id.to_string());
        self.capabilities_selection_anchor = Some(id.to_string());
        self.pending_danger_confirm = None;
    }

    /// 单击能力列表行（原生桌面语义）：
    /// - 点击未选中行或处于多选态：切换为单选该行并打开详情抽屉；
    /// - 再次点击当前唯一选中行：切换详情抽屉开合（符合 `DESIGN.md` Detail Drawer 关闭方式）。
    pub fn click_capability_row(&mut self, id: &str) {
        let same_sole =
            self.capabilities_selected_ids.len() == 1 && self.capabilities_selected_ids[0] == id;
        if same_sole && self.capabilities_drawer_open {
            self.capabilities_drawer_open = false;
            self.pending_danger_confirm = None;
        } else {
            self.close_all_right_drawers();
            self.select_single(id);
            self.capabilities_drawer_open = true;
        }
    }

    /// `⌘ + 单击` 增减一项选择（Interaction Convention #3）。
    pub fn toggle_select(&mut self, id: &str) {
        if let Some(pos) = self
            .capabilities_selected_ids
            .iter()
            .position(|existing| existing == id)
        {
            self.capabilities_selected_ids.remove(pos);
            if self.capabilities_selected_ids.is_empty() {
                self.capabilities_drawer_open = false;
                self.capabilities_selection_anchor = None;
            }
        } else {
            self.capabilities_selected_ids.push(id.to_string());
            self.capabilities_selection_anchor = Some(id.to_string());
            if self.capabilities_selected_ids.len() > 1 {
                self.close_all_right_drawers();
                self.capabilities_drawer_open = true;
            }
        }
        self.pending_danger_confirm = None;
    }

    /// `Shift + 单击` 按当前列表显示顺序选中连续区间（Interaction Convention #3）。
    pub fn select_range(&mut self, target_id: &str, visible_order: &[String]) {
        let Some(target_ix) = visible_order.iter().position(|id| id == target_id) else {
            self.select_single(target_id);
            return;
        };

        let anchor_ix = self
            .capabilities_selection_anchor
            .as_deref()
            .and_then(|a| visible_order.iter().position(|id| id == a))
            .or_else(|| {
                self.capabilities_selected_ids
                    .first()
                    .and_then(|first| visible_order.iter().position(|id| id == first))
            });

        let Some(anchor_ix) = anchor_ix else {
            self.select_single(target_id);
            return;
        };

        let (lo, hi) = if anchor_ix <= target_ix {
            (anchor_ix, target_ix)
        } else {
            (target_ix, anchor_ix)
        };
        self.capabilities_selected_ids = visible_order[lo..=hi].to_vec();
        if self.capabilities_selected_ids.len() > 1 {
            self.close_all_right_drawers();
            self.capabilities_drawer_open = true;
        }
        self.pending_danger_confirm = None;
    }

    /// 方向键 `↑` / `↓` 移动选择（Interaction Convention #3）：
    /// 仅移动选择，不主动打开抽屉；若抽屉已打开则保持打开并随新选中项原地切换内容。
    pub fn move_selection(&mut self, delta: isize, visible_order: &[String]) -> Option<String> {
        if visible_order.is_empty() {
            return None;
        }
        let current_ix = self
            .capabilities_selected_ids
            .last()
            .and_then(|id| visible_order.iter().position(|x| x == id));

        let next_ix = match current_ix {
            Some(ix) => {
                let raw = ix as isize + delta;
                raw.clamp(0, (visible_order.len() - 1) as isize) as usize
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    visible_order.len() - 1
                }
            }
        };

        let next_id = visible_order[next_ix].clone();
        self.capabilities_selected_ids.clear();
        self.capabilities_selected_ids.push(next_id.clone());
        self.capabilities_selection_anchor = Some(next_id.clone());
        Some(next_id)
    }

    /// 回车键打开能力抽屉（仅在已有选中项时生效，并互斥关闭其它右侧抽屉）。
    pub fn open_capabilities_drawer(&mut self) {
        if !self.capabilities_selected_ids.is_empty() {
            self.close_all_right_drawers();
            self.capabilities_drawer_open = true;
        }
    }

    /// 关闭能力详情 / 批量抽屉（保留列表选中项便于焦点回归）。
    pub fn close_capabilities_drawer(&mut self) {
        self.capabilities_drawer_open = false;
        self.pending_danger_confirm = None;
    }

    /// 清空能力页选中集合并关闭抽屉。
    pub fn clear_capabilities_selection(&mut self) {
        self.capabilities_selected_ids.clear();
        self.capabilities_selection_anchor = None;
        self.capabilities_drawer_open = false;
    }

    // ---------------------------------------------------------------- 双向工具分配与批量操作

    /// 切换单个 `(agent_id, capability, tool_id)` 的分配状态（工作台与能力页共用同一写入口）。
    pub fn toggle_tool_assignment(
        &mut self,
        agent_id: &str,
        capability: Capability,
        tool_id: &str,
    ) -> AssignmentToggleOutcome {
        let norm_agent = normalize_agent_id(agent_id);
        let current = match self
            .matrix_rows
            .iter()
            .find(|r| r.capability == capability && r.assignment.id == tool_id)
        {
            Some(row) => row.assignment.visible_to(Some(&norm_agent)),
            None => return AssignmentToggleOutcome::NotFound,
        };
        self.set_tool_assignment(&norm_agent, capability, tool_id, !current)
    }

    /// 显式设置单个 `(agent_id, capability, tool_id)` 的分配状态。
    pub fn set_tool_assignment(
        &mut self,
        agent_id: &str,
        capability: Capability,
        tool_id: &str,
        assign: bool,
    ) -> AssignmentToggleOutcome {
        let norm_agent = normalize_agent_id(agent_id);
        if let EligibilityResult::Unsupported { reason } =
            self.eligibility.check(&norm_agent, capability, tool_id)
        {
            self.show_toast(reason.clone(), StatusTone::Warn);
            return AssignmentToggleOutcome::Unsupported { reason };
        }

        let eligible_managed: Vec<String> = self
            .agents
            .iter()
            .filter(|a| {
                a.is_managed()
                    && self
                        .eligibility
                        .check(&a.agent_id, capability, tool_id)
                        .is_eligible()
            })
            .map(|a| a.agent_id.clone())
            .collect();

        let Some(row_ix) = self
            .matrix_rows
            .iter()
            .position(|r| r.capability == capability && r.assignment.id == tool_id)
        else {
            return AssignmentToggleOutcome::NotFound;
        };

        let updated_row = {
            let row = &mut self.matrix_rows[row_ix];
            apply_agent_visibility(&mut row.assignment, &norm_agent, assign, &eligible_managed);
            row.clone()
        };

        // 同步更新 mcp_config.assignments 镜像（避免双份副本漂移）
        if capability == Capability::Mcp {
            sync_mcp_config_assignment(&mut self.mcp_config, &updated_row.assignment);
        }

        self.recompute_pending_assignments();
        self.mark_event_lit(format!("assign:{norm_agent}:{tool_id}"));

        let (sync_state, _) = self.assignment_state(&norm_agent, &updated_row);
        let agent_name = self
            .find_agent(&norm_agent)
            .map_or_else(|| norm_agent.clone(), |a| a.name.clone());
        let tool_label = if updated_row.assignment.label.is_empty() {
            updated_row.assignment.id.clone()
        } else {
            updated_row.assignment.label.clone()
        };
        let action_text = if assign {
            "已分配"
        } else {
            "已取消分配"
        };
        self.show_toast(
            format!("{action_text} {tool_label}（{agent_name}）"),
            StatusTone::Neutral,
        );

        AssignmentToggleOutcome::Toggled {
            row: updated_row,
            assigned: assign,
            sync_state,
        }
    }

    /// 对能力页当前多选的工具执行一次批量分配或批量移除（Interaction Convention #2）。
    pub fn batch_assign_selected_to_agent(
        &mut self,
        agent_id: &str,
        assign: bool,
    ) -> BatchApplyReport {
        let norm_agent = normalize_agent_id(agent_id);
        let selected_ids = self.capabilities_selected_ids.clone();

        let mut applied_count = 0usize;
        let mut unchanged_count = 0usize;
        let mut skipped = Vec::new();
        let mut updated_rows = Vec::new();

        for tool_id in selected_ids {
            let Some(row_ix) = self
                .matrix_rows
                .iter()
                .position(|r| r.assignment.id == tool_id)
            else {
                continue;
            };
            let capability = self.matrix_rows[row_ix].capability;
            let label = if self.matrix_rows[row_ix].assignment.label.is_empty() {
                tool_id.clone()
            } else {
                self.matrix_rows[row_ix].assignment.label.clone()
            };

            if let EligibilityResult::Unsupported { reason } =
                self.eligibility.check(&norm_agent, capability, &tool_id)
            {
                skipped.push(SkippedAssignment {
                    tool_id,
                    label,
                    capability,
                    reason,
                });
                continue;
            }

            let already = self.matrix_rows[row_ix]
                .assignment
                .visible_to(Some(&norm_agent));
            if already == assign {
                unchanged_count += 1;
                continue;
            }

            let eligible_managed: Vec<String> = self
                .agents
                .iter()
                .filter(|a| {
                    a.is_managed()
                        && self
                            .eligibility
                            .check(&a.agent_id, capability, &tool_id)
                            .is_eligible()
                })
                .map(|a| a.agent_id.clone())
                .collect();

            let updated_row = {
                let row = &mut self.matrix_rows[row_ix];
                apply_agent_visibility(&mut row.assignment, &norm_agent, assign, &eligible_managed);
                row.clone()
            };
            if capability == Capability::Mcp {
                sync_mcp_config_assignment(&mut self.mcp_config, &updated_row.assignment);
            }
            updated_rows.push(updated_row);
            applied_count += 1;
        }

        if applied_count > 0 {
            self.recompute_pending_assignments();
            self.mark_event_lit(format!("batch:{norm_agent}"));
        }

        let agent_name = self
            .find_agent(&norm_agent)
            .map_or_else(|| norm_agent.clone(), |a| a.name.clone());
        let verb = if assign {
            "批量分配"
        } else {
            "批量移除"
        };
        let msg = if skipped.is_empty() {
            format!("已为 {agent_name} {verb} {applied_count} 项能力")
        } else {
            format!(
                "已为 {agent_name} {verb} {applied_count} 项能力，跳过 {} 项不支持",
                skipped.len()
            )
        };
        let tone = if skipped.is_empty() {
            StatusTone::Neutral
        } else {
            StatusTone::Warn
        };
        self.show_toast(msg, tone);

        BatchApplyReport {
            agent_id: norm_agent,
            assign,
            applied_count,
            unchanged_count,
            skipped,
            updated_rows,
        }
    }
}
