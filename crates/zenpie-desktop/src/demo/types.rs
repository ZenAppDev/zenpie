use std::collections::BTreeMap;
use std::sync::Arc;

use zenpie_agent::{Preview, skills_discovery};
use zenpie_api::{
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpConfigDto, McpServerInfo,
    ModelPolicyDto, NetworkConfigDto, PeerInfo, PluginUiDescribe, PoolStatus, ProtocolStatus,
    ProviderCapabilityInfo, ProviderModelsResponse, ProviderQuotaResponse, RequestTrace,
    RouterConfigDto, Status as GatewayStatus, StatusView, StorageStats, SyncStatus, ZoneProfile,
    mcp_registry,
};

use super::eligibility::CapabilityEligibility;
use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy,
};
use crate::matrix::{Capability, MatrixRow};
use crate::plugins::{ApprovalDialogModel, LocalPluginsSnapshot, RemoteCatalogSnapshot};
#[cfg(test)]
use crate::session::LiveAgentRow;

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
