use std::collections::BTreeMap;

use zenpie_api::RequestTrace;

use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::matrix::{Capability, MatrixRow};

// ------------------------------------------------------------------ 能力资格单一判定引擎

/// 规范化 Agent 标识（去除 `agent-` 前缀、裁剪空白并转小写），使插件 id 与短 id 判定完全一致。
pub fn normalize_agent_id(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    trimmed
        .strip_prefix("agent-")
        .unwrap_or(&trimmed)
        .to_string()
}

/// 单个 Agent 接收某工具的资格判定结果（DESIGN.md 交互约定 #1）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EligibilityResult {
    /// 支持接收并同步该工具。
    Eligible,
    /// 不支持该组合，附事实原因（界面直接展示，不静默禁用或跳过）。
    Unsupported {
        /// 面向用户的正式中文原因说明（如 `"Zed 没有 Skills 机制"`）。
        reason: String,
    },
}

impl EligibilityResult {
    /// 是否可分配。
    pub fn is_eligible(&self) -> bool {
        matches!(self, Self::Eligible)
    }

    /// 不可分配时返回原因文本。
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Eligible => None,
            Self::Unsupported { reason } => Some(reason.as_str()),
        }
    }
}

/// 批量分配抽屉中因不支持而被跳过的单条组合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedAssignment {
    /// 工具 id。
    pub tool_id: String,
    /// 工具展示名。
    pub label: String,
    /// 所属能力类别。
    pub capability: Capability,
    /// 跳过原因（来自 [`CapabilityEligibility`]）。
    pub reason: String,
}

/// 批量分配抽屉中单个 Agent 的“已有 / 可分配 / 跳过原因”汇总（DESIGN.md 交互约定 #2）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchAgentEligibility {
    /// 规范化 Agent id。
    pub agent_id: String,
    /// 选中工具中可分配给该 Agent 的数量。
    pub eligible_count: usize,
    /// 在可分配工具中当前已分配给该 Agent 的数量。
    pub assigned_count: usize,
    /// 因不支持而跳过的条目与具体原因。
    pub skipped: Vec<SkippedAssignment>,
}

/// 全局唯一的能力资格判定引擎。
///
/// 工作台勾选网格、能力页 Agent 条与批量抽屉统一经由此结构或 [`check_tool_eligibility`] 判定，
/// 确保同一组合在全部视图中的结论和原因文案严格一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityEligibility {
    capability_overrides: BTreeMap<(String, Capability), String>,
    tool_overrides: BTreeMap<(String, Capability, String), String>,
}

impl Default for CapabilityEligibility {
    fn default() -> Self {
        let mut capability_overrides = BTreeMap::new();
        capability_overrides.insert(
            ("zed".to_string(), Capability::Skills),
            "Zed 没有 Skills 机制".to_string(),
        );
        capability_overrides.insert(
            ("dsh".to_string(), Capability::Skills),
            "Dsh 没有 Skills 机制".to_string(),
        );
        Self {
            capability_overrides,
            tool_overrides: BTreeMap::new(),
        }
    }
}

impl CapabilityEligibility {
    /// 创建内置官方规则的判定引擎。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加或覆写某 Agent 对整类能力的不支持原因。
    pub fn with_agent_capability_override(
        mut self,
        agent_id: impl Into<String>,
        capability: Capability,
        reason: impl Into<String>,
    ) -> Self {
        let norm = normalize_agent_id(&agent_id.into());
        self.capability_overrides
            .insert((norm, capability), reason.into());
        self
    }

    /// 追加或覆写某 Agent 对单个工具的不支持原因。
    pub fn with_tool_override(
        mut self,
        agent_id: impl Into<String>,
        capability: Capability,
        tool_id: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        let norm = normalize_agent_id(&agent_id.into());
        self.tool_overrides
            .insert((norm, capability, tool_id.into()), reason.into());
        self
    }

    /// 判定某 Agent 是否在机制上支持接收指定工具（不依赖瞬时接管开关）。
    pub fn check(
        &self,
        agent_id: &str,
        capability: Capability,
        tool_id: &str,
    ) -> EligibilityResult {
        let norm_agent = normalize_agent_id(agent_id);
        if norm_agent.is_empty() {
            return EligibilityResult::Unsupported {
                reason: "未指定 Agent 标识".to_string(),
            };
        }
        let norm_tool = tool_id.trim();
        if norm_tool.is_empty() {
            return EligibilityResult::Unsupported {
                reason: "未指定工具标识".to_string(),
            };
        }

        if let Some(reason) =
            self.tool_overrides
                .get(&(norm_agent.clone(), capability, norm_tool.to_string()))
        {
            return EligibilityResult::Unsupported {
                reason: reason.clone(),
            };
        }
        if let Some(reason) = self.capability_overrides.get(&(norm_agent, capability)) {
            return EligibilityResult::Unsupported {
                reason: reason.clone(),
            };
        }

        EligibilityResult::Eligible
    }

    /// 结合 Agent 当前同步策略（[`AgentSyncPolicy`]）进行判定。
    ///
    /// 先检查原生机制支持，再检查是否处于不接管模式或关闭了对应维度的同步。
    pub fn check_with_policy(
        &self,
        agent_id: &str,
        policy: &AgentSyncPolicy,
        capability: Capability,
        tool_id: &str,
    ) -> EligibilityResult {
        let base = self.check(agent_id, capability, tool_id);
        if !base.is_eligible() {
            return base;
        }
        if policy.mode == AgentOwnershipMode::Private {
            return EligibilityResult::Unsupported {
                reason: "该 Agent 当前为不接管模式，不参与分配".to_string(),
            };
        }
        match capability {
            Capability::Mcp if !policy.sync_mcp => EligibilityResult::Unsupported {
                reason: "该 Agent 已关闭 MCP 同步".to_string(),
            },
            Capability::Skills if !policy.sync_skills => EligibilityResult::Unsupported {
                reason: "该 Agent 已关闭 Skills 同步".to_string(),
            },
            _ => EligibilityResult::Eligible,
        }
    }

    /// 汇总批量多选工具对单个 Agent 的“已有 / 可分配 / 跳过原因”。
    pub fn summarize_batch(&self, agent_id: &str, rows: &[MatrixRow]) -> BatchAgentEligibility {
        let norm_agent = normalize_agent_id(agent_id);
        let mut eligible_count = 0usize;
        let mut assigned_count = 0usize;
        let mut skipped = Vec::new();

        for row in rows {
            match self.check(&norm_agent, row.capability, &row.assignment.id) {
                EligibilityResult::Eligible => {
                    eligible_count += 1;
                    if row.assignment.visible_to(Some(&norm_agent)) {
                        assigned_count += 1;
                    }
                }
                EligibilityResult::Unsupported { reason } => {
                    skipped.push(SkippedAssignment {
                        tool_id: row.assignment.id.clone(),
                        label: if row.assignment.label.is_empty() {
                            row.assignment.id.clone()
                        } else {
                            row.assignment.label.clone()
                        },
                        capability: row.capability,
                        reason,
                    });
                }
            }
        }

        BatchAgentEligibility {
            agent_id: norm_agent,
            eligible_count,
            assigned_count,
            skipped,
        }
    }
}

/// 顶层便捷函数：使用官方默认规则判定单个 `(agent_id, capability, tool_id)` 的分配资格。
pub fn check_tool_eligibility(
    agent_id: &str,
    capability: Capability,
    tool_id: &str,
) -> EligibilityResult {
    CapabilityEligibility::default().check(agent_id, capability, tool_id)
}

// ------------------------------------------------------------------ 真实事件 TPS 计算

/// 根据已完成 [`RequestTrace`] 记录计算滑动窗口 `[now_ms - window_ms, now_ms]` 内的真实 TPS。
///
/// 严格遵循 Real Event Rule：
/// - 仅统计 `kind == "inference"`、已完成且 `output_tokens > 0`、`total_ms > 0` 的请求；
/// - 单条生成耗时取 `total_ms - ttft_ms`（当 `ttft_ms` 缺失或大于等于 `total_ms` 时回退为 `total_ms`）；
/// - 窗口内无已完成推理事件或 `window_ms == 0` 时严格返回 `0.0`，不合成假读数。
pub fn compute_rolling_tps(traces: &[RequestTrace], now_ms: u64, window_ms: u64) -> f64 {
    if window_ms == 0 || traces.is_empty() {
        return 0.0;
    }
    let window_start = now_ms.saturating_sub(window_ms);
    let mut total_tokens: u128 = 0;
    let mut total_gen_ms: u128 = 0;

    for trace in traces {
        if trace.kind != "inference" || trace.total_ms == 0 {
            continue;
        }
        let Some(output_tokens) = trace.output_tokens.filter(|&t| t > 0) else {
            continue;
        };
        if trace.started_at_ms > now_ms {
            continue;
        }
        let completed_at_ms = trace.started_at_ms.saturating_add(trace.total_ms);
        if completed_at_ms < window_start || completed_at_ms > now_ms {
            continue;
        }

        let gen_ms = match trace.ttft_ms {
            Some(ttft) if ttft < trace.total_ms => trace.total_ms - ttft,
            _ => trace.total_ms,
        };
        if gen_ms == 0 {
            continue;
        }

        total_tokens = total_tokens.saturating_add(u128::from(output_tokens));
        total_gen_ms = total_gen_ms.saturating_add(u128::from(gen_ms));
    }

    if total_tokens == 0 || total_gen_ms == 0 {
        return 0.0;
    }

    (total_tokens as f64) / ((total_gen_ms as f64) / 1000.0)
}

/// 计算指定 Agent 在滑动窗口内的真实 TPS（供天体仪切换/悬停 Agent 预览读数使用）。
pub fn compute_agent_rolling_tps(
    traces: &[RequestTrace],
    agent_id: &str,
    now_ms: u64,
    window_ms: u64,
) -> f64 {
    let target = normalize_agent_id(agent_id);
    if target.is_empty() {
        return 0.0;
    }
    let filtered: Vec<RequestTrace> = traces
        .iter()
        .filter(|t| {
            t.agent
                .as_deref()
                .is_some_and(|a| normalize_agent_id(a) == target)
        })
        .cloned()
        .collect();
    compute_rolling_tps(&filtered, now_ms, window_ms)
}

/// 提取指定 Agent 最近一条真实推理请求的首字延迟（TTFT，毫秒）；无追踪记录时返回 `None`。
pub fn compute_agent_ttft_ms(traces: &[RequestTrace], agent_id: &str) -> Option<u32> {
    let target = normalize_agent_id(agent_id);
    if target.is_empty() {
        return None;
    }
    traces
        .iter()
        .filter(|t| {
            t.kind == "inference"
                && t.ttft_ms.is_some()
                && t.agent
                    .as_deref()
                    .is_some_and(|a| normalize_agent_id(a) == target)
        })
        .max_by_key(|t| t.started_at_ms)
        .and_then(|t| t.ttft_ms)
        .map(|ms| u32::try_from(ms).unwrap_or(u32::MAX))
}
