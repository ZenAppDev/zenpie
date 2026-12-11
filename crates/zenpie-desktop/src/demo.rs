//! 离线演示夹具（Normal / WorstCase）、能力资格单一判定引擎与真实事件 TPS 计算。
//!
//! 职责边界：
//! - [`CapabilityEligibility`] / [`check_tool_eligibility`] 为工作台、能力页与批量抽屉提供唯一的
//!   “Agent 能否接收某工具”判定真源（DESIGN.md 交互约定 #1）；
//! - [`DemoDataset`] 在无网关离线演示或 `break-ui` 极限压力测试下提供完整的 `Normal`、`WorstCase`、
//!   `empty` 与 `single_item` 数据集；
//! - [`compute_rolling_tps`] 仅按已完成 [`RequestTrace`] 真实 token 与耗时推导 TPS，空闲时严格返回 `0.0`。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use zenpie_agent::{FileChange, Preview, skills_discovery};
use zenpie_api::{
    ActionSpec, Assignment, CapabilityDiff, ConfigSchema, FieldKind, FieldSpec, InferenceModelItem,
    KeyPoolSpec, KeySummary, LoadMode, LogEntry, LogFileInfo, McpConfigDto,
    McpServerAuthHeaderInfo, McpServerInfo, ModelPolicyDto, ModelProviderOrigin, NetworkConfigDto,
    NetworkZone, PeerHealth, PeerInfo, PluginUiDescribe, PluginUpdateDiff, PoolKeyStatus,
    PoolStatus, ProtocolCapabilities, ProtocolConfig, ProtocolLossyMode, ProtocolPair,
    ProtocolStatus, ProviderCapabilityInfo, ProviderModelFetchStatus, ProviderModelItem,
    ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
    RegistryEntryInfo, RegistrySlot, RequestTrace, RouteDecisionTrace, RouterCandidateDto,
    RouterConfigDto, RouterRouteDto, SearchConfigDto, SearchSourceDto, SelectOption,
    Status as GatewayStatus, StatusItem, StatusTone as DeclStatusTone, StatusView, StorageStats,
    SyncConfigDto, SyncConflictItem, SyncStatus, Targets, TraceHop, ZoneProfile, mcp_registry,
};

use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy,
};
use crate::diff_util::{PreviewDiff, diff_preview};
use crate::federation::{TraceRow, trace_row};
use crate::matrix::{Capability, MatrixRow};
use crate::plugins::{
    ApprovalDialogModel, CatalogPluginRow, ExclusiveSlotRow, InstalledPluginRow,
    LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
};
#[cfg(test)]
use crate::session::{LiveAgentRow, LiveOverview};

/// 默认 TPS 滑动统计窗口（60 秒）。
pub const DEFAULT_TPS_WINDOW_MS: u64 = 60_000;

/// 离线演示数据的固定基准时间（2026-12-09T16:00:00Z），保证单测与截图完全确定。
pub const DEMO_REFERENCE_NOW_MS: u64 = 1_796_832_000_000;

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

// ------------------------------------------------------------------ 离线演示数据集模型

/// 演示与压力测试模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DemoMode {
    /// 平静健康的日常工作区基线数据（5 个接管 Agent 均已同步、1 个不接管、全部活跃密钥池健康）。
    #[default]
    Normal,
    /// `break-ui` 极限压力数据（120+ 字符模型 ID、不可断行 URL、CJK/emoji、200+ 条目、极值数字与空字段）。
    WorstCase,
    /// 零条目空状态数据集（验证空列表、空状态出路与 `0.0` TPS）。
    Empty,
    /// 单条目边界数据集（验证“1 项”单复数、单行列表与单节点天体仪）。
    Single,
}

impl DemoMode {
    /// 按开发期数据集切换顺序循环：`Normal -> WorstCase -> Empty -> Single -> Normal`。
    pub const fn next(self) -> Self {
        match self {
            Self::Normal => Self::WorstCase,
            Self::WorstCase => Self::Empty,
            Self::Empty => Self::Single,
            Self::Single => Self::Normal,
        }
    }
}

/// 待落盘的分配变更方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingChangeKind {
    /// 已在 ZenPie 启用，待写入 Agent 原生配置。
    Write,
    /// 已在 ZenPie 取消，待从 Agent 原生配置移除。
    Remove,
}

/// 单条待同步到 Agent 原生配置的分配变更记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAssignmentChange {
    /// 规范化 Agent id。
    pub agent_id: String,
    /// 所属能力类别。
    pub capability: Capability,
    /// 工具 id。
    pub tool_id: String,
    /// 写入或移除。
    pub kind: PendingChangeKind,
}

/// 单个 `(agent, tool)` 格子的归一化状态（工作台勾选格与能力页 Agent 条共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignmentSyncState {
    /// 已分配且已写入 Agent 原生配置。
    Synced,
    /// 未分配。
    Unassigned,
    /// 已分配，待写入 Agent 原生配置（显示 `warn` 方点）。
    PendingWrite,
    /// 已取消，待从 Agent 原生配置移除（显示 `warn` 方点）。
    PendingRemove,
    /// Agent 不支持该能力（显示短横线，悬停展示原因）。
    Unsupported,
}

/// 演示数据集中的本机 Agent 视图（与 `session::LiveAgentRow` 一一对应）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoAgent {
    /// 短标识（如 `"claude"`）。
    pub agent_id: String,
    /// 插件 id（如 `"agent-claude"`）。
    pub plugin_id: String,
    /// 界面展示名称。
    pub name: String,
    /// 插件版本。
    pub version: String,
    /// 插件是否已启用。
    pub active: bool,
    /// 最近一次同步快照 id。
    pub last_snapshot: Option<String>,
    /// 规则文件落点信息。
    pub rules_support: AgentRulesSupport,
    /// 只读探测到的私有配置状态。
    pub private_state: AgentPrivateState,
    /// 接管方式与分维度同步策略。
    pub policy: AgentSyncPolicy,
    /// 主原生配置文件虚拟路径（抽屉展示用）。
    pub config_path: Option<String>,
    /// 是否存在尚未落盘的变更。
    pub pending_sync: bool,
}

impl DemoAgent {
    /// 是否处于 ZenPie 接管中（非 `Private` 且插件激活）。
    pub fn is_managed(&self) -> bool {
        self.active && self.policy.mode != AgentOwnershipMode::Private
    }

    /// 转换为无头会话层的 [`LiveAgentRow`]。
    #[cfg(test)]
    pub(crate) fn to_live_agent_row(&self) -> LiveAgentRow {
        LiveAgentRow {
            plugin_id: self.plugin_id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            active: self.active,
            last_snapshot: self.last_snapshot.clone(),
            rules_support: self.rules_support.clone(),
            private_state: self.private_state.clone(),
            policy: self.policy.clone(),
        }
    }
}

/// KeyPool 中单把 API Key 的补充演示状态（用于计量竖条与详情抽屉）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DemoKeyMeta {
    /// 是否已停用（停用 Key 显示为空心竖条，不作为天体仪卫星出现）。
    pub disabled: bool,
    /// 累计请求数。
    pub requests: u64,
    /// 最近连通测试延迟（毫秒）。
    pub latency_ms: Option<u64>,
    /// 最近一次脱敏报错事实（如 429 限流）。
    pub last_error: Option<String>,
    /// 故障转移模式下是否为当前主承接 Key。
    pub is_primary_active: bool,
}

/// 静态/动态 Skill 的展示元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoSkillMeta {
    /// 稳定目录标识。
    pub id: String,
    /// 展示名。
    pub name: String,
    /// 简短摘要。
    pub summary: String,
    /// 源文件虚拟路径。
    pub source_path: String,
}

/// 完整的离线演示与压力测试数据集。
#[derive(Debug, Clone)]
pub struct DemoDataset {
    /// 当前数据集模式。
    pub mode: DemoMode,
    /// 固定参考时间戳（Unix 毫秒）。
    pub now_ms: u64,
    /// 网关运行状态。
    pub gateway_status: GatewayStatus,
    /// 本机 Agent 列表。
    pub agents: Vec<DemoAgent>,
    /// 供应商能力声明。
    pub providers: Vec<ProviderCapabilityInfo>,
    /// 供应商模型目录。
    pub provider_models: ProviderModelsResponse,
    /// 模型与工具密钥池列表。
    pub keypools: Vec<PoolStatus>,
    /// 每把密钥的补充指标，键为 `(plugin, pool, key_id)`。
    pub key_meta: BTreeMap<(String, String, u64), DemoKeyMeta>,
    /// 供应商配额与余额快照。
    pub provider_quotas: ProviderQuotaResponse,
    /// 已接入的远程 MCP 服务。
    pub mcp_servers: Vec<McpServerInfo>,
    /// 内置 MCP Hub 配置（含联网搜索源与三维分配）。
    pub mcp_config: McpConfigDto,
    /// 本机 Skills 列表。
    pub skills: Vec<DemoSkillMeta>,
    /// 统一能力分配矩阵（MCP + WebSearch + Skills）。
    pub matrix_rows: Vec<MatrixRow>,
    /// 已改状态但尚未写入原生配置的待同步变更。
    pub pending_assignments: Vec<PendingAssignmentChange>,
    /// 按 Agent 插件 id 索引的同步 Diff 预览。
    pub previews: BTreeMap<String, Preview>,
    /// 协议转换槽位运行状态。
    pub protocol_status: ProtocolStatus,
    /// 全局与按 Agent 模型策略。
    pub model_policy: ModelPolicyDto,
    /// 内置路由器配置。
    pub router_config: RouterConfigDto,
    /// 推理与 MCP 追踪记录（驱动天体仪与 TPS 读数）。
    pub traces: Vec<RequestTrace>,
    /// 能力资格判定引擎。
    pub eligibility: CapabilityEligibility,
    /// `/v1/models` 详细模型清单（含远程节点归属模型如 `hk-gpu/deepseek-r1`）。
    pub detailed_models: Vec<InferenceModelItem>,
    /// `provider-std` 自定义实例演示配置（供自定义供应商 CRUD 演示）。
    pub provider_std_settings: serde_json::Value,
    /// 演示模式 MCP 官方注册表检索夹具。
    pub demo_mcp_registry: Vec<mcp_registry::Listing>,
    /// 演示模式 skills.sh 搜索夹具。
    pub demo_skills_search: Vec<skills_discovery::SearchHit>,
    /// 演示模式 `SKILL.md` 只读审阅夹具（用于本地/GitHub Skill 导入审核流程）。
    pub demo_sample_skill_review: Option<Arc<skills_discovery::Review>>,
    /// 已安装插件与独占槽位快照（系统抽屉 · 插件管理）。
    pub local_plugins: LocalPluginsSnapshot,
    /// 远端插件目录快照（系统抽屉 · 插件管理）。
    pub remote_catalog: RemoteCatalogSnapshot,
    /// Stage 0 权限 Diff 审批示例模型（点击安装/升级演示项时按需触发）。
    pub sample_approval: Option<ApprovalDialogModel>,
    /// `zenpie-decl 1.1` 第三方插件声明式配置与状态视图夹具。
    pub demo_plugin_ui: BTreeMap<String, (PluginUiDescribe, Option<StatusView>)>,
    /// 远程节点清单（系统抽屉 · 远程节点）。
    pub peers: Vec<PeerInfo>,
    /// 推理面 API Key 清单。
    pub api_keys: Vec<KeySummary>,
    /// 管理面 Admin Key 清单。
    pub admin_keys: Vec<KeySummary>,
    /// 安全域访问策略清单。
    pub zone_profiles: Vec<ZoneProfile>,
    /// 诊断日志文件列表。
    pub log_files: Vec<LogFileInfo>,
    /// 实时网关日志条目。
    pub logs: Vec<LogEntry>,
    /// 存储空间统计。
    pub storage: Option<StorageStats>,
    /// 网络与代理配置。
    pub network_config: NetworkConfigDto,
    /// 跨设备 Git 同步状态（含远端/本机领先与冲突夹具）。
    pub sync_status: SyncStatus,
    /// 演示模式同步 SSH 公钥夹具。
    pub demo_sync_ssh_pubkey: Option<String>,
    /// 演示模式跨设备 JSON 快照导出内容。
    pub demo_sync_snapshot_json: String,
    /// 演示模式模拟受管文件外部漂移（Drift）路径表（`plugin_id -> 虚拟路径`）。
    pub demo_drift_paths: BTreeMap<String, String>,
}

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
        Self {
            mode: DemoMode::Empty,
            now_ms: DEMO_REFERENCE_NOW_MS,
            gateway_status: GatewayStatus {
                version: "0.4.5".into(),
                instance_id: "inst_empty".into(),
                zone: NetworkZone::Local,
                federation_protocol_version: 1,
                inference_addr: "127.0.0.1:3625".into(),
                admin_addr: "127.0.0.1:3626".into(),
                uptime_secs: 0,
                safe_mode: false,
                revision: 0,
                mcp_enabled: true,
                skills_enabled: true,
                web_search_mode: Default::default(),
            },
            agents: Vec::new(),
            providers: Vec::new(),
            provider_models: ProviderModelsResponse::default(),
            keypools: Vec::new(),
            key_meta: BTreeMap::new(),
            provider_quotas: ProviderQuotaResponse::default(),
            mcp_servers: Vec::new(),
            mcp_config: McpConfigDto::default(),
            skills: Vec::new(),
            matrix_rows: Vec::new(),
            pending_assignments: Vec::new(),
            previews: BTreeMap::new(),
            protocol_status: ProtocolStatus::default(),
            model_policy: ModelPolicyDto::default(),
            router_config: RouterConfigDto::default(),
            traces: Vec::new(),
            eligibility: CapabilityEligibility::default(),
            detailed_models: Vec::new(),
            provider_std_settings: serde_json::json!({ "instances": [] }),
            demo_mcp_registry: Vec::new(),
            demo_skills_search: Vec::new(),
            demo_sample_skill_review: None,
            local_plugins: LocalPluginsSnapshot::default(),
            remote_catalog: RemoteCatalogSnapshot::default(),
            sample_approval: None,
            demo_plugin_ui: BTreeMap::new(),
            peers: Vec::new(),
            api_keys: Vec::new(),
            admin_keys: Vec::new(),
            zone_profiles: Vec::new(),
            log_files: Vec::new(),
            logs: Vec::new(),
            storage: None,
            network_config: NetworkConfigDto::default(),
            sync_status: SyncStatus::default(),
            demo_sync_ssh_pubkey: None,
            demo_sync_snapshot_json: String::new(),
            demo_drift_paths: BTreeMap::new(),
        }
    }

    /// 构建单条目边界数据集（验证“1 项”单复数、单行列表与单节点天体仪）。
    pub fn single_item() -> Self {
        let now_ms = DEMO_REFERENCE_NOW_MS;
        let agent = DemoAgent {
            agent_id: "claude".into(),
            plugin_id: "agent-claude".into(),
            name: "Claude Code".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-single-01".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.claude/CLAUDE.md".into()),
                workspace_path: Some("$WORKSPACE/CLAUDE.md".into()),
            },
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("claude-sonnet-4-6".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.claude.json".into()),
            pending_sync: false,
        };
        let pool = PoolStatus {
            plugin: "provider-std".into(),
            pool: "anthropic".into(),
            strategy: "failover".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "primary".into(),
                masked: "sk-a••••9f2a".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        };
        let mut key_meta = BTreeMap::new();
        key_meta.insert(
            ("provider-std".into(), "anthropic".into(), 1),
            DemoKeyMeta {
                disabled: false,
                requests: 1,
                latency_ms: Some(184),
                last_error: None,
                is_primary_active: true,
            },
        );
        let server = McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "context7".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.example.com/mcp".into(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(serde_json::json!({"kind": "manual"})),
        };
        let assignment = Assignment {
            id: "context7".into(),
            label: "Context7".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["claude".into()],
            },
            load_mode: LoadMode::Static,
        };
        let trace = RequestTrace {
            request_id: "req_single_01".into(),
            instance_id: "inst_single".into(),
            started_at_ms: now_ms - 5_000,
            kind: "inference".into(),
            agent: Some("claude".into()),
            key_id: Some("key_claude".into()),
            model: Some("claude-sonnet-4-6".into()),
            protocol: Some("anthropic".into()),
            status: 200,
            total_ms: 1_250,
            ttft_ms: Some(250),
            input_tokens: Some(1_024),
            output_tokens: Some(120),
            actual_model: Some("claude-sonnet-4-6".into()),
            served_model: Some("claude-sonnet-4-6-20260901".into()),
            stop_reason: Some("end_turn".into()),
            hops: vec![TraceHop {
                target: "provider".into(),
                plugin: Some("provider-std".into()),
                provider: Some("anthropic".into()),
                model: Some("claude-sonnet-4-6".into()),
                status: Some(200),
                latency_ms: 250,
                outcome: "ok".into(),
                ..TraceHop::default()
            }],
            ..RequestTrace::default()
        };

        Self {
            mode: DemoMode::Single,
            now_ms,
            gateway_status: GatewayStatus {
                version: "0.4.5".into(),
                instance_id: "inst_single".into(),
                zone: NetworkZone::Local,
                federation_protocol_version: 1,
                inference_addr: "127.0.0.1:3625".into(),
                admin_addr: "127.0.0.1:3626".into(),
                uptime_secs: 60,
                safe_mode: false,
                revision: 1,
                mcp_enabled: true,
                skills_enabled: true,
                web_search_mode: Default::default(),
            },
            agents: vec![agent],
            providers: vec![ProviderCapabilityInfo {
                plugin_id: "provider-std".into(),
                plugin_name: "Standard Providers".into(),
                provider_id: "anthropic".into(),
                name: "Anthropic".into(),
                auth: vec!["api_key".into()],
                quota_supported: Some(false),
                protocols: vec!["anthropic".into()],
                ..ProviderCapabilityInfo::default()
            }],
            provider_models: ProviderModelsResponse {
                ttl_secs: 1800,
                updated_at: now_ms / 1000,
                providers: vec![ProviderModelsEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    pool: "anthropic".into(),
                    protocols: vec!["anthropic".into()],
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![ProviderModelItem {
                        id: "claude-sonnet-4-6".into(),
                        name: "Claude Sonnet 4.6".into(),
                        protocols: vec!["anthropic".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(64_000),
                        }),
                        enabled: true,
                        ..ProviderModelItem::default()
                    }],
                    fetched_at: now_ms / 1000,
                    enabled_count: 1,
                    ..ProviderModelsEntry::default()
                }],
                routes_added: Vec::new(),
            },
            keypools: vec![pool],
            key_meta,
            provider_quotas: ProviderQuotaResponse {
                fetched_at: now_ms / 1000,
                entries: vec![ProviderQuotaEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(ProviderQuotaSnapshot {
                        label: Some("Anthropic".into()),
                        unit: Some("Requests".into()),
                        healthy: Some(true),
                        windows: vec![ProviderQuotaWindow {
                            name: "当前周期".into(),
                            used: Some(1.0),
                            limit: Some(100.0),
                            usage_percent: Some(1.0),
                            ..ProviderQuotaWindow::default()
                        }],
                        ..ProviderQuotaSnapshot::default()
                    }),
                    latency_ms: 140,
                    ..ProviderQuotaEntry::default()
                }],
            },
            mcp_servers: vec![server.clone()],
            mcp_config: McpConfigDto {
                enabled: true,
                servers: vec![server],
                assignments: vec![assignment.clone()],
                search: SearchConfigDto::default(),
            },
            skills: Vec::new(),
            matrix_rows: vec![MatrixRow {
                capability: Capability::Mcp,
                plugin_id: "mcp-hub".into(),
                assignment,
            }],
            pending_assignments: Vec::new(),
            previews: BTreeMap::new(),
            protocol_status: ProtocolStatus {
                active_plugin: Some("protocol-core".into()),
                generation: Some(1),
                config: ProtocolConfig::default(),
                max_instances: 32,
                translations_ok: 1,
                ..ProtocolStatus::default()
            },
            model_policy: ModelPolicyDto::default(),
            router_config: RouterConfigDto {
                routes: vec![RouterRouteDto {
                    name: "claude-sonnet-4-6".into(),
                    candidates: vec![RouterCandidateDto {
                        plugin: Some("provider-std".into()),
                        provider: Some("anthropic".into()),
                        pool: Some("anthropic".into()),
                        model: "claude-sonnet-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    }],
                    ..RouterRouteDto::default()
                }],
                aliases: BTreeMap::new(),
                default_route: Some("claude-sonnet-4-6".into()),
            },
            traces: vec![trace],
            eligibility: CapabilityEligibility::default(),
            detailed_models: Vec::new(),
            provider_std_settings: serde_json::json!({ "instances": [] }),
            demo_mcp_registry: Vec::new(),
            demo_skills_search: Vec::new(),
            demo_sample_skill_review: None,
            local_plugins: LocalPluginsSnapshot::default(),
            remote_catalog: RemoteCatalogSnapshot::default(),
            sample_approval: None,
            demo_plugin_ui: BTreeMap::new(),
            peers: Vec::new(),
            api_keys: Vec::new(),
            admin_keys: Vec::new(),
            zone_profiles: Vec::new(),
            log_files: Vec::new(),
            logs: Vec::new(),
            storage: None,
            network_config: NetworkConfigDto::default(),
            sync_status: SyncStatus::default(),
            demo_sync_ssh_pubkey: None,
            demo_sync_snapshot_json: String::new(),
            demo_drift_paths: BTreeMap::new(),
        }
    }

    /// 构建真实完整的离线演示基线数据集（`DemoMode::Normal`）。
    pub fn normal() -> Self {
        build_normal_dataset()
    }

    /// 构建遵循 `break-ui` 规范的极限压力数据集（`DemoMode::WorstCase`）。
    pub fn worst_case() -> Self {
        build_worst_case_dataset()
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

// ------------------------------------------------------------------ Normal 数据集构造

fn build_normal_dataset() -> DemoDataset {
    let now_ms = DEMO_REFERENCE_NOW_MS;
    let now_secs = now_ms / 1000;

    let agents = vec![
        DemoAgent {
            agent_id: "opencode".into(),
            plugin_id: "agent-opencode".into(),
            name: "OpenCode".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-opencode-20261209-01".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.config/opencode/AGENTS.md".into()),
                workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: vec!["local-sqlite".into()],
                private_skill_names: Vec::new(),
                managed_skill_names: vec!["rust-review".into(), "docstrata".into()],
                skills_dir: Some("~/.config/opencode/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("claude-sonnet-4-6".into()),
                backup_model: Some("gpt-5.4".into()),
                reasoning_effort: Some("medium".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.config/opencode/opencode.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "claude".into(),
            plugin_id: "agent-claude".into(),
            name: "Claude Code".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-claude-20261209-03".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.claude/CLAUDE.md".into()),
                workspace_path: Some("$WORKSPACE/CLAUDE.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: false,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: vec!["personal-notes".into()],
                managed_skill_names: vec!["rust-review".into(), "verify-test".into()],
                skills_dir: Some("~/.claude/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::FullTakeover,
                default_model: Some("claude-opus-4-6".into()),
                backup_model: Some("claude-sonnet-4-6".into()),
                reasoning_effort: Some("high".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.claude.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "codex".into(),
            plugin_id: "agent-codex".into(),
            name: "Codex".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-codex-20261209-02".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.codex/AGENTS.md".into()),
                workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: Vec::new(),
                managed_skill_names: vec!["verify-test".into()],
                skills_dir: Some("~/.codex/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("gpt-5.4".into()),
                reasoning_effort: Some("high".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.codex/config.toml".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "pi".into(),
            plugin_id: "agent-pi".into(),
            name: "Pi".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-pi-20261209-01".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("~/.pi/agent/AGENTS.md".into()),
                workspace_path: None,
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: false,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: Vec::new(),
                managed_skill_names: vec!["docstrata".into()],
                skills_dir: Some("~/.pi/agent/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("gpt-5.4".into()),
                reasoning_effort: Some("medium".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.pi/agent/models.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "zed".into(),
            plugin_id: "agent-zed".into(),
            name: "Zed".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("snap-zed-20261209-01".into()),
            rules_support: AgentRulesSupport {
                global_path: Some("$CONFIG_DIR/zed/AGENTS.md".into()),
                workspace_path: Some("$WORKSPACE/.rules".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: Vec::new(),
                private_skill_names: Vec::new(),
                managed_skill_names: Vec::new(),
                skills_dir: None,
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                sync_skills: false,
                default_model: Some("claude-sonnet-4-6".into()),
                reasoning_effort: Some("medium".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("$CONFIG_DIR/zed/settings.json".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "dsh".into(),
            plugin_id: "agent-dsh".into(),
            name: "Dsh".into(),
            version: "0.4.5".into(),
            active: false,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Private,
                sync_models: false,
                sync_mcp: false,
                sync_skills: false,
                sync_rules: false,
                default_model: None,
                backup_model: None,
                reasoning_effort: None,
            },
            config_path: Some("$CONFIG_DIR/dsh/config.toml".into()),
            pending_sync: false,
        },
    ];

    let providers = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "Standard Providers".into(),
            provider_id: "anthropic".into(),
            name: "Anthropic".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(false),
            protocols: vec!["anthropic".into()],
            supports_custom_instances: true,
            default_base_url: Some("https://api.anthropic.com".into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-zenmux".into(),
            plugin_name: "ZenMux".into(),
            provider_id: "zenmux-builder".into(),
            name: "ZenMux Builder".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            quota_pool: Some("zenmux-management".into()),
            protocols: vec!["anthropic".into(), "openai_chat".into()],
            default_base_url: Some("https://zenmux.ai/api/v1".into()),
            extra_pools: vec![KeyPoolSpec {
                pool: "zenmux-management".into(),
                label: "管理密钥".into(),
                description: Some("用于按需查询订阅配额与滚动窗口".into()),
                purpose: Some("quota".into()),
                optional: true,
                prefixes: vec!["sk-mg-".into()],
                console_url: Some("https://zenmux.ai/settings/keys".into()),
            }],
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-std".into(),
            plugin_name: "Standard Providers".into(),
            provider_id: "openai".into(),
            name: "OpenAI".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into(), "openai_responses".into()],
            supports_custom_instances: true,
            default_base_url: Some("https://api.openai.com/v1".into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-minimax".into(),
            plugin_name: "MiniMax".into(),
            provider_id: "minimax-cn".into(),
            name: "MiniMax CN".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into(), "anthropic".into()],
            default_base_url: Some("https://api.minimaxi.com/v1".into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-copilot".into(),
            plugin_name: "GitHub Copilot".into(),
            provider_id: "github-copilot".into(),
            name: "GitHub Copilot".into(),
            auth: vec!["oauth_device".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into()],
            default_base_url: Some("https://api.githubcopilot.com".into()),
            ..ProviderCapabilityInfo::default()
        },
    ];

    let keypools = vec![
        PoolStatus {
            plugin: "provider-std".into(),
            pool: "anthropic".into(),
            strategy: "failover".into(),
            keys: vec![
                PoolKeyStatus {
                    id: 1,
                    label: "主账户（生产）".into(),
                    masked: "sk-a••••9f2a".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                },
                PoolKeyStatus {
                    id: 2,
                    label: "备用账户".into(),
                    masked: "sk-a••••3c1d".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 1,
                },
                PoolKeyStatus {
                    id: 3,
                    label: "旧测试密钥（已停用）".into(),
                    masked: "sk-a••••7e0b".into(),
                    health: "invalid".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 2,
                },
            ],
        },
        PoolStatus {
            plugin: "provider-zenmux".into(),
            pool: "zenmux-builder".into(),
            strategy: "failover".into(),
            keys: vec![
                PoolKeyStatus {
                    id: 1,
                    label: "Builder 主密钥".into(),
                    masked: "zm-b••••4a8c".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                },
                PoolKeyStatus {
                    id: 2,
                    label: "Builder 备用 1".into(),
                    masked: "zm-b••••8d2f".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 1,
                },
                PoolKeyStatus {
                    id: 3,
                    label: "Builder 备用 2".into(),
                    masked: "zm-b••••1b6e".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 2,
                },
            ],
        },
        PoolStatus {
            plugin: "provider-std".into(),
            pool: "openai".into(),
            strategy: "round_robin".into(),
            keys: vec![
                PoolKeyStatus {
                    id: 1,
                    label: "OpenAI 节点 A".into(),
                    masked: "sk-p••••5m9q".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 2,
                    priority: 0,
                },
                PoolKeyStatus {
                    id: 2,
                    label: "OpenAI 节点 B".into(),
                    masked: "sk-p••••2k4x".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                },
            ],
        },
        PoolStatus {
            plugin: "provider-minimax".into(),
            pool: "minimax-cn".into(),
            strategy: "failover".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "MiniMax 默认".into(),
                masked: "mm-c••••6t3v".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        },
    ];

    let mut key_meta = BTreeMap::new();
    key_meta.insert(
        ("provider-std".into(), "anthropic".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 1_284,
            latency_ms: Some(218),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "anthropic".into(), 2),
        DemoKeyMeta {
            disabled: false,
            requests: 94,
            latency_ms: Some(246),
            last_error: None,
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "anthropic".into(), 3),
        DemoKeyMeta {
            disabled: true,
            requests: 0,
            latency_ms: None,
            last_error: Some("已由用户手动停用".into()),
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-zenmux".into(), "zenmux-builder".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 612,
            latency_ms: Some(186),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-zenmux".into(), "zenmux-builder".into(), 2),
        DemoKeyMeta {
            disabled: false,
            requests: 178,
            latency_ms: Some(205),
            last_error: None,
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-zenmux".into(), "zenmux-builder".into(), 3),
        DemoKeyMeta {
            disabled: false,
            requests: 12,
            latency_ms: Some(231),
            last_error: None,
            is_primary_active: false,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "openai".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 486,
            latency_ms: Some(164),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-std".into(), "openai".into(), 2),
        DemoKeyMeta {
            disabled: false,
            requests: 243,
            latency_ms: Some(179),
            last_error: None,
            is_primary_active: true,
        },
    );
    key_meta.insert(
        ("provider-minimax".into(), "minimax-cn".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 0,
            latency_ms: Some(148),
            last_error: None,
            is_primary_active: true,
        },
    );

    let provider_models = ProviderModelsResponse {
        ttl_secs: 1800,
        updated_at: now_secs - 120,
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                pool: "anthropic".into(),
                protocols: vec!["anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-opus-4-6".into(),
                        name: "Claude Opus 4.6".into(),
                        owned_by: Some("anthropic".into()),
                        protocols: vec!["anthropic".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(1_000_000),
                            output: Some(128_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec![
                            "low".into(),
                            "medium".into(),
                            "high".into(),
                            "max".into(),
                        ],
                        default_reasoning_effort: Some("high".into()),
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "claude-sonnet-4-6".into(),
                        name: "Claude Sonnet 4.6".into(),
                        owned_by: Some("anthropic".into()),
                        protocols: vec!["anthropic".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(64_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        default_reasoning_effort: Some("medium".into()),
                        ..ProviderModelItem::default()
                    },
                ],
                fetched_at: now_secs - 120,
                latency_ms: 214,
                enabled_count: 2,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder".into(),
                pool: "zenmux-builder".into(),
                protocols: vec!["anthropic".into(), "openai_chat".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-opus-4-6".into(),
                        name: "Claude Opus 4.6 (ZenMux)".into(),
                        owned_by: Some("zenmux".into()),
                        protocols: vec!["anthropic".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(1_000_000),
                            output: Some(128_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        default_reasoning_effort: Some("high".into()),
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "claude-sonnet-4-6".into(),
                        name: "Claude Sonnet 4.6 (ZenMux)".into(),
                        owned_by: Some("zenmux".into()),
                        protocols: vec!["anthropic".into(), "openai_chat".into()],
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(64_000),
                        }),
                        enabled: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        default_reasoning_effort: Some("medium".into()),
                        ..ProviderModelItem::default()
                    },
                ],
                fetched_at: now_secs - 90,
                latency_ms: 192,
                enabled_count: 2,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                pool: "openai".into(),
                protocols: vec!["openai_chat".into(), "openai_responses".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "gpt-5.4".into(),
                    name: "GPT-5.4".into(),
                    owned_by: Some("openai".into()),
                    protocols: vec!["openai_chat".into(), "openai_responses".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(400_000),
                        output: Some(128_000),
                    }),
                    enabled: true,
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_reasoning_effort: Some("high".into()),
                    ..ProviderModelItem::default()
                }],
                fetched_at: now_secs - 180,
                latency_ms: 164,
                enabled_count: 1,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-cn".into(),
                label: "MiniMax CN".into(),
                pool: "minimax-cn".into(),
                protocols: vec!["openai_chat".into(), "anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: "MiniMax-M5".into(),
                    name: "MiniMax M5".into(),
                    owned_by: Some("minimax".into()),
                    protocols: vec!["openai_chat".into(), "anthropic".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(256_000),
                        output: Some(64_000),
                    }),
                    enabled: true,
                    ..ProviderModelItem::default()
                }],
                fetched_at: now_secs - 300,
                latency_ms: 148,
                enabled_count: 1,
                ..ProviderModelsEntry::default()
            },
        ],
        routes_added: Vec::new(),
    };

    let provider_quotas = ProviderQuotaResponse {
        fetched_at: now_secs - 35,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: ProviderQuotaStatus::Unsupported,
                message: Some("Anthropic 密钥模式不提供额度查询接口".into()),
                latency_ms: 0,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder".into(),
                quota_pool: Some("zenmux-management".into()),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("zenmux-builder".into()),
                    label: Some("ZenMux Builder Plan".into()),
                    tier: Some("pro".into()),
                    unit: Some("Flows".into()),
                    account_status: Some("healthy".into()),
                    healthy: Some(true),
                    warning: None,
                    windows: vec![
                        // 已用 34% -> 剩余 66%（健康充裕，不触发顶部告警色点）
                        ProviderQuotaWindow {
                            name: "5 小时".into(),
                            used: Some(34.0),
                            limit: Some(100.0),
                            usage_percent: Some(34.0),
                            resets_at: Some("2026-12-09T19:00:00Z".into()),
                            remaining_resets: Some(2),
                            ..ProviderQuotaWindow::default()
                        },
                        ProviderQuotaWindow {
                            name: "本月".into(),
                            used: Some(210.0),
                            limit: Some(500.0),
                            usage_percent: Some(42.0),
                            ..ProviderQuotaWindow::default()
                        },
                    ],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 196,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                label: "OpenAI".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("payg".into()),
                    label: Some("OpenAI API".into()),
                    currency: Some("usd".into()),
                    balance: Some(78.40),
                    display: Some("$78.40".into()),
                    healthy: Some(true),
                    windows: vec![ProviderQuotaWindow {
                        name: "月度预算".into(),
                        used: Some(21.60),
                        limit: Some(100.0),
                        usage_percent: Some(21.6),
                        ..ProviderQuotaWindow::default()
                    }],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 172,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-minimax".into(),
                provider_id: "minimax-cn".into(),
                label: "MiniMax CN".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("minimax-cn".into()),
                    label: Some("MiniMax CN".into()),
                    unit: Some("Prompts".into()),
                    healthy: Some(true),
                    windows: vec![ProviderQuotaWindow {
                        name: "5 小时".into(),
                        used: Some(9.0),
                        limit: Some(100.0),
                        usage_percent: Some(9.0),
                        ..ProviderQuotaWindow::default()
                    }],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 141,
                ..ProviderQuotaEntry::default()
            },
        ],
    };

    let mcp_servers = vec![
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "context7".into(),
            label: "Context7".into(),
            url: "https://mcp.context7.example.com/mcp".into(),
            auth_pool: Some("context7".into()),
            auth_headers: vec![McpServerAuthHeaderInfo {
                name: "authorization".into(),
                pool: "context7".into(),
                bearer: true,
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "default".into(),
                    masked: "ctx7••••8a1e".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            }],
            source: Some(serde_json::json!({"kind": "registry", "name": "context7"})),
        },
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "github".into(),
            label: "GitHub".into(),
            url: "https://api.githubcopilot.example.com/mcp/".into(),
            auth_pool: Some("github".into()),
            auth_headers: vec![McpServerAuthHeaderInfo {
                name: "authorization".into(),
                pool: "github".into(),
                bearer: true,
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "pat-read".into(),
                    masked: "ghp_••••4c9b".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            }],
            source: Some(serde_json::json!({"kind": "registry", "name": "github"})),
        },
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "postgres-ro".into(),
            label: "Postgres ReadOnly".into(),
            url: "http://127.0.0.1:8788/mcp".into(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(serde_json::json!({"kind": "manual"})),
        },
        McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: "linear-docs".into(),
            label: "Linear".into(),
            url: "https://mcp.linear.example.com/sse".into(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(serde_json::json!({"kind": "manual"})),
        },
    ];

    let mcp_assignments = vec![
        Assignment {
            id: "context7".into(),
            label: "Context7".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec![
                    "opencode".into(),
                    "claude".into(),
                    "codex".into(),
                    "pi".into(),
                    "zed".into(),
                ],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "github".into(),
            label: "GitHub".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "postgres-ro".into(),
            label: "Postgres ReadOnly".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["claude".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "linear-docs".into(),
            label: "Linear".into(),
            enabled: false,
            targets: Targets::Specific { agents: Vec::new() },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "web_search".into(),
            label: "Web Search".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "fetch".into(),
            label: "Fetch".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec![
                    "opencode".into(),
                    "claude".into(),
                    "pi".into(),
                    "zed".into(),
                ],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "peer:hk-gpu".into(),
            label: "远程节点 · 香港 GPU".into(),
            enabled: false,
            targets: Targets::Specific { agents: Vec::new() },
            load_mode: LoadMode::Dynamic,
        },
    ];

    let skills = vec![
        DemoSkillMeta {
            id: "rust-review".into(),
            name: "Rust 代码审查".into(),
            summary: "检查零 unsafe、错误处理与 crate 分层约束".into(),
            source_path: "~/.zenpie/data/skills/rust-review/SKILL.md".into(),
        },
        DemoSkillMeta {
            id: "verify-test".into(),
            name: "测试验证".into(),
            summary: "先建失败用例并在真实入口验证行为回归".into(),
            source_path: "~/.zenpie/data/skills/verify-test/SKILL.md".into(),
        },
        DemoSkillMeta {
            id: "docstrata".into(),
            name: "ADR 决策记录".into(),
            summary: "记录代码无法表达的架构取舍并校验 docs/ 目录".into(),
            source_path: "~/.zenpie/data/skills/docstrata/SKILL.md".into(),
        },
        DemoSkillMeta {
            id: "sql-tuning".into(),
            name: "SQL 查询调优".into(),
            summary: "未分配给任何 Agent 的新增技能示例".into(),
            source_path: "~/.zenpie/data/skills/sql-tuning/SKILL.md".into(),
        },
    ];

    let skill_assignments = vec![
        Assignment {
            id: "rust-review".into(),
            label: "Rust 代码审查".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "verify-test".into(),
            label: "测试验证".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["claude".into(), "codex".into()],
            },
            load_mode: LoadMode::Static,
        },
        Assignment {
            id: "docstrata".into(),
            label: "ADR 决策记录".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["opencode".into(), "pi".into()],
            },
            load_mode: LoadMode::Dynamic,
        },
        Assignment {
            id: "sql-tuning".into(),
            label: "SQL 查询调优".into(),
            enabled: false,
            targets: Targets::Specific { agents: Vec::new() },
            load_mode: LoadMode::Static,
        },
    ];

    let mut matrix_rows = Vec::with_capacity(mcp_assignments.len() + skill_assignments.len());
    for a in &mcp_assignments {
        matrix_rows.push(MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: a.clone(),
        });
    }
    for a in &skill_assignments {
        matrix_rows.push(MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".into(),
            assignment: a.clone(),
        });
    }

    // 默认基线全部 5 个接管 Agent 处于已同步的平静健康状态（0 待写入）
    let pending_assignments = Vec::new();

    let mcp_config = McpConfigDto {
        enabled: true,
        servers: mcp_servers.clone(),
        assignments: mcp_assignments,
        search: SearchConfigDto {
            sources: vec![
                SearchSourceDto {
                    id: "anysearch".into(),
                    kind: "anysearch".into(),
                    pool: None,
                    enabled: true,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "tavily".into(),
                    kind: "tavily".into(),
                    pool: Some("tavily".into()),
                    enabled: true,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "exa".into(),
                    kind: "exa".into(),
                    pool: Some("exa".into()),
                    enabled: true,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "brave".into(),
                    kind: "brave".into(),
                    pool: Some("brave".into()),
                    enabled: false,
                    ..SearchSourceDto::default()
                },
                SearchSourceDto {
                    id: "searxng".into(),
                    kind: "searxng".into(),
                    base_url: Some("https://searx.example.com".into()),
                    pool: None,
                    enabled: false,
                },
            ],
        },
    };

    let mut previews = BTreeMap::new();
    previews.insert(
        "agent-claude".into(),
        Preview {
            agent: "agent-claude".into(),
            digest: "d1a4c9f8b2e3701564a9e8f1c0b2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0".into(),
            changes: vec![
                FileChange {
                    path: "~/.claude.json".into(),
                    real: PathBuf::from("/Users/demo/.claude.json"),
                    before: Some(
                        "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"zenpie\": {\n      \"type\": \"http\",\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }\n  }\n}\n"
                            .into(),
                    ),
                    after: Some(
                        "{\n  \"theme\": \"dark\",\n  \"mcpServers\": {\n    \"zenpie\": {\n      \"type\": \"http\",\n      \"url\": \"http://127.0.0.1:3625/mcp\",\n      \"headers\": {\n        \"x-zenpie-agent\": \"claude\"\n      }\n    }\n  }\n}\n"
                            .into(),
                    ),
                },
                FileChange {
                    path: "~/.claude/CLAUDE.md".into(),
                    real: PathBuf::from("/Users/demo/.claude/CLAUDE.md"),
                    before: Some(
                        "# Workspace Rules\n\n<!-- zenpie:begin owner=\"agent-claude\" -->\n- Use ZenPie MCP gateway for docs lookup.\n<!-- zenpie:end -->\n"
                            .into(),
                    ),
                    after: Some(
                        "# Workspace Rules\n\n<!-- zenpie:begin owner=\"agent-claude\" -->\n- Use ZenPie MCP gateway for docs lookup.\n- Read-only Postgres queries are available via `postgres-ro`.\n<!-- zenpie:end -->\n"
                            .into(),
                    ),
                },
                FileChange {
                    path: "~/.claude/skills/verify-test/SKILL.md".into(),
                    real: PathBuf::from("/Users/demo/.claude/skills/verify-test/SKILL.md"),
                    before: None,
                    after: Some(
                        "---\nname: verify-test\n---\n\n先编写可复现失败的测试用例，再在真实入口验证修复结果。\n"
                            .into(),
                    ),
                },
            ],
        },
    );
    previews.insert(
        "agent-opencode".into(),
        Preview {
            agent: "agent-opencode".into(),
            digest: "8f3b2c1d9e0a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c".into(),
            changes: vec![
                FileChange {
                    path: "~/.config/opencode/opencode.json".into(),
                    real: PathBuf::from("/Users/demo/.config/opencode/opencode.json"),
                    before: Some(
                        "{\n  \"model\": \"zenpie/claude-sonnet-4-6\",\n  \"mcp\": {\n    \"zenpie\": {\n      \"enabled\": false\n    }\n  }\n}\n"
                            .into(),
                    ),
                    after: Some(
                        "{\n  \"model\": \"zenpie/claude-sonnet-4-6\",\n  \"mcp\": {\n    \"zenpie\": {\n      \"enabled\": true,\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }\n  }\n}\n"
                            .into(),
                    ),
                },
                FileChange {
                    path: "~/.config/opencode/skills/verify-test/SKILL.md".into(),
                    real: PathBuf::from("/Users/demo/.config/opencode/skills/verify-test/SKILL.md"),
                    before: Some("---\nname: verify-test\n---\nOld managed skill.\n".into()),
                    after: None,
                },
            ],
        },
    );
    previews.insert(
        "agent-zed".into(),
        Preview {
            agent: "agent-zed".into(),
            digest: "5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d".into(),
            changes: vec![FileChange {
                path: "$CONFIG_DIR/zed/settings.json".into(),
                real: PathBuf::from("/Users/demo/.config/zed/settings.json"),
                before: Some(
                    "{\n  // 保留用户字体注释\n  \"buffer_font_size\": 13,\n  \"context_servers\": {}\n}\n"
                        .into(),
                ),
                after: Some(
                    "{\n  // 保留用户字体注释\n  \"buffer_font_size\": 13,\n  \"context_servers\": {\n    \"zenpie\": {\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }\n  }\n}\n"
                        .into(),
                ),
            }],
        },
    );

    let protocol_status = ProtocolStatus {
        active_plugin: Some("protocol-core".into()),
        generation: Some(3),
        capabilities: Some(ProtocolCapabilities {
            schema_version: 1,
            protocols: vec![
                "openai_chat".into(),
                "openai_responses".into(),
                "anthropic".into(),
                "gemini".into(),
            ],
            pairs: vec![
                ProtocolPair {
                    from: "openai_chat".into(),
                    to: "anthropic".into(),
                    streaming: true,
                },
                ProtocolPair {
                    from: "anthropic".into(),
                    to: "openai_chat".into(),
                    streaming: true,
                },
                ProtocolPair {
                    from: "openai_responses".into(),
                    to: "anthropic".into(),
                    streaming: true,
                },
            ],
            supports_strict: true,
        }),
        config: ProtocolConfig {
            lossy_mode: ProtocolLossyMode::BestEffort,
            expose_warning_header: true,
            max_instances: 32,
        },
        active_streams: 2,
        max_instances: 32,
        translations_ok: 1_842,
        translations_failed: 3,
    };

    let model_policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        per_agent_max_context_tokens: BTreeMap::from([
            ("claude".into(), 200_000),
            ("codex".into(), 400_000),
        ]),
        per_agent_reasoning_effort: BTreeMap::from([
            ("claude".into(), "high".into()),
            ("codex".into(), "high".into()),
            ("zed".into(), "medium".into()),
        ]),
    };

    let router_config = RouterConfigDto {
        routes: vec![
            RouterRouteDto {
                name: "claude-opus-4-6".into(),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        id: Some("zenmux-opus".into()),
                        description: Some("ZenMux Builder 优先".into()),
                        plugin: Some("provider-zenmux".into()),
                        provider: Some("zenmux-builder".into()),
                        pool: Some("zenmux-builder".into()),
                        model: "claude-opus-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                    RouterCandidateDto {
                        id: Some("anthropic-opus".into()),
                        description: Some("Anthropic 直连备用".into()),
                        plugin: Some("provider-std".into()),
                        provider: Some("anthropic".into()),
                        pool: Some("anthropic".into()),
                        model: "claude-opus-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                ],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "claude-sonnet-4-6".into(),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        id: Some("anthropic-sonnet".into()),
                        plugin: Some("provider-std".into()),
                        provider: Some("anthropic".into()),
                        pool: Some("anthropic".into()),
                        model: "claude-sonnet-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                    RouterCandidateDto {
                        id: Some("zenmux-sonnet".into()),
                        plugin: Some("provider-zenmux".into()),
                        provider: Some("zenmux-builder".into()),
                        pool: Some("zenmux-builder".into()),
                        model: "claude-sonnet-4-6".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                ],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "gpt-5.4".into(),
                strategy: "round_robin".into(),
                candidates: vec![RouterCandidateDto {
                    id: Some("openai-gpt54".into()),
                    plugin: Some("provider-std".into()),
                    provider: Some("openai".into()),
                    pool: Some("openai".into()),
                    model: "gpt-5.4".into(),
                    protocol: Some("openai_responses".into()),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "MiniMax-M5".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    id: Some("minimax-m5".into()),
                    plugin: Some("provider-minimax".into()),
                    provider: Some("minimax-cn".into()),
                    pool: Some("minimax-cn".into()),
                    model: "MiniMax-M5".into(),
                    protocol: Some("anthropic".into()),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "hk-gpu/deepseek-r1".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    id: Some("peer-hk-deepseek".into()),
                    description: Some("远程节点 · 香港 GPU".into()),
                    target: Some("peer".into()),
                    peer_id: Some("hk-gpu".into()),
                    model: "deepseek-r1".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
        aliases: BTreeMap::from([("default".into(), "claude-sonnet-4-6".into())]),
        default_route: Some("claude-sonnet-4-6".into()),
    };

    // 真实事件追踪（在 60s 窗口内完成，全部健康且为各 Agent 提供区分明显的 TPS 与 TTFT）
    let traces = vec![
        // OpenCode: Anthropic 直连（输出 176 tokens / 4000ms = 44.0 TPS，TTFT 38ms）
        RequestTrace {
            request_id: "req_demo_01".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 7_500,
            kind: "inference".into(),
            agent: Some("opencode".into()),
            key_id: Some("key_opencode".into()),
            model: Some("claude-sonnet-4-6".into()),
            protocol: Some("openai".into()),
            status: 200,
            total_ms: 4_038,
            ttft_ms: Some(38),
            input_tokens: Some(12_800),
            output_tokens: Some(176),
            cache_read_tokens: Some(9_600),
            actual_model: Some("claude-sonnet-4-6".into()),
            served_model: Some("claude-sonnet-4-6-20260901".into()),
            reasoning_effort: Some("medium".into()),
            stop_reason: Some("end_turn".into()),
            hops: vec![TraceHop {
                target: "provider".into(),
                plugin: Some("provider-std".into()),
                provider: Some("anthropic".into()),
                model: Some("claude-sonnet-4-6".into()),
                status: Some(200),
                latency_ms: 38,
                outcome: "ok".into(),
                upstream_protocol: Some("anthropic".into()),
                translated: true,
                ..TraceHop::default()
            }],
            decision: Some(RouteDecisionTrace {
                status: "affinity_hit".into(),
                affinity: Some("hit".into()),
                chosen_candidate: Some("anthropic-sonnet".into()),
                latency_ms: 0,
                ..RouteDecisionTrace::default()
            }),
            ..RequestTrace::default()
        },
        // Claude Code MCP 工具调用（Context7）
        RequestTrace {
            request_id: "req_demo_02".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 9_800,
            kind: "mcp".into(),
            agent: Some("claude".into()),
            key_id: Some("key_claude".into()),
            model: Some("context7".into()),
            status: 200,
            total_ms: 142,
            hops: vec![TraceHop {
                target: "mcp".into(),
                plugin: Some("mcp-hub".into()),
                model: Some("context7/query-docs".into()),
                status: Some(200),
                latency_ms: 142,
                outcome: "ok".into(),
                ..TraceHop::default()
            }],
            ..RequestTrace::default()
        },
        // Claude Code: ZenMux Builder 健康路由（输出 124 tokens / 4000ms = 31.0 TPS，TTFT 52ms）
        RequestTrace {
            request_id: "req_demo_03".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 13_000,
            kind: "inference".into(),
            agent: Some("claude".into()),
            key_id: Some("key_claude".into()),
            model: Some("claude-opus-4-6".into()),
            protocol: Some("anthropic".into()),
            status: 200,
            total_ms: 4_052,
            ttft_ms: Some(52),
            input_tokens: Some(18_400),
            output_tokens: Some(124),
            cache_read_tokens: Some(14_200),
            cache_write_tokens: Some(1_100),
            actual_model: Some("claude-opus-4-6".into()),
            served_model: Some("claude-opus-4-6-20260901".into()),
            reasoning_effort: Some("high".into()),
            reasoning_tokens: Some(180),
            reasoning_observed: true,
            stop_reason: Some("end_turn".into()),
            hops: vec![TraceHop {
                target: "provider".into(),
                plugin: Some("provider-zenmux".into()),
                provider: Some("zenmux-builder".into()),
                model: Some("claude-opus-4-6".into()),
                status: Some(200),
                latency_ms: 52,
                outcome: "ok".into(),
                ..TraceHop::default()
            }],
            decision: Some(RouteDecisionTrace {
                status: "affinity_hit".into(),
                affinity: Some("hit".into()),
                chosen_candidate: Some("zenmux-opus".into()),
                confidence: Some(0.96),
                effective_timeout_ms: Some(400),
                latency_ms: 1,
                ..RouteDecisionTrace::default()
            }),
            ..RequestTrace::default()
        },
        // OpenCode MCP 联网搜索调用
        RequestTrace {
            request_id: "req_demo_04".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 18_500,
            kind: "mcp".into(),
            agent: Some("opencode".into()),
            key_id: Some("key_opencode".into()),
            model: Some("web_search".into()),
            status: 200,
            total_ms: 218,
            hops: vec![TraceHop {
                target: "mcp".into(),
                plugin: Some("mcp-hub".into()),
                model: Some("web_search".into()),
                status: Some(200),
                latency_ms: 218,
                outcome: "ok".into(),
                ..TraceHop::default()
            }],
            ..RequestTrace::default()
        },
        // Codex: OpenAI 均衡轮询（输出 232 tokens / 4000ms = 58.0 TPS，TTFT 29ms）
        RequestTrace {
            request_id: "req_demo_05".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 22_000,
            kind: "inference".into(),
            agent: Some("codex".into()),
            key_id: Some("key_codex".into()),
            model: Some("gpt-5.4".into()),
            protocol: Some("openai".into()),
            status: 200,
            total_ms: 4_029,
            ttft_ms: Some(29),
            input_tokens: Some(9_400),
            output_tokens: Some(232),
            cache_read_tokens: Some(6_100),
            actual_model: Some("gpt-5.4".into()),
            served_model: Some("gpt-5.4-2026-10-01".into()),
            reasoning_effort: Some("high".into()),
            reasoning_tokens: Some(120),
            reasoning_observed: true,
            stop_reason: Some("stop".into()),
            hops: vec![TraceHop {
                target: "provider".into(),
                plugin: Some("provider-std".into()),
                provider: Some("openai".into()),
                model: Some("gpt-5.4".into()),
                status: Some(200),
                latency_ms: 29,
                outcome: "ok".into(),
                ..TraceHop::default()
            }],
            decision: Some(RouteDecisionTrace {
                status: "single_candidate".into(),
                chosen_candidate: Some("openai-gpt54".into()),
                latency_ms: 0,
                ..RouteDecisionTrace::default()
            }),
            ..RequestTrace::default()
        },
        // Pi: OpenAI（输出 88 tokens / 4000ms = 22.0 TPS，TTFT 64ms）
        RequestTrace {
            request_id: "req_demo_06".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 31_000,
            kind: "inference".into(),
            agent: Some("pi".into()),
            key_id: Some("key_pi".into()),
            model: Some("gpt-5.4".into()),
            protocol: Some("openai".into()),
            status: 200,
            total_ms: 4_064,
            ttft_ms: Some(64),
            input_tokens: Some(5_200),
            output_tokens: Some(88),
            actual_model: Some("gpt-5.4".into()),
            served_model: Some("gpt-5.4-2026-10-01".into()),
            stop_reason: Some("stop".into()),
            hops: vec![TraceHop {
                target: "provider".into(),
                plugin: Some("provider-std".into()),
                provider: Some("openai".into()),
                model: Some("gpt-5.4".into()),
                status: Some(200),
                latency_ms: 64,
                outcome: "ok".into(),
                ..TraceHop::default()
            }],
            ..RequestTrace::default()
        },
        // Zed: Anthropic 经协议转换（输出 72 tokens / 4000ms = 18.0 TPS，TTFT 47ms）
        RequestTrace {
            request_id: "req_demo_07".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 40_000,
            kind: "inference".into(),
            agent: Some("zed".into()),
            key_id: Some("key_zed".into()),
            model: Some("claude-sonnet-4-6".into()),
            protocol: Some("openai".into()),
            status: 200,
            total_ms: 4_047,
            ttft_ms: Some(47),
            input_tokens: Some(7_800),
            output_tokens: Some(72),
            actual_model: Some("claude-sonnet-4-6".into()),
            served_model: Some("claude-sonnet-4-6-20260901".into()),
            stop_reason: Some("end_turn".into()),
            hops: vec![TraceHop {
                target: "provider".into(),
                plugin: Some("provider-std".into()),
                provider: Some("anthropic".into()),
                model: Some("claude-sonnet-4-6".into()),
                status: Some(200),
                latency_ms: 47,
                outcome: "ok".into(),
                upstream_protocol: Some("anthropic".into()),
                translated: true,
                ..TraceHop::default()
            }],
            ..RequestTrace::default()
        },
        // 历史多跳故障转移追踪（位于 60s 窗口外，不影响当前实时 TPS 与最新 TTFT）
        RequestTrace {
            request_id: "req_demo_fallback_08".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 95_000,
            kind: "inference".into(),
            agent: Some("claude".into()),
            key_id: Some("key_claude".into()),
            model: Some("claude-opus-4-6".into()),
            protocol: Some("anthropic".into()),
            status: 200,
            total_ms: 3_420,
            ttft_ms: Some(242),
            input_tokens: Some(15_600),
            output_tokens: Some(156),
            actual_model: Some("claude-opus-4-6".into()),
            served_model: Some("claude-opus-4-6-20260901".into()),
            reasoning_effort: Some("high".into()),
            stop_reason: Some("end_turn".into()),
            hops: vec![
                TraceHop {
                    target: "provider".into(),
                    plugin: Some("provider-std".into()),
                    provider: Some("anthropic".into()),
                    model: Some("claude-opus-4-6".into()),
                    status: Some(429),
                    latency_ms: 180,
                    outcome: "rate_limited".into(),
                    detail: Some("429 限流，已自动切换至备用供应商".into()),
                    ..TraceHop::default()
                },
                TraceHop {
                    target: "provider".into(),
                    plugin: Some("provider-zenmux".into()),
                    provider: Some("zenmux-builder".into()),
                    model: Some("claude-opus-4-6".into()),
                    status: Some(200),
                    latency_ms: 62,
                    outcome: "ok".into(),
                    ..TraceHop::default()
                },
            ],
            ..RequestTrace::default()
        },
        // 历史错误追踪（远程节点连接超时）
        RequestTrace {
            request_id: "req_demo_error_09".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 118_000,
            kind: "inference".into(),
            agent: Some("opencode".into()),
            key_id: Some("key_opencode".into()),
            model: Some("hk-gpu/deepseek-r1".into()),
            protocol: Some("openai".into()),
            status: 502,
            total_ms: 5_004,
            ttft_ms: None,
            input_tokens: Some(4_200),
            output_tokens: None,
            error_summary: Some("远程节点 hk-gpu 连接超时（502 Bad Gateway）".into()),
            hops: vec![TraceHop {
                target: "peer".into(),
                peer_id: Some("hk-gpu".into()),
                model: Some("deepseek-r1".into()),
                status: Some(502),
                latency_ms: 5_004,
                outcome: "failed".into(),
                detail: Some("上游网关超时".into()),
                ..TraceHop::default()
            }],
            ..RequestTrace::default()
        },
        // 历史远程节点成功调用追踪
        RequestTrace {
            request_id: "req_demo_peer_10".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now_ms - 140_000,
            kind: "inference".into(),
            agent: Some("codex".into()),
            key_id: Some("key_codex".into()),
            model: Some("hk-gpu/deepseek-r1".into()),
            protocol: Some("openai".into()),
            status: 200,
            total_ms: 2_880,
            ttft_ms: Some(88),
            input_tokens: Some(8_100),
            output_tokens: Some(112),
            actual_model: Some("deepseek-r1".into()),
            stop_reason: Some("stop".into()),
            hops: vec![TraceHop {
                target: "peer".into(),
                peer_id: Some("hk-gpu".into()),
                model: Some("deepseek-r1".into()),
                status: Some(200),
                latency_ms: 88,
                outcome: "ok".into(),
                ..TraceHop::default()
            }],
            ..RequestTrace::default()
        },
    ];

    let fixtures = build_demo_fixtures(now_secs, false);

    DemoDataset {
        mode: DemoMode::Normal,
        now_ms,
        gateway_status: GatewayStatus {
            version: "0.4.5".into(),
            instance_id: "inst_local".into(),
            zone: NetworkZone::Local,
            federation_protocol_version: 1,
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 14_820,
            safe_mode: false,
            revision: 47,
            mcp_enabled: true,
            skills_enabled: true,
            web_search_mode: Default::default(),
        },
        agents,
        providers,
        provider_models,
        keypools,
        key_meta,
        provider_quotas,
        mcp_servers,
        mcp_config,
        skills,
        matrix_rows,
        pending_assignments,
        previews,
        protocol_status,
        model_policy,
        router_config,
        traces,
        eligibility: CapabilityEligibility::default(),
        detailed_models: fixtures.detailed_models,
        provider_std_settings: fixtures.provider_std_settings,
        demo_mcp_registry: fixtures.demo_mcp_registry,
        demo_skills_search: fixtures.demo_skills_search,
        demo_sample_skill_review: fixtures.demo_sample_skill_review,
        local_plugins: fixtures.local_plugins,
        remote_catalog: fixtures.remote_catalog,
        sample_approval: fixtures.sample_approval,
        demo_plugin_ui: fixtures.demo_plugin_ui,
        peers: fixtures.peers,
        api_keys: fixtures.api_keys,
        admin_keys: fixtures.admin_keys,
        zone_profiles: fixtures.zone_profiles,
        log_files: fixtures.log_files,
        logs: fixtures.logs,
        storage: fixtures.storage,
        network_config: fixtures.network_config,
        sync_status: fixtures.sync_status,
        demo_sync_ssh_pubkey: fixtures.demo_sync_ssh_pubkey,
        demo_sync_snapshot_json: fixtures.demo_sync_snapshot_json,
        demo_drift_paths: fixtures.demo_drift_paths,
    }
}

// ------------------------------------------------------------------ WorstCase 数据集构造（break-ui）

/// 超过 120 字符的真实企业级模型 ID（测试单行截断、中间省略与路由列宽）。
pub const WORST_CASE_LONG_MODEL_ID: &str = "enterprise-gateway-eu-central-1/anthropic.claude-opus-4-6-20260901-v2:0-extended-thinking-context-1m-dedicated-provisioned-throughput";

/// 无空格不可断行的长 MCP Streamable HTTP 端点 URL（使用 RFC 2606 `.example.com` 保留域名）。
pub const WORST_CASE_UNBREAKABLE_MCP_URL: &str = "https://mcp.northwind-industries-holdings.example.com/workspaces/platform-infrastructure/v2/streamable-http/9f8e7d6c5b4a4c3d8e2f1a0b9c8d7e6f?transport=sse&tenant=global-enterprise-prod";

fn build_worst_case_dataset() -> DemoDataset {
    let now_ms = DEMO_REFERENCE_NOW_MS;
    let now_secs = now_ms / 1000;

    // 覆盖 CATALOG.md 中的 CJK+English+emoji、越南语堆叠变音符、单字母名、德语超长复合词、HTML 转义字面量与缺失可选字段
    let agents = vec![
        DemoAgent {
            agent_id: "opencode".into(),
            plugin_id: "agent-opencode".into(),
            name: "🦊 OpenCode · 生产工作区 Aleksandra Wiśniewska-Kowalczyk".into(),
            version: "0.4.5-rc.12+20261209.abcdef123456".into(),
            active: true,
            last_snapshot: Some("snap-opencode-9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f".into()),
            rules_support: AgentRulesSupport {
                global_path: Some(
                    "~/.config/opencode/workspaces/northwind-industries-holdings/AGENTS.md".into(),
                ),
                workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
            },
            private_state: AgentPrivateState {
                has_rules_file: true,
                has_private_rules: true,
                has_managed_rules: true,
                private_mcp_names: vec![
                    "Benachrichtigungseinstellungen-MCP-Gateway".into(),
                    "<script>alert(1)</script> &amp; **bold**".into(),
                ],
                private_skill_names: vec!["Q3-Board-Deck-FINAL-v12-approved-by-legal".into()],
                managed_skill_names: (1..=12).map(|i| format!("skill-managed-{i:03}")).collect(),
                skills_dir: Some("~/.config/opencode/skills".into()),
            },
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
                reasoning_effort: Some("xhigh".into()),
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.config/opencode/opencode.json".into()),
            pending_sync: true,
        },
        DemoAgent {
            agent_id: "claude".into(),
            plugin_id: "agent-claude".into(),
            name: "👩🏽‍💻 Claude Code (Đặng Thị Ngọc Hân · 企业研发集群)".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: None, // 缺失可选字段
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::FullTakeover,
                default_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: None,
            pending_sync: true,
        },
        DemoAgent {
            agent_id: "codex".into(),
            plugin_id: "agent-codex".into(),
            name: "J".into(), // 单字母极端短名
            version: "0.4.5".into(),
            active: true,
            last_snapshot: Some("s1".into()),
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: Some("m".into()),
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: Some("~/.codex/config.toml".into()),
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "pi".into(),
            plugin_id: "agent-pi".into(),
            name: "王秀英 · Christopher Alexander Montgomery III".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: None, // 跟随网关默认（缺失自身覆盖）
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: None,
            pending_sync: false,
        },
        DemoAgent {
            agent_id: "zed".into(),
            plugin_id: "agent-zed".into(),
            name: "Zed · Benachrichtigungseinstellungen".into(),
            version: "0.4.5".into(),
            active: true,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                sync_skills: false,
                default_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
                reasoning_effort: None,
                ..AgentSyncPolicy::default()
            },
            config_path: Some("$CONFIG_DIR/zed/settings.json".into()),
            pending_sync: true,
        },
        DemoAgent {
            agent_id: "dsh".into(),
            plugin_id: "agent-dsh".into(),
            name: "<script>alert(1)</script> &amp; **bold**".into(),
            version: "0.4.5".into(),
            active: false,
            last_snapshot: None,
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Private,
                sync_models: false,
                sync_mcp: false,
                sync_skills: false,
                sync_rules: false,
                default_model: None,
                backup_model: None,
                reasoning_effort: None,
            },
            config_path: None,
            pending_sync: false,
        },
    ];

    // 密钥池覆盖：空池（0 把 Key）、单把 Key 池、多状态高密度池（16 把 Key）
    let mut dense_keys = Vec::with_capacity(16);
    let mut key_meta = BTreeMap::new();
    for i in 1..=16u64 {
        let (health, cooldown, disabled, err) = match i {
            1 => ("healthy", None, false, None),
            2..=4 => (
                "cooldown",
                Some(3_600 * i),
                false,
                Some(format!(
                    "HTTP 429 rate_limit_exceeded on bartholomew.fitzgerald@northwind-industries-holdings.example.com (retry_after={}s)",
                    3_600 * i
                )),
            ),
            5..=7 => (
                "invalid",
                None,
                true,
                Some("凭据已吊销（401 Unauthorized）".into()),
            ),
            8 => (
                "half_open",
                Some(12),
                false,
                Some("正在尝试恢复连接".into()),
            ),
            _ => ("healthy", None, false, None),
        };
        dense_keys.push(PoolKeyStatus {
            id: i,
            label: if i == 1 {
                "主密钥 · 生产集群 northwind-industries-holdings-eu-central-1".into()
            } else {
                format!("key-{i:02}")
            },
            masked: format!("sk-x••••{i:04x}"),
            health: health.into(),
            cooldown_secs: cooldown,
            weight: if i == 1 { 100 } else { 1 },
            priority: (i - 1) as u32,
        });
        key_meta.insert(
            ("provider-enterprise".into(), "enterprise-primary".into(), i),
            DemoKeyMeta {
                disabled,
                requests: if i == 1 { 9_999_999 } else { 0 },
                latency_ms: if i == 1 { Some(99_999) } else { None },
                last_error: err,
                is_primary_active: i == 1,
            },
        );
    }

    let keypools = vec![
        PoolStatus {
            plugin: "provider-enterprise".into(),
            pool: "enterprise-primary".into(),
            strategy: "failover".into(),
            keys: dense_keys,
        },
        // 1-item edge
        PoolStatus {
            plugin: "provider-single".into(),
            pool: "single-key-pool".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "1".into(),
                masked: "••••".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        },
        // 0-item empty pool edge
        PoolStatus {
            plugin: "provider-empty".into(),
            pool: "unconfigured-empty-pool".into(),
            strategy: "failover".into(),
            keys: Vec::new(),
        },
    ];
    key_meta.insert(
        ("provider-single".into(), "single-key-pool".into(), 1),
        DemoKeyMeta {
            disabled: false,
            requests: 1,
            latency_ms: Some(0),
            last_error: None,
            is_primary_active: true,
        },
    );

    let providers = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-enterprise".into(),
            plugin_name: "Northwind Enterprise Gateway & Multi-Region Inference Router".into(),
            provider_id: "enterprise-primary".into(),
            name: "Northwind Enterprise Gateway · 欧洲中部主集群".into(),
            auth: vec!["api_key".into(), "oauth".into()],
            quota_supported: Some(true),
            protocols: vec!["anthropic".into(), "openai_chat".into(), "gemini".into()],
            default_base_url: Some(WORST_CASE_UNBREAKABLE_MCP_URL.into()),
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-single".into(),
            plugin_name: "S".into(),
            provider_id: "single-key-pool".into(),
            name: "S".into(),
            auth: vec!["api_key".into()],
            quota_supported: Some(true),
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-empty".into(),
            plugin_name: "Empty Provider".into(),
            provider_id: "unconfigured-empty-pool".into(),
            name: "未配置空池供应商".into(),
            auth: Vec::new(),
            quota_supported: None,
            protocols: Vec::new(),
            ..ProviderCapabilityInfo::default()
        },
    ];

    let provider_models = ProviderModelsResponse {
        ttl_secs: 0,
        updated_at: 0, // 零时间戳边界
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-enterprise".into(),
                provider_id: "enterprise-primary".into(),
                label: "Northwind Enterprise Gateway · 欧洲中部主集群".into(),
                pool: "enterprise-primary".into(),
                protocols: vec!["anthropic".into()],
                status: ProviderModelFetchStatus::Ok,
                models: vec![ProviderModelItem {
                    id: WORST_CASE_LONG_MODEL_ID.into(),
                    name: WORST_CASE_LONG_MODEL_ID.into(),
                    owned_by: None,
                    protocols: vec!["anthropic".into()],
                    limit: Some(ProviderModelLimit {
                        context: Some(10_000_000),
                        output: None,
                    }),
                    enabled: true,
                    reasoning_efforts: vec![
                        "off".into(),
                        "minimal".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                        "max".into(),
                    ],
                    default_reasoning_effort: None,
                    ..ProviderModelItem::default()
                }],
                fetched_at: now_secs,
                enabled_count: 1,
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-empty".into(),
                provider_id: "unconfigured-empty-pool".into(),
                label: "未配置空池供应商".into(),
                pool: "unconfigured-empty-pool".into(),
                status: ProviderModelFetchStatus::Error,
                models: Vec::new(),
                stale: true,
                error: Some(
                    "上游返回 503 Service Unavailable：https://api.northwind-industries-holdings.example.com/v1/models 连接超时（30000ms）"
                        .into(),
                ),
                latency_ms: 30_000,
                enabled_count: 0,
                ..ProviderModelsEntry::default()
            },
        ],
        routes_added: Vec::new(),
    };

    // 配额极值：0% 剩余（usage 100%）、100% 剩余（usage 0%）、超限 142%、负余额 -$12,345,678.90、未配置空快照
    let provider_quotas = ProviderQuotaResponse {
        fetched_at: now_secs,
        entries: vec![
            ProviderQuotaEntry {
                plugin_id: "provider-enterprise".into(),
                provider_id: "enterprise-primary".into(),
                label: "Northwind Enterprise · 0% 剩余与超限".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("enterprise-tier".into()),
                    label: None,
                    unit: Some("Tokens".into()),
                    healthy: Some(false),
                    warning: Some("当前周期配额已耗尽（0% 剩余）并产生超额透支".into()),
                    currency: Some("usd".into()),
                    balance: Some(-12_345_678.90),
                    display: Some("-$12,345,678.90".into()),
                    windows: vec![
                        ProviderQuotaWindow {
                            name: "5 小时（已耗尽 0% 剩余）".into(),
                            used: Some(1_000_000.0),
                            limit: Some(1_000_000.0),
                            usage_percent: Some(100.0),
                            ..ProviderQuotaWindow::default()
                        },
                        ProviderQuotaWindow {
                            name: "本月（超限 142%）".into(),
                            used: Some(14_200_000.0),
                            limit: Some(10_000_000.0),
                            usage_percent: Some(142.0),
                            ..ProviderQuotaWindow::default()
                        },
                    ],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 9_999,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-single".into(),
                provider_id: "single-key-pool".into(),
                label: "S · 100% 满额剩余".into(),
                status: ProviderQuotaStatus::Ok,
                quota: Some(ProviderQuotaSnapshot {
                    plan: Some("full".into()),
                    unit: Some("Flows".into()),
                    healthy: Some(true),
                    windows: vec![ProviderQuotaWindow {
                        name: "5 小时（100% 剩余）".into(),
                        used: Some(0.0),
                        limit: Some(1_000_000.0),
                        usage_percent: Some(0.0),
                        ..ProviderQuotaWindow::default()
                    }],
                    ..ProviderQuotaSnapshot::default()
                }),
                latency_ms: 0,
                ..ProviderQuotaEntry::default()
            },
            ProviderQuotaEntry {
                plugin_id: "provider-empty".into(),
                provider_id: "unconfigured-empty-pool".into(),
                label: "未配置空池供应商".into(),
                status: ProviderQuotaStatus::Unconfigured,
                quota: None,
                message: None,
                latency_ms: 0,
                ..ProviderQuotaEntry::default()
            },
        ],
    };

    // 200+ 列表条目：120 个 MCP Server + 2 个内置搜索工具 + 90 个 Skills = 212 条
    let mut mcp_servers = Vec::with_capacity(120);
    let mut mcp_assignments = Vec::with_capacity(122);
    for i in 0..120usize {
        let id = if i == 0 {
            "northwind-unbreakable-streamable-http-enterprise-gateway".to_string()
        } else if i == 1 {
            "j".to_string()
        } else {
            format!("mcp-service-{i:03}")
        };
        let label = match i {
            0 => "🦊 Northwind MCP · Aleksandra Wiśniewska-Kowalczyk (生产只读集群)".into(),
            1 => "J".into(),
            2 => "Benachrichtigungseinstellungen-MCP-Server".into(),
            3 => "<script>alert(1)</script> &amp; **bold**".into(),
            4 => "Paramètres de confidentialité et de sécurité · 能力网关".into(),
            _ => format!("企业服务节点 #{i:03} · analytics-pipeline-v2"),
        };
        let url = if i == 0 {
            WORST_CASE_UNBREAKABLE_MCP_URL.to_string()
        } else {
            format!(
                "https://mcp-{i:03}.northwind-industries-holdings.example.com/v2/streamable/9f8e7d6c5b4a{i:04}"
            )
        };
        mcp_servers.push(McpServerInfo {
            plugin_id: "mcp-hub".into(),
            id: id.clone(),
            label: label.clone(),
            url,
            auth_pool: None,
            auth_headers: Vec::new(),
            source: None,
        });
        let (enabled, targets) = match i % 4 {
            0 => (
                true,
                Targets::Specific {
                    agents: vec!["opencode".into(), "claude".into(), "zed".into()],
                },
            ),
            1 => (
                true,
                Targets::Specific {
                    agents: vec!["codex".into()],
                },
            ),
            2 => (true, Targets::Global),
            _ => (false, Targets::Specific { agents: Vec::new() }),
        };
        mcp_assignments.push(Assignment {
            id,
            label,
            enabled,
            targets,
            load_mode: if i % 2 == 0 {
                LoadMode::Static
            } else {
                LoadMode::Dynamic
            },
        });
    }
    mcp_assignments.push(Assignment {
        id: "web_search".into(),
        label: "Web Search".into(),
        enabled: true,
        targets: Targets::Specific {
            agents: vec!["opencode".into(), "claude".into()],
        },
        load_mode: LoadMode::Dynamic,
    });
    mcp_assignments.push(Assignment {
        id: "fetch".into(),
        label: "Fetch".into(),
        enabled: false,
        targets: Targets::Specific { agents: Vec::new() },
        load_mode: LoadMode::Static,
    });

    let mut skills = Vec::with_capacity(90);
    let mut skill_assignments = Vec::with_capacity(90);
    for i in 0..90usize {
        let id = format!("skill-stress-{i:03}");
        let name = match i {
            0 => "👩🏽‍💻 Đặng Thị Ngọc Hân · Q3 Board Deck — FINAL (revised) v12 [approved].md".into(),
            1 => "A".into(),
            2 => "IMG_20250914_183022_HDR_portrait_edited_edited_skill_bundle".into(),
            _ => format!("自动化审查技能 #{i:03} · Rust/TS/SQL 多栈规范"),
        };
        skills.push(DemoSkillMeta {
            id: id.clone(),
            name: name.clone(),
            summary: if i % 3 == 0 {
                String::new() // 缺失摘要边界
            } else {
                format!("第 {i:03} 条极限压力技能描述，用于校验长列表虚拟滚动与截断策略")
            },
            source_path: format!("~/.zenpie/data/skills/{id}/Q3-Board-Deck-FINAL-v12/SKILL.md"),
        });
        skill_assignments.push(Assignment {
            id,
            label: name,
            enabled: i % 3 != 2,
            targets: if i % 3 == 0 {
                Targets::Specific {
                    agents: vec![
                        "opencode".into(),
                        "claude".into(),
                        "codex".into(),
                        "pi".into(),
                    ],
                }
            } else if i % 3 == 1 {
                Targets::Specific {
                    agents: vec!["claude".into()],
                }
            } else {
                Targets::Specific { agents: Vec::new() }
            },
            load_mode: if i % 2 == 0 {
                LoadMode::Static
            } else {
                LoadMode::Dynamic
            },
        });
    }

    let mut matrix_rows = Vec::with_capacity(mcp_assignments.len() + skill_assignments.len());
    for a in &mcp_assignments {
        matrix_rows.push(MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: a.clone(),
        });
    }
    for a in &skill_assignments {
        matrix_rows.push(MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".into(),
            assignment: a.clone(),
        });
    }

    let pending_assignments = vec![
        PendingAssignmentChange {
            agent_id: "opencode".into(),
            capability: Capability::Mcp,
            tool_id: "northwind-unbreakable-streamable-http-enterprise-gateway".into(),
            kind: PendingChangeKind::Write,
        },
        PendingAssignmentChange {
            agent_id: "claude".into(),
            capability: Capability::Skills,
            tool_id: "skill-stress-000".into(),
            kind: PendingChangeKind::Remove,
        },
    ];

    let mcp_config = McpConfigDto {
        enabled: true,
        servers: mcp_servers.clone(),
        assignments: mcp_assignments,
        search: SearchConfigDto::default(),
    };

    // 同步预览覆盖：空预览 + 超长行 Diff 预览
    let mut previews = BTreeMap::new();
    previews.insert(
        "agent-codex".into(),
        Preview {
            agent: "agent-codex".into(),
            digest: "empty-preview-digest".into(),
            changes: Vec::new(),
        },
    );
    previews.insert(
        "agent-opencode".into(),
        Preview {
            agent: "agent-opencode".into(),
            digest: "worst-case-preview-digest".into(),
            changes: vec![FileChange {
                path: "~/.config/opencode/opencode.json".into(),
                real: PathBuf::from("/Users/demo/.config/opencode/opencode.json"),
                before: Some("{\n  \"model\": \"old-model\"\n}\n".into()),
                after: Some(format!(
                    "{{\n  \"model\": \"{WORST_CASE_LONG_MODEL_ID}\",\n  \"mcp_url\": \"{WORST_CASE_UNBREAKABLE_MCP_URL}\"\n}}\n"
                )),
            }],
        },
    );

    // 220 条追踪记录：第 0 条制造 999,999 TPS 极值，第 1 条为 0 output_tokens（缺失可选字段），其余覆盖 200+ 滚动列表
    let mut traces = Vec::with_capacity(220);
    traces.push(RequestTrace {
        request_id: "req_worst_999999_tps".into(),
        instance_id: "inst_worst".into(),
        started_at_ms: now_ms - 2_000,
        kind: "inference".into(),
        agent: Some("opencode".into()),
        model: Some(WORST_CASE_LONG_MODEL_ID.into()),
        protocol: Some("anthropic".into()),
        status: 200,
        total_ms: 1_000,
        ttft_ms: Some(0),
        input_tokens: Some(1_000_000),
        output_tokens: Some(999_999),
        actual_model: Some(WORST_CASE_LONG_MODEL_ID.into()),
        hops: vec![TraceHop {
            target: "provider".into(),
            plugin: Some("provider-enterprise".into()),
            provider: Some("enterprise-primary".into()),
            model: Some(WORST_CASE_LONG_MODEL_ID.into()),
            status: Some(200),
            latency_ms: 0,
            outcome: "ok".into(),
            ..TraceHop::default()
        }],
        ..RequestTrace::default()
    });
    // 缺失全部可选字段 + 0ms / 失败状态
    traces.push(RequestTrace {
        request_id: "req_worst_missing_fields".into(),
        instance_id: "inst_worst".into(),
        started_at_ms: now_ms - 4_000,
        kind: "inference".into(),
        agent: None,
        key_id: None,
        model: None,
        protocol: None,
        status: 503,
        total_ms: 0,
        ttft_ms: None,
        input_tokens: None,
        output_tokens: None,
        decision: None,
        error_summary: Some("上游不可达：连接超时".into()),
        ..RequestTrace::default()
    });
    for i in 2..220u64 {
        // 放在窗口外（超过 60s）避免稀释第 0 条的 999,999 TPS 极值，同时保持 220 条完整历史列表
        traces.push(RequestTrace {
            request_id: format!("req_worst_{i:04}"),
            instance_id: "inst_worst".into(),
            started_at_ms: now_ms.saturating_sub(120_000 + i * 1_000),
            kind: if i % 5 == 0 {
                "mcp".into()
            } else {
                "inference".into()
            },
            agent: Some(match i % 5 {
                0 => "opencode".into(),
                1 => "claude".into(),
                2 => "codex".into(),
                3 => "pi".into(),
                _ => "zed".into(),
            }),
            model: Some(if i % 5 == 0 {
                format!("mcp-service-{:03}", i % 120)
            } else {
                WORST_CASE_LONG_MODEL_ID.into()
            }),
            status: if i % 11 == 0 { 429 } else { 200 },
            total_ms: 500 + (i % 7) * 250,
            ttft_ms: if i % 5 == 0 { None } else { Some(120) },
            output_tokens: if i % 5 == 0 || i % 11 == 0 {
                None
            } else {
                Some(64 + i)
            },
            ..RequestTrace::default()
        });
    }

    let fixtures = build_demo_fixtures(now_secs, true);

    DemoDataset {
        mode: DemoMode::WorstCase,
        now_ms,
        gateway_status: GatewayStatus {
            version: "0.4.5".into(),
            instance_id: "inst_worst".into(),
            zone: NetworkZone::Local,
            federation_protocol_version: 1,
            inference_addr: "127.0.0.1:3625".into(),
            admin_addr: "127.0.0.1:3626".into(),
            uptime_secs: 0,
            safe_mode: true,
            revision: 999_999,
            mcp_enabled: true,
            skills_enabled: true,
            web_search_mode: Default::default(),
        },
        agents,
        providers,
        provider_models,
        keypools,
        key_meta,
        provider_quotas,
        mcp_servers,
        mcp_config,
        skills,
        matrix_rows,
        pending_assignments,
        previews,
        protocol_status: ProtocolStatus {
            active_plugin: None, // 缺失可选字段
            generation: None,
            capabilities: None,
            config: ProtocolConfig::default(),
            active_streams: 0,
            max_instances: 0,
            translations_ok: 999_999,
            translations_failed: 42_000,
        },
        model_policy: ModelPolicyDto::default(),
        router_config: RouterConfigDto {
            routes: vec![RouterRouteDto {
                name: WORST_CASE_LONG_MODEL_ID.into(),
                candidates: vec![RouterCandidateDto {
                    plugin: Some("provider-enterprise".into()),
                    provider: Some("enterprise-primary".into()),
                    pool: Some("enterprise-primary".into()),
                    model: WORST_CASE_LONG_MODEL_ID.into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            }],
            aliases: BTreeMap::new(),
            default_route: None,
        },
        traces,
        eligibility: CapabilityEligibility::default(),
        detailed_models: fixtures.detailed_models,
        provider_std_settings: fixtures.provider_std_settings,
        demo_mcp_registry: fixtures.demo_mcp_registry,
        demo_skills_search: fixtures.demo_skills_search,
        demo_sample_skill_review: fixtures.demo_sample_skill_review,
        local_plugins: fixtures.local_plugins,
        remote_catalog: fixtures.remote_catalog,
        sample_approval: fixtures.sample_approval,
        demo_plugin_ui: fixtures.demo_plugin_ui,
        peers: fixtures.peers,
        api_keys: fixtures.api_keys,
        admin_keys: fixtures.admin_keys,
        zone_profiles: fixtures.zone_profiles,
        log_files: fixtures.log_files,
        logs: fixtures.logs,
        storage: fixtures.storage,
        network_config: fixtures.network_config,
        sync_status: fixtures.sync_status,
        demo_sync_ssh_pubkey: fixtures.demo_sync_ssh_pubkey,
        demo_sync_snapshot_json: fixtures.demo_sync_snapshot_json,
        demo_drift_paths: fixtures.demo_drift_paths,
    }
}

struct DemoExtraFixtures {
    detailed_models: Vec<InferenceModelItem>,
    provider_std_settings: serde_json::Value,
    demo_mcp_registry: Vec<mcp_registry::Listing>,
    demo_skills_search: Vec<skills_discovery::SearchHit>,
    demo_sample_skill_review: Option<Arc<skills_discovery::Review>>,
    local_plugins: LocalPluginsSnapshot,
    remote_catalog: RemoteCatalogSnapshot,
    sample_approval: Option<ApprovalDialogModel>,
    demo_plugin_ui: BTreeMap<String, (PluginUiDescribe, Option<StatusView>)>,
    peers: Vec<PeerInfo>,
    api_keys: Vec<KeySummary>,
    admin_keys: Vec<KeySummary>,
    zone_profiles: Vec<ZoneProfile>,
    log_files: Vec<LogFileInfo>,
    logs: Vec<LogEntry>,
    storage: Option<StorageStats>,
    network_config: NetworkConfigDto,
    sync_status: SyncStatus,
    demo_sync_ssh_pubkey: Option<String>,
    demo_sync_snapshot_json: String,
    demo_drift_paths: BTreeMap<String, String>,
}

fn build_demo_fixtures(now_secs: u64, worst_case: bool) -> DemoExtraFixtures {
    let detailed_models = vec![
        InferenceModelItem {
            id: "claude-sonnet-4-6".into(),
            owned_by: "zenpie".into(),
            providers: vec![
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                },
                ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux-builder".into(),
                    label: "ZenMux Builder".into(),
                },
            ],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_reasoning_effort: Some("medium".into()),
            limit: Some(ProviderModelLimit {
                context: Some(200_000),
                output: Some(64_000),
            }),
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "claude-opus-4-6".into(),
            owned_by: "zenpie".into(),
            providers: vec![
                ModelProviderOrigin {
                    plugin: "provider-zenmux".into(),
                    provider: "zenmux-builder".into(),
                    label: "ZenMux Builder".into(),
                },
                ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                },
            ],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
            default_reasoning_effort: Some("high".into()),
            limit: Some(ProviderModelLimit {
                context: Some(524_288),
                output: Some(128_000),
            }),
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "gpt-5.4".into(),
            owned_by: "OpenAI".into(),
            providers: vec![ModelProviderOrigin {
                plugin: "provider-std".into(),
                provider: "openai".into(),
                label: "OpenAI".into(),
            }],
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_reasoning_effort: Some("high".into()),
            limit: Some(ProviderModelLimit {
                context: Some(400_000),
                output: Some(128_000),
            }),
            ..InferenceModelItem::default()
        },
        InferenceModelItem {
            id: "hk-gpu/deepseek-r1".into(),
            owned_by: "peer:hk-gpu".into(),
            zone: Some("external".into()),
            env: Some("香港 GPU".into()),
            translated: false,
            providers: Vec::new(),
            reasoning_efforts: vec!["medium".into(), "high".into()],
            default_reasoning_effort: Some("high".into()),
            limit: Some(ProviderModelLimit {
                context: Some(128_000),
                output: Some(32_768),
            }),
            ..InferenceModelItem::default()
        },
    ];

    let provider_std_settings = serde_json::json!({
        "instances": [
            {
                "id": "deepseek",
                "label": "DeepSeek",
                "protocol": "openai",
                "base_url": "https://api.deepseek.com/v1"
            }
        ]
    });

    let demo_mcp_registry = vec![
        mcp_registry::Listing {
            name: "io.github.upstash/context7".into(),
            version: "1.4.2".into(),
            title: "Context7".into(),
            description: "实时查询最新开源框架与库文档".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
        mcp_registry::Listing {
            name: "com.github/github-mcp-server".into(),
            version: "2.1.0".into(),
            title: "GitHub MCP".into(),
            description: "读写仓库 Issue、PR 与代码搜索".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
        mcp_registry::Listing {
            name: "com.notion/mcp".into(),
            version: "1.0.8".into(),
            title: "Notion".into(),
            description: "检索并编辑 Notion 文档与数据库".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
        mcp_registry::Listing {
            name: "io.sentry/sentry-mcp".into(),
            version: "0.9.3".into(),
            title: "Sentry".into(),
            description: "查询线上异常堆栈与发布健康度".into(),
            streamable_http: true,
            source: None,
            attribution: None,
        },
    ];

    let demo_skills_search = vec![
        skills_discovery::SearchHit {
            name: "rust-review".into(),
            repository: "ZenAppDev/zenpie-skills".into(),
            skill_id: "rust-review".into(),
        },
        skills_discovery::SearchHit {
            name: "security-audit".into(),
            repository: "ZenAppDev/zenpie-skills".into(),
            skill_id: "security-audit".into(),
        },
        skills_discovery::SearchHit {
            name: "gpui-polish".into(),
            repository: "ZenAppDev/zenpie-skills".into(),
            skill_id: "gpui-polish".into(),
        },
    ];

    let demo_sample_skill_review = skills_discovery::review_from_files(
        "https://github.com/ZenAppDev/zenpie-skills",
        "skills/security-audit",
        BTreeMap::from([
            (
                "SKILL.md".into(),
                "---\nname: security-audit\ndescription: 检查权限边界、密钥脱敏与出站主机白名单。\n---\n\n# Security Audit\n\n1. 核对所有外部请求是否经过出站主机白名单。\n2. 确认日志与错误摘要中不含明文凭据。\n".into(),
            ),
            (
                "references/checklist.md".into(),
                "- 禁止明文密钥落盘\n- 校验 SHA-256 摘要\n".into(),
            ),
        ]),
    )
    .ok()
    .map(Arc::new);

    let mut local_plugins = LocalPluginsSnapshot {
        installed: vec![
            InstalledPluginRow {
                id: "provider-std".into(),
                name: "Standard Providers".into(),
                version: "1.2.0".into(),
                kind: "wasm".into(),
                slots: vec!["provider".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("a1b2c3d4e5f60718293a4b5c6d7e8f90".into()),
                update: None,
                can_rollback: true,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "http_allow_hosts": ["api.anthropic.com", "api.openai.com", "api.deepseek.com"]
                }),
            },
            InstalledPluginRow {
                id: "provider-zenmux".into(),
                name: "ZenMux".into(),
                version: "1.1.0".into(),
                kind: "wasm".into(),
                slots: vec!["provider".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("11223344556677889900aabbccddeeff".into()),
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "http_allow_hosts": ["zenmux.ai"]
                }),
            },
            InstalledPluginRow {
                id: "middleware-redact".into(),
                name: "PII Redact Middleware".into(),
                version: "1.0.2".into(),
                kind: "wasm".into(),
                slots: vec!["middleware".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("99887766554433221100ffeeddccbbaa".into()),
                update: None,
                can_rollback: true,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "use_slots": ["middleware"]
                }),
            },
            InstalledPluginRow {
                id: "agent-claude".into(),
                name: "Claude Code Adapter".into(),
                version: "1.0.4".into(),
                kind: "wasm".into(),
                slots: vec!["agent".into()],
                host: PluginHost::Local,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("fedcba98765432100123456789abcdef".into()),
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::json!({
                    "agent_paths": ["~/.claude.json", "~/.claude/CLAUDE.md", "~/.claude/skills/**"]
                }),
            },
        ],
        exclusive_slots: vec![
            ExclusiveSlotRow {
                slot: "router".into(),
                host: PluginHost::Gateway,
                active_id: Some("router-core".into()),
                candidates: vec!["router-core".into()],
            },
            ExclusiveSlotRow {
                slot: "protocol".into(),
                host: PluginHost::Gateway,
                active_id: Some("protocol-core".into()),
                candidates: vec!["protocol-core".into()],
            },
            ExclusiveSlotRow {
                slot: "mcp".into(),
                host: PluginHost::Gateway,
                active_id: Some("mcp-hub".into()),
                candidates: vec!["mcp-hub".into()],
            },
            ExclusiveSlotRow {
                slot: "skills".into(),
                host: PluginHost::Local,
                active_id: Some("skills-hub".into()),
                candidates: vec!["skills-hub".into()],
            },
        ],
        update_count: 1,
    };

    let mut remote_catalog = RemoteCatalogSnapshot {
        catalog: vec![
            CatalogPluginRow {
                source_id: "official".into(),
                entry: RegistryEntryInfo {
                    id: "observer-otlp".into(),
                    name: "OTLP Telemetry Observer".into(),
                    description: "将推理与 MCP 追踪导出至 OpenTelemetry 后端".into(),
                    license: Some("Apache-2.0".into()),
                    path: "plugins/observer-otlp".into(),
                    version: "1.1.0".into(),
                    tag: "observer-otlp-v1.1.0".into(),
                    abi_version: "1.1".into(),
                    decl_version: Some("1.1".into()),
                    min_host_version: Some("0.4.0".into()),
                    kind: "wasm".into(),
                    targets: vec!["wasm32-unknown-unknown".into()],
                    slots: vec![RegistrySlot {
                        slot: "observer".into(),
                        cardinality: "multi".into(),
                    }],
                    download_url: "https://github.com/ZenAppDev/zenpie-plugins/releases/download/observer-otlp-v1.1.0/observer-otlp.tar.gz".into(),
                    sha256: "3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a".into(),
                    published_at: "2026-12-08T10:00:00Z".into(),
                    summary: Some("支持批量压缩与熔断降级".into()),
                    changelog_url: None,
                    deprecated: None,
                },
                host: PluginHost::Gateway,
                installed: false,
                new_in_registry: true,
                incompatible: None,
            },
            CatalogPluginRow {
                source_id: "official".into(),
                entry: RegistryEntryInfo {
                    id: "provider-copilot".into(),
                    name: "GitHub Copilot Provider".into(),
                    description: "通过 OAuth 设备码接入 GitHub Copilot 模型订阅".into(),
                    license: Some("Apache-2.0".into()),
                    path: "plugins/provider-copilot".into(),
                    version: "1.3.0".into(),
                    tag: "provider-copilot-v1.3.0".into(),
                    abi_version: "1.1".into(),
                    decl_version: Some("1.1".into()),
                    min_host_version: Some("0.4.0".into()),
                    kind: "wasm".into(),
                    targets: vec!["wasm32-unknown-unknown".into()],
                    slots: vec![RegistrySlot {
                        slot: "provider".into(),
                        cardinality: "multi".into(),
                    }],
                    download_url: "https://github.com/ZenAppDev/zenpie-plugins/releases/download/provider-copilot-v1.3.0/provider-copilot.tar.gz".into(),
                    sha256: "7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b".into(),
                    published_at: "2026-12-07T08:30:00Z".into(),
                    summary: Some("支持订阅配额查询与自动刷新令牌".into()),
                    changelog_url: None,
                    deprecated: None,
                },
                host: PluginHost::Gateway,
                installed: false,
                new_in_registry: false,
                incompatible: None,
            },
        ],
        new_count: 1,
        last_synced_at: Some(now_secs.saturating_sub(420)),
        stale: false,
        sources: Vec::new(),
    };

    if worst_case {
        local_plugins.installed.push(InstalledPluginRow {
            id: "middleware-enterprise-audit-compliance-extremely-long-plugin-identifier-2026".into(),
            name: "Enterprise Audit & Compliance Telemetry Guardrail 插件 · مراقب الامتثال السحابي 🔐".into(),
            version: "2.14.9-rc.4+build.20261209".into(),
            kind: "wasm".into(),
            slots: vec!["middleware".into(), "observer".into()],
            host: PluginHost::Gateway,
            source: "corp-internal-mirror".into(),
            enabled: true,
            active: true,
            state_label: "待权限确认".into(),
            sha256: Some("中文摘要前缀9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f1a0b".into()),
            update: None,
            can_rollback: true,
            pinned: true,
            pending_reasons: vec![
                "新增出站域名 audit-collector.ap-southeast-1.enterprise.internal.example.com 需要人工复核".into(),
            ],
            capabilities: serde_json::json!({
                "http_allow_hosts": [
                    "audit-collector.ap-southeast-1.enterprise.internal.example.com",
                    "siem-ingest-primary.northwind-security-ops.internal"
                ]
            }),
        });
        remote_catalog.catalog.push(CatalogPluginRow {
            source_id: "official".into(),
            entry: RegistryEntryInfo {
                id: "observer-clickhouse-hyper-scale-distributed-tracing-exporter".into(),
                name: "ClickHouse 超大规模分布式追踪与多语种日志导出器 — مراقب القياسات السحابية 🚀".into(),
                description: "将每条推理请求、工具调用、重试回退与跨区域联邦延迟以零拷贝批次推送至自托管 ClickHouse / OpenTelemetry 集群，并支持自定义字段脱敏与按租户限流告警。".into(),
                license: Some("Apache-2.0 OR MIT".into()),
                path: "plugins/observer-clickhouse-hyper-scale-distributed-tracing-exporter".into(),
                version: "3.18.0-beta.2".into(),
                tag: "observer-clickhouse-v3.18.0-beta.2".into(),
                abi_version: "1.1".into(),
                decl_version: Some("1.1".into()),
                min_host_version: Some("0.4.0".into()),
                kind: "wasm".into(),
                targets: vec!["wasm32-unknown-unknown".into()],
                slots: vec![RegistrySlot {
                    slot: "observer".into(),
                    cardinality: "multi".into(),
                }],
                download_url: "https://github.com/ZenAppDev/zenpie-plugins/releases/download/observer-clickhouse-v3.18.0-beta.2/observer-clickhouse-hyper-scale-distributed-tracing-exporter-wasm32.tar.gz".into(),
                sha256: "e9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8".into(),
                published_at: "2026-12-09T14:22:00Z".into(),
                summary: Some("极端长描述压测：支持百万级事件吞吐、断网本地环形缓冲与阿拉伯语/中日韩日志字段完整透传。".into()),
                changelog_url: Some("https://github.com/ZenAppDev/zenpie-plugins/releases/tag/observer-clickhouse-v3.18.0-beta.2".into()),
                deprecated: None,
            },
            host: PluginHost::Gateway,
            installed: false,
            new_in_registry: true,
            incompatible: None,
        });
        remote_catalog.new_count += 1;
    }

    let sample_approval = Some(ApprovalDialogModel::from_diff(
        PluginUpdateDiff {
            id: "observer-otlp".into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
            from_version: None,
            to_version: "1.1.0".into(),
            old_combined_sha256: None,
            new_combined_sha256: "3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a"
                .into(),
            package_sha256: "7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d"
                .into(),
            kind: "wasm".into(),
            kind_escalated: false,
            requires_individual_confirmation: true,
            added: CapabilityDiff {
                http_allow_hosts: vec!["otlp.example.com".into()],
                allow_private_network: false,
                use_slots: vec!["observer".into()],
                storage: false,
                agent_paths: Vec::new(),
                probe_binaries: Vec::new(),
            },
            capabilities: serde_json::Value::Null,
        },
        PluginHost::Gateway,
    ));

    let redact_status = StatusView {
        summary: Some("已启用脱敏与响应还原（ADR-0015）".into()),
        tone: DeclStatusTone::Ok,
        items: vec![
            StatusItem {
                label: "脱敏规则".into(),
                value: "Email / 手机号 / API Key".into(),
                tone: DeclStatusTone::Neutral,
                mono: false,
            },
            StatusItem {
                label: "累计脱敏".into(),
                value: "148 次".into(),
                tone: DeclStatusTone::Ok,
                mono: true,
            },
        ],
        notices: Vec::new(),
    };
    let redact_describe = PluginUiDescribe {
        layout: None,
        nodes: Vec::new(),
        config_schema: Some(ConfigSchema {
            title: Some("隐私脱敏设置".into()),
            description: Some("在请求离开本机前替换敏感字段，并在收到响应后自动还原。".into()),
            fields: vec![
                FieldSpec {
                    key: "restore_response".into(),
                    label: "响应自动还原".into(),
                    description: Some("将脱敏占位符还原为原始值返回给本机 Agent".into()),
                    kind: FieldKind::Bool,
                    default: Some(serde_json::json!(true)),
                    ..FieldSpec::default()
                },
                FieldSpec {
                    key: "mode".into(),
                    label: "脱敏强度".into(),
                    kind: FieldKind::Select {
                        options: vec![
                            SelectOption {
                                value: "standard".into(),
                                label: "标准（密钥与邮箱）".into(),
                                description: None,
                            },
                            SelectOption {
                                value: "strict".into(),
                                label: "严格（含内网 IP 与路径）".into(),
                                description: None,
                            },
                        ],
                    },
                    default: Some(serde_json::json!("standard")),
                    ..FieldSpec::default()
                },
                FieldSpec {
                    key: "custom_patterns".into(),
                    label: "自定义敏感前缀".into(),
                    placeholder: Some("corp_secret_".into()),
                    kind: FieldKind::StringList,
                    ..FieldSpec::default()
                },
            ],
            ..ConfigSchema::default()
        }),
        actions: vec![ActionSpec {
            id: "test_redact".into(),
            label: "运行脱敏自检".into(),
            description: Some("使用内置样本验证脱敏与还原往返一致性".into()),
            ..ActionSpec::default()
        }],
        status: Some(redact_status.clone()),
    };
    let mut demo_plugin_ui = BTreeMap::new();
    demo_plugin_ui.insert(
        "middleware-redact".into(),
        (redact_describe, Some(redact_status)),
    );

    let mut peers = vec![PeerInfo {
        id: "hk-gpu".into(),
        name: "香港 GPU".into(),
        zone: NetworkZone::External,
        env: Some("香港".into()),
        inference_url: "https://hk-gpu.example.com:3625".into(),
        enabled: true,
        health: PeerHealth::Online,
        latency_ms: Some(38),
        model_count: 2,
        mcp_tool_count: 3,
        ..PeerInfo::default()
    }];
    if worst_case {
        peers.push(PeerInfo {
            id: "corp-intranet-gpu-01".into(),
            name: "公司机房 GPU · Northwind Internal · خادم الرسوميات".into(),
            zone: NetworkZone::Intranet,
            env: Some("内网集群".into()),
            inference_url: "https://gpu-cluster-east-01.production-ai-gateway.northwind-enterprise.internal.example.com:3625/v1/inference".into(),
            enabled: true,
            health: PeerHealth::Degraded,
            latency_ms: Some(980),
            model_count: 14,
            mcp_tool_count: 8,
            ..PeerInfo::default()
        });
        peers.push(PeerInfo {
            id: "ipv6-tokyo-lab".into(),
            name: "东京 IPv6 实验节点 — 超长节点名称验证文本省略与悬停完整展示".into(),
            zone: NetworkZone::External,
            env: Some("ap-northeast-1".into()),
            inference_url: "https://[2001:db8:85a3::8a2e:370:7334]:3625".into(),
            enabled: true,
            health: PeerHealth::Unreachable,
            latency_ms: Some(100_000),
            model_count: 42,
            mcp_tool_count: 19,
            ..PeerInfo::default()
        });
    }

    let api_keys = vec![
        KeySummary {
            id: "key_claude".into(),
            label: "Desktop Sync (claude)".into(),
            agent: Some("claude".into()),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: now_secs.saturating_sub(86_400 * 5),
        },
        KeySummary {
            id: "key_opencode".into(),
            label: "Desktop Sync (opencode)".into(),
            agent: Some("opencode".into()),
            allowed_zones: vec![NetworkZone::Local, NetworkZone::External],
            allowed_envs: Vec::new(),
            profile: None,
            created_at: now_secs.saturating_sub(86_400 * 3),
        },
    ];
    let admin_keys = vec![KeySummary {
        id: "adm_local_desktop".into(),
        label: "本机桌面端管理密钥".into(),
        agent: None,
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: now_secs.saturating_sub(86_400 * 14),
    }];
    let zone_profiles = vec![ZoneProfile {
        id: "local-intranet".into(),
        label: "仅本机与内网".into(),
        allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
        allowed_envs: vec!["公司".into()],
    }];

    let mut log_files = vec![
        LogFileInfo {
            name: "zenpied-runtime.2026-12-09.log".into(),
            path: "~/.zenpie/logs/zenpied-runtime.2026-12-09.log".into(),
            size_bytes: 184_320,
            modified_at: now_secs.saturating_sub(12),
        },
        LogFileInfo {
            name: "zenpie-desktop.2026-12-09.log".into(),
            path: "~/.zenpie/logs/zenpie-desktop.2026-12-09.log".into(),
            size_bytes: 42_190,
            modified_at: now_secs.saturating_sub(45),
        },
    ];
    let mut logs = vec![
        LogEntry {
            ts: now_secs.saturating_sub(15),
            plugin: "router-core".into(),
            level: "info".into(),
            target: "zenpie_core::router".into(),
            message: "claude-sonnet-4-6 -> provider-std/anthropic (200, 38ms)".into(),
        },
        LogEntry {
            ts: now_secs.saturating_sub(95),
            plugin: "provider-std".into(),
            level: "warn".into(),
            target: "zenpie_core::keypool".into(),
            message: "anthropic 主密钥收到 429，请求已自动切换至备用供应商 zenmux-builder".into(),
        },
        LogEntry {
            ts: now_secs.saturating_sub(118),
            plugin: "federation".into(),
            level: "error".into(),
            target: "zenpie_core::peer".into(),
            message: "远程节点 hk-gpu 请求超时（502 Bad Gateway，5004ms）".into(),
        },
    ];
    let storage = if worst_case {
        log_files.push(LogFileInfo {
            name: "zenpied-archive-2026-12-01-through-2026-12-08-compressed-diagnostic-bundle.log".into(),
            path: "~/.zenpie/logs/archive/zenpied-archive-2026-12-01-through-2026-12-08-compressed-diagnostic-bundle.log".into(),
            size_bytes: 1_820_000_000,
            modified_at: now_secs.saturating_sub(3_600 * 6),
        });
        for i in 0..22u64 {
            let (level, plugin, target, message) = match i % 4 {
                0 => (
                    "error",
                    "provider-std",
                    "zenpie_core::upstream::retry_pipeline",
                    format!(
                        "req_wc_{i:02}: upstream https://api.enterprise-gateway-east-01.internal.example.com/v1/chat/completions returned HTTP 503 Service Unavailable after 3 retries (circuit_breaker=half_open, pool=anthropic-enterprise-primary, elapsed={}ms)",
                        1200 + i * 310
                    ),
                ),
                1 => (
                    "warn",
                    "mcp-hub",
                    "zenpie_mcp::streamable_http",
                    format!(
                        "req_wc_{i:02}: MCP server context7-enterprise-mirror slow response ({}ms), session re-negotiated with header X-Trace-Id=00-4bf92f3577b34da6a3ce929d0e0e4736-{i:016x}-01",
                        4800 + i * 190
                    ),
                ),
                2 => (
                    "info",
                    "federation",
                    "zenpie_core::peer::ipv6",
                    format!(
                        "req_wc_{i:02}: forwarded model hk-gpu/deepseek-r1 via [2001:db8:85a3::8a2e:370:7334]:3625 — سجل التدقيق السحابي #{i:02} (200 OK, ttft={}ms)",
                        92 + i * 7
                    ),
                ),
                _ => (
                    "debug",
                    "protocol-core",
                    "zenpie_protocol::translate::anthropic_to_openai",
                    format!(
                        "req_wc_{i:02}: translated tool_use block with 18 nested schema properties and 128000 context cap without lossy downgrade"
                    ),
                ),
            };
            logs.push(LogEntry {
                ts: now_secs.saturating_sub(140 + i * 29),
                plugin: plugin.into(),
                level: level.into(),
                target: target.into(),
                message,
            });
        }
        Some(StorageStats {
            home_dir: "~/.zenpie".into(),
            source_bytes: 1_240_000_000,
            cache_bytes: 9_850_000_000,
            logs_bytes: 1_780_000_000,
            state_bytes: 340_000_000,
        })
    } else {
        Some(StorageStats {
            home_dir: "~/.zenpie".into(),
            source_bytes: 3_480_000,
            cache_bytes: 18_920_000,
            logs_bytes: 2_140_000,
            state_bytes: 420_000,
        })
    };
    let network_config = NetworkConfigDto::default();

    let sync_status = SyncStatus {
        enabled: true,
        git_available: true,
        git_version: Some("git version 2.47.1".into()),
        config: SyncConfigDto {
            enabled: true,
            remote_url: "git@github.com:demo/zenpie-sync.git".into(),
            branch: "main".into(),
            device_name: "MacBook-Pro".into(),
            sync_secrets: false,
            sync_peers_template: true,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: 15,
            proxy: "inherit".into(),
            ..SyncConfigDto::default()
        },
        last_synced_commit: Some("a4b8c2d9".into()),
        last_synced_at: Some(now_secs.saturating_sub(1_200)),
        last_remote_commit: Some("e7f1a09b".into()),
        local_ahead: vec!["config/AGENTS.md".into()],
        remote_ahead: vec!["gateway/router.json".into()],
        converged: Vec::new(),
        conflicts: if worst_case {
            vec![SyncConflictItem {
                path: "gateway/router.json".into(),
                base_hash: Some("1111aaaa".into()),
                local_hash: Some("2222bbbb".into()),
                remote_hash: Some("3333cccc".into()),
                local_preview: r#"{"default_route":"claude-opus-4-6"}"#.into(),
                remote_preview: r#"{"default_route":"claude-sonnet-4-6"}"#.into(),
            }]
        } else {
            Vec::new()
        },
        pending_install_plugins: Vec::new(),
        pending_sync_agents: Vec::new(),
    };
    let demo_sync_ssh_pubkey = Some(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDemoZenPieSyncKeyForOfflinePreviewOnly zenpie@MacBook-Pro"
            .into(),
    );
    let demo_sync_snapshot_json = serde_json::to_string_pretty(&serde_json::json!({
        "files": {
            "gateway/router.json": "{\"default_route\":\"claude-sonnet-4-6\"}",
            "config/AGENTS.md": "# ZenPie Global Rules\n"
        }
    }))
    .unwrap_or_default();

    let mut demo_drift_paths = BTreeMap::new();
    demo_drift_paths.insert("agent-claude".into(), "~/.claude/CLAUDE.md".into());
    demo_drift_paths.insert(
        "agent-opencode".into(),
        "~/.config/opencode/AGENTS.md".into(),
    );

    DemoExtraFixtures {
        detailed_models,
        provider_std_settings,
        demo_mcp_registry,
        demo_skills_search,
        demo_sample_skill_review,
        local_plugins,
        remote_catalog,
        sample_approval,
        demo_plugin_ui,
        peers,
        api_keys,
        admin_keys,
        zone_profiles,
        log_files,
        logs,
        storage,
        network_config,
        sync_status,
        demo_sync_ssh_pubkey,
        demo_sync_snapshot_json,
        demo_drift_paths,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_engine_is_consistent_across_short_and_plugin_ids() {
        // Zed 不支持 Skills，且给出 DESIGN.md 约定的事实原因
        let zed_short = check_tool_eligibility("zed", Capability::Skills, "rust-review");
        let zed_plugin = check_tool_eligibility("agent-zed", Capability::Skills, "rust-review");
        assert_eq!(zed_short, zed_plugin);
        assert_eq!(
            zed_short,
            EligibilityResult::Unsupported {
                reason: "Zed 没有 Skills 机制".into(),
            }
        );

        // Zed 支持 MCP
        assert!(check_tool_eligibility("zed", Capability::Mcp, "context7").is_eligible());
        assert!(check_tool_eligibility("agent-zed", Capability::Mcp, "fetch").is_eligible());

        // Dsh 不支持 Skills
        assert!(!check_tool_eligibility("dsh", Capability::Skills, "verify-test").is_eligible());
        assert!(check_tool_eligibility("dsh", Capability::Mcp, "context7").is_eligible());

        // 其余 4 家官方 Agent 同时支持 MCP 与 Skills
        for agent in ["opencode", "claude", "codex", "pi"] {
            assert!(
                check_tool_eligibility(agent, Capability::Mcp, "context7").is_eligible(),
                "{agent} 应支持 MCP"
            );
            assert!(
                check_tool_eligibility(agent, Capability::Skills, "rust-review").is_eligible(),
                "{agent} 应支持 Skills"
            );
        }

        // 空标识明确返回原因
        assert!(!check_tool_eligibility("", Capability::Mcp, "context7").is_eligible());
        assert!(!check_tool_eligibility("claude", Capability::Mcp, "  ").is_eligible());
    }

    #[test]
    fn eligibility_policy_and_batch_summary_match_single_source_of_truth() {
        let ds = DemoDataset::normal();
        let private_policy = AgentSyncPolicy {
            mode: AgentOwnershipMode::Private,
            ..AgentSyncPolicy::default()
        };
        let res = ds.eligibility.check_with_policy(
            "claude",
            &private_policy,
            Capability::Mcp,
            "context7",
        );
        assert!(!res.is_eligible());
        assert!(res.reason().is_some_and(|r| r.contains("不接管")));

        // 对 Zed 批量检查全部矩阵条目：全部 Skills 应被跳过且原因统一为 "Zed 没有 Skills 机制"
        let batch = ds.eligibility.summarize_batch("zed", &ds.matrix_rows);
        let skill_count = ds
            .matrix_rows
            .iter()
            .filter(|r| r.capability == Capability::Skills)
            .count();
        let mcp_count = ds
            .matrix_rows
            .iter()
            .filter(|r| r.capability == Capability::Mcp)
            .count();
        assert_eq!(batch.eligible_count, mcp_count);
        assert_eq!(batch.skipped.len(), skill_count);
        for skipped in &batch.skipped {
            assert_eq!(skipped.reason, "Zed 没有 Skills 机制");
        }

        // 与逐行 assignment_state 结论严格一致
        for row in &ds.matrix_rows {
            let (state, reason) = ds.assignment_state("zed", row);
            if row.capability == Capability::Skills {
                assert_eq!(state, AssignmentSyncState::Unsupported);
                assert_eq!(reason.as_deref(), Some("Zed 没有 Skills 机制"));
            } else {
                assert_ne!(state, AssignmentSyncState::Unsupported);
                assert!(reason.is_none());
            }
        }
    }

    #[test]
    fn normal_dataset_covers_all_required_entities_and_states() {
        let ds = DemoDataset::for_mode(DemoMode::Normal);
        assert_eq!(ds.mode, DemoMode::Normal);
        assert_eq!(ds.agents.len(), 6, "应包含全部 6 个官方 Agent");
        assert_eq!(ds.managed_agent_count(), (5, 6), "5 接管 + 1 未接管");

        let agent_ids: BTreeSet<&str> = ds.agents.iter().map(|a| a.agent_id.as_str()).collect();
        for expected in ["opencode", "claude", "codex", "pi", "dsh", "zed"] {
            assert!(agent_ids.contains(expected), "缺少官方 Agent: {expected}");
        }

        // 4 个模型密钥池：全部活跃密钥池健康无 429 限流，另含 1 把已停用密钥与 1 个未使用池
        assert_eq!(ds.keypools.len(), 4);
        assert!(ds.is_pool_used("anthropic"));
        assert!(ds.is_pool_used("zenmux-builder"));
        assert!(ds.is_pool_used("openai"));
        assert!(!ds.is_pool_used("minimax-cn"), "MiniMax 应为未使用池");
        assert_eq!(ds.active_pools().len(), 3);
        assert!(
            ds.keypools
                .iter()
                .flat_map(|kp| kp.keys.iter())
                .all(|k| k.health != "cooldown" && k.cooldown_secs.is_none()),
            "Normal 默认基线不应在启动时注入 429 限流密钥"
        );

        // 所有配额窗口保持充裕（剩余 >= 45%），默认启动保持平静无告警
        let has_low_quota = ds.provider_quotas.entries.iter().any(|e| {
            e.quota.as_ref().is_some_and(|q| {
                q.windows
                    .iter()
                    .any(|w| w.usage_percent.is_some_and(|u| (100.0 - u) < 45.0))
            })
        });
        assert!(
            !has_low_quota,
            "Normal 默认基线所有配额应健康充裕（>= 45%）"
        );

        // 全部 5 个接管 Agent 均已干净同步（0 待写入）
        assert_eq!(ds.pending_change_count(), 0);
        assert!(ds.agents.iter().all(|a| !a.pending_sync));

        // 校验默认基线中的稳定分配态（Synced / Unassigned / Unsupported）
        let mut seen_states = BTreeSet::new();
        for agent in &ds.agents {
            for row in &ds.matrix_rows {
                let (state, _) = ds.assignment_state(&agent.agent_id, row);
                seen_states.insert(format!("{state:?}"));
            }
        }
        for expected in ["Synced", "Unassigned", "Unsupported"] {
            assert!(
                seen_states.contains(expected),
                "Normal 数据集缺少分配状态：{expected}"
            );
        }
        assert!(!seen_states.contains("PendingWrite"));
        assert!(!seen_states.contains("PendingRemove"));

        // 同步 Preview 可直接经 diff_util 生成结构化差异
        let claude_diff = ds
            .preview_diff("agent-claude")
            .expect("claude preview diff");
        assert!(claude_diff.summary.files_changed >= 2);
        assert!(claude_diff.summary.lines_added > 0);

        // 可转换为无头会话结构（9 把密钥中 8 把健康、1 把已停用）
        assert_eq!(ds.to_live_agents().len(), 6);
        let overview = ds.to_live_overview();
        assert_eq!(overview.status.instance_id, ds.gateway_status.instance_id);
        assert_eq!(ds.keypools.len(), 4);
        let total_keys: usize = ds.keypools.iter().map(|kp| kp.keys.len()).sum();
        let healthy_keys: usize = ds
            .keypools
            .iter()
            .flat_map(|kp| {
                kp.keys.iter().map(|k| {
                    let disabled = ds
                        .key_meta
                        .get(&(kp.plugin.clone(), kp.pool.clone(), k.id))
                        .is_some_and(|m| m.disabled);
                    usize::from(!disabled && k.health == "healthy")
                })
            })
            .sum();
        assert_eq!((healthy_keys, total_keys), (8, 9));
        assert_eq!(ds.to_trace_rows().len(), ds.traces.len());
    }

    #[test]
    fn worst_case_dataset_meets_break_ui_stress_criteria() {
        let ds = DemoDataset::for_mode(DemoMode::WorstCase);
        assert_eq!(ds.mode, DemoMode::WorstCase);

        // 120+ 字符模型 ID 与无空格不可断行 MCP URL
        assert!(WORST_CASE_LONG_MODEL_ID.len() >= 120);
        assert!(WORST_CASE_UNBREAKABLE_MCP_URL.len() >= 120);
        assert!(!WORST_CASE_UNBREAKABLE_MCP_URL.contains(' '));

        // 200+ 列表条目（矩阵与追踪）
        assert!(ds.matrix_rows.len() >= 200, "矩阵条目应不少于 200");
        assert!(ds.traces.len() >= 200, "追踪记录应不少于 200");

        // CJK + English + emoji 混合名称与单字母边界
        assert!(
            ds.agents
                .iter()
                .any(|a| a.name.contains('🦊') && a.name.contains("生产"))
        );
        assert!(ds.agents.iter().any(|a| a.name == "J"));

        // 0 项空池与 1 项边界池
        assert!(ds.keypools.iter().any(|kp| kp.keys.is_empty()));
        assert!(ds.keypools.iter().any(|kp| kp.keys.len() == 1));

        // 0% / 100% 配额极值
        let all_usage: Vec<f64> = ds
            .provider_quotas
            .entries
            .iter()
            .filter_map(|e| e.quota.as_ref())
            .flat_map(|q| q.windows.iter())
            .filter_map(|w| w.usage_percent)
            .collect();
        assert!(all_usage.iter().any(|&u| (u - 100.0).abs() < f64::EPSILON));
        assert!(all_usage.iter().any(|&u| u.abs() < f64::EPSILON));

        // 999,999 TPS 极值与空闲 Agent 0.0 TPS
        let peak_tps = ds.rolling_tps(DEFAULT_TPS_WINDOW_MS);
        assert!((peak_tps - 999_999.0).abs() < 1e-6);
        assert_eq!(ds.agent_rolling_tps("dsh", DEFAULT_TPS_WINDOW_MS), 0.0);

        // 独立空态与单条目边界夹具
        let empty = DemoDataset::empty();
        assert!(empty.agents.is_empty());
        assert!(empty.keypools.is_empty());
        assert_eq!(empty.rolling_tps(DEFAULT_TPS_WINDOW_MS), 0.0);

        let single = DemoDataset::single_item();
        assert_eq!(single.agents.len(), 1);
        assert_eq!(single.keypools.len(), 1);
        assert_eq!(single.matrix_rows.len(), 1);
        assert!((single.rolling_tps(DEFAULT_TPS_WINDOW_MS) - 120.0).abs() < 1e-6);
    }

    #[test]
    fn rolling_tps_derives_exact_math_and_returns_zero_when_idle() {
        let now = DEMO_REFERENCE_NOW_MS;

        // 空列表与零窗口均返回 0.0
        assert_eq!(compute_rolling_tps(&[], now, DEFAULT_TPS_WINDOW_MS), 0.0);
        let ds = DemoDataset::normal();
        assert_eq!(compute_rolling_tps(&ds.traces, now, 0), 0.0);

        // 各 Agent 真实事件 TPS 与首字延迟精确校验
        assert!((ds.agent_rolling_tps("opencode", DEFAULT_TPS_WINDOW_MS) - 44.0).abs() < 1e-6);
        assert!((ds.agent_rolling_tps("claude", DEFAULT_TPS_WINDOW_MS) - 31.0).abs() < 1e-6);
        assert!((ds.agent_rolling_tps("codex", DEFAULT_TPS_WINDOW_MS) - 58.0).abs() < 1e-6);
        assert!((ds.agent_rolling_tps("pi", DEFAULT_TPS_WINDOW_MS) - 22.0).abs() < 1e-6);
        assert!((ds.agent_rolling_tps("zed", DEFAULT_TPS_WINDOW_MS) - 18.0).abs() < 1e-6);
        assert_eq!(ds.agent_rolling_tps("dsh", DEFAULT_TPS_WINDOW_MS), 0.0);

        assert_eq!(ds.agent_ttft_ms("opencode"), Some(38));
        assert_eq!(ds.agent_ttft_ms("claude"), Some(52));
        assert_eq!(ds.agent_ttft_ms("codex"), Some(29));
        assert_eq!(ds.agent_ttft_ms("pi"), Some(64));
        assert_eq!(ds.agent_ttft_ms("zed"), Some(47));
        assert_eq!(ds.agent_ttft_ms("dsh"), None);

        // 时间推进至窗口之后（全部追踪过期）时严格归零
        let future = now + DEFAULT_TPS_WINDOW_MS + 10_000;
        assert_eq!(
            compute_rolling_tps(&ds.traces, future, DEFAULT_TPS_WINDOW_MS),
            0.0
        );

        // 仅含 MCP 或失败无输出 token 的记录时返回 0.0
        let mcp_only = vec![RequestTrace {
            request_id: "req_mcp".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now - 1_000,
            kind: "mcp".into(),
            status: 200,
            total_ms: 200,
            output_tokens: Some(500), // MCP 记录不应计入推理 TPS
            ..RequestTrace::default()
        }];
        assert_eq!(
            compute_rolling_tps(&mcp_only, now, DEFAULT_TPS_WINDOW_MS),
            0.0
        );

        // ttft_ms >= total_ms 时安全回退为 total_ms，不除零也不产生 NaN
        let edge_ttft = vec![RequestTrace {
            request_id: "req_edge".into(),
            instance_id: "inst_local".into(),
            started_at_ms: now - 5_000,
            kind: "inference".into(),
            status: 200,
            total_ms: 500,
            ttft_ms: Some(500),
            output_tokens: Some(50),
            ..RequestTrace::default()
        }];
        let tps = compute_rolling_tps(&edge_ttft, now, DEFAULT_TPS_WINDOW_MS);
        assert!(tps.is_finite());
        assert!((tps - 100.0).abs() < 1e-6);
    }

    #[test]
    fn demo_mode_cycles_four_states_and_worst_case_populates_system_drawer() {
        assert_eq!(DemoMode::Normal.next(), DemoMode::WorstCase);
        assert_eq!(DemoMode::WorstCase.next(), DemoMode::Empty);
        assert_eq!(DemoMode::Empty.next(), DemoMode::Single);
        assert_eq!(DemoMode::Single.next(), DemoMode::Normal);

        assert_eq!(DemoDataset::for_mode(DemoMode::Empty).mode, DemoMode::Empty);
        assert_eq!(
            DemoDataset::for_mode(DemoMode::Single).mode,
            DemoMode::Single
        );

        let wc = DemoDataset::worst_case();
        assert!(wc.logs.len() >= 20, "极端模式应含 20+ 条运行日志");
        let storage = wc.storage.as_ref().expect("worst_case storage");
        let total_bytes =
            storage.source_bytes + storage.cache_bytes + storage.logs_bytes + storage.state_bytes;
        assert!(
            total_bytes >= 12 * 1024 * 1024 * 1024,
            "极端模式存储统计应 >= 12 GB"
        );
        assert!(
            wc.peers
                .iter()
                .any(|p| p.inference_url.contains("2001:db8")),
            "极端模式应包含 IPv6 远程节点地址"
        );
        assert!(
            wc.local_plugins
                .installed
                .iter()
                .any(|p| p.name.contains("مراقب")),
            "极端模式应包含 RTL 阿拉伯语插件样本"
        );
    }
}
