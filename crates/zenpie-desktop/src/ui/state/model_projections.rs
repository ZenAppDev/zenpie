//! `DesktopModel` 领域派生投影（分配状态、计量竖条、导航徽标、天体仪与滑动窗口 TPS）。

use zenpie_api::PoolStatus;

use super::helpers::{agent_short_label, key_health_status, push_unique};
use super::{BatchAgentRowSummary, DesktopModel, QUOTA_WARN_REMAINING_PCT};
use crate::demo::{
    AssignmentSyncState, DEFAULT_TPS_WINDOW_MS, EligibilityResult, PendingChangeKind,
    compute_agent_rolling_tps, compute_agent_ttft_ms, compute_rolling_tps, normalize_agent_id,
};
use crate::icons::agent_icon_path;
use crate::matrix::{Capability, MatrixRow, is_web_search_tool_id};
use crate::orrery::math::{
    AgentTakeoverMode, NodeStatus, OrreryAgentInput, OrreryKeyInput, OrreryPoolInput,
    OrrerySceneInput, OrreryToolInput, RouteRequest, ToolKind,
};
use crate::ui::components::{AgentChip, AgentChipState, KeySegmentState, StatusTone};
use crate::ui::shell::NavBadges;

impl DesktopModel {
    // ---------------------------------------------------------------- 领域投影与派生视图

    /// 统一查询某个 `(agent_id, row)` 的归一化分配状态与不支持原因。
    ///
    /// 工作台勾选网格与能力页 Agent 条共享此方法，保证同一组合的结论和文案严格一致。
    pub fn assignment_state(
        &self,
        agent_id: &str,
        row: &MatrixRow,
    ) -> (AssignmentSyncState, Option<String>) {
        let norm_agent = normalize_agent_id(agent_id);
        if let EligibilityResult::Unsupported { reason } =
            self.eligibility
                .check(&norm_agent, row.capability, &row.assignment.id)
        {
            return (AssignmentSyncState::Unsupported, Some(reason));
        }

        if let Some(pending) = self.pending_assignments.iter().find(|p| {
            normalize_agent_id(&p.agent_id) == norm_agent
                && p.capability == row.capability
                && p.tool_id == row.assignment.id
        }) {
            let state = match pending.kind {
                PendingChangeKind::Write => AssignmentSyncState::PendingWrite,
                PendingChangeKind::Remove => AssignmentSyncState::PendingRemove,
            };
            return (state, None);
        }

        if row.assignment.visible_to(Some(&norm_agent)) {
            (AssignmentSyncState::Synced, None)
        } else {
            (AssignmentSyncState::Unassigned, None)
        }
    }

    /// 为能力页某一行投影 `AgentStrip` 所需的芯片序列（仅包含已接管 Agent，按侧栏顺序）。
    pub fn capability_agent_chips(&self, row: &MatrixRow) -> Vec<AgentChip> {
        self.managed_agents()
            .into_iter()
            .map(|agent| {
                let (sync_state, reason) = self.assignment_state(&agent.agent_id, row);
                let chip_state = match sync_state {
                    AssignmentSyncState::Synced => AgentChipState::Assigned,
                    AssignmentSyncState::Unassigned => AgentChipState::Unassigned,
                    AssignmentSyncState::PendingWrite => AgentChipState::PendingWrite,
                    AssignmentSyncState::PendingRemove => AgentChipState::PendingRemove,
                    AssignmentSyncState::Unsupported => AgentChipState::Unsupported(
                        reason
                            .unwrap_or_else(|| "当前 Agent 不支持该能力".to_string())
                            .into(),
                    ),
                };
                AgentChip::new(
                    agent.agent_id.clone(),
                    agent_short_label(&agent.agent_id, &agent.name),
                    agent.name.clone(),
                    chip_state,
                )
                .icon_path(agent_icon_path(&agent.agent_id))
            })
            .collect()
    }

    /// 计算能力页批量分配抽屉中每个已接管 Agent 的“已有 / 可分配 / 跳过原因”汇总。
    ///
    /// 遵循 `DESIGN.md` Interaction Convention #2：不预选，显式展示全部跳过原因。
    pub fn capabilities_batch_summary(&self) -> Vec<BatchAgentRowSummary> {
        let selected_rows: Vec<MatrixRow> = self
            .capabilities_selected_ids
            .iter()
            .filter_map(|id| self.find_matrix_row_by_id(id).cloned())
            .collect();

        self.managed_agents()
            .into_iter()
            .map(|agent| {
                let eligibility = self
                    .eligibility
                    .summarize_batch(&agent.agent_id, &selected_rows);
                BatchAgentRowSummary {
                    agent_id: agent.agent_id.clone(),
                    agent_name: agent.name.clone(),
                    short_label: agent_short_label(&agent.agent_id, &agent.name),
                    eligibility,
                }
            })
            .collect()
    }

    /// 解析模型名称（经 `router_config.aliases`）并列出承接该模型的候选密钥池名称。
    pub fn pools_for_model(&self, model_name: &str) -> Vec<String> {
        let resolved = self
            .router_config
            .aliases
            .get(model_name)
            .map_or(model_name, String::as_str);

        let mut pools = Vec::new();
        for route in &self.router_config.routes {
            if route.name != resolved && route.name != model_name {
                continue;
            }
            for cand in &route.candidates {
                if let Some(pool) = cand.pool.as_deref().or(cand.provider.as_deref()) {
                    push_unique(&mut pools, pool);
                }
            }
        }
        pools
    }

    /// 判断某个模型密钥池是否至少被一个已接管 Agent 路由使用。
    pub fn is_pool_used(&self, pool_name: &str) -> bool {
        for agent in self.managed_agents() {
            if self.pools_for_agent(agent).iter().any(|p| p == pool_name) {
                return true;
            }
        }
        false
    }

    /// 返回当前至少被一个已接管 Agent 使用的激活密钥池列表。
    pub fn active_pools(&self) -> Vec<&PoolStatus> {
        self.keypools
            .iter()
            .filter(|kp| self.is_pool_used(&kp.pool))
            .collect()
    }

    /// 查询密钥池的人类可读名称（优先取供应商能力或模型目录标签，回退池名）。
    pub fn pool_label(&self, pool_name: &str) -> String {
        if let Some(cap) = self
            .provider_capabilities
            .iter()
            .find(|p| p.provider_id == pool_name)
            && !cap.name.trim().is_empty()
        {
            return cap.name.clone();
        }
        if let Some(entry) = self
            .provider_models
            .providers
            .iter()
            .find(|p| p.pool == pool_name || p.provider_id == pool_name)
            && !entry.label.trim().is_empty()
        {
            return entry.label.clone();
        }
        pool_name.to_string()
    }

    /// 计算单个密钥池的计量竖条段状态（工作台小号与模型页大号共用同一算法）。
    ///
    /// 遵循 `DESIGN.md` Meter Segments 规则：
    /// - 故障转移（`failover`）：仅当前承接请求的 1 把健康密钥实心，其余健康备用密钥变淡；
    /// - 均衡轮询（`round_robin` 等）：全部可用健康密钥均为实心；
    /// - 停用为空心，限流为 `warn`，错误为 `err`。
    pub fn pool_meter_segments(&self, pool: &PoolStatus) -> Vec<KeySegmentState> {
        let is_failover = pool.strategy.eq_ignore_ascii_case("failover");

        // 确定故障转移模式下主承接密钥（优先 is_primary_active 且健康，否则取优先级最高的健康密钥）
        let primary_key_id: Option<u64> = if is_failover {
            pool.keys
                .iter()
                .filter(|k| {
                    let disabled = self
                        .key_meta(&pool.plugin, &pool.pool, k.id)
                        .is_some_and(|m| m.disabled);
                    !disabled && key_health_status(k) == NodeStatus::Neutral
                })
                .min_by_key(|k| {
                    let marked_primary = self
                        .key_meta(&pool.plugin, &pool.pool, k.id)
                        .is_some_and(|m| m.is_primary_active);
                    (u8::from(!marked_primary), k.priority, k.id)
                })
                .map(|k| k.id)
        } else {
            None
        };

        pool.keys
            .iter()
            .map(|k| {
                let disabled = self
                    .key_meta(&pool.plugin, &pool.pool, k.id)
                    .is_some_and(|m| m.disabled);
                if disabled {
                    return KeySegmentState::Disabled;
                }
                match key_health_status(k) {
                    NodeStatus::Err => KeySegmentState::Error,
                    NodeStatus::Warn => KeySegmentState::RateLimited,
                    NodeStatus::Neutral | NodeStatus::Live => {
                        if is_failover && primary_key_id != Some(k.id) {
                            KeySegmentState::Standby
                        } else {
                            KeySegmentState::Active
                        }
                    }
                }
            })
            .collect()
    }

    /// 统计单个密钥池的 `(可用健康密钥数, 总密钥数)`。
    pub fn pool_available_key_counts(&self, pool: &PoolStatus) -> (usize, usize) {
        let available = pool
            .keys
            .iter()
            .filter(|k| {
                let disabled = self
                    .key_meta(&pool.plugin, &pool.pool, k.id)
                    .is_some_and(|m| m.disabled);
                !disabled && key_health_status(k) == NodeStatus::Neutral
            })
            .count();
        (available, pool.keys.len())
    }

    /// 计算单个密钥池的对象级状态色（Object-Scoped Status Rule）。
    pub fn pool_status_tone(&self, pool: &PoolStatus) -> NodeStatus {
        let mut has_warn = false;
        let mut enabled_count = 0usize;
        let mut healthy_count = 0usize;

        for k in &pool.keys {
            let disabled = self
                .key_meta(&pool.plugin, &pool.pool, k.id)
                .is_some_and(|m| m.disabled);
            if disabled {
                continue;
            }
            enabled_count += 1;
            match key_health_status(k) {
                NodeStatus::Err => return NodeStatus::Err,
                NodeStatus::Warn => has_warn = true,
                NodeStatus::Neutral | NodeStatus::Live => healthy_count += 1,
            }
        }

        if !pool.keys.is_empty() && enabled_count > 0 && healthy_count == 0 && !has_warn {
            return NodeStatus::Err;
        }
        if has_warn || self.is_provider_quota_low(&pool.pool) {
            return NodeStatus::Warn;
        }
        NodeStatus::Neutral
    }

    /// 判断指定供应商配额是否低于 45% 警示线。
    pub fn is_provider_quota_low(&self, provider_or_pool: &str) -> bool {
        let Some(entry) = self
            .provider_quotas
            .entries
            .iter()
            .find(|e| e.provider_id == provider_or_pool)
        else {
            return false;
        };
        let Some(quota) = &entry.quota else {
            return false;
        };
        quota.windows.iter().any(|w| {
            w.usage_percent
                .is_some_and(|used_pct| (100.0 - used_pct) < QUOTA_WARN_REMAINING_PCT)
        })
    }

    /// 计算顶部四个业务导航页签的待处理提示点（`NavBadges`）。
    pub fn nav_badges(&self) -> NavBadges {
        let has_pending_writes = self.total_staged_changes_count() > 0;

        let mut models_tone: Option<StatusTone> = None;
        for kp in &self.keypools {
            match self.pool_status_tone(kp) {
                NodeStatus::Err => {
                    models_tone = Some(StatusTone::Err);
                    break;
                }
                NodeStatus::Warn => {
                    models_tone = Some(StatusTone::Warn);
                }
                NodeStatus::Neutral | NodeStatus::Live => {}
            }
        }

        let has_plugin_notice = self.pending_approval.is_some()
            || self
                .local_plugins
                .installed
                .iter()
                .any(|p| !p.pending_reasons.is_empty());

        let mut badges = NavBadges::default();
        if has_pending_writes {
            badges.workbench = Some(StatusTone::Warn);
            badges.capabilities = Some(StatusTone::Warn);
        }
        badges.models = models_tone;
        if has_plugin_notice {
            badges.plugins = Some(StatusTone::Warn);
        }
        badges
    }

    // ---------------------------------------------------------------- 天体仪与 TPS 投影

    /// 直接由当前业务状态投影天体仪场景输入（[`OrrerySceneInput`]）。
    ///
    /// 保留完整 Agent / 密钥池 / 工具元数据，由 `orrery::math::project_active_scene` 按规格过滤未激活对象。
    pub fn orrery_scene_input(&self) -> OrrerySceneInput {
        let agents = self
            .agents
            .iter()
            .map(|agent| {
                let takeover = if agent.is_managed() {
                    AgentTakeoverMode::Managed
                } else {
                    AgentTakeoverMode::Unmanaged
                };
                let selected = self.selected_agent_id.as_deref() == Some(agent.agent_id.as_str());
                let pool_ids = self.pools_for_agent(agent);
                let enabled_tool_ids = self.enabled_tool_ids_for_agent(agent);

                OrreryAgentInput {
                    id: agent.agent_id.clone(),
                    label: agent.name.clone(),
                    takeover,
                    selected,
                    pool_ids,
                    enabled_tool_ids,
                }
            })
            .collect();

        let pools = self
            .keypools
            .iter()
            .map(|kp| {
                let status = self.pool_status_tone(kp);
                let keys = kp
                    .keys
                    .iter()
                    .map(|k| {
                        let disabled = self
                            .key_meta(&kp.plugin, &kp.pool, k.id)
                            .is_some_and(|m| m.disabled);
                        OrreryKeyInput {
                            id: format!("{}:{}", kp.pool, k.id),
                            enabled: !disabled,
                            status: key_health_status(k),
                        }
                    })
                    .collect();

                OrreryPoolInput {
                    id: kp.pool.clone(),
                    label: self.pool_label(&kp.pool),
                    status,
                    keys,
                }
            })
            .collect();

        let tools = self
            .matrix_rows
            .iter()
            .map(|row| {
                let kind = match row.capability {
                    Capability::Mcp => {
                        if is_web_search_tool_id(&row.assignment.id) {
                            ToolKind::WebSearch
                        } else {
                            ToolKind::Mcp
                        }
                    }
                    Capability::Skills => ToolKind::Skill,
                };
                let label = if row.assignment.label.trim().is_empty() {
                    row.assignment.id.clone()
                } else {
                    row.assignment.label.clone()
                };
                OrreryToolInput {
                    id: row.assignment.id.clone(),
                    label,
                    kind,
                }
            })
            .collect();

        OrrerySceneInput {
            agents,
            pools,
            tools,
        }
    }

    /// 全局 60 秒滑动窗口真实 TPS（遵循 Real Event Rule：无真实推理事件时严格返回 `0.0`）。
    pub fn current_tps(&self) -> f64 {
        compute_rolling_tps(&self.raw_traces, self.now_ms(), DEFAULT_TPS_WINDOW_MS)
    }

    /// 单个 Agent 在 60 秒滑动窗口内的真实 TPS（未接管或无推理追踪时返回 `0.0`）。
    pub fn agent_tps(&self, agent_id: &str) -> f64 {
        if self
            .find_agent(agent_id)
            .is_some_and(|agent| !agent.is_managed())
        {
            return 0.0;
        }
        compute_agent_rolling_tps(
            &self.raw_traces,
            agent_id,
            self.now_ms(),
            DEFAULT_TPS_WINDOW_MS,
        )
    }

    /// 单个 Agent 最近一条推理请求的首字延迟（TTFT，毫秒；未接管或无追踪时返回 `None`）。
    pub fn agent_ttft_ms(&self, agent_id: &str) -> Option<u32> {
        if self
            .find_agent(agent_id)
            .is_some_and(|agent| !agent.is_managed())
        {
            return None;
        }
        compute_agent_ttft_ms(&self.raw_traces, agent_id)
    }

    /// 将当前追踪窗口内最近的真实请求映射为天体仪 [`RouteRequest`] 列表（按时间由旧到新）。
    pub fn recent_orrery_routes(&self) -> Vec<RouteRequest> {
        self.raw_traces
            .iter()
            .enumerate()
            .filter_map(|(ix, trace)| self.trace_to_route_request((ix as u64) + 1, trace))
            .collect()
    }

    /// 取出并清空自上次调用后新到达的真实路由事件（供天体仪按事件驱动发射光点）。
    pub fn drain_new_orrery_routes(&mut self) -> Vec<RouteRequest> {
        std::mem::take(&mut self.pending_orrery_routes)
    }
}
