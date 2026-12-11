//! 离线演示夹具（Normal / WorstCase）、能力资格单一判定引擎与真实事件 TPS 计算。
//!
//! 职责边界：
//! - [`CapabilityEligibility`] / [`check_tool_eligibility`] 为工作台、能力页与批量抽屉提供唯一的
//!   “Agent 能否接收某工具”判定真源（DESIGN.md 交互约定 #1）；
//! - [`DemoDataset`] 在无网关离线演示或 `break-ui` 极限压力测试下提供完整的 `Normal`、`WorstCase`、
//!   `empty` 与 `single_item` 数据集；
//! - [`compute_rolling_tps`] 仅按已完成 [`RequestTrace`] 真实 token 与耗时推导 TPS，空闲时严格返回 `0.0`。

use std::collections::BTreeSet;

use zenpie_api::PoolStatus;
#[cfg(test)]
use zenpie_api::RequestTrace;

#[cfg(test)]
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::diff_util::{PreviewDiff, diff_preview};
use crate::federation::{TraceRow, trace_row};
#[cfg(test)]
use crate::matrix::Capability;
use crate::matrix::MatrixRow;
#[cfg(test)]
use crate::session::{LiveAgentRow, LiveOverview};

mod dataset_minimal;
mod dataset_normal;
mod dataset_normal_providers;
mod dataset_normal_traces;
mod dataset_worst;
mod eligibility;
mod fixtures;
mod types;

pub use dataset_worst::{WORST_CASE_LONG_MODEL_ID, WORST_CASE_UNBREAKABLE_MCP_URL};
pub use eligibility::{
    BatchAgentEligibility, CapabilityEligibility, EligibilityResult, SkippedAssignment,
    check_tool_eligibility, compute_agent_rolling_tps, compute_agent_ttft_ms, compute_rolling_tps,
    normalize_agent_id,
};
pub use types::{
    AssignmentSyncState, DemoAgent, DemoDataset, DemoKeyMeta, DemoMode, DemoSkillMeta,
    PendingAssignmentChange, PendingChangeKind,
};

/// 默认 TPS 滑动统计窗口（60 秒）。
pub const DEFAULT_TPS_WINDOW_MS: u64 = 60_000;

/// 离线演示数据的固定基准时间（2026-12-09T16:00:00Z），保证单测与截图完全确定。
pub const DEMO_REFERENCE_NOW_MS: u64 = 1_796_832_000_000;

impl DemoDataset {
    /// 按 [`DemoMode`] 构建完整数据集。
    pub fn for_mode(mode: DemoMode) -> Self {
        match mode {
            DemoMode::Normal => Self::normal(),
            DemoMode::WorstCase => Self::worst_case(),
            DemoMode::Empty => Self::empty(),
            DemoMode::Single => Self::single_item(),
        }
    }

    /// 构建零条目空状态数据集（用于验证空列表、空状态出路与 `0.0` TPS）。
    pub fn empty() -> Self {
        dataset_minimal::build_empty_dataset()
    }

    /// 构建单条目边界数据集（验证“1 项”单复数、单行列表与单节点天体仪）。
    pub fn single_item() -> Self {
        dataset_minimal::build_single_item_dataset()
    }

    /// 构建真实完整的离线演示基线数据集（`DemoMode::Normal`）。
    pub fn normal() -> Self {
        dataset_normal::build_normal_dataset()
    }

    /// 构建遵循 `break-ui` 规范的极限压力数据集（`DemoMode::WorstCase`）。
    pub fn worst_case() -> Self {
        dataset_worst::build_worst_case_dataset()
    }

    /// 返回 `(接管中的 Agent 数, 总 Agent 数)`，如正常模式下为 `(5, 6)`。
    pub fn managed_agent_count(&self) -> (usize, usize) {
        let managed = self.agents.iter().filter(|a| a.is_managed()).count();
        (managed, self.agents.len())
    }

    /// 待写入原生配置的变更条数（用于页头与导航提示点）。
    pub fn pending_change_count(&self) -> usize {
        self.pending_assignments.len()
    }

    /// 统一查询某个 `(agent_id, row)` 的归一化分配状态与不支持原因。
    ///
    /// 优先级：机制不支持（[`CapabilityEligibility`]）→ 待写入/待移除 → 已写入/未分配。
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

    /// 判断某个模型密钥池是否至少被一个接管中的 Agent 路由使用（用于“未使用”降级与天体仪激活过滤）。
    pub fn is_pool_used(&self, pool_name: &str) -> bool {
        let used_models: BTreeSet<&str> = self
            .agents
            .iter()
            .filter(|a| a.is_managed())
            .filter_map(|a| {
                a.policy
                    .default_model
                    .as_deref()
                    .or(self.router_config.default_route.as_deref())
            })
            .collect();

        for route in &self.router_config.routes {
            if !used_models.contains(route.name.as_str()) {
                continue;
            }
            for cand in &route.candidates {
                let cand_pool = cand.pool.as_deref().or(cand.provider.as_deref());
                if cand_pool == Some(pool_name) {
                    return true;
                }
            }
        }
        false
    }

    /// 返回当前处于激活状态的模型密钥池列表（至少被一个接管中 Agent 使用）。
    pub fn active_pools(&self) -> Vec<&PoolStatus> {
        self.keypools
            .iter()
            .filter(|kp| self.is_pool_used(&kp.pool))
            .collect()
    }

    /// 计算整体滑动窗口 TPS。
    pub fn rolling_tps(&self, window_ms: u64) -> f64 {
        compute_rolling_tps(&self.traces, self.now_ms, window_ms)
    }

    /// 计算单个 Agent 的滑动窗口 TPS。
    pub fn agent_rolling_tps(&self, agent_id: &str, window_ms: u64) -> f64 {
        compute_agent_rolling_tps(&self.traces, agent_id, self.now_ms, window_ms)
    }

    /// 提取单个 Agent 最近一次推理请求的首字延迟（TTFT，毫秒）。
    pub fn agent_ttft_ms(&self, agent_id: &str) -> Option<u32> {
        compute_agent_ttft_ms(&self.traces, agent_id)
    }

    /// 获取指定 Agent 插件的结构化行级 Diff 预览。
    pub fn preview_diff(&self, plugin_id: &str) -> Option<PreviewDiff> {
        self.previews.get(plugin_id).map(diff_preview)
    }

    /// 导出无头会话层 [`LiveAgentRow`] 列表。
    #[cfg(test)]
    pub(crate) fn to_live_agents(&self) -> Vec<LiveAgentRow> {
        self.agents
            .iter()
            .map(DemoAgent::to_live_agent_row)
            .collect()
    }

    /// 导出无头会话层 [`LiveOverview`] 概览。
    #[cfg(test)]
    pub(crate) fn to_live_overview(&self) -> LiveOverview {
        LiveOverview {
            status: self.gateway_status.clone(),
        }
    }

    /// 将追踪记录转换为前端展示行 [`TraceRow`]。
    pub fn to_trace_rows(&self) -> Vec<TraceRow> {
        self.traces.iter().map(|t| trace_row(t, &[])).collect()
    }
}

#[cfg(test)]
mod tests;
