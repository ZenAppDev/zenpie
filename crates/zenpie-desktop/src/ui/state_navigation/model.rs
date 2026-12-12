//! 跨页导航、运行控制台、全局暂存台与 Harness 排序的纯 `DesktopModel` 状态转换与查询。

use std::collections::BTreeMap;

use zenpie_api::TraceHop;

use crate::agent_sync::AgentOwnershipMode;
use crate::demo::normalize_agent_id;
use crate::federation::TraceRow;
use crate::icons::agent_icon_path;
use crate::matrix::Capability;
use crate::prefs::WorkbenchToolsViewMode;
use crate::ui::components::{AgentChip, AgentChipState, StatusTone};
use crate::ui::shell::NavTab;
use crate::ui::state::{
    DesktopModel, DirtyAgentSummary, LastAppliedSyncNotice, NavReturnContext, RuntimeConsoleTab,
    TraceFilter, agent_short_label, apply_agent_visibility, sync_mcp_config_assignment,
};

/// 跨页返回栈最大深度。
const MAX_NAV_BACK_STACK: usize = 16;

/// 演示模式合成追踪行保留上限（防止长时运行演示窗口内存无限增长）。
const MAX_DEMO_TRACE_ROWS: usize = 120;

/// 统计单个 Agent 的策略与上次落盘基线之间的字段变更数量。
fn count_policy_field_diffs(
    current: &crate::agent_sync::AgentSyncPolicy,
    synced: Option<&crate::agent_sync::AgentSyncPolicy>,
) -> usize {
    let Some(base) = synced else {
        return 0;
    };
    let mut diffs = 0usize;
    if current.mode != base.mode {
        diffs += 1;
    }
    if current.sync_models != base.sync_models {
        diffs += 1;
    }
    if current.sync_mcp != base.sync_mcp {
        diffs += 1;
    }
    if current.sync_skills != base.sync_skills {
        diffs += 1;
    }
    if current.sync_rules != base.sync_rules {
        diffs += 1;
    }
    if current.default_model != base.default_model {
        diffs += 1;
    }
    if current.backup_model != base.backup_model {
        diffs += 1;
    }
    if current.reasoning_effort != base.reasoning_effort {
        diffs += 1;
    }
    diffs
}

impl DesktopModel {
    // ---------------------------------------------------------------- 1. Harness 排序与视图偏好

    /// 读取当前工作台能力区视图模式（`Grid / List / Tiles`）。
    pub const fn workbench_tools_view(&self) -> WorkbenchToolsViewMode {
        self.prefs.workbench_tools_view
    }

    /// 更新工作台能力区视图模式并写入 `DesktopPrefs`。
    pub fn set_workbench_tools_view(&mut self, mode: WorkbenchToolsViewMode) -> bool {
        if self.prefs.workbench_tools_view == mode {
            return false;
        }
        self.prefs.workbench_tools_view = mode;
        true
    }

    /// 按 `prefs.agent_order` 对 `self.agents` 执行稳定重排（新发现的 Agent 追加于末尾）。
    pub fn apply_prefs_agent_order(&mut self) {
        if self.prefs.agent_order.is_empty() || self.agents.len() <= 1 {
            return;
        }
        let mut rank: BTreeMap<String, usize> = BTreeMap::new();
        for (ix, raw_id) in self.prefs.agent_order.iter().enumerate() {
            let norm = normalize_agent_id(raw_id);
            if !norm.is_empty() {
                rank.entry(norm).or_insert(ix);
            }
        }
        let default_rank: BTreeMap<String, usize> = self
            .default_agent_order
            .iter()
            .enumerate()
            .map(|(ix, id)| (normalize_agent_id(id), ix))
            .collect();
        self.agents.sort_by_key(|agent| {
            let norm = normalize_agent_id(&agent.agent_id);
            let custom = rank.get(&norm).copied().unwrap_or(usize::MAX);
            let def = default_rank.get(&norm).copied().unwrap_or(usize::MAX);
            (custom, def, norm)
        });
    }

    /// 判断当前侧栏 Harness 顺序是否偏离默认发现顺序（用于控制「恢复默认排序」入口显隐）。
    pub fn has_custom_agent_order(&self) -> bool {
        if self.prefs.agent_order.is_empty() || self.default_agent_order.len() <= 1 {
            return false;
        }
        let current: Vec<&str> = self.agents.iter().map(|a| a.agent_id.as_str()).collect();
        let default_existing: Vec<&str> = self
            .default_agent_order
            .iter()
            .map(String::as_str)
            .filter(|id| current.contains(id))
            .collect();
        current.len() == default_existing.len() && current != default_existing
    }

    /// 将指定 `dragged_id` 拖拽重排至 `target_id` 之前或之后，并持久化至 `prefs.agent_order`。
    pub fn reorder_agent(&mut self, dragged_id: &str, target_id: &str, place_after: bool) -> bool {
        let norm_dragged = normalize_agent_id(dragged_id);
        let norm_target = normalize_agent_id(target_id);
        if norm_dragged.is_empty() || norm_target.is_empty() || norm_dragged == norm_target {
            return false;
        }
        let Some(from_ix) = self.agents.iter().position(|a| a.agent_id == norm_dragged) else {
            return false;
        };
        let Some(raw_target_ix) = self.agents.iter().position(|a| a.agent_id == norm_target) else {
            return false;
        };

        let item = self.agents.remove(from_ix);
        let adjusted_target = if from_ix < raw_target_ix {
            raw_target_ix - 1
        } else {
            raw_target_ix
        };
        let insert_ix = if place_after {
            (adjusted_target + 1).min(self.agents.len())
        } else {
            adjusted_target.min(self.agents.len())
        };
        let unchanged = insert_ix == from_ix;
        self.agents.insert(insert_ix, item);
        if unchanged {
            return false;
        }

        self.prefs.agent_order = self.agents.iter().map(|a| a.agent_id.clone()).collect();
        true
    }

    /// 按偏移量（`-1` 上移 / `+1` 下移）调整指定 Harness 顺序（供键盘 `⌥↑` / `⌥↓` 使用）。
    pub fn move_agent_by_offset(&mut self, agent_id: &str, delta: isize) -> bool {
        let norm = normalize_agent_id(agent_id);
        let Some(from_ix) = self.agents.iter().position(|a| a.agent_id == norm) else {
            return false;
        };
        let target_ix = from_ix as isize + delta;
        if target_ix < 0 || target_ix as usize >= self.agents.len() {
            return false;
        }
        let to_ix = target_ix as usize;
        if to_ix == from_ix {
            return false;
        }
        self.agents.swap(from_ix, to_ix);
        self.prefs.agent_order = self.agents.iter().map(|a| a.agent_id.clone()).collect();
        true
    }

    /// 恢复 Harness 默认发现顺序并清空 `prefs.agent_order`。
    pub fn reset_agent_order(&mut self) -> bool {
        if !self.has_custom_agent_order() && self.prefs.agent_order.is_empty() {
            return false;
        }
        let default_rank: BTreeMap<String, usize> = self
            .default_agent_order
            .iter()
            .enumerate()
            .map(|(ix, id)| (normalize_agent_id(id), ix))
            .collect();
        self.agents.sort_by_key(|a| {
            let norm = normalize_agent_id(&a.agent_id);
            (default_rank.get(&norm).copied().unwrap_or(usize::MAX), norm)
        });
        self.prefs.agent_order.clear();
        self.show_toast("已恢复默认 Agent 排序", StatusTone::Neutral);
        true
    }

    // ---------------------------------------------------------------- 2. 全画布运行控制台与跨页返回栈

    /// 当前全画布运行控制台是否处于打开状态。
    pub const fn is_runtime_console_open(&self) -> bool {
        self.runtime_console_open
    }

    /// 运行控制台当前页内二级页签（`请求记录 | 运行日志`）。
    pub const fn runtime_console_tab(&self) -> RuntimeConsoleTab {
        self.runtime_console_tab
    }

    /// 取出并消费待聚焦滚入的请求 ID。
    pub fn take_focused_trace_request_id(&mut self) -> Option<String> {
        self.focused_trace_request_id.take()
    }

    /// 当前返回栈顶部来源页面标签（用于渲染 `← 返回工作台` 等具体文案；永不指向当前所在页面）。
    pub fn nav_return_label(&self) -> Option<&str> {
        let top = self.nav_back_stack.last()?;
        let same_surface = if self.runtime_console_open {
            top.runtime_console_tab.is_some()
        } else {
            top.runtime_console_tab.is_none() && top.tab == self.active_tab
        };
        if same_surface {
            return None;
        }
        Some(top.source_label.as_str())
    }

    /// 是否存在可原路返回的上下文记录。
    pub fn can_navigate_back(&self) -> bool {
        self.nav_return_label().is_some() || self.runtime_console_open
    }

    /// 将当前页面上下文压入返回栈（避免连续压入完全相同的顶层快照）。
    pub fn push_nav_return(&mut self) {
        let source_label = if self.runtime_console_open {
            "运行控制台".to_string()
        } else {
            self.active_tab.label().to_string()
        };
        let entry = NavReturnContext {
            tab: self.active_tab,
            runtime_console_tab: self
                .runtime_console_open
                .then_some(self.runtime_console_tab),
            selected_agent_id: self.selected_agent_id.clone(),
            models_drawer_pool: self.models_drawer_pool.clone(),
            capabilities_selected_ids: self.capabilities_selected_ids.clone(),
            capabilities_drawer_open: self.capabilities_drawer_open,
            source_label,
        };
        if self.nav_back_stack.last() == Some(&entry) {
            return;
        }
        self.nav_back_stack.push(entry);
        if self.nav_back_stack.len() > MAX_NAV_BACK_STACK {
            let excess = self.nav_back_stack.len() - MAX_NAV_BACK_STACK;
            self.nav_back_stack.drain(0..excess);
        }
    }

    /// 打开顶栏右侧状态胶囊承载的全画布「运行控制台」，可选定位并展开指定 `request_id`。
    pub fn open_runtime_console(
        &mut self,
        tab: RuntimeConsoleTab,
        focus_request_id: Option<String>,
    ) {
        if !self.runtime_console_open {
            self.push_nav_return();
        }
        self.close_all_right_drawers();
        self.command_palette_open = false;
        self.runtime_console_open = true;
        self.runtime_console_tab = tab;
        if let Some(req_id) = focus_request_id {
            if let Some(row) = self.trace_rows.iter().find(|r| r.request_id == req_id) {
                let hidden_by_filter = match self.trace_filter {
                    TraceFilter::All => false,
                    TraceFilter::Errors => !Self::trace_is_error(row),
                    TraceFilter::Fallback => !Self::trace_triggered_fallback(row),
                };
                if hidden_by_filter {
                    self.trace_filter = TraceFilter::All;
                }
            }
            self.expanded_trace_id = Some(req_id.clone());
            self.focused_trace_request_id = Some(req_id);
        }
    }

    /// 切换运行控制台页内二级页签（`请求记录 | 运行日志`）。
    pub fn set_runtime_console_tab(&mut self, tab: RuntimeConsoleTab) {
        self.runtime_console_tab = tab;
    }

    /// 关闭运行控制台并回到离开前的业务页签（若返回栈顶为非控制台则弹出还原）。
    pub fn close_runtime_console(&mut self) {
        self.runtime_console_open = false;
        if let Some(prev) = self.nav_back_stack.pop()
            && prev.runtime_console_tab.is_none()
        {
            self.active_tab = prev.tab;
            if let Some(aid) = prev.selected_agent_id
                && self.find_agent(&aid).is_some()
            {
                self.selected_agent_id = Some(aid);
            }
            self.models_drawer_pool = prev.models_drawer_pool;
            self.capabilities_selected_ids = prev.capabilities_selected_ids;
            self.capabilities_drawer_open = prev.capabilities_drawer_open;
        }
    }

    /// 切换运行控制台开合（顶栏右侧 `• 运行中` 胶囊点击动作）。
    pub fn toggle_runtime_console(&mut self) {
        if self.runtime_console_open {
            self.close_runtime_console();
        } else {
            self.open_runtime_console(RuntimeConsoleTab::Traces, None);
        }
    }

    /// 按返回栈还原上一页面现场（支持 `⌘[` 与 `← 返回`）。
    pub fn navigate_back(&mut self) -> bool {
        if let Some(prev) = self.nav_back_stack.pop() {
            self.close_all_right_drawers();
            self.command_palette_open = false;
            self.active_tab = prev.tab;
            if let Some(rt_tab) = prev.runtime_console_tab {
                self.runtime_console_open = true;
                self.runtime_console_tab = rt_tab;
            } else {
                self.runtime_console_open = false;
            }
            if let Some(aid) = prev.selected_agent_id
                && self.find_agent(&aid).is_some()
            {
                self.selected_agent_id = Some(aid);
            }
            self.models_drawer_pool = prev.models_drawer_pool;
            self.capabilities_selected_ids = prev.capabilities_selected_ids;
            self.capabilities_drawer_open = prev.capabilities_drawer_open;
            return true;
        }
        if self.runtime_console_open {
            self.runtime_console_open = false;
            return true;
        }
        false
    }

    /// 粗略 → 具体钻取：跳往「能力」页并打开指定能力（含 `"global-rules"`）的详情抽屉。
    pub fn open_capability_in_capabilities(&mut self, capability_id: &str) {
        if self.active_tab != NavTab::Capabilities || self.runtime_console_open {
            self.push_nav_return();
        }
        self.close_all_right_drawers();
        self.runtime_console_open = false;
        self.command_palette_open = false;
        self.active_tab = NavTab::Capabilities;
        self.select_single(capability_id);
        self.capabilities_drawer_open = true;
    }

    /// 粗略 → 具体钻取：跳往「工作台」并选中指定 Agent。
    pub fn open_agent_in_workbench(&mut self, agent_or_plugin_id: &str) {
        if self.active_tab != NavTab::Workbench || self.runtime_console_open {
            self.push_nav_return();
        }
        self.close_all_right_drawers();
        self.runtime_console_open = false;
        self.command_palette_open = false;
        self.active_tab = NavTab::Workbench;
        let _ = self.select_agent(agent_or_plugin_id);
    }

    /// 演示模式在发射天体仪路由时同步写入可检索的 `TraceRow`，确保点击天体仪任意调用记录必有详情。
    #[expect(
        clippy::too_many_arguments,
        reason = "Preserves public DesktopModel synthetic-trace API invoked by DesktopStore"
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
    ) {
        if !self.is_demo() {
            return;
        }
        if self.trace_rows.iter().any(|r| r.request_id == request_id) {
            return;
        }
        let hops = if is_tool {
            vec![TraceHop {
                target: "mcp".into(),
                plugin: Some("mcp-hub".into()),
                provider: None,
                peer_id: None,
                model: Some(target.clone()),
                outcome: "ok".into(),
                status: Some(200),
                latency_ms,
                detail: None,
                upstream_protocol: None,
                translated: false,
                translation_warnings: Vec::new(),
            }]
        } else if is_warn {
            vec![
                TraceHop {
                    target: "provider".into(),
                    plugin: Some(format!("provider-{provider}")),
                    provider: Some(provider.clone()),
                    peer_id: None,
                    model: Some(target.clone()),
                    outcome: "rate_limited".into(),
                    status: Some(429),
                    latency_ms: (latency_ms / 3).max(12),
                    detail: Some("主密钥 429 冷却，已自动切换备用通道".into()),
                    upstream_protocol: None,
                    translated: false,
                    translation_warnings: Vec::new(),
                },
                TraceHop {
                    target: "provider".into(),
                    plugin: Some("provider-openai".into()),
                    provider: Some("openai".into()),
                    peer_id: None,
                    model: Some(target.clone()),
                    outcome: "ok".into(),
                    status: Some(200),
                    latency_ms: latency_ms.saturating_sub((latency_ms / 3).max(12)),
                    detail: None,
                    upstream_protocol: None,
                    translated: false,
                    translation_warnings: Vec::new(),
                },
            ]
        } else {
            vec![TraceHop {
                target: "provider".into(),
                plugin: Some(format!("provider-{provider}")),
                provider: Some(provider.clone()),
                peer_id: None,
                model: Some(target.clone()),
                outcome: "ok".into(),
                status: Some(200),
                latency_ms,
                detail: None,
                upstream_protocol: None,
                translated: false,
                translation_warnings: Vec::new(),
            }]
        };
        let row_provider = if is_tool {
            "MCP".to_string()
        } else if is_warn {
            "openai".to_string()
        } else {
            provider
        };
        let chain = if is_warn {
            format!("{agent_label} → 本机 → 主通道 429 → openai 200·{latency_ms}ms")
        } else if is_tool {
            format!("{agent_label} → 本机 → MCP Hub 200·{latency_ms}ms")
        } else {
            format!("{agent_label} → 本机 → {row_provider} 200·{latency_ms}ms")
        };
        let row = TraceRow {
            request_id: request_id.clone(),
            started_at_ms,
            kind: if is_tool {
                "mcp".to_string()
            } else {
                "inference".to_string()
            },
            agent: agent_label,
            key_id: None,
            target: target.clone(),
            protocol: (!is_tool).then(|| "anthropic".to_string()),
            upstream_protocol: None,
            translated: false,
            translation_warnings: Vec::new(),
            actual_model: Some(target),
            served_model: None,
            reasoning_effort: None,
            provider: row_provider,
            status: 200,
            ttft_ms: (!is_tool).then_some(latency_ms),
            total_ms: latency_ms,
            input_tokens: (!is_tool).then_some(1_240),
            output_tokens: (!is_tool).then_some(312),
            reasoning_tokens: None,
            reasoning_observed: false,
            cache_read_tokens: None,
            cache_write_tokens: None,
            stop_reason: (!is_tool).then(|| "end_turn".to_string()),
            tools_offered: None,
            tool_calls: Vec::new(),
            web_search_requests: None,
            web_search_mode: None,
            error_summary: None,
            chain,
            hops,
            cross_zone_fallback: false,
            linked: true,
        };
        self.trace_rows.insert(0, row);
        if self.trace_rows.len() > MAX_DEMO_TRACE_ROWS {
            self.trace_rows.truncate(MAX_DEMO_TRACE_ROWS);
        }
        self.seen_trace_ids.insert(request_id);
    }

    // ---------------------------------------------------------------- 3. 全局插件页详情抽屉

    /// 当前顶层插件页打开的详情抽屉插件 ID。
    pub fn plugins_drawer_id(&self) -> Option<&str> {
        self.plugins_drawer_id.as_deref()
    }

    /// 打开顶层插件页指定插件的详情抽屉（支持点同一行收起）。
    pub fn click_plugin_row(&mut self, plugin_id: &str) {
        if self.plugins_drawer_id.as_deref() == Some(plugin_id) {
            self.plugins_drawer_id = None;
        } else {
            self.close_all_right_drawers();
            self.plugins_drawer_id = Some(plugin_id.to_string());
            self.selected_plugin_ui_id = Some(plugin_id.to_string());
        }
    }

    /// 打开或切换顶层插件页「订阅源管理」右侧抽屉（经全局单抽屉互斥底座关闭其他抽屉）。
    pub fn open_plugin_sources_drawer(&mut self) {
        if self.plugin_sources_drawer_open {
            return;
        }
        self.close_all_right_drawers();
        self.plugin_sources_drawer_open = true;
    }

    /// 打开顶层插件页「官方目录」右侧抽屉（经全局单抽屉互斥底座关闭其他抽屉）。
    pub fn open_plugin_catalog_drawer(&mut self) {
        if self.plugin_catalog_drawer_open {
            return;
        }
        self.close_all_right_drawers();
        self.plugin_catalog_drawer_open = true;
    }

    /// 关闭顶层插件页详情、订阅源或官方目录抽屉。
    pub fn close_plugin_drawer(&mut self) {
        self.plugins_drawer_id = None;
        self.plugin_sources_drawer_open = false;
        self.plugin_catalog_drawer_open = false;
        self.invalidate_install_preview();
        self.pending_danger_confirm = None;
    }

    // ---------------------------------------------------------------- 4. 全局规则作为「能力 · 规则」分类

    /// 切换指定 Agent 是否同步全局指令（`AGENTS.md`），双向映射 `agent.policy.sync_rules`。
    pub fn toggle_agent_global_rules_sync(
        &mut self,
        agent_or_plugin_id: &str,
    ) -> Option<(String, crate::agent_sync::AgentSyncPolicy, bool)> {
        let norm = normalize_agent_id(agent_or_plugin_id);
        let agent = self
            .agents
            .iter_mut()
            .find(|a| a.agent_id == norm || a.plugin_id == agent_or_plugin_id)?;
        let next_enabled = !agent.policy.sync_rules;
        agent.policy.sync_rules = next_enabled;
        let plugin_id = agent.plugin_id.clone();
        let agent_name = agent.name.clone();
        let policy = agent.policy.clone();

        let synced_same = self
            .synced_policies
            .get(&norm)
            .is_some_and(|base| *base == policy);
        agent.pending_sync =
            !synced_same || self.global_rules.content != self.synced_global_rules_content;

        self.recompute_pending_assignments();
        self.mark_event_lit(format!("rules:{norm}"));
        let verb = if next_enabled {
            "已启用全局指令同步"
        } else {
            "已关闭全局指令同步"
        };
        self.show_toast(format!("{verb}（{agent_name}）"), StatusTone::Neutral);
        Some((plugin_id, policy, next_enabled))
    }

    /// 生成「全局指令（`AGENTS.md`）」行在能力页 `AgentStrip` 中的芯片列表（严格按侧栏自定义排序）。
    pub fn global_rules_agent_chips(&self) -> Vec<AgentChip> {
        self.managed_agents()
            .into_iter()
            .map(|agent| {
                let desired = agent.policy.sync_rules;
                let synced = self
                    .synced_policies
                    .get(&agent.agent_id)
                    .map_or(desired, |p| p.sync_rules);
                let rules_text_dirty = self
                    .synced_rules_by_agent
                    .get(&agent.agent_id)
                    .map(String::as_str)
                    != Some(self.global_rules.content.as_str());
                let state = match (desired, synced) {
                    (true, true) => {
                        if rules_text_dirty {
                            AgentChipState::PendingWrite
                        } else {
                            AgentChipState::Assigned
                        }
                    }
                    (true, false) => AgentChipState::PendingWrite,
                    (false, true) => AgentChipState::PendingRemove,
                    (false, false) => AgentChipState::Unassigned,
                };
                AgentChip::new(
                    agent.agent_id.clone(),
                    agent_short_label(&agent.agent_id, &agent.name),
                    agent.name.clone(),
                    state,
                )
                .icon_path(agent_icon_path(&agent.plugin_id))
            })
            .collect()
    }

    // ---------------------------------------------------------------- 5. 全局悬浮暂存台（Staging）聚合

    /// 最近一次落盘完成态通知。
    pub fn last_applied_sync(&self) -> Option<&LastAppliedSyncNotice> {
        self.last_applied_sync.as_ref()
    }

    /// 清除最近一次落盘完成态通知（4s 超时或用户点关闭后调用）。
    pub fn clear_last_applied_sync(&mut self) {
        self.last_applied_sync = None;
    }

    /// 汇总当前存在未落盘原生配置变更的全部脏 Agent（按工作台侧栏顺序排列）。
    pub fn dirty_agents_summary(&self) -> Vec<DirtyAgentSummary> {
        let mut out = Vec::new();
        for agent in &self.agents {
            let synced_policy = self.synced_policies.get(&agent.agent_id);
            let policy_diffs = count_policy_field_diffs(&agent.policy, synced_policy);
            let is_unsync = !agent.is_managed()
                && synced_policy.is_some_and(|p| p.mode != AgentOwnershipMode::Private);
            let assignment_diffs = if agent.is_managed() {
                self.agent_pending_count(&agent.agent_id)
            } else {
                0
            };
            let agent_rules_dirty = self
                .synced_rules_by_agent
                .get(&agent.agent_id)
                .map(String::as_str)
                != Some(self.global_rules.content.as_str());
            let rules_diff =
                usize::from(agent.is_managed() && agent.policy.sync_rules && agent_rules_dirty);
            let has_drift = self
                .sync_diff_modal
                .as_ref()
                .is_some_and(|m| m.agent_id == agent.agent_id && m.drift_path.is_some())
                || (self.sync_drift_path.is_some()
                    && self.selected_agent_id.as_deref() == Some(agent.agent_id.as_str()));

            let raw_total = assignment_diffs + policy_diffs + rules_diff;
            let is_dirty = raw_total > 0
                || (agent.is_managed() && agent.pending_sync)
                || is_unsync
                || has_drift;
            if is_dirty {
                out.push(DirtyAgentSummary {
                    agent_id: agent.agent_id.clone(),
                    plugin_id: agent.plugin_id.clone(),
                    name: agent.name.clone(),
                    change_count: raw_total.max(1),
                    is_unsync,
                    has_drift,
                });
            }
        }
        out
    }

    /// 全应用未落盘配置变更总项数（覆盖工具分配、模型/接管策略与全局指令改动）。
    pub fn total_staged_changes_count(&self) -> usize {
        self.dirty_agents_summary()
            .iter()
            .map(|d| d.change_count)
            .sum()
    }

    /// 一键撤销全部未写入原生配置文件的内存暂存变更（还原至上次已落盘的 `synced_*` 基线）。
    ///
    /// 返回需要同步回后端的 `(updated_matrix_rows, updated_agent_policies)`。
    pub fn discard_all_staged_changes(
        &mut self,
    ) -> (
        Vec<crate::matrix::MatrixRow>,
        Vec<(String, crate::agent_sync::AgentSyncPolicy)>,
    ) {
        let mut updated_policies = Vec::new();
        for agent in &mut self.agents {
            if let Some(base) = self.synced_policies.get(&agent.agent_id).cloned()
                && agent.policy != base
            {
                agent.policy = base.clone();
                updated_policies.push((agent.plugin_id.clone(), base));
            }
            agent.pending_sync = false;
        }

        let eligible_managed_all: Vec<String> = self
            .agents
            .iter()
            .filter(|a| a.is_managed())
            .map(|a| a.agent_id.clone())
            .collect();

        let mut updated_rows = Vec::new();
        for row in &mut self.matrix_rows {
            let mut row_changed = false;
            for agent_id in &eligible_managed_all {
                if !self
                    .eligibility
                    .check(agent_id, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let key = (agent_id.clone(), row.capability, row.assignment.id.clone());
                let synced = self.synced_assignments.get(&key).copied();
                let current = row.assignment.visible_to(Some(agent_id));
                if let Some(target_vis) = synced
                    && current != target_vis
                {
                    let eligible_for_row: Vec<String> = eligible_managed_all
                        .iter()
                        .filter(|aid| {
                            self.eligibility
                                .check(aid, row.capability, &row.assignment.id)
                                .is_eligible()
                        })
                        .cloned()
                        .collect();
                    apply_agent_visibility(
                        &mut row.assignment,
                        agent_id,
                        target_vis,
                        &eligible_for_row,
                    );
                    row_changed = true;
                }
            }
            if row_changed {
                if row.capability == Capability::Mcp {
                    sync_mcp_config_assignment(&mut self.mcp_config, &row.assignment);
                }
                updated_rows.push(row.clone());
            }
        }

        if self.global_rules.content != self.synced_global_rules_content {
            self.global_rules.content = self.synced_global_rules_content.clone();
            self.global_rules.bytes = self.global_rules.content.len();
        }
        for agent in &self.agents {
            self.synced_rules_by_agent.insert(
                agent.agent_id.clone(),
                self.synced_global_rules_content.clone(),
            );
        }
        self.clear_sync_drift_decisions();
        self.sync_diff_modal = None;
        self.recompute_pending_assignments();
        self.show_toast("已撤销全部未写入变更", StatusTone::Neutral);
        (updated_rows, updated_policies)
    }

    /// 若仍存在待写入的脏 Agent，则自动将 `sync_diff_modal` 切至首位待写入 Agent（供多 Agent 连续确认）。
    pub fn advance_sync_diff_to_next_dirty_agent(
        &mut self,
    ) -> Option<(String, crate::agent_sync::AgentSyncPolicy, bool)> {
        let next = self.dirty_agents_summary().into_iter().next()?;
        let (plugin_id, policy) = self.begin_plan_agent_sync(&next.agent_id, next.is_unsync)?;
        Some((plugin_id, policy, next.is_unsync))
    }
}
