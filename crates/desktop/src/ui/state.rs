//! ZenPie 桌面端统一状态仓库（`DesktopStore`）与纯 Rust 状态核心（`DesktopModel`）。
//!
//! 职责边界：
//! - **双源绑定**：
//!   - 实时模式（[`StoreMode::Live`]）：经 `session::connect()` 连接本机双宿主（`zenpied` + `zenpie-agent`），
//!     在 GPUI 前台异步任务中批量消费 `Update` 更新 [`DesktopModel`] 并触发 `cx.notify()`，所有用户写操作转译为 `Command`；
//!   - 离线演示模式（[`StoreMode::Demo`]）：直接加载 [`DemoDataset::for_mode`]（支持 `Normal` 与 `WorstCase`），
//!     零网关连接，全部交互（工具分配、批量分配、路由策略、停用/删除密钥、刷新配额、启停模型、编辑策略、
//!     Plan/Diff/Apply/Rollback、启停 MCP/Skills Hub）均在内存立即生效并产生真实 Diff、提示条与 1.4s 事件亮起时间戳。
//! - **跨页上下文与单一真源**：
//!   - 维护导航状态、Agent 选中、模型详情抽屉、能力多选与批量模式、同步 Diff 确认模态、系统抽屉与二次确认；
//!   - 工作台勾选网格与能力页 Agent 条共用同一份 `matrix_rows` + `synced_assignments` + [`CapabilityEligibility`]，
//!     双向修改自动保持 `pending_assignments`、页头计数与导航提示点严格一致；
//!   - 严格按 `DESIGN.md` `The Topmost First Rule` 逐层响应 `Esc`。
//! - **天体仪实时投影**：直接由业务状态投影 [`OrrerySceneInput`]、[`RouteRequest`] 与真实滑动窗口 TPS。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::{AsyncApp, Context, EventEmitter, Task};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use zenpie_agent::{FileChange, Preview, skills_discovery};
use zenpie_api::{
    AddMcpServerRequest, AddPeerRequest, InferenceModelItem, KeySummary, LogEntry, LogFileInfo,
    McpConfigDto, McpServerInfo, McpServerTestResult, ModelPolicyDto, NetworkConfigDto,
    NetworkTestResultDto, NewKeyRequest, PeerInfo, PipelineConfig, PipelineStatus,
    PluginUiDescribe, PoolStatus, ProtocolConfig, ProtocolStatus, ProviderCapabilityInfo,
    ProviderDescriptorInfo, ProviderModelsResponse, ProviderQuotaResponse, RequestTrace,
    RouterConfigDto, SearchConfigDto, Status as GatewayStatus, StatusView, StorageStats,
    SyncConfigDto, SyncResolutionChoice, SyncStatus, Targets, TraceHop, UpdatePeerRequest,
    UpdateProviderModelsSelectionRequest, ZoneProfile, mcp_registry,
};
use zenpie_x::ota::ReleaseOffer;

use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy, GlobalRulesSnapshot};
use crate::demo::{
    AssignmentSyncState, BatchAgentEligibility, CapabilityEligibility, DEFAULT_TPS_WINDOW_MS,
    DemoAgent, DemoDataset, DemoKeyMeta, DemoMode, DemoSkillMeta, EligibilityResult,
    PendingAssignmentChange, PendingChangeKind, SkippedAssignment, compute_agent_rolling_tps,
    compute_agent_ttft_ms, compute_rolling_tps, normalize_agent_id,
};
use crate::diff_util::{PreviewDiff, diff_preview};
use crate::federation::TraceRow;
use crate::matrix::{Capability, MatrixRow, SEARCH_TOOLS};
use crate::orrery::math::{
    AgentTakeoverMode, NodeStatus, OrreryAgentInput, OrreryKeyInput, OrreryPoolInput,
    OrrerySceneInput, OrreryToolInput, RouteRequest, ToolKind,
};
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::session::{self, Command, IssuedKeyBanner, LiveAgentRow, OtaSnapshot, Update};
use crate::shell::CapabilityPlugin;
use crate::ui::components::{AgentChip, AgentChipState, KeySegmentState, StatusTone};
use crate::ui::shell::{NavBadges, NavTab};
use crate::updater::UpdatePreferences;
use crate::win_install::InstallInfo;

/// 真实事件触发后数字或控件以 `live` 色亮起并褪回中性色的标准时长（`DESIGN.md`：1.4 秒）。
pub const EVENT_LIT_DURATION_MS: u64 = 1_400;

/// 供应商剩余配额低于此阈值（百分比）时触发 `warn` 状态线索（`DESIGN.md` Vernier Scale：45%）。
pub const QUOTA_WARN_REMAINING_PCT: f64 = 45.0;

// ============================================================================
// 公共领域模型与枚举
// ============================================================================

/// 桌面端状态仓库的数据源模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreMode {
    /// 实时连接本机 `zenpied` 与内嵌 `zenpie-agent` 双宿主。
    Live,
    /// 纯内存离线演示 / 极限压测模式（零网关连接）。
    Demo(DemoMode),
}

impl StoreMode {
    /// 是否处于离线演示模式。
    pub const fn is_demo(self) -> bool {
        matches!(self, Self::Demo(_))
    }

    /// 若为演示模式，返回对应 [`DemoMode`]。
    pub const fn demo_mode(self) -> Option<DemoMode> {
        match self {
            Self::Live => None,
            Self::Demo(m) => Some(m),
        }
    }
}

/// 通过 `⌘K` 命令面板或顶栏齿轮打开的低频静态系统设置抽屉分区（插件已升格顶层页签，运行日志已并入全画布运行控制台）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSection {
    /// 本机网络与代理探测。
    Network,
    /// 跨设备 Git 配置同步。
    Sync,
    /// 远程节点与访问凭据。
    Federation,
    /// 客户端更新与开机自启。
    Updates,
}

impl SystemSection {
    /// 全部分区（固定展示顺序）。
    pub const ALL: [Self; 4] = [Self::Network, Self::Sync, Self::Federation, Self::Updates];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Sync => "sync",
            Self::Federation => "federation",
            Self::Updates => "updates",
        }
    }

    /// 正式中文界面标题。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Network => "网络代理",
            Self::Sync => "跨设备同步",
            Self::Federation => "远程节点",
            Self::Updates => "应用更新",
        }
    }
}

/// 顶栏右侧状态胶囊承载的全画布「运行控制台」页内二级页签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RuntimeConsoleTab {
    /// 请求记录与路由跳链瀑布流。
    #[default]
    Traces,
    /// 网关与桌面端诊断运行日志。
    Logs,
}

impl RuntimeConsoleTab {
    /// 全部二级页签（固定顺序）。
    pub const ALL: [Self; 2] = [Self::Traces, Self::Logs];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Traces => "traces",
            Self::Logs => "logs",
        }
    }

    /// 正式中文界面标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Traces => "请求记录",
            Self::Logs => "运行日志",
        }
    }

    /// 从分段标识解析。
    pub fn from_id(id: &str) -> Self {
        match id {
            "logs" => Self::Logs,
            _ => Self::Traces,
        }
    }
}

/// 跨页粗略 → 具体钻取前压栈的返回上下文（支持 `← 返回` 与 `⌘[` 原路还原）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavReturnContext {
    /// 跳转前所在顶级业务页签。
    pub tab: NavTab,
    /// 跳转前是否位于全画布运行控制台及其二级页签。
    pub runtime_console_tab: Option<RuntimeConsoleTab>,
    /// 跳转前工作台选中的 Agent ID。
    pub selected_agent_id: Option<String>,
    /// 跳转前模型页打开的密钥池抽屉。
    pub models_drawer_pool: Option<String>,
    /// 跳转前能力页选中的条目集合。
    pub capabilities_selected_ids: Vec<String>,
    /// 跳转前能力页抽屉是否打开。
    pub capabilities_drawer_open: bool,
    /// 返回按钮展示的来源页面中文名（如 `"工作台"`、`"模型"`、`"运行控制台"`）。
    pub source_label: String,
}

/// 单个待写入原生配置的脏 Agent 摘要（供全局悬浮暂存台与多 Agent `SyncDiffModal` 切换栏共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyAgentSummary {
    /// 规范化短 ID（如 `"opencode"`）。
    pub agent_id: String,
    /// 对应 Agent 插件 ID（如 `"agent-opencode"`）。
    pub plugin_id: String,
    /// 展示名（如 `"OpenCode"`）。
    pub name: String,
    /// 归属该 Agent 的待写入变更项数（至少为 1）。
    pub change_count: usize,
    /// 是否为解绑预览（切换为 `Private` 且存在已同步基线）。
    pub is_unsync: bool,
    /// 是否正处于外部手改漂移冲突态。
    pub has_drift: bool,
}

/// 最近一次落盘成功的完成态通知（供全局悬浮暂存台 4s 完成态展示与一键回滚）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastAppliedSyncNotice {
    /// 规范化 Agent 短 ID。
    pub agent_id: String,
    /// Agent 插件 ID。
    pub plugin_id: String,
    /// Agent 展示名。
    pub agent_name: String,
    /// 生成的快照 ID。
    pub snapshot_id: String,
    /// 是否为解除接管。
    pub is_unsync: bool,
    /// 完成时间戳（Unix 毫秒）。
    pub applied_at_ms: u64,
}

/// 需要两次点击确认的不可逆操作（`DESIGN.md` Buttons / Interaction Convention #4）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DangerAction {
    /// 从密钥池永久移除一把密钥。
    RemovePoolKey {
        plugin: String,
        pool: String,
        key_id: u64,
    },
    /// 移除远程 MCP 服务及其关联密钥。
    DeleteMcpServer { id: String },
    /// 卸载已安装插件。
    RemovePlugin { id: String, host: PluginHost },
    /// 移除已关联的远程节点。
    RemovePeer { id: String },
    /// 吊销密钥。
    RemoveApiKey { id: String },
    /// 吊销管理密钥。
    RemoveAdminKey { id: String },
    /// 移除安全域策略配置。
    RemoveZoneProfile { id: String },
    /// 停止本机网关进程。
    ShutdownDaemon,
}

impl DangerAction {
    /// 首次点击后的二次确认按钮文案（动词 + 对象，不出现口语或感叹号）。
    pub fn confirm_label(&self) -> &'static str {
        match self {
            Self::RemovePoolKey { .. } => "再次点击移除密钥",
            Self::DeleteMcpServer { .. } => "再次点击移除服务",
            Self::RemovePlugin { .. } => "再次点击卸载插件",
            Self::RemovePeer { .. } => "再次点击移除节点",
            Self::RemoveApiKey { .. } => "再次点击吊销密钥",
            Self::RemoveAdminKey { .. } => "再次点击吊销管理密钥",
            Self::RemoveZoneProfile { .. } => "再次点击移除策略",
            Self::ShutdownDaemon => "再次点击停止网关",
        }
    }
}

/// 点击危险按钮的结果：首次进入待确认态，再次点击同一动作才真正执行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DangerClickOutcome {
    /// 首次点击：已武装二次确认态，尚未执行。
    Armed(DangerAction),
    /// 第二次点击同一动作：已确认，可立即执行不可逆操作。
    Confirmed(DangerAction),
}

/// 底部居中提示条数据（`DESIGN.md` Toast 规范）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ToastMessage {
    /// 单调递增标识（便于 UI 区分连续同文案提示）。
    pub id: u64,
    /// 正式事实文案。
    pub message: String,
    /// 语义状态色调。
    pub tone: StatusTone,
    /// 创建时间戳（Unix 毫秒）。
    pub created_at_ms: u64,
}

impl ToastMessage {
    /// 构造提示条消息。
    pub fn new(id: u64, message: impl Into<String>, tone: StatusTone, created_at_ms: u64) -> Self {
        Self {
            id,
            message: message.into(),
            tone,
            created_at_ms,
        }
    }
}

/// 同步确认模态（Plan -> Preview Diff -> Apply）的完整会话状态。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SyncDiffSession {
    /// 规范化 Agent 短标识（如 `"claude"`）。
    pub agent_id: String,
    /// 对应 Agent 插件 id（如 `"agent-claude"`）。
    pub plugin_id: String,
    /// Agent 展示名。
    pub agent_name: String,
    /// 后端或离线夹具生成的原始预览（确认落盘时原样回传）。
    pub preview: Option<Preview>,
    /// 由 `diff_util::diff_preview` 计算的结构化行级 Diff。
    pub diff: Option<PreviewDiff>,
    /// `true` 表示解绑预览（`plan-unsync`），`false` 表示同步写入预览（`plan-sync`）。
    pub is_unsync: bool,
    /// 是否正在等待后端返回 `AgentPreview`。
    pub loading: bool,
    /// 是否正在执行写入落盘。
    pub applying: bool,
    /// 预览或写入失败时的事实错误说明。
    pub error: Option<String>,
    /// 检测到外部手改漂移（Drift）的目标文件虚拟路径（存在时展示逐文件跳过/覆盖引导）。
    pub drift_path: Option<String>,
}

impl SyncDiffSession {
    /// 创建加载中的同步 Diff 会话。
    pub fn loading(
        agent_id: impl Into<String>,
        plugin_id: impl Into<String>,
        agent_name: impl Into<String>,
        is_unsync: bool,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            plugin_id: plugin_id.into(),
            agent_name: agent_name.into(),
            preview: None,
            diff: None,
            is_unsync,
            loading: true,
            applying: false,
            error: None,
            drift_path: None,
        }
    }

    /// 创建已就绪的同步 Diff 会话并自动计算 [`PreviewDiff`]。
    pub fn ready(
        agent_id: impl Into<String>,
        plugin_id: impl Into<String>,
        agent_name: impl Into<String>,
        preview: Preview,
        is_unsync: bool,
    ) -> Self {
        let diff = diff_preview(&preview);
        Self {
            agent_id: agent_id.into(),
            plugin_id: plugin_id.into(),
            agent_name: agent_name.into(),
            preview: Some(preview),
            diff: Some(diff),
            is_unsync,
            loading: false,
            applying: false,
            error: None,
            drift_path: None,
        }
    }

    /// 预览是否已就绪且允许确认写入。
    pub fn is_ready_to_apply(&self) -> bool {
        !self.loading && !self.applying && self.preview.is_some()
    }
}

/// 单个第三方声明式插件 UI 的加载缓存。
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct PluginUiEntry {
    /// 是否正在拉取 describe / status view。
    pub loading: bool,
    /// 插件 UI 声明。
    pub describe: Option<PluginUiDescribe>,
    /// 插件运行态只读视图。
    pub status_view: Option<StatusView>,
    /// 拉取失败时的事实说明。
    pub error: Option<String>,
}

/// 单次切换 `(agent, capability, tool)` 分配的执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignmentToggleOutcome {
    /// 切换成功，附更新后的矩阵行、最新分配态与同步态。
    Toggled {
        row: MatrixRow,
        assigned: bool,
        sync_state: AssignmentSyncState,
    },
    /// 机制不支持该组合，拒绝静默修改并附正式原因。
    Unsupported { reason: String },
    /// 未找到目标工具或 Agent。
    NotFound,
}

/// 能力页批量分配抽屉中单个 Agent 的“已有 / 可分配 / 跳过原因”汇总条目。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BatchAgentRowSummary {
    /// 规范化 Agent id。
    pub agent_id: String,
    /// Agent 展示名。
    pub agent_name: String,
    /// 1–2 字符短代号（与 AgentStrip 共用）。
    pub short_label: String,
    /// 统一资格引擎给出的汇总结果。
    pub eligibility: BatchAgentEligibility,
}

/// 批量分配执行报告（显式列出被跳过的组合及原因，绝不静默跳过）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BatchApplyReport {
    /// 目标规范化 Agent id。
    pub agent_id: String,
    /// `true` 为批量分配，`false` 为批量移除。
    pub assign: bool,
    /// 实际发生状态变更的工具数。
    pub applied_count: usize,
    /// 已处于目标态无需变更的工具数。
    pub unchanged_count: usize,
    /// 因机制不支持而被跳过的工具及明确原因。
    pub skipped: Vec<SkippedAssignment>,
    /// 需要持久化到后端的矩阵行列表。
    pub updated_rows: Vec<MatrixRow>,
}

/// [`DesktopStore`] 发出的语义事件（供视图层通过 `cx.subscribe` 响应）。
#[derive(Debug, Clone)]
pub enum StoreEvent {
    /// 观测到新的真实请求路由，可供天体仪发射路由光点。
    RoutesObserved(Vec<RouteRequest>),
    /// 提示条更新。
    ToastShown(ToastMessage),
    /// 后台会话回报错误。
    ErrorOccurred(String),
    /// 后端请求关闭应用窗口（如 OTA 重启更新）。
    QuitRequested,
}

/// 工作台请求追踪抽屉的筛选维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TraceFilter {
    /// 全部追踪记录。
    #[default]
    All,
    /// 仅错误或异常状态（HTTP >= 400 或存在错误摘要）。
    Errors,
    /// 仅包含多跳故障转移 / 备用切换的记录。
    Fallback,
}

/// 能力页智能接入抽屉的子分页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IntakeTab {
    /// 智能识别输入（JSON / URL / GitHub 仓库 / 本地路径）。
    #[default]
    Smart,
    /// 官方 MCP 注册表检索。
    McpRegistry,
    /// skills.sh / GitHub 技能发现。
    SkillHub,
    /// 本地目录 `SKILL.md` 导入审阅。
    LocalSkill,
}

/// 能力页智能接入 / 注册表搜索 / `SKILL.md` 审阅抽屉的草稿状态。
#[derive(Debug, Clone, Default)]
pub struct IntakeDraftState {
    /// 当前分页。
    pub tab: IntakeTab,
    /// 搜索词或路径输入。
    pub query: String,
    /// 原始粘贴内容（如 `mcpServers` JSON 或 URL）。
    pub raw_input: String,
    /// 是否正在等待异步检索或审阅结果。
    pub loading: bool,
    /// 最近一次校验或请求错误。
    pub error: Option<String>,
    /// 状态提示文案。
    pub status_message: Option<String>,
    /// MCP 官方注册表搜索结果。
    pub mcp_search_results: Vec<mcp_registry::Listing>,
    /// 选中 MCP 条目的固定版本审阅详情。
    pub mcp_preview: Option<mcp_registry::Preview>,
    /// 从粘贴 JSON 解析出的待导入 MCP 服务清单。
    pub parsed_mcp_batch: Vec<AddMcpServerRequest>,
    /// skills.sh 搜索结果。
    pub skill_search_results: Vec<skills_discovery::SearchHit>,
    /// GitHub 仓库候选技能目录。
    pub skill_candidates: Option<Arc<skills_discovery::RepositorySkills>>,
    /// 待审阅的 `SKILL.md` 完整内容与静态审计结果。
    pub skill_review: Option<Arc<skills_discovery::Review>>,
    /// 导入时选中的目标 Agent 短标识集合。
    pub selected_agents: BTreeSet<String>,
}

/// 模型页自定义 `provider-std` 上游实例草稿。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CustomProviderDraft {
    /// 编辑已有实例时记录原 ID；新增时为 `None`。
    pub editing_id: Option<String>,
    /// 实例标识（小写字母、数字、`-` / `_`）。
    pub id: String,
    /// 展示名称。
    pub label: String,
    /// 协议类型（`openai` / `anthropic` / `gemini`）。
    pub protocol: String,
    /// 上游基础地址（`https://...`）。
    pub base_url: String,
    /// 可选首把 API Key（不落盘明文，创建后加密写入 KeyPool）。
    pub initial_api_key: String,
    /// 是否正在保存。
    pub saving: bool,
    /// 校验或保存错误说明。
    pub error: Option<String>,
}

/// 订阅 / OAuth 供应商设备码登录阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OAuthFlowStage {
    /// 正在向插件请求验证链接与设备码。
    #[default]
    Authorizing,
    /// 等待用户在浏览器完成授权并输入设备码 / 回调码。
    AwaitingUser,
    /// 正在轮询或换取最终凭据写入 KeyPool。
    Finishing,
    /// 登录已完成。
    Succeeded,
    /// 登录失败或超时。
    Failed,
}

/// 模型页订阅 / OAuth 供应商登录会话状态。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OAuthFlowState {
    /// 所属插件 id。
    pub plugin: String,
    /// 供应商 id。
    pub provider: String,
    /// 鉴权方式（如 `oauth_device`）。
    pub method: String,
    /// 当前阶段。
    pub stage: OAuthFlowStage,
    /// 验证链接。
    pub verification_uri: Option<String>,
    /// 设备码（展示给用户复制）。
    pub user_code: Option<String>,
    /// 后端返回的会话态令牌 / device_code。
    pub state_token: Option<String>,
    /// 有效期（秒）。
    pub expires_in_secs: Option<u64>,
    /// 用户手动粘贴的回调授权码（如适用）。
    pub callback_code: String,
    /// 失败时的错误说明。
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct DemoRollbackSnapshot {
    previous_snapshot: Option<String>,
    previous_policy: AgentSyncPolicy,
    previous_synced_policy: Option<AgentSyncPolicy>,
    previous_synced: BTreeMap<(Capability, String), bool>,
    previous_desired: BTreeMap<(Capability, String), bool>,
}

// ============================================================================
// DesktopModel：纯 Rust 可测核心状态机
// ============================================================================

/// ZenPie 桌面端纯 Rust 领域状态核心。
///
/// 与 GPUI 运行时完全解耦，可在普通 `#[test]` 中全覆盖验证全部状态转换、
/// 跨页跳转、Esc 层级关闭、双向分配一致性、Sync Diff 生命周期与天体仪投影。
#[derive(Debug, Clone)]
pub struct DesktopModel {
    pub(super) mode: StoreMode,
    pub(super) demo_now_ms: u64,
    pub(super) sse_connected: bool,
    pub(super) quit_requested: bool,
    pub(super) last_error: Option<String>,

    // ---- 导航与跨页上下文 ----
    /// 当前激活顶层页签（`工作台 | 模型 | 能力 | 插件`）。
    pub active_tab: NavTab,
    /// 顶栏右侧状态胶囊承载的全画布「运行控制台」是否展开（非顶级业务页签）。
    pub runtime_console_open: bool,
    /// 运行控制台当前页内二级页签（`请求记录 | 运行日志`）。
    pub runtime_console_tab: RuntimeConsoleTab,
    /// 从天体仪或其他入口钻取至运行控制台时要求聚焦并展开的 `request_id`。
    pub(super) focused_trace_request_id: Option<String>,
    /// 跨页钻取返回栈（支持 `← 返回` 与 `⌘[` 还原离开前完整现场）。
    pub(super) nav_back_stack: Vec<NavReturnContext>,
    /// 顶层插件页当前打开的详情抽屉对应的插件 ID（`None` 表示抽屉关闭）。
    pub(super) plugins_drawer_id: Option<String>,
    /// 最近一次落盘完成态快照（驱动全局悬浮暂存台完成态 `Applied` 与快捷回滚）。
    pub(super) last_applied_sync: Option<LastAppliedSyncNotice>,
    /// 全局规则上次落盘基线内容（用于一键撤销暂存还原 `AGENTS.md`）。
    pub(super) synced_global_rules_content: String,
    /// 各 Agent 上次落盘时的 `AGENTS.md` 内容基线（用于逐 Agent 精准判定规则脏态与多 Agent 连续确认）。
    pub(super) synced_rules_by_agent: BTreeMap<String, String>,
    /// 初始发现的默认 Agent 排序（供侧栏「恢复默认排序」使用）。
    pub(super) default_agent_order: Vec<String>,
    /// 当前选中的 Agent 规范化短标识（如 `"claude"`）。
    pub selected_agent_id: Option<String>,
    /// 模型页当前打开的详情抽屉对应的密钥池名称。
    pub models_drawer_pool: Option<String>,
    /// 能力页当前选中的工具 ID 列表（支持单选与多选批量模式）。
    pub capabilities_selected_ids: Vec<String>,
    pub(super) capabilities_selection_anchor: Option<String>,
    /// 能力页右侧详情 / 批量分配抽屉是否打开。
    pub capabilities_drawer_open: bool,
    /// 同步确认 Diff 模态会话（高于抽屉层级，带遮罩）。
    pub sync_diff_modal: Option<SyncDiffSession>,
    /// 次级系统抽屉（通过 `⌘K` 或顶栏入口打开，不增加第 4 个导航页签）。
    pub system_drawer: Option<SystemSection>,
    /// `⌘K` 命令面板是否打开。
    pub command_palette_open: bool,
    /// 当前待二次点击确认的不可逆危险动作。
    pub pending_danger_confirm: Option<DangerAction>,
    /// 底部居中确认提示条。
    pub toast: Option<ToastMessage>,
    pub(super) next_toast_id: u64,
    /// 真实事件亮起时间戳表（键为业务对象，值为 Unix 毫秒，1.4s 内以 `live` 色高亮）。
    pub(super) event_lit: BTreeMap<String, u64>,
    pub(super) prefs: DesktopPrefs,

    // ---- 五路扩展模块共享视图状态 ----
    // 工作台
    pub(super) trace_drawer_open: bool,
    pub(super) trace_filter: TraceFilter,
    pub(super) expanded_trace_id: Option<String>,
    pub(super) agents_probed_override: Option<bool>,
    pub(super) demo_unprobed_agents: Vec<DemoAgent>,
    // 能力页
    pub(super) search_drawer_open: bool,
    pub(super) intake_drawer: Option<IntakeDraftState>,
    // 模型页
    pub(super) advanced_routing_drawer_open: bool,
    pub(super) custom_provider_drawer: Option<CustomProviderDraft>,
    pub(super) oauth_flow: Option<OAuthFlowState>,
    // 系统抽屉
    pub(super) sync_snapshot_export: Option<String>,
    pub(super) sync_snapshot_import_status: Option<Result<String, String>>,
    pub(super) selected_log_level: Option<String>,
    pub(super) log_search_query: String,
    pub(super) selected_plugin_ui_id: Option<String>,
    // 同步 Diff / 外部漂移（Drift）
    pub(super) sync_drift_path: Option<String>,
    pub(super) sync_drift_skip_paths: BTreeSet<String>,
    pub(super) sync_drift_overwrite_paths: BTreeSet<String>,
    // 双入口上下文总线与跨抽屉动效协同
    pub(super) intake_origin_agent: Option<String>,
    pub(super) focus_intake_tab: Option<NavTab>,
    pub(super) newly_added_highlight_id: Option<String>,
    pub(super) system_drawer_instant_swap: bool,
    pub(super) queued_paste_payload: Option<String>,

    // ---- 核心领域数据 ----
    pub(super) gateway_status: Option<GatewayStatus>,
    pub(super) agents: Vec<DemoAgent>,
    pub(super) local_agent_ids: Vec<String>,
    pub(super) capability_plugins: Vec<CapabilityPlugin>,
    pub(super) provider_descriptors: Vec<ProviderDescriptorInfo>,
    pub(super) provider_capabilities: Vec<ProviderCapabilityInfo>,
    pub(super) provider_models: ProviderModelsResponse,
    pub(super) provider_models_refreshing: bool,
    pub(super) detailed_models: Vec<InferenceModelItem>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) key_meta: BTreeMap<(String, String, u64), DemoKeyMeta>,
    pub(super) provider_quotas: ProviderQuotaResponse,
    pub(super) provider_quotas_loading: bool,
    pub(super) mcp_servers: Vec<McpServerInfo>,
    pub(super) mcp_config: McpConfigDto,
    pub(super) mcp_search: SearchConfigDto,
    pub(super) mcp_settings: serde_json::Value,
    pub(super) mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub(super) skills: Vec<DemoSkillMeta>,
    pub(super) matrix_rows: Vec<MatrixRow>,
    /// 已写入各 Agent 原生配置文件的基线分配真值：`(norm_agent_id, capability, tool_id) -> bool`。
    pub(super) synced_assignments: BTreeMap<(String, Capability, String), bool>,
    /// 已写入各 Agent 原生配置文件的同步策略基线（用于判断接管模式 / 默认模型是否真实发生变更）。
    pub(super) synced_policies: BTreeMap<String, AgentSyncPolicy>,
    /// 尚未写入 Agent 原生配置的待同步变更清单（严格由 `matrix_rows` 与 `synced_assignments` 派生）。
    pub(super) pending_assignments: Vec<PendingAssignmentChange>,
    pub(super) eligibility: CapabilityEligibility,
    pub(super) protocol_status: ProtocolStatus,
    pub(super) pipeline_status: Option<PipelineStatus>,
    pub(super) model_policy: ModelPolicyDto,
    pub(super) router_config: RouterConfigDto,
    pub(super) router_settings: serde_json::Value,
    pub(super) provider_std_settings: serde_json::Value,
    pub(super) global_rules: GlobalRulesSnapshot,
    pub(super) raw_traces: Vec<RequestTrace>,
    pub(super) trace_rows: Vec<TraceRow>,
    pub(super) seen_trace_ids: BTreeSet<String>,
    pub(super) pending_orrery_routes: Vec<RouteRequest>,
    pub(super) next_route_seq: u64,

    // ---- 次级系统抽屉数据 ----
    pub(super) local_plugins: LocalPluginsSnapshot,
    pub(super) remote_catalog: RemoteCatalogSnapshot,
    pub(super) catalog_syncing: bool,
    pub(super) pending_approval: Option<ApprovalDialogModel>,
    pub(super) plugin_ui_cache: BTreeMap<String, PluginUiEntry>,
    pub(super) network_config: NetworkConfigDto,
    pub(super) network_testing: bool,
    pub(super) network_test_result: Option<Result<NetworkTestResultDto, String>>,
    pub(super) log_files: Vec<LogFileInfo>,
    pub(super) log_tail_loading: bool,
    pub(super) log_tail: Option<(String, String)>,
    pub(super) logs: Vec<LogEntry>,
    pub(super) storage: Option<StorageStats>,
    pub(super) sync_status: SyncStatus,
    pub(super) generated_sync_key: Option<String>,
    pub(super) peers: Vec<PeerInfo>,
    pub(super) api_keys: Vec<KeySummary>,
    pub(super) admin_keys: Vec<KeySummary>,
    pub(super) zone_profiles: Vec<ZoneProfile>,
    pub(super) issued_key_banner: Option<IssuedKeyBanner>,
    pub(super) autostart: bool,
    pub(super) ota: Option<OtaSnapshot>,
    pub(super) install_info: Option<InstallInfo>,

    // ---- 离线演示专用夹具与回滚快照 ----
    pub(super) demo_previews: BTreeMap<String, Preview>,
    pub(super) demo_rollback_snapshots: BTreeMap<(String, String), DemoRollbackSnapshot>,
    pub(super) demo_snapshot_seq: u64,
    pub(super) demo_quota_refresh_seq: u64,
    pub(super) demo_mcp_registry: Vec<mcp_registry::Listing>,
    pub(super) demo_skills_search: Vec<skills_discovery::SearchHit>,
    pub(super) demo_sample_skill_review: Option<Arc<skills_discovery::Review>>,
    pub(super) demo_sample_approval: Option<ApprovalDialogModel>,
    pub(super) demo_sync_snapshot_json: String,
    pub(super) demo_drift_paths: BTreeMap<String, String>,
}

impl DesktopModel {
    /// 创建空白实时模式状态模型（待后台 `session` 推送首帧快照填充）。
    pub fn new_live(initial_tab: NavTab) -> Self {
        Self {
            mode: StoreMode::Live,
            demo_now_ms: current_unix_ms(),
            sse_connected: false,
            quit_requested: false,
            last_error: None,
            active_tab: initial_tab,
            runtime_console_open: false,
            runtime_console_tab: RuntimeConsoleTab::Traces,
            focused_trace_request_id: None,
            nav_back_stack: Vec::new(),
            plugins_drawer_id: None,
            last_applied_sync: None,
            synced_global_rules_content: String::new(),
            synced_rules_by_agent: BTreeMap::new(),
            default_agent_order: Vec::new(),
            selected_agent_id: None,
            models_drawer_pool: None,
            capabilities_selected_ids: Vec::new(),
            capabilities_selection_anchor: None,
            capabilities_drawer_open: false,
            sync_diff_modal: None,
            system_drawer: None,
            command_palette_open: false,
            pending_danger_confirm: None,
            toast: None,
            next_toast_id: 1,
            event_lit: BTreeMap::new(),
            prefs: DesktopPrefs::default(),
            trace_drawer_open: false,
            trace_filter: TraceFilter::All,
            expanded_trace_id: None,
            agents_probed_override: None,
            demo_unprobed_agents: Vec::new(),
            search_drawer_open: false,
            intake_drawer: None,
            advanced_routing_drawer_open: false,
            custom_provider_drawer: None,
            oauth_flow: None,
            sync_snapshot_export: None,
            sync_snapshot_import_status: None,
            selected_log_level: None,
            log_search_query: String::new(),
            selected_plugin_ui_id: None,
            sync_drift_path: None,
            sync_drift_skip_paths: BTreeSet::new(),
            sync_drift_overwrite_paths: BTreeSet::new(),
            intake_origin_agent: None,
            focus_intake_tab: None,
            newly_added_highlight_id: None,
            system_drawer_instant_swap: false,
            queued_paste_payload: None,
            gateway_status: None,
            agents: Vec::new(),
            local_agent_ids: Vec::new(),
            capability_plugins: Vec::new(),
            provider_descriptors: Vec::new(),
            provider_capabilities: Vec::new(),
            provider_models: ProviderModelsResponse::default(),
            provider_models_refreshing: false,
            detailed_models: Vec::new(),
            keypools: Vec::new(),
            key_meta: BTreeMap::new(),
            provider_quotas: ProviderQuotaResponse::default(),
            provider_quotas_loading: false,
            mcp_servers: Vec::new(),
            mcp_config: McpConfigDto::default(),
            mcp_search: SearchConfigDto::default(),
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            skills: Vec::new(),
            matrix_rows: Vec::new(),
            synced_assignments: BTreeMap::new(),
            synced_policies: BTreeMap::new(),
            pending_assignments: Vec::new(),
            eligibility: CapabilityEligibility::default(),
            protocol_status: ProtocolStatus::default(),
            pipeline_status: None,
            model_policy: ModelPolicyDto::default(),
            router_config: RouterConfigDto::default(),
            router_settings: serde_json::Value::Null,
            provider_std_settings: serde_json::Value::Null,
            global_rules: GlobalRulesSnapshot::default(),
            raw_traces: Vec::new(),
            trace_rows: Vec::new(),
            seen_trace_ids: BTreeSet::new(),
            pending_orrery_routes: Vec::new(),
            next_route_seq: 1,
            local_plugins: LocalPluginsSnapshot::default(),
            remote_catalog: RemoteCatalogSnapshot::default(),
            catalog_syncing: false,
            pending_approval: None,
            plugin_ui_cache: BTreeMap::new(),
            network_config: NetworkConfigDto::default(),
            network_testing: false,
            network_test_result: None,
            log_files: Vec::new(),
            log_tail_loading: false,
            log_tail: None,
            logs: Vec::new(),
            storage: None,
            sync_status: SyncStatus::default(),
            generated_sync_key: None,
            peers: Vec::new(),
            api_keys: Vec::new(),
            admin_keys: Vec::new(),
            zone_profiles: Vec::new(),
            issued_key_banner: None,
            autostart: false,
            ota: None,
            install_info: None,
            demo_previews: BTreeMap::new(),
            demo_rollback_snapshots: BTreeMap::new(),
            demo_snapshot_seq: 1,
            demo_quota_refresh_seq: 0,
            demo_mcp_registry: Vec::new(),
            demo_skills_search: Vec::new(),
            demo_sample_skill_review: None,
            demo_sample_approval: None,
            demo_sync_snapshot_json: String::new(),
            demo_drift_paths: BTreeMap::new(),
        }
    }

    /// 按 [`DemoMode`] 构建完整离线演示状态模型（零网关连接）。
    pub fn from_demo(mode: DemoMode, initial_tab: NavTab) -> Self {
        Self::from_demo_dataset(DemoDataset::for_mode(mode), initial_tab)
    }

    /// 构建首次启动「尚未探测本机 Agent」态的离线演示状态模型（用于验收与单测首屏探测引导流程）。
    pub fn new_demo_unprobed(mode: DemoMode) -> Self {
        let mut model = Self::from_demo(mode, NavTab::Workbench);
        model.prefs.agents_probed = false;
        model.agents_probed_override = Some(false);
        model.demo_unprobed_agents = std::mem::take(&mut model.agents);
        model.local_agent_ids.clear();
        model.selected_agent_id = None;
        model.recompute_pending_assignments();
        model
    }

    /// 从任意 [`DemoDataset`]（如 `normal` / `worst_case` / `empty` / `single_item`）初始化离线演示模型。
    pub fn from_demo_dataset(dataset: DemoDataset, initial_tab: NavTab) -> Self {
        let trace_rows = dataset.to_trace_rows();
        let seen_trace_ids: BTreeSet<String> = dataset
            .traces
            .iter()
            .map(|t| t.request_id.clone())
            .collect();
        let local_agent_ids: Vec<String> =
            dataset.agents.iter().map(|a| a.agent_id.clone()).collect();
        let selected_agent_id = dataset
            .agents
            .iter()
            .find(|a| a.is_managed())
            .or_else(|| dataset.agents.first())
            .map(|a| a.agent_id.clone());

        // 从 DemoDataset 初始 matrix_rows 与 pending_assignments 反推各 Agent 已落盘基线
        let mut synced_assignments = BTreeMap::new();
        let mut synced_policies = BTreeMap::new();
        for agent in &dataset.agents {
            let norm_agent = normalize_agent_id(&agent.agent_id);
            synced_policies.insert(norm_agent.clone(), agent.policy.clone());
            for row in &dataset.matrix_rows {
                if !dataset
                    .eligibility
                    .check(&norm_agent, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let desired = row.assignment.visible_to(Some(&norm_agent));
                let pending = dataset.pending_assignments.iter().find(|p| {
                    normalize_agent_id(&p.agent_id) == norm_agent
                        && p.capability == row.capability
                        && p.tool_id == row.assignment.id
                });
                let synced = match pending.map(|p| p.kind) {
                    Some(PendingChangeKind::Write) => false,
                    Some(PendingChangeKind::Remove) => true,
                    None => desired,
                };
                synced_assignments.insert(
                    (
                        norm_agent.clone(),
                        row.capability,
                        row.assignment.id.clone(),
                    ),
                    synced,
                );
            }
        }

        let mut model = Self::new_live(initial_tab);
        model.mode = StoreMode::Demo(dataset.mode);
        model.demo_now_ms = dataset.now_ms;
        model.sse_connected = true;
        model.prefs.agents_probed = true;
        model.selected_agent_id = selected_agent_id;
        model.gateway_status = Some(dataset.gateway_status);
        model.default_agent_order = dataset.agents.iter().map(|a| a.agent_id.clone()).collect();
        model.agents = dataset.agents;
        model.synced_global_rules_content = model.global_rules.content.clone();
        model.synced_rules_by_agent = model
            .agents
            .iter()
            .map(|a| (a.agent_id.clone(), model.global_rules.content.clone()))
            .collect();
        model.local_agent_ids = local_agent_ids;
        model.provider_capabilities = dataset.providers;
        model.provider_models = dataset.provider_models;
        model.detailed_models = dataset.detailed_models;
        model.keypools = dataset.keypools;
        model.key_meta = dataset.key_meta;
        model.provider_quotas = dataset.provider_quotas;
        model.mcp_servers = dataset.mcp_servers;
        model.mcp_search = dataset.mcp_config.search.clone();
        model.mcp_config = dataset.mcp_config;
        model.skills = dataset.skills;
        model.matrix_rows = dataset.matrix_rows;
        model.synced_assignments = synced_assignments;
        model.synced_policies = synced_policies;
        model.eligibility = dataset.eligibility;
        model.protocol_status = dataset.protocol_status;
        model.model_policy = dataset.model_policy;
        model.router_config = dataset.router_config;
        model.provider_std_settings = dataset.provider_std_settings;
        model.raw_traces = dataset.traces;
        model.trace_rows = trace_rows;
        model.seen_trace_ids = seen_trace_ids;
        model.local_plugins = dataset.local_plugins;
        model.remote_catalog = dataset.remote_catalog;
        model.plugin_ui_cache = dataset
            .demo_plugin_ui
            .into_iter()
            .map(|(plugin_id, (describe, status_view))| {
                (
                    plugin_id,
                    PluginUiEntry {
                        loading: false,
                        describe: Some(describe),
                        status_view,
                        error: None,
                    },
                )
            })
            .collect();
        model.peers = dataset.peers;
        model.api_keys = dataset.api_keys;
        model.admin_keys = dataset.admin_keys;
        model.zone_profiles = dataset.zone_profiles;
        model.log_files = dataset.log_files;
        model.logs = dataset.logs;
        model.storage = dataset.storage;
        model.network_config = dataset.network_config;
        model.sync_status = dataset.sync_status;
        model.generated_sync_key = dataset.demo_sync_ssh_pubkey;
        model.demo_previews = dataset.previews;
        model.demo_mcp_registry = dataset.demo_mcp_registry;
        model.demo_skills_search = dataset.demo_skills_search;
        model.demo_sample_skill_review = dataset.demo_sample_skill_review;
        model.demo_sample_approval = dataset.sample_approval;
        model.demo_sync_snapshot_json = dataset.demo_sync_snapshot_json;
        model.demo_drift_paths = dataset.demo_drift_paths;
        model.recompute_pending_assignments();
        model
    }

    // ---------------------------------------------------------------- 基础只读查询

    /// 当前数据源模式。
    pub const fn mode(&self) -> StoreMode {
        self.mode
    }

    /// 是否处于离线演示模式。
    pub const fn is_demo(&self) -> bool {
        self.mode.is_demo()
    }

    /// 后端实时事件流是否已连接（演示模式恒为 `true`）。
    pub const fn is_sse_connected(&self) -> bool {
        self.sse_connected
    }

    /// 后端是否已请求退出窗口。
    pub const fn is_quit_requested(&self) -> bool {
        self.quit_requested
    }

    /// 最近一次后端或操作错误说明。
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// 当前模型逻辑时间戳（实时模式取系统 Unix 毫秒，演示模式取可推进的确定性基准时间）。
    pub fn now_ms(&self) -> u64 {
        match self.mode {
            StoreMode::Live => current_unix_ms(),
            StoreMode::Demo(_) => self.demo_now_ms,
        }
    }

    /// 在演示模式或单测中推进确定性时钟（用于验证 1.4s 事件亮起衰减等时间行为）。
    pub fn advance_demo_clock_ms(&mut self, delta_ms: u64) {
        self.demo_now_ms = self.demo_now_ms.saturating_add(delta_ms);
    }

    /// 桌面端持久化偏好快照。
    pub fn prefs(&self) -> &DesktopPrefs {
        &self.prefs
    }

    /// 是否已完成过本机 Agent 目录探测。
    pub fn is_agents_probed(&self) -> bool {
        self.agents_probed_override
            .unwrap_or(self.prefs.agents_probed)
    }

    /// `provider-std` 自定义供应商实例配置 JSON。
    pub fn provider_std_settings(&self) -> &serde_json::Value {
        &self.provider_std_settings
    }

    /// 工作台请求追踪抽屉是否打开。
    pub const fn is_trace_drawer_open(&self) -> bool {
        self.trace_drawer_open
    }

    /// 工作台请求追踪抽屉当前筛选维度。
    pub const fn trace_filter(&self) -> TraceFilter {
        self.trace_filter
    }

    /// 工作台请求追踪抽屉当前展开的 `request_id`。
    pub fn expanded_trace_id(&self) -> Option<&str> {
        self.expanded_trace_id.as_deref()
    }

    /// 能力页联网搜索引擎配置抽屉是否打开。
    pub const fn is_search_drawer_open(&self) -> bool {
        self.search_drawer_open
    }

    /// 能力页智能接入 / 注册表检索 / `SKILL.md` 审阅抽屉状态。
    pub fn intake_drawer(&self) -> Option<&IntakeDraftState> {
        self.intake_drawer.as_ref()
    }

    /// 模型页高级路由策略抽屉是否打开。
    pub const fn is_advanced_routing_drawer_open(&self) -> bool {
        self.advanced_routing_drawer_open
    }

    /// 模型页自定义 `provider-std` 实例草稿。
    pub fn custom_provider_drawer(&self) -> Option<&CustomProviderDraft> {
        self.custom_provider_drawer.as_ref()
    }

    /// 模型页 OAuth / 订阅设备码登录会话。
    pub fn oauth_flow(&self) -> Option<&OAuthFlowState> {
        self.oauth_flow.as_ref()
    }

    /// 最近导出的跨设备 JSON 快照文本。
    pub fn sync_snapshot_export(&self) -> Option<&str> {
        self.sync_snapshot_export.as_deref()
    }

    /// 最近一次导入跨设备 JSON 快照的状态结果。
    pub fn sync_snapshot_import_status(&self) -> Option<&Result<String, String>> {
        self.sync_snapshot_import_status.as_ref()
    }

    /// 运行日志当前选中的级别筛选（`None` 为全部）。
    pub fn selected_log_level(&self) -> Option<&str> {
        self.selected_log_level.as_deref()
    }

    /// 运行日志搜索关键词。
    pub fn log_search_query(&self) -> &str {
        &self.log_search_query
    }

    /// 当前打开声明式设置面板的插件 ID。
    pub fn selected_plugin_ui_id(&self) -> Option<&str> {
        self.selected_plugin_ui_id.as_deref()
    }

    /// 当前待决策的外部漂移（Drift）文件路径。
    pub fn sync_drift_path(&self) -> Option<&str> {
        self.sync_drift_path.as_deref()
    }

    /// 本次同步中用户选择跳过的漂移文件路径集合。
    pub fn sync_drift_skip_paths(&self) -> &BTreeSet<String> {
        &self.sync_drift_skip_paths
    }

    /// 本次同步中用户确认覆盖的漂移文件路径集合。
    pub fn sync_drift_overwrite_paths(&self) -> &BTreeSet<String> {
        &self.sync_drift_overwrite_paths
    }

    /// 当前是否打开了任意右侧抽屉（全局系统抽屉或当前激活页签的任意详情/配置抽屉）。
    ///
    /// 供 `AppShell` 调整 Toast 水平中心与底距，以及供页面将背景主按钮自动降级为 `Default`。
    pub fn has_any_right_drawer_open(&self) -> bool {
        if self.system_drawer.is_some() {
            return true;
        }
        if self.runtime_console_open {
            return self.runtime_console_tab == RuntimeConsoleTab::Traces
                && self.expanded_trace_id.is_some();
        }
        match self.active_tab {
            NavTab::Workbench => self.trace_drawer_open,
            NavTab::Models => {
                self.models_drawer_pool.is_some()
                    || self.advanced_routing_drawer_open
                    || self.custom_provider_drawer.is_some()
                    || self.oauth_flow.is_some()
            }
            NavTab::Capabilities => {
                self.capabilities_drawer_open
                    || self.search_drawer_open
                    || self.intake_drawer.is_some()
            }
            NavTab::Plugins => self.plugins_drawer_id.is_some() || self.pending_approval.is_some(),
        }
    }

    /// 双入口上下文总线：来自工作台/能力页跳转的发起 Agent ID。
    pub fn intake_origin_agent(&self) -> Option<&str> {
        self.intake_origin_agent.as_deref()
    }

    /// 读取并消费发起跳入的 Agent ID。
    pub fn take_intake_origin_agent(&mut self) -> Option<String> {
        self.intake_origin_agent.take()
    }

    /// 消费指定页签的自动聚焦 44px 输入条请求（命中返回 `true` 并清空）。
    pub fn take_focus_intake_for(&mut self, tab: NavTab) -> bool {
        if self.focus_intake_tab == Some(tab) {
            self.focus_intake_tab = None;
            true
        } else {
            false
        }
    }

    /// 最近新增并等待行高亮展示的对象 ID。
    pub fn newly_added_highlight_id(&self) -> Option<&str> {
        self.newly_added_highlight_id.as_deref()
    }

    /// 设置或清空最近新增对象的高亮标识。
    pub fn set_newly_added_highlight(&mut self, id: Option<String>) {
        self.newly_added_highlight_id = id;
    }

    /// 读取由 `⌘K` 粘贴识别排队待处理的配置载荷。
    pub fn queued_paste_payload(&self) -> Option<&str> {
        self.queued_paste_payload.as_deref()
    }

    /// 取出并清空排队待处理的粘贴配置载荷。
    pub fn take_queued_paste_payload(&mut self) -> Option<String> {
        self.queued_paste_payload.take()
    }

    /// 系统抽屉是否应以 `0ms` 即时切换分区内容（由 `⌘K` 命令面板打开时置 `true`）。
    pub const fn system_drawer_instant_swap(&self) -> bool {
        self.system_drawer_instant_swap
    }

    /// 设置系统抽屉即时切换标记。
    pub fn set_system_drawer_instant_swap(&mut self, instant: bool) {
        self.system_drawer_instant_swap = instant;
    }

    /// 网关运行状态。
    pub fn gateway_status(&self) -> Option<&GatewayStatus> {
        self.gateway_status.as_ref()
    }

    /// 全部已安装本机 Agent 列表（顺序稳定，状态变化绝不重排）。
    pub fn agents(&self) -> &[DemoAgent] {
        &self.agents
    }

    /// 参与分配的已接管 Agent 列表（`DESIGN.md` Interaction Convention #7）。
    pub fn managed_agents(&self) -> Vec<&DemoAgent> {
        self.agents.iter().filter(|a| a.is_managed()).collect()
    }

    /// 返回 `(已接管 Agent 数, 总 Agent 数)`。
    pub fn managed_agent_count(&self) -> (usize, usize) {
        let managed = self.agents.iter().filter(|a| a.is_managed()).count();
        (managed, self.agents.len())
    }

    /// 当前选中的 Agent。
    pub fn selected_agent(&self) -> Option<&DemoAgent> {
        let id = self.selected_agent_id.as_deref()?;
        self.find_agent(id)
    }

    /// 按短 id 或插件 id 查找 Agent。
    pub fn find_agent(&self, agent_or_plugin_id: &str) -> Option<&DemoAgent> {
        let norm = normalize_agent_id(agent_or_plugin_id);
        self.agents
            .iter()
            .find(|a| a.agent_id == norm || a.plugin_id == agent_or_plugin_id)
    }

    /// 全部模型与工具密钥池列表。
    pub fn keypools(&self) -> &[PoolStatus] {
        &self.keypools
    }

    /// 查找指定密钥池。
    pub fn find_pool(&self, pool_name: &str) -> Option<&PoolStatus> {
        self.keypools.iter().find(|p| p.pool == pool_name)
    }

    /// 读取单把 API Key 的补充指标（停用态、请求数、测活延迟、最近报错）。
    pub fn key_meta(&self, plugin: &str, pool: &str, key_id: u64) -> Option<&DemoKeyMeta> {
        self.key_meta
            .get(&(plugin.to_string(), pool.to_string(), key_id))
    }

    /// 供应商能力声明清单。
    pub fn provider_capabilities(&self) -> &[ProviderCapabilityInfo] {
        &self.provider_capabilities
    }

    /// 供应商描述符列表。
    pub fn provider_descriptors(&self) -> &[ProviderDescriptorInfo] {
        &self.provider_descriptors
    }

    /// 供应商模型目录快照。
    pub fn provider_models(&self) -> &ProviderModelsResponse {
        &self.provider_models
    }

    /// 模型目录是否正在刷新。
    pub const fn is_provider_models_refreshing(&self) -> bool {
        self.provider_models_refreshing
    }

    /// `/v1/models` 详细推理模型清单。
    pub fn detailed_models(&self) -> &[InferenceModelItem] {
        &self.detailed_models
    }

    /// 供应商配额快照。
    pub fn provider_quotas(&self) -> &ProviderQuotaResponse {
        &self.provider_quotas
    }

    /// 配额是否正在刷新。
    pub const fn is_provider_quotas_loading(&self) -> bool {
        self.provider_quotas_loading
    }

    /// 远程 MCP 服务清单。
    pub fn mcp_servers(&self) -> &[McpServerInfo] {
        &self.mcp_servers
    }

    /// 内置 MCP Hub 配置快照。
    pub fn mcp_config(&self) -> &McpConfigDto {
        &self.mcp_config
    }

    /// 内置 MCP 联网搜索配置。
    pub fn mcp_search(&self) -> &SearchConfigDto {
        &self.mcp_search
    }

    /// 指定远程 MCP 服务的最近一次连通性测试结果。
    pub fn mcp_test_result(&self, server_id: &str) -> Option<&McpServerTestResult> {
        self.mcp_test_results.get(server_id)
    }

    /// 内置 MCP Hub 是否启用。
    pub fn is_mcp_enabled(&self) -> bool {
        self.gateway_status
            .as_ref()
            .map_or(self.mcp_config.enabled, |s| s.mcp_enabled)
    }

    /// 内置 Skills Hub 是否启用。
    pub fn is_skills_enabled(&self) -> bool {
        self.gateway_status
            .as_ref()
            .is_none_or(|s| s.skills_enabled)
    }

    /// 本机 Skills 展示元数据列表。
    pub fn skills(&self) -> &[DemoSkillMeta] {
        &self.skills
    }

    /// 统一能力分配矩阵（MCP + WebSearch + Skills，工作台与能力页共用真源）。
    pub fn matrix_rows(&self) -> &[MatrixRow] {
        &self.matrix_rows
    }

    /// 按工具 ID 查找矩阵行。
    pub fn find_matrix_row_by_id(&self, tool_id: &str) -> Option<&MatrixRow> {
        self.matrix_rows.iter().find(|r| r.assignment.id == tool_id)
    }

    /// 当前尚未写入 Agent 原生配置的全部待同步变更。
    pub fn pending_assignments(&self) -> &[PendingAssignmentChange] {
        &self.pending_assignments
    }

    /// 指定 Agent 上次已落盘的同步策略基线（用于语义变更摘要区分真实变更与上下文信息）。
    pub fn synced_agent_policy(&self, agent_or_plugin_id: &str) -> Option<&AgentSyncPolicy> {
        let norm = normalize_agent_id(agent_or_plugin_id);
        self.synced_policies.get(&norm)
    }

    /// 待写入原生配置的变更总条数（用于页头计数与导航 `warn` 提示点）。
    pub fn pending_write_count(&self) -> usize {
        self.pending_assignments.len()
    }

    /// 指定 Agent 的待同步变更条数。
    pub fn agent_pending_count(&self, agent_id: &str) -> usize {
        let norm = normalize_agent_id(agent_id);
        self.pending_assignments
            .iter()
            .filter(|p| normalize_agent_id(&p.agent_id) == norm)
            .count()
    }

    /// 唯一能力资格判定引擎引用（`DESIGN.md` Interaction Convention #1）。
    pub fn eligibility(&self) -> &CapabilityEligibility {
        &self.eligibility
    }

    /// 协议转换槽位运行状态。
    pub fn protocol_status(&self) -> &ProtocolStatus {
        &self.protocol_status
    }

    /// 中间件管线状态。
    pub fn pipeline_status(&self) -> Option<&PipelineStatus> {
        self.pipeline_status.as_ref()
    }

    /// 全局及按 Agent 模型策略。
    pub fn model_policy(&self) -> &ModelPolicyDto {
        &self.model_policy
    }

    /// 内置路由器配置。
    pub fn router_config(&self) -> &RouterConfigDto {
        &self.router_config
    }

    /// 全局受管规则快照（`~/.zenpie/config/AGENTS.md`）。
    pub fn global_rules(&self) -> &GlobalRulesSnapshot {
        &self.global_rules
    }

    /// 追踪记录展示行。
    pub fn trace_rows(&self) -> &[TraceRow] {
        &self.trace_rows
    }

    /// 已安装插件快照（系统抽屉 · 插件管理）。
    pub fn local_plugins(&self) -> &LocalPluginsSnapshot {
        &self.local_plugins
    }

    /// 远端插件目录快照（系统抽屉 · 插件管理）。
    pub fn remote_catalog(&self) -> &RemoteCatalogSnapshot {
        &self.remote_catalog
    }

    /// 插件目录是否正在同步。
    pub const fn is_catalog_syncing(&self) -> bool {
        self.catalog_syncing
    }

    /// 待审批的插件权限升级对话框模型。
    pub fn pending_approval(&self) -> Option<&ApprovalDialogModel> {
        self.pending_approval.as_ref()
    }

    /// 指定插件的声明式 UI 缓存。
    pub fn plugin_ui(&self, plugin_id: &str) -> Option<&PluginUiEntry> {
        self.plugin_ui_cache.get(plugin_id)
    }

    /// 网络与代理配置快照。
    pub fn network_config(&self) -> &NetworkConfigDto {
        &self.network_config
    }

    /// 网络连通性探测是否正在进行。
    pub const fn is_network_testing(&self) -> bool {
        self.network_testing
    }

    /// 最近一次网络连通性探测结果。
    pub fn network_test_result(&self) -> Option<&Result<NetworkTestResultDto, String>> {
        self.network_test_result.as_ref()
    }

    /// 诊断日志文件列表。
    pub fn log_files(&self) -> &[LogFileInfo] {
        &self.log_files
    }

    /// 是否正在加载日志尾部内容。
    pub const fn is_log_tail_loading(&self) -> bool {
        self.log_tail_loading
    }

    /// 当前打开的日志文件尾部内容 `(文件名, 文本)`。
    pub fn log_tail(&self) -> Option<(&str, &str)> {
        self.log_tail
            .as_ref()
            .map(|(f, c)| (f.as_str(), c.as_str()))
    }

    /// 实时网关日志条目。
    pub fn logs(&self) -> &[LogEntry] {
        &self.logs
    }

    /// 存储占用统计。
    pub fn storage(&self) -> Option<&StorageStats> {
        self.storage.as_ref()
    }

    /// 跨设备 Git 同步状态。
    pub fn sync_status(&self) -> &SyncStatus {
        &self.sync_status
    }

    /// 新生成的跨设备同步公钥。
    pub fn generated_sync_key(&self) -> Option<&str> {
        self.generated_sync_key.as_deref()
    }

    /// 已关联远程节点清单。
    pub fn peers(&self) -> &[PeerInfo] {
        &self.peers
    }

    /// 推理 API Key 列表。
    pub fn api_keys(&self) -> &[KeySummary] {
        &self.api_keys
    }

    /// 管理面 Admin Key 列表。
    pub fn admin_keys(&self) -> &[KeySummary] {
        &self.admin_keys
    }

    /// 安全域策略列表。
    pub fn zone_profiles(&self) -> &[ZoneProfile] {
        &self.zone_profiles
    }

    /// 最近签发的一次性密钥横幅（crate 内部可见）。
    pub(crate) fn issued_key_banner(&self) -> Option<&IssuedKeyBanner> {
        self.issued_key_banner.as_ref()
    }

    /// 是否开启开机自启。
    pub const fn is_autostart_enabled(&self) -> bool {
        self.autostart
    }

    /// OTA 更新状态快照（crate 内部可见）。
    pub(crate) fn ota(&self) -> Option<&OtaSnapshot> {
        self.ota.as_ref()
    }

    /// 安装信息（Windows 自安装路径等）。
    pub fn install_info(&self) -> Option<&InstallInfo> {
        self.install_info.as_ref()
    }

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
                        if SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id) {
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

    // ---------------------------------------------------------------- 导航与跨页上下文跳转

    /// 单抽屉互斥底座：关闭所有右侧抽屉（含系统抽屉与三页全部详情/配置/接入抽屉），
    /// 保证任意时刻全应用最多只展开一个右侧抽屉，杜绝双抽屉叠加遮挡。
    pub(super) fn close_all_right_drawers(&mut self) {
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
        self.pending_danger_confirm = None;
    }

    /// 切换顶层页签（保留各页上下文，不清空另一页选中态；自动退出运行控制台）。
    pub fn set_active_tab(&mut self, tab: NavTab) {
        self.active_tab = tab;
        self.runtime_console_open = false;
        self.system_drawer = None;
        self.pending_danger_confirm = None;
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
        self.push_nav_return();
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

    // ---------------------------------------------------------------- 密钥池、模型、策略与 Hub 变更

    /// 修改密钥池路由策略（如 `"failover"` / `"round_robin"`），工作台与模型页计量竖条同步变化。
    pub fn set_pool_strategy(&mut self, plugin: &str, pool: &str, strategy: &str) -> bool {
        let Some(kp) = self
            .keypools
            .iter_mut()
            .find(|p| p.plugin == plugin && p.pool == pool)
        else {
            return false;
        };
        kp.strategy = strategy.to_string();

        // 同步更新 key_meta 中的主承接标记
        let is_failover = strategy.eq_ignore_ascii_case("failover");
        let first_healthy = kp
            .keys
            .iter()
            .filter(|k| {
                let disabled = self
                    .key_meta
                    .get(&(kp.plugin.clone(), kp.pool.clone(), k.id))
                    .is_some_and(|m| m.disabled);
                !disabled && key_health_status(k) == NodeStatus::Neutral
            })
            .min_by_key(|k| (k.priority, k.id))
            .map(|k| k.id);

        for k in &kp.keys {
            let entry = self
                .key_meta
                .entry((kp.plugin.clone(), kp.pool.clone(), k.id))
                .or_default();
            entry.is_primary_active = if is_failover {
                first_healthy == Some(k.id)
            } else {
                !entry.disabled && key_health_status(k) == NodeStatus::Neutral
            };
        }

        self.mark_event_lit(format!("pool:{pool}"));
        let strategy_label = match strategy {
            "failover" => "故障转移",
            "round_robin" => "均衡轮询",
            other => other,
        };
        self.show_toast(
            format!("已将 {} 切换为{strategy_label}", self.pool_label(pool)),
            StatusTone::Neutral,
        );
        true
    }

    /// 从密钥池移除单把密钥（由二次点击确认后调用）。
    pub fn remove_pool_key(&mut self, plugin: &str, pool: &str, key_id: u64) -> bool {
        let Some(kp) = self
            .keypools
            .iter_mut()
            .find(|p| p.plugin == plugin && p.pool == pool)
        else {
            return false;
        };
        let before = kp.keys.len();
        kp.keys.retain(|k| k.id != key_id);
        if kp.keys.len() == before {
            return false;
        }
        self.key_meta
            .remove(&(plugin.to_string(), pool.to_string(), key_id));
        self.mark_event_lit(format!("pool:{pool}"));
        self.show_toast(
            format!("已移除密钥（{}，编号 {key_id}）", self.pool_label(pool)),
            StatusTone::Neutral,
        );
        true
    }

    /// 判断离线演示模式当前是否开启了 429 限流故障转移模拟。
    pub fn is_demo_429_simulated(&self) -> bool {
        if !self.is_demo() {
            return false;
        }
        let Some(pool) = self
            .find_pool("anthropic")
            .or_else(|| self.keypools.first())
        else {
            return false;
        };
        pool.keys.iter().any(|k| {
            let disabled = self
                .key_meta(&pool.plugin, &pool.pool, k.id)
                .is_some_and(|m| m.disabled);
            !disabled && key_health_status(k) == NodeStatus::Warn
        })
    }

    /// 离线演示模式按需切换 Anthropic 主密钥在健康与 429 冷却之间的状态（不污染默认启动态）。
    pub fn toggle_demo_429_simulation(&mut self) -> bool {
        if !self.is_demo() {
            return false;
        }
        let Some(pool_ix) = self
            .keypools
            .iter()
            .position(|p| p.pool == "anthropic")
            .or_else(|| {
                self.keypools.iter().position(|p| {
                    p.keys.iter().any(|k| {
                        !self
                            .key_meta
                            .get(&(p.plugin.clone(), p.pool.clone(), k.id))
                            .is_some_and(|m| m.disabled)
                    })
                })
            })
        else {
            return false;
        };

        let plugin = self.keypools[pool_ix].plugin.clone();
        let pool_name = self.keypools[pool_ix].pool.clone();
        let strategy = self.keypools[pool_ix].strategy.clone();
        let pool_label = self.pool_label(&pool_name);

        let target_key_ix = self.keypools[pool_ix]
            .keys
            .iter()
            .enumerate()
            .filter(|(_, k)| {
                !self
                    .key_meta
                    .get(&(plugin.clone(), pool_name.clone(), k.id))
                    .is_some_and(|m| m.disabled)
            })
            .min_by_key(|(_, k)| (k.priority, k.id))
            .map(|(ix, _)| ix);

        let Some(target_key_ix) = target_key_ix else {
            return false;
        };

        let target_key_id = self.keypools[pool_ix].keys[target_key_ix].id;
        let currently_limited =
            key_health_status(&self.keypools[pool_ix].keys[target_key_ix]) == NodeStatus::Warn;

        if currently_limited {
            let key = &mut self.keypools[pool_ix].keys[target_key_ix];
            key.health = "healthy".to_string();
            key.cooldown_secs = None;
            let meta = self
                .key_meta
                .entry((plugin.clone(), pool_name.clone(), target_key_id))
                .or_default();
            meta.last_error = None;
        } else {
            let key = &mut self.keypools[pool_ix].keys[target_key_ix];
            key.health = "cooldown".to_string();
            key.cooldown_secs = Some(42);
            let meta = self
                .key_meta
                .entry((plugin.clone(), pool_name.clone(), target_key_id))
                .or_default();
            meta.last_error = Some(format!("{pool_label} 返回 429，请求已切换至备用密钥"));
        }

        // 重新同步该密钥池的主承接标记（failover 切至下一个健康备用，round_robin 保持健康密钥均活跃）
        let is_failover = strategy.eq_ignore_ascii_case("failover");
        let next_primary_id = if is_failover {
            self.keypools[pool_ix]
                .keys
                .iter()
                .filter(|k| {
                    !self
                        .key_meta
                        .get(&(plugin.clone(), pool_name.clone(), k.id))
                        .is_some_and(|m| m.disabled)
                        && key_health_status(k) == NodeStatus::Neutral
                })
                .min_by_key(|k| (k.priority, k.id))
                .map(|k| k.id)
        } else {
            None
        };
        for k in &self.keypools[pool_ix].keys {
            let entry = self
                .key_meta
                .entry((plugin.clone(), pool_name.clone(), k.id))
                .or_default();
            entry.is_primary_active = if is_failover {
                next_primary_id == Some(k.id)
            } else {
                !entry.disabled && key_health_status(k) == NodeStatus::Neutral
            };
        }

        self.mark_event_lit(format!("pool:{pool_name}"));
        if currently_limited {
            self.show_toast(
                format!("已关闭 429 限流模拟：{pool_label} 主密钥已恢复正常"),
                StatusTone::Live,
            );
        } else {
            self.show_toast(
                format!("已开启 429 限流模拟：{pool_label} 主密钥冷却中，请求已切换至备用"),
                StatusTone::Warn,
            );
        }
        true
    }

    /// 演示模式立即刷新供应商配额，微调配额占用与延迟以驱动游标刻度尺弹簧并点亮 `live` 事件。
    pub fn refresh_quotas_demo(&mut self) {
        const USAGE_DELTAS: [f64; 6] = [4.0, 5.0, -3.0, 4.0, -6.0, -4.0];
        const LATENCY_DELTAS: [i64; 6] = [-8, 12, -6, 9, -11, 4];

        self.provider_quotas_loading = false;
        let now_secs = self.now_ms() / 1000;
        self.provider_quotas.fetched_at = now_secs;
        let step = self.demo_quota_refresh_seq as usize;
        self.demo_quota_refresh_seq = self.demo_quota_refresh_seq.wrapping_add(1);

        let ids: Vec<String> = self
            .provider_quotas
            .entries
            .iter_mut()
            .enumerate()
            .map(|(ix, entry)| {
                if entry.latency_ms > 0 {
                    let delta = LATENCY_DELTAS[(step + ix) % LATENCY_DELTAS.len()];
                    let next = (entry.latency_ms as i64 + delta).clamp(48, 420) as u64;
                    entry.latency_ms = next;
                }
                if entry.status == zenpie_api::ProviderQuotaStatus::Ok
                    && let Some(snapshot) = entry.quota.as_mut()
                {
                    let delta = USAGE_DELTAS[(step + ix) % USAGE_DELTAS.len()];
                    for window in &mut snapshot.windows {
                        if let Some(used_pct) = window.usage_percent
                            && (0.0..=100.0).contains(&used_pct)
                        {
                            let mut next_pct = (used_pct + delta).clamp(4.0, 96.0);
                            if (next_pct - used_pct).abs() < 0.1 {
                                next_pct = (used_pct - delta).clamp(4.0, 96.0);
                            }
                            let rounded_pct = (next_pct * 10.0).round() / 10.0;
                            window.usage_percent = Some(rounded_pct);
                            if let Some(limit) = window.limit
                                && limit > 0.0
                            {
                                let next_used =
                                    ((limit * rounded_pct / 100.0) * 100.0).round() / 100.0;
                                window.used = Some(next_used);
                            }
                        }
                    }
                    if snapshot.currency.as_deref() == Some("usd")
                        && snapshot.balance.is_some()
                        && let Some(first) = snapshot.windows.first()
                        && let (Some(used), Some(limit)) = (first.used, first.limit)
                        && limit > 0.0
                    {
                        let next_bal = (limit - used).max(0.0);
                        snapshot.balance = Some(next_bal);
                        snapshot.display = Some(format!("${next_bal:.2}"));
                    }
                }
                entry.provider_id.clone()
            })
            .collect();
        self.mark_event_lit("quotas");
        for id in ids {
            self.mark_event_lit(format!("quota:{id}"));
        }
        self.show_toast("已刷新供应商配额", StatusTone::Live);
    }

    /// 演示模式立即刷新供应商模型目录并点亮 `live` 事件时间戳。
    pub fn refresh_models_demo(&mut self) {
        self.provider_models_refreshing = false;
        let now_secs = self.now_ms() / 1000;
        self.provider_models.updated_at = now_secs;
        for entry in &mut self.provider_models.providers {
            entry.fetched_at = now_secs;
        }
        self.mark_event_lit("models");
        self.show_toast("已刷新供应商模型目录", StatusTone::Live);
    }

    /// 切换指定供应商下某个模型的启用状态，并返回同步到后端所需的 [`UpdateProviderModelsSelectionRequest`]。
    pub fn set_provider_model_enabled(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        enabled: bool,
    ) -> Option<UpdateProviderModelsSelectionRequest> {
        let entry = self
            .provider_models
            .providers
            .iter_mut()
            .find(|p| p.plugin_id == plugin_id && p.provider_id == provider_id)?;
        let item = entry.models.iter_mut().find(|m| m.id == model_id)?;
        item.enabled = enabled;
        entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();

        let disabled: Vec<String> = entry
            .models
            .iter()
            .filter(|m| !m.enabled)
            .map(|m| m.id.clone())
            .collect();
        let req = UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "all".to_string(),
            enabled: Vec::new(),
            disabled,
        };

        self.mark_event_lit(format!("provider:{provider_id}"));
        let verb = if enabled {
            "已启用模型"
        } else {
            "已停用模型"
        };
        self.show_toast(format!("{verb} {model_id}"), StatusTone::Neutral);
        Some(req)
    }

    /// 更新单个 Agent 的接管模式或分维度同步策略。
    pub fn save_agent_sync_policy(
        &mut self,
        plugin_or_agent_id: &str,
        policy: AgentSyncPolicy,
    ) -> bool {
        let norm = normalize_agent_id(plugin_or_agent_id);
        let Some(agent) = self
            .agents
            .iter_mut()
            .find(|a| a.agent_id == norm || a.plugin_id == plugin_or_agent_id)
        else {
            return false;
        };
        let agent_name = agent.name.clone();
        let agent_id = agent.agent_id.clone();
        agent.policy = policy;
        agent.pending_sync = true;
        self.recompute_pending_assignments();
        self.mark_event_lit(format!("agent:{agent_id}"));
        self.show_toast(format!("已更新 {agent_name} 同步策略"), StatusTone::Neutral);
        true
    }

    /// 更新全局及按 Agent 模型策略。
    pub fn save_model_policy(&mut self, policy: ModelPolicyDto) {
        self.model_policy = policy;
        self.mark_event_lit("model_policy");
        self.show_toast("已保存模型上下文与推理策略", StatusTone::Neutral);
    }

    /// 更新协议转换配置。
    pub fn save_protocol(&mut self, config: ProtocolConfig) {
        self.protocol_status.config = config;
        self.mark_event_lit("protocol");
        self.show_toast("已保存协议转换配置", StatusTone::Neutral);
    }

    /// 更新内置路由器配置。
    pub fn save_router_config(&mut self, config: RouterConfigDto) {
        self.router_config = config;
        self.mark_event_lit("router");
        self.show_toast("已保存模型路由配置", StatusTone::Neutral);
    }

    /// 启停内置 MCP Hub。
    pub fn set_mcp_enabled(&mut self, enabled: bool) {
        self.mcp_config.enabled = enabled;
        if let Some(status) = self.gateway_status.as_mut() {
            status.mcp_enabled = enabled;
        }
        self.mark_event_lit("hub:mcp");
        let label = if enabled {
            "已启用内置 MCP"
        } else {
            "已停用内置 MCP"
        };
        self.show_toast(label, StatusTone::Neutral);
    }

    /// 启停内置 Skills 能力。
    pub fn set_skills_enabled(&mut self, enabled: bool) {
        if let Some(status) = self.gateway_status.as_mut() {
            status.skills_enabled = enabled;
        }
        self.mark_event_lit("hub:skills");
        let label = if enabled {
            "已启用内置 Skills"
        } else {
            "已停用内置 Skills"
        };
        self.show_toast(label, StatusTone::Neutral);
    }

    /// 演示模式测试指定远程 MCP 服务连通性，并点亮 1.4s `live` 延迟读数。
    pub fn test_mcp_server_demo(&mut self, server_id: &str) -> Option<McpServerTestResult> {
        let server = self.mcp_servers.iter().find(|s| s.id == server_id)?;
        let label = server.label.clone();
        let latency_ms = 92 + ((server_id.len() as u64) * 11) % 140;
        let result = McpServerTestResult {
            id: server_id.to_string(),
            ok: true,
            tool_count: Some(6 + (server_id.len() % 5)),
            latency_ms,
            message: Some(format!("{label} 连接正常（{latency_ms}ms）")),
        };
        self.mcp_test_results
            .insert(server_id.to_string(), result.clone());
        self.mark_event_lit(format!("mcp:{server_id}"));
        self.show_toast(
            format!("{label} 连接正常（{latency_ms}ms）"),
            StatusTone::Live,
        );
        Some(result)
    }

    /// 移除指定远程 MCP 服务（由二次点击确认后调用）。
    pub fn delete_mcp_server(&mut self, server_id: &str) -> bool {
        let before = self.mcp_servers.len();
        self.mcp_servers.retain(|s| s.id != server_id);
        self.mcp_config.servers.retain(|s| s.id != server_id);
        self.mcp_config.assignments.retain(|a| a.id != server_id);
        self.matrix_rows
            .retain(|r| !(r.capability == Capability::Mcp && r.assignment.id == server_id));
        self.mcp_test_results.remove(server_id);
        self.capabilities_selected_ids.retain(|id| id != server_id);
        if self.capabilities_selected_ids.is_empty() {
            self.capabilities_drawer_open = false;
        }
        self.synced_assignments
            .retain(|(_, cap, tid), _| !(*cap == Capability::Mcp && tid == server_id));
        self.recompute_pending_assignments();

        if self.mcp_servers.len() < before {
            self.show_toast(format!("已移除 MCP 服务 {server_id}"), StatusTone::Neutral);
            true
        } else {
            false
        }
    }

    /// 保存联网搜索源配置。
    pub fn save_search_config(&mut self, search: SearchConfigDto) {
        self.mcp_search = search.clone();
        self.mcp_config.search = search;
        self.mark_event_lit("mcp:search");
        self.show_toast("已保存联网搜索源配置", StatusTone::Neutral);
    }

    /// 保存全局规则文本（并标记启用同步规则的已接管 Agent 为待写入）。
    pub fn save_global_rules_local(&mut self, content: String) {
        let changed = content != self.synced_global_rules_content;
        self.global_rules.bytes = content.len();
        self.global_rules.exists = true;
        self.global_rules.content = content;
        if changed {
            for agent in &mut self.agents {
                if agent.is_managed() && agent.policy.sync_rules {
                    agent.pending_sync = true;
                }
            }
            self.recompute_pending_assignments();
        }
        self.mark_event_lit("rules");
        self.show_toast("已保存全局指令（AGENTS.md）", StatusTone::Neutral);
    }

    /// 保存桌面端本地偏好配置。
    pub fn save_prefs(&mut self, prefs: DesktopPrefs) {
        self.prefs = prefs;
    }

    // ---------------------------------------------------------------- Sync Diff 生命周期（Plan -> Preview -> Apply -> Rollback）

    /// 启动单个 Agent 的配置同步预览（`is_unsync = false`）或解绑预览（`is_unsync = true`）。
    ///
    /// - 演示模式：立即生成包含最新变更的 [`Preview`] 与 [`PreviewDiff`] 并打开 `sync_diff_modal`；
    /// - 实时模式：将 `sync_diff_modal` 置为 `loading = true`，返回 `(plugin_id, policy)` 由 `DesktopStore` 发送后端命令。
    pub fn begin_plan_agent_sync(
        &mut self,
        agent_or_plugin_id: &str,
        is_unsync: bool,
    ) -> Option<(String, AgentSyncPolicy)> {
        let agent = self.find_agent(agent_or_plugin_id)?.clone();
        self.pending_danger_confirm = None;

        if self.is_demo() {
            let preview = self.build_demo_preview(&agent, is_unsync);
            self.sync_diff_modal = Some(SyncDiffSession::ready(
                agent.agent_id.clone(),
                agent.plugin_id.clone(),
                agent.name.clone(),
                preview,
                is_unsync,
            ));
        } else {
            self.sync_diff_modal = Some(SyncDiffSession::loading(
                agent.agent_id.clone(),
                agent.plugin_id.clone(),
                agent.name.clone(),
                is_unsync,
            ));
        }

        Some((agent.plugin_id, agent.policy))
    }

    /// 接收后端推送的 `Update::AgentPreview`，填充或打开同步 Diff 模态。
    pub fn receive_agent_preview(&mut self, plugin_id: &str, preview: Preview) {
        let (agent_id, agent_name, is_unsync) = match self.find_agent(plugin_id) {
            Some(a) => (
                a.agent_id.clone(),
                a.name.clone(),
                self.sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.plugin_id == plugin_id && m.is_unsync),
            ),
            None => (
                normalize_agent_id(plugin_id),
                plugin_id.to_string(),
                self.sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.plugin_id == plugin_id && m.is_unsync),
            ),
        };
        self.sync_diff_modal = Some(SyncDiffSession::ready(
            agent_id,
            plugin_id.to_string(),
            agent_name,
            preview,
            is_unsync,
        ));
    }

    /// 演示模式确认写入当前 `sync_diff_modal`：保存回滚快照、更新已落盘基线、清空待写入数并关闭模态。
    pub fn apply_current_sync_diff_demo(&mut self) -> Option<String> {
        let session = self.sync_diff_modal.clone()?;
        if !session.is_ready_to_apply() {
            return None;
        }
        let norm_agent = normalize_agent_id(&session.agent_id);
        let agent = self.find_agent(&norm_agent)?.clone();

        // 捕获当前落盘基线与策略用于一键回滚
        let mut previous_synced = BTreeMap::new();
        let mut previous_desired = BTreeMap::new();
        for row in &self.matrix_rows {
            if !self
                .eligibility
                .check(&norm_agent, row.capability, &row.assignment.id)
                .is_eligible()
            {
                continue;
            }
            let key = (
                norm_agent.clone(),
                row.capability,
                row.assignment.id.clone(),
            );
            let desired = row.assignment.visible_to(Some(&norm_agent));
            let synced = self
                .synced_assignments
                .get(&key)
                .copied()
                .unwrap_or(desired);
            previous_synced.insert((row.capability, row.assignment.id.clone()), synced);
            previous_desired.insert((row.capability, row.assignment.id.clone()), desired);
        }

        let snapshot_id = format!("snap-{}-{:03}", norm_agent, self.demo_snapshot_seq);
        self.demo_snapshot_seq += 1;

        self.demo_rollback_snapshots.insert(
            (norm_agent.clone(), snapshot_id.clone()),
            DemoRollbackSnapshot {
                previous_snapshot: agent.last_snapshot.clone(),
                previous_policy: agent.policy.clone(),
                previous_synced_policy: self.synced_policies.get(&norm_agent).cloned(),
                previous_synced,
                previous_desired,
            },
        );

        if session.is_unsync {
            if let Some(target) = self.agents.iter_mut().find(|a| a.agent_id == norm_agent) {
                target.policy.mode = AgentOwnershipMode::Private;
                target.last_snapshot = Some(snapshot_id.clone());
                target.pending_sync = false;
                self.synced_policies
                    .insert(norm_agent.clone(), target.policy.clone());
            }
            // 解绑后将该 Agent 的已落盘标记清零
            for row in &self.matrix_rows {
                let key = (
                    norm_agent.clone(),
                    row.capability,
                    row.assignment.id.clone(),
                );
                self.synced_assignments.insert(key, false);
            }
        } else {
            self.mark_agent_synced_baseline(&norm_agent, Some(snapshot_id.clone()));
        }

        self.demo_previews.remove(&session.plugin_id);
        self.sync_diff_modal = None;
        self.recompute_pending_assignments();
        if self.dirty_agents_summary().is_empty() {
            self.synced_global_rules_content = self.global_rules.content.clone();
        }
        self.last_applied_sync = Some(LastAppliedSyncNotice {
            agent_id: norm_agent.clone(),
            plugin_id: session.plugin_id.clone(),
            agent_name: session.agent_name.clone(),
            snapshot_id: snapshot_id.clone(),
            is_unsync: session.is_unsync,
            applied_at_ms: self.now_ms(),
        });
        self.mark_event_lit(format!("agent:{norm_agent}"));

        let action = if session.is_unsync {
            "已解除接管"
        } else {
            "已写入配置"
        };
        self.show_toast(
            format!("{action}：{}（快照 {snapshot_id}）", session.agent_name),
            StatusTone::Live,
        );
        // 若仍有其他待写入 Agent，无缝切至下一位供连续审阅
        let _ = self.advance_sync_diff_to_next_dirty_agent();
        Some(snapshot_id)
    }

    /// 演示模式一键回滚指定 Agent 至目标快照（`snapshot_id` 为 `None` 时取该 Agent 最近一次快照）。
    pub fn rollback_agent_sync_demo(
        &mut self,
        agent_or_plugin_id: &str,
        snapshot_id: Option<&str>,
    ) -> bool {
        let norm_agent = normalize_agent_id(agent_or_plugin_id);
        let target_snapshot = snapshot_id.map(ToString::to_string).or_else(|| {
            self.find_agent(&norm_agent)
                .and_then(|a| a.last_snapshot.clone())
        });
        let Some(target_snapshot) = target_snapshot else {
            return false;
        };

        let Some(record) = self
            .demo_rollback_snapshots
            .remove(&(norm_agent.clone(), target_snapshot.clone()))
        else {
            return false;
        };

        let eligible_managed_all: Vec<String> = self
            .agents
            .iter()
            .filter(|a| a.is_managed())
            .map(|a| a.agent_id.clone())
            .collect();

        // 恢复该 Agent 的矩阵分配与已落盘基线
        for row in &mut self.matrix_rows {
            let key = (row.capability, row.assignment.id.clone());
            if let Some(&prev_desired) = record.previous_desired.get(&key) {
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
                    &norm_agent,
                    prev_desired,
                    &eligible_for_row,
                );
                if row.capability == Capability::Mcp {
                    sync_mcp_config_assignment(&mut self.mcp_config, &row.assignment);
                }
            }
            if let Some(&prev_synced) = record.previous_synced.get(&key) {
                self.synced_assignments.insert(
                    (
                        norm_agent.clone(),
                        row.capability,
                        row.assignment.id.clone(),
                    ),
                    prev_synced,
                );
            }
        }

        let agent_name =
            if let Some(agent) = self.agents.iter_mut().find(|a| a.agent_id == norm_agent) {
                agent.policy = record.previous_policy;
                agent.last_snapshot = record.previous_snapshot;
                agent.name.clone()
            } else {
                norm_agent.clone()
            };
        if let Some(prev_synced_policy) = record.previous_synced_policy {
            self.synced_policies
                .insert(norm_agent.clone(), prev_synced_policy);
        }

        self.recompute_pending_assignments();
        self.mark_event_lit(format!("agent:{norm_agent}"));
        self.show_toast(
            format!("已回滚 {agent_name} 配置（快照 {target_snapshot}）"),
            StatusTone::Neutral,
        );
        true
    }

    /// 关闭同步 Diff 确认模态。
    pub fn close_sync_diff_modal(&mut self) {
        self.sync_diff_modal = None;
    }

    // ---------------------------------------------------------------- 二次确认危险操作

    /// 触发不可逆操作的两段点击确认：
    /// - 若当前未武装或武装的是其他动作：记录本次动作并返回 [`DangerClickOutcome::Armed`]；
    /// - 若再次点击同一个已武装动作：清空待确认态并返回 [`DangerClickOutcome::Confirmed`]。
    pub fn trigger_danger_action(&mut self, action: DangerAction) -> DangerClickOutcome {
        if self.pending_danger_confirm.as_ref() == Some(&action) {
            self.pending_danger_confirm = None;
            DangerClickOutcome::Confirmed(action)
        } else {
            self.pending_danger_confirm = Some(action.clone());
            DangerClickOutcome::Armed(action)
        }
    }

    /// 检查指定危险动作是否正处于二次点击待命态。
    pub fn is_danger_armed(&self, action: &DangerAction) -> bool {
        self.pending_danger_confirm.as_ref() == Some(action)
    }

    /// 清除当前待确认的危险动作。
    pub fn clear_danger_confirm(&mut self) {
        self.pending_danger_confirm = None;
    }

    // ---------------------------------------------------------------- 事件亮起（1.4s）与提示条

    /// 记录指定业务键发生了一次真实事件（此后 1.4 秒内以 `live` 色高亮并褪回中性色）。
    pub fn mark_event_lit(&mut self, key: impl Into<String>) {
        let now = self.now_ms();
        self.event_lit.insert(key.into(), now);
    }

    /// 检查指定业务键在 `now_ms` 时刻是否仍处于 1.4 秒事件亮起窗口内。
    pub fn is_event_lit(&self, key: &str, now_ms: u64) -> bool {
        self.event_lit
            .get(key)
            .is_some_and(|&ts| now_ms >= ts && now_ms.saturating_sub(ts) < EVENT_LIT_DURATION_MS)
    }

    /// 返回指定业务键在 `now_ms` 时刻的 `live` 亮起强度（`1.0` 刚触发 → `0.0` 满 1.4s 褪回中性色）。
    pub fn event_lit_intensity(&self, key: &str, now_ms: u64) -> f32 {
        let Some(&ts) = self.event_lit.get(key) else {
            return 0.0;
        };
        if now_ms < ts {
            return 0.0;
        }
        let elapsed = now_ms.saturating_sub(ts);
        if elapsed >= EVENT_LIT_DURATION_MS {
            return 0.0;
        }
        1.0 - (elapsed as f32 / EVENT_LIT_DURATION_MS as f32)
    }

    /// 清理已超过 1.4 秒的事件亮起记录。
    pub fn prune_expired_event_lit(&mut self, now_ms: u64) {
        self.event_lit
            .retain(|_, ts| now_ms >= *ts && now_ms.saturating_sub(*ts) < EVENT_LIT_DURATION_MS);
    }

    /// 显示底部确认提示条并返回其快照。
    pub fn show_toast(&mut self, message: impl Into<String>, tone: StatusTone) -> ToastMessage {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        let toast = ToastMessage::new(id, message, tone, self.now_ms());
        self.toast = Some(toast.clone());
        toast
    }

    /// 手动关闭底部提示条。
    pub fn dismiss_toast(&mut self) {
        self.toast = None;
    }

    // ---------------------------------------------------------------- Live 模式 `Update` 归约

    /// 将后台 `session` 推送的一条 [`Update`] 归约进 [`DesktopModel`]，并返回需派发的语义事件。
    pub(crate) fn apply_update(&mut self, update: Update) -> Vec<StoreEvent> {
        let mut events = Vec::new();
        match update {
            Update::Snapshot(caps, rows, local_agents) => {
                self.capability_plugins = caps;
                self.local_agent_ids = local_agents;
                self.matrix_rows = rows;
                self.seed_missing_synced_baselines();
                self.recompute_pending_assignments();
            }
            Update::Overview(overview) => {
                self.gateway_status = Some(overview.status);
            }
            Update::KeyPools(pools) => {
                self.keypools = pools;
            }
            Update::Providers(descriptors) => {
                self.provider_descriptors = descriptors;
            }
            Update::ProviderCapabilities(caps) => {
                self.provider_capabilities = caps;
            }
            Update::ProviderModels(models) => {
                self.provider_models = models;
                self.provider_models_refreshing = false;
                self.mark_event_lit("models");
            }
            Update::ProviderModelsRefreshing(refreshing) => {
                self.provider_models_refreshing = refreshing;
            }
            Update::McpServers(servers) => {
                self.mcp_servers = servers;
            }
            Update::McpSettings(val) => {
                self.mcp_settings = val;
            }
            Update::McpConfig(cfg) => {
                self.mcp_search = cfg.search.clone();
                self.mcp_config = cfg;
            }
            Update::McpSearch(search) => {
                self.mcp_search = search.clone();
                self.mcp_config.search = search;
            }
            Update::McpServerTested(result) => {
                let id = result.id.clone();
                let toast_msg = if result.ok {
                    format!("{} 连接正常（{}ms）", id, result.latency_ms)
                } else {
                    result
                        .message
                        .clone()
                        .unwrap_or_else(|| format!("{id} 连接失败"))
                };
                let tone = if result.ok {
                    StatusTone::Live
                } else {
                    StatusTone::Err
                };
                self.mcp_test_results.insert(id.clone(), result);
                self.mark_event_lit(format!("mcp:{id}"));
                let toast = self.show_toast(toast_msg, tone);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::RouterSettings(val) => {
                self.router_settings = val;
            }
            Update::RouterConfig(cfg) => {
                self.router_config = cfg;
            }
            Update::ProviderStdSettings(val) => {
                self.provider_std_settings = val;
            }
            Update::ModelPolicy(policy) => {
                self.model_policy = policy;
            }
            Update::DetailedModels(models) => {
                self.detailed_models = models;
            }
            Update::NetworkConfig(cfg) => {
                self.network_config = cfg;
            }
            Update::NetworkTesting(testing) => {
                self.network_testing = testing;
            }
            Update::NetworkTestResult(result) => {
                self.network_testing = false;
                let (msg, tone) = match &result {
                    Ok(ok) => (
                        format!("代理连接正常（HTTP {}，{}ms）", ok.status, ok.latency_ms),
                        StatusTone::Live,
                    ),
                    Err(err) => (format!("代理连接失败：{err}"), StatusTone::Err),
                };
                self.network_test_result = Some(result);
                self.mark_event_lit("network:proxy");
                let toast = self.show_toast(msg, tone);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::LogFiles(files) => {
                self.log_files = files;
            }
            Update::LogTailLoading(loading) => {
                self.log_tail_loading = loading;
            }
            Update::LogTail { file, content } => {
                self.log_tail_loading = false;
                self.log_tail = Some((file, content));
            }
            Update::PluginUiLoading { plugin_id, loading } => {
                let entry = self.plugin_ui_cache.entry(plugin_id).or_default();
                entry.loading = loading;
            }
            Update::PluginUiLoaded {
                plugin_id,
                describe,
                status_view,
                error,
            } => {
                let entry = self.plugin_ui_cache.entry(plugin_id).or_default();
                entry.loading = false;
                entry.describe = describe;
                entry.status_view = status_view;
                entry.error = error;
            }
            Update::InstallInfo(info) => {
                self.install_info = Some(info);
            }
            Update::Peers(peers) => {
                self.peers = peers;
            }
            Update::ApiKeys(keys) => {
                self.api_keys = keys;
            }
            Update::AdminKeys(keys) => {
                self.admin_keys = keys;
            }
            Update::ZoneProfiles(profiles) => {
                self.zone_profiles = profiles;
            }
            Update::IssuedKey(banner) => {
                self.issued_key_banner = Some(banner);
            }
            Update::Logs(logs) => {
                self.logs = logs;
            }
            Update::Traces(rows) => {
                let new_routes = self.ingest_live_trace_rows(rows);
                if !new_routes.is_empty() {
                    self.pending_orrery_routes.extend(new_routes.clone());
                    events.push(StoreEvent::RoutesObserved(new_routes));
                }
            }
            Update::ProviderQuotas(quotas) => {
                self.provider_quotas_loading = false;
                let ids: Vec<String> = quotas
                    .entries
                    .iter()
                    .map(|e| e.provider_id.clone())
                    .collect();
                self.provider_quotas = quotas;
                self.mark_event_lit("quotas");
                for id in ids {
                    self.mark_event_lit(format!("quota:{id}"));
                }
            }
            Update::ProviderQuotasLoading(loading) => {
                self.provider_quotas_loading = loading;
            }
            Update::Pipeline(status) => {
                self.pipeline_status = Some(status);
            }
            Update::Protocol(status) => {
                self.protocol_status = status;
            }
            Update::Autostart(enabled) => {
                self.autostart = enabled;
            }
            Update::Ota(snapshot) => {
                self.ota = Some(snapshot);
            }
            Update::QuitApp => {
                self.quit_requested = true;
                events.push(StoreEvent::QuitRequested);
            }
            Update::Saved(row) => {
                self.upsert_matrix_row(row);
                self.recompute_pending_assignments();
            }
            Update::SavedBatch(rows) => {
                for row in rows {
                    self.upsert_matrix_row(row);
                }
                self.recompute_pending_assignments();
            }
            Update::LocalPlugins(snapshot) => {
                self.local_plugins = snapshot;
            }
            Update::RemoteCatalog(catalog) => {
                self.remote_catalog = catalog;
                self.catalog_syncing = false;
            }
            Update::CatalogSyncing(syncing) => {
                self.catalog_syncing = syncing;
            }
            Update::Storage(stats) => {
                self.storage = Some(stats);
            }
            Update::Sync(status) => {
                self.sync_status = status;
            }
            Update::GeneratedSyncKey(key) => {
                self.generated_sync_key = Some(key);
            }
            Update::DesktopPrefs(prefs) => {
                self.prefs = prefs;
                self.apply_prefs_agent_order();
            }
            Update::Approval(model) => {
                self.pending_approval = Some(model);
            }
            Update::Agents(rows) => {
                self.ingest_live_agents(rows);
            }
            Update::GlobalRules(rules) => {
                if self.synced_global_rules_content.is_empty() && !self.global_rules.exists {
                    self.synced_global_rules_content = rules.content.clone();
                    for agent in &self.agents {
                        self.synced_rules_by_agent
                            .entry(agent.agent_id.clone())
                            .or_insert_with(|| rules.content.clone());
                    }
                }
                self.global_rules = rules;
            }
            Update::AgentPreview { plugin_id, preview } => {
                self.sync_drift_path = None;
                self.receive_agent_preview(&plugin_id, preview);
            }
            Update::AgentSyncDrift {
                plugin_id,
                path,
                message,
            } => {
                self.sync_drift_path = Some(path.clone());
                let (agent_id, agent_name, is_unsync) = match self.find_agent(&plugin_id) {
                    Some(a) => (
                        a.agent_id.clone(),
                        a.name.clone(),
                        self.sync_diff_modal
                            .as_ref()
                            .is_some_and(|m| m.plugin_id == plugin_id && m.is_unsync),
                    ),
                    None => (normalize_agent_id(&plugin_id), plugin_id.clone(), false),
                };
                let modal = self.sync_diff_modal.get_or_insert_with(|| {
                    SyncDiffSession::loading(agent_id, plugin_id, agent_name, is_unsync)
                });
                modal.loading = false;
                modal.applying = false;
                modal.drift_path = Some(path);
                modal.error = Some(message.clone());
                let toast = self.show_toast(message, StatusTone::Warn);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::HubOutcome { tag, done, result } => {
                self.apply_hub_outcome(&tag, done, result, &mut events);
            }
            Update::SyncSnapshotExported(res) => match res {
                Ok(json) => {
                    self.sync_snapshot_export = Some(json);
                    let toast = self.show_toast("已导出跨设备配置快照", StatusTone::Live);
                    events.push(StoreEvent::ToastShown(toast));
                }
                Err(err) => {
                    self.last_error = Some(err.clone());
                    let toast = self.show_toast(format!("导出快照失败：{err}"), StatusTone::Err);
                    events.push(StoreEvent::ErrorOccurred(err));
                    events.push(StoreEvent::ToastShown(toast));
                }
            },
            Update::SyncSnapshotImported(res) => {
                self.sync_snapshot_import_status = Some(res.clone());
                match res {
                    Ok(msg) => {
                        let toast = self.show_toast(msg, StatusTone::Live);
                        events.push(StoreEvent::ToastShown(toast));
                    }
                    Err(err) => {
                        self.last_error = Some(err.clone());
                        let toast =
                            self.show_toast(format!("导入快照失败：{err}"), StatusTone::Err);
                        events.push(StoreEvent::ErrorOccurred(err));
                        events.push(StoreEvent::ToastShown(toast));
                    }
                }
            }
            Update::AgentSynced {
                plugin_id,
                snapshot,
            } => {
                let norm = normalize_agent_id(&plugin_id);
                let agent_name = self
                    .find_agent(&norm)
                    .map_or_else(|| plugin_id.clone(), |a| a.name.clone());
                let was_unsync = self.sync_diff_modal.as_ref().is_some_and(|m| {
                    (m.plugin_id == plugin_id || m.agent_id == norm) && m.is_unsync
                });
                self.mark_agent_synced_baseline(&norm, Some(snapshot.clone()));
                if self
                    .sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.plugin_id == plugin_id || m.agent_id == norm)
                {
                    self.sync_diff_modal = None;
                }
                self.recompute_pending_assignments();
                if self.dirty_agents_summary().is_empty() {
                    self.synced_global_rules_content = self.global_rules.content.clone();
                }
                self.last_applied_sync = Some(LastAppliedSyncNotice {
                    agent_id: norm.clone(),
                    plugin_id,
                    agent_name: agent_name.clone(),
                    snapshot_id: snapshot.clone(),
                    is_unsync: was_unsync,
                    applied_at_ms: self.now_ms(),
                });
                self.mark_event_lit(format!("agent:{norm}"));
                let toast = self.show_toast(
                    format!("已写入 {agent_name} 配置（快照 {snapshot}）"),
                    StatusTone::Live,
                );
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::ZedCredentials(_) => {}
            Update::SseConnected(connected) => {
                self.sse_connected = connected;
            }
            Update::Notice(message) => {
                let toast = self.show_toast(message, StatusTone::Neutral);
                events.push(StoreEvent::ToastShown(toast));
            }
            Update::Error(message) => {
                self.last_error = Some(message.clone());
                if let Some(modal) = self.sync_diff_modal.as_mut()
                    && (modal.loading || modal.applying)
                {
                    modal.loading = false;
                    modal.applying = false;
                    modal.error = Some(message.clone());
                }
                let toast = self.show_toast(message.clone(), StatusTone::Err);
                events.push(StoreEvent::ErrorOccurred(message));
                events.push(StoreEvent::ToastShown(toast));
            }
        }
        events
    }

    // ---------------------------------------------------------------- 内部辅助方法

    pub(super) fn apply_hub_outcome(
        &mut self,
        tag: &str,
        done: bool,
        result: Result<crate::hub::Response, String>,
        events: &mut Vec<StoreEvent>,
    ) {
        match result {
            Ok(crate::hub::Response::McpPage(page)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.mcp_search_results = page.items;
                if done {
                    draft.loading = false;
                }
                draft.error = None;
            }
            Ok(crate::hub::Response::McpPreview(preview)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.mcp_preview = Some(preview);
                draft.loading = false;
                draft.error = None;
            }
            Ok(crate::hub::Response::McpServerSaved(info)) => {
                if let Some(existing) = self.mcp_servers.iter_mut().find(|s| s.id == info.id) {
                    *existing = info.clone();
                } else {
                    self.mcp_servers.push(info.clone());
                }
                self.intake_drawer = None;
                self.newly_added_highlight_id = Some(info.id);
            }
            Ok(crate::hub::Response::ProviderAuthorized(val)) => {
                let flow = self.oauth_flow.get_or_insert_with(OAuthFlowState::default);
                flow.stage = OAuthFlowStage::AwaitingUser;
                flow.verification_uri = val
                    .get("verification_uri")
                    .or_else(|| val.get("url"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToString::to_string);
                flow.user_code = val
                    .get("user_code")
                    .or_else(|| val.get("code"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToString::to_string);
                flow.state_token = val
                    .get("auth_id")
                    .or_else(|| val.get("auth-id"))
                    .or_else(|| val.get("state"))
                    .or_else(|| val.get("device_code"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToString::to_string);
                flow.expires_in_secs = val.get("expires_in").and_then(serde_json::Value::as_u64);
                flow.error = None;
            }
            Ok(crate::hub::Response::SkillsPage(page)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.skill_search_results = page.map(|p| p.data).unwrap_or_default();
                if done {
                    draft.loading = false;
                }
                draft.error = None;
            }
            Ok(crate::hub::Response::SkillsCandidates(repo)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.skill_candidates = Some(repo);
                draft.loading = false;
                draft.error = None;
            }
            Ok(crate::hub::Response::SkillsReview(review)) => {
                let draft = self
                    .intake_drawer
                    .get_or_insert_with(IntakeDraftState::default);
                draft.skill_review = Some(review);
                draft.loading = false;
                draft.error = None;
            }
            Ok(crate::hub::Response::Added(message)) => {
                if tag.starts_with("oauth")
                    && let Some(flow) = self.oauth_flow.as_mut()
                {
                    flow.stage = OAuthFlowStage::Succeeded;
                    flow.error = None;
                }
                if tag.starts_with("provider_std") {
                    let saved_id = self
                        .custom_provider_drawer
                        .as_ref()
                        .map(|d| d.id.trim().to_string())
                        .filter(|s| !s.is_empty());
                    self.custom_provider_drawer = None;
                    if saved_id.is_some() {
                        self.newly_added_highlight_id = saved_id;
                    }
                }
                if tag.starts_with("mcp") || tag.starts_with("skill") || tag.starts_with("intake") {
                    let highlight_id = self
                        .intake_drawer
                        .as_ref()
                        .and_then(|d| {
                            d.skill_review
                                .as_ref()
                                .map(|r| r.name().to_owned())
                                .or_else(|| d.mcp_preview.as_ref().map(|p| p.listing.name.clone()))
                        })
                        .or_else(|| {
                            message
                                .strip_suffix(" 已加入本机技能库")
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                        });
                    self.intake_drawer = None;
                    if highlight_id.is_some() {
                        self.newly_added_highlight_id = highlight_id;
                    }
                }
            }
            Err(err) => {
                if tag.starts_with("oauth")
                    && let Some(flow) = self.oauth_flow.as_mut()
                {
                    flow.stage = OAuthFlowStage::Failed;
                    flow.error = Some(err.clone());
                } else if tag.starts_with("provider_std")
                    && let Some(draft) = self.custom_provider_drawer.as_mut()
                {
                    draft.saving = false;
                    draft.error = Some(err.clone());
                } else if (tag.starts_with("mcp")
                    || tag.starts_with("skill")
                    || tag.starts_with("intake"))
                    && let Some(draft) = self.intake_drawer.as_mut()
                {
                    draft.loading = false;
                    draft.error = Some(err.clone());
                }
                self.last_error = Some(err.clone());
                let toast = self.show_toast(err.clone(), StatusTone::Err);
                events.push(StoreEvent::ErrorOccurred(err));
                events.push(StoreEvent::ToastShown(toast));
            }
        }
    }

    pub(super) fn ingest_live_agents(&mut self, rows: Vec<LiveAgentRow>) {
        let existing_meta: BTreeMap<String, (Option<String>, bool)> = self
            .agents
            .iter()
            .map(|a| (a.plugin_id.clone(), (a.config_path.clone(), a.pending_sync)))
            .collect();

        self.agents = rows
            .into_iter()
            .map(|row| {
                let agent_id = normalize_agent_id(&row.plugin_id);
                let (config_path, pending_sync) = existing_meta
                    .get(&row.plugin_id)
                    .cloned()
                    .unwrap_or((None, false));
                DemoAgent {
                    agent_id,
                    plugin_id: row.plugin_id,
                    name: row.name,
                    version: row.version,
                    active: row.active,
                    last_snapshot: row.last_snapshot,
                    rules_support: row.rules_support,
                    private_state: row.private_state,
                    policy: row.policy,
                    config_path,
                    pending_sync,
                }
            })
            .collect();

        self.default_agent_order = self.agents.iter().map(|a| a.agent_id.clone()).collect();
        self.apply_prefs_agent_order();

        // 若当前选中项已失效或未选中，自动落到首个已接管 Agent（或首个 Agent）
        let valid_selection = self
            .selected_agent_id
            .as_deref()
            .is_some_and(|id| self.agents.iter().any(|a| a.agent_id == id));
        if !valid_selection {
            self.selected_agent_id = self
                .agents
                .iter()
                .find(|a| a.is_managed())
                .or_else(|| self.agents.first())
                .map(|a| a.agent_id.clone());
        }

        self.seed_missing_synced_baselines();
        self.recompute_pending_assignments();
    }

    pub(super) fn ingest_live_trace_rows(&mut self, rows: Vec<TraceRow>) -> Vec<RouteRequest> {
        let raw_traces: Vec<RequestTrace> = rows.iter().map(trace_row_to_request_trace).collect();
        let mut new_routes = Vec::new();
        for trace in &raw_traces {
            if self.seen_trace_ids.insert(trace.request_id.clone()) {
                let seq = self.next_route_seq;
                self.next_route_seq += 1;
                if let Some(req) = self.trace_to_route_request(seq, trace) {
                    new_routes.push(req);
                }
            }
        }
        self.trace_rows = rows;
        self.raw_traces = raw_traces;
        new_routes
    }

    pub(super) fn upsert_matrix_row(&mut self, row: MatrixRow) {
        if let Some(existing) = self
            .matrix_rows
            .iter_mut()
            .find(|r| r.capability == row.capability && r.assignment.id == row.assignment.id)
        {
            *existing = row;
        } else {
            self.matrix_rows.push(row);
        }
    }

    pub(super) fn seed_missing_synced_baselines(&mut self) {
        for agent in &self.agents {
            let norm = normalize_agent_id(&agent.agent_id);
            self.synced_policies
                .entry(norm.clone())
                .or_insert_with(|| agent.policy.clone());
            self.synced_rules_by_agent
                .entry(norm.clone())
                .or_insert_with(|| self.global_rules.content.clone());
            for row in &self.matrix_rows {
                if !self
                    .eligibility
                    .check(&norm, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let key = (norm.clone(), row.capability, row.assignment.id.clone());
                self.synced_assignments
                    .entry(key)
                    .or_insert_with(|| row.assignment.visible_to(Some(&norm)));
            }
        }
    }

    pub(super) fn mark_agent_synced_baseline(
        &mut self,
        norm_agent: &str,
        snapshot: Option<String>,
    ) {
        for row in &self.matrix_rows {
            if !self
                .eligibility
                .check(norm_agent, row.capability, &row.assignment.id)
                .is_eligible()
            {
                continue;
            }
            let desired = row.assignment.visible_to(Some(norm_agent));
            self.synced_assignments.insert(
                (
                    norm_agent.to_string(),
                    row.capability,
                    row.assignment.id.clone(),
                ),
                desired,
            );
        }
        if let Some(agent) = self.agents.iter_mut().find(|a| a.agent_id == norm_agent) {
            if let Some(snap) = snapshot {
                agent.last_snapshot = Some(snap);
            }
            agent.pending_sync = false;
            self.synced_policies
                .insert(norm_agent.to_string(), agent.policy.clone());
        }
        self.synced_rules_by_agent
            .insert(norm_agent.to_string(), self.global_rules.content.clone());
    }

    pub(super) fn recompute_pending_assignments(&mut self) {
        let mut pending = Vec::new();
        for agent in &self.agents {
            if !agent.is_managed() {
                continue;
            }
            let norm = normalize_agent_id(&agent.agent_id);
            for row in &self.matrix_rows {
                if !self
                    .eligibility
                    .check(&norm, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let desired = row.assignment.visible_to(Some(&norm));
                let key = (norm.clone(), row.capability, row.assignment.id.clone());
                let synced = self
                    .synced_assignments
                    .get(&key)
                    .copied()
                    .unwrap_or(desired);
                if desired != synced {
                    pending.push(PendingAssignmentChange {
                        agent_id: norm.clone(),
                        capability: row.capability,
                        tool_id: row.assignment.id.clone(),
                        kind: if desired {
                            PendingChangeKind::Write
                        } else {
                            PendingChangeKind::Remove
                        },
                    });
                }
            }
        }
        self.pending_assignments = pending;

        for agent in &mut self.agents {
            if !agent.is_managed() {
                agent.pending_sync = false;
                continue;
            }
            let has_assignment_diff = self
                .pending_assignments
                .iter()
                .any(|p| p.agent_id == agent.agent_id);
            if has_assignment_diff {
                agent.pending_sync = true;
            }
        }
    }

    fn pools_for_agent(&self, agent: &DemoAgent) -> Vec<String> {
        if !agent.is_managed() {
            return Vec::new();
        }
        let mut pools = Vec::new();
        if let Some(model) = agent
            .policy
            .default_model
            .as_deref()
            .or(self.router_config.default_route.as_deref())
        {
            for pool in self.pools_for_model(model) {
                push_unique(&mut pools, &pool);
            }
        }
        // 补充来自近期真实追踪的路由池，确保实时路由切换立刻反映在天体仪上
        for trace in &self.raw_traces {
            if trace
                .agent
                .as_deref()
                .is_some_and(|a| normalize_agent_id(a) == agent.agent_id)
            {
                for hop in &trace.hops {
                    if hop.target == "provider"
                        && let Some(prov) = hop.provider.as_deref()
                        && self.keypools.iter().any(|kp| kp.pool == prov)
                    {
                        push_unique(&mut pools, prov);
                    }
                }
            }
        }
        pools
    }

    fn enabled_tool_ids_for_agent(&self, agent: &DemoAgent) -> Vec<String> {
        if !agent.is_managed() {
            return Vec::new();
        }
        let mcp_on = self.is_mcp_enabled() && agent.policy.sync_mcp;
        let skills_on = self.is_skills_enabled() && agent.policy.sync_skills;

        self.matrix_rows
            .iter()
            .filter(|row| {
                let cap_on = match row.capability {
                    Capability::Mcp => mcp_on,
                    Capability::Skills => skills_on,
                };
                cap_on
                    && self
                        .eligibility
                        .check(&agent.agent_id, row.capability, &row.assignment.id)
                        .is_eligible()
                    && row.assignment.visible_to(Some(&agent.agent_id))
            })
            .map(|row| row.assignment.id.clone())
            .collect()
    }

    fn trace_to_route_request(&self, id: u64, trace: &RequestTrace) -> Option<RouteRequest> {
        let agent_id = normalize_agent_id(trace.agent.as_deref()?);
        if agent_id.is_empty() {
            return None;
        }
        let mut pool_id: Option<String> = None;
        let mut tool_id: Option<String> = None;
        let mut status = NodeStatus::Neutral;

        for hop in &trace.hops {
            if hop.status == Some(429) {
                status = NodeStatus::Warn;
            } else if hop.status.is_some_and(|s| s >= 500 || s == 401 || s == 403)
                && status != NodeStatus::Warn
            {
                status = NodeStatus::Err;
            }
            if hop.target == "provider"
                && let Some(prov) = hop.provider.as_deref()
                && !prov.is_empty()
            {
                pool_id = Some(prov.to_string());
            } else if hop.target == "mcp"
                && let Some(raw_tool) = hop.model.as_deref()
            {
                let base_tool = raw_tool.split('/').next().unwrap_or(raw_tool);
                if !base_tool.is_empty() {
                    tool_id = Some(base_tool.to_string());
                }
            }
        }

        if trace.kind == "mcp" && tool_id.is_none() {
            tool_id = trace.model.clone();
        }
        let resolved_pool = pool_id.or_else(|| {
            self.find_agent(&agent_id)
                .and_then(|a| self.pools_for_agent(a).into_iter().next())
        })?;

        Some(RouteRequest {
            id,
            agent_id,
            pool_id: resolved_pool,
            tool_id,
            status,
        })
    }

    pub(super) fn build_demo_preview(&self, agent: &DemoAgent, is_unsync: bool) -> Preview {
        let pending_for_agent: Vec<&PendingAssignmentChange> = self
            .pending_assignments
            .iter()
            .filter(|p| p.agent_id == agent.agent_id)
            .collect();

        // 若为同步预览、有预置夹具且没有新增超出夹具的分配差异，优先复用高保真夹具并附动态变更
        if !is_unsync
            && pending_for_agent.is_empty()
            && let Some(preset) = self.demo_previews.get(&agent.plugin_id)
        {
            return preset.clone();
        }

        let config_path = agent
            .config_path
            .clone()
            .unwrap_or_else(|| format!("~/.config/{}/settings.json", agent.agent_id));
        let real_path = PathBuf::from(config_path.replace('~', "/Users/demo"));

        let mut changes = Vec::new();

        if is_unsync {
            let before = format!(
                "{{\n  \"mode\": \"{}\",\n  \"mcpServers\": {{\n    \"zenpie\": {{\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }}\n  }}\n}}\n",
                agent.policy.mode.as_plan_str()
            );
            let after = "{\n  \"mcpServers\": {}\n}\n".to_string();
            changes.push(FileChange {
                path: config_path,
                real: real_path,
                before: Some(before),
                after: Some(after),
            });
        } else {
            let mut before_tools = Vec::new();
            let mut after_tools = Vec::new();
            for row in &self.matrix_rows {
                if !self
                    .eligibility
                    .check(&agent.agent_id, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let key = (
                    agent.agent_id.clone(),
                    row.capability,
                    row.assignment.id.clone(),
                );
                let desired = row.assignment.visible_to(Some(&agent.agent_id));
                let synced = self
                    .synced_assignments
                    .get(&key)
                    .copied()
                    .unwrap_or(desired);
                if synced {
                    before_tools.push(row.assignment.id.clone());
                }
                if desired {
                    after_tools.push(row.assignment.id.clone());
                }
            }

            let model_name = agent
                .policy
                .default_model
                .as_deref()
                .unwrap_or("claude-sonnet-4-6");
            let before_json = format!(
                "{{\n  \"mode\": \"{}\",\n  \"defaultModel\": \"{model_name}\",\n  \"zenpieTools\": {:?}\n}}\n",
                agent.policy.mode.as_plan_str(),
                before_tools
            );
            let after_json = format!(
                "{{\n  \"mode\": \"{}\",\n  \"defaultModel\": \"{model_name}\",\n  \"zenpieTools\": {:?}\n}}\n",
                agent.policy.mode.as_plan_str(),
                after_tools
            );
            changes.push(FileChange {
                path: config_path,
                real: real_path,
                before: Some(before_json),
                after: Some(after_json),
            });

            // 针对待写入或待移除的 Skills 补充独立文件 Diff
            let skills_root = agent
                .private_state
                .skills_dir
                .clone()
                .unwrap_or_else(|| format!("~/.{}/skills", agent.agent_id));
            for change in &pending_for_agent {
                if change.capability != Capability::Skills {
                    continue;
                }
                let skill_path = format!("{skills_root}/{}/SKILL.md", change.tool_id);
                let skill_real = PathBuf::from(skill_path.replace('~', "/Users/demo"));
                match change.kind {
                    PendingChangeKind::Write => changes.push(FileChange {
                        path: skill_path,
                        real: skill_real,
                        before: None,
                        after: Some(format!(
                            "---\nname: {}\n---\n\nManaged by ZenPie.\n",
                            change.tool_id
                        )),
                    }),
                    PendingChangeKind::Remove => changes.push(FileChange {
                        path: skill_path,
                        real: skill_real,
                        before: Some(format!(
                            "---\nname: {}\n---\n\nManaged by ZenPie.\n",
                            change.tool_id
                        )),
                        after: None,
                    }),
                }
            }
        }

        Preview {
            agent: agent.plugin_id.clone(),
            digest: format!(
                "demo-preview-{}-{}-{}",
                agent.agent_id,
                if is_unsync { "unsync" } else { "sync" },
                self.demo_snapshot_seq
            ),
            changes,
        }
    }
}

// ============================================================================
// DesktopStore：GPUI Entity 封装与双源命令桥接
// ============================================================================

/// ZenPie 桌面端 GPUI 响应式状态仓库（`Entity<DesktopStore>`）。
///
/// 视图层通过 `store.read(cx).model()` 读取只读领域快照，
/// 通过 `store.update(cx, |s, cx| s.<action>(..., cx))` 触发领域操作，
/// 并在 `cx.observe(&store, ...)` 或 `cx.subscribe(&store, ...)` 中响应状态与事件更新。
pub struct DesktopStore {
    pub(super) model: DesktopModel,
    pub(super) command_tx: Option<UnboundedSender<Command>>,
    pub(super) _drain_task: Option<Task<()>>,
}

impl std::fmt::Debug for DesktopStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopStore")
            .field("mode", &self.model.mode())
            .field("active_tab", &self.model.active_tab)
            .field("selected_agent_id", &self.model.selected_agent_id)
            .field("has_command_channel", &self.command_tx.is_some())
            .finish()
    }
}

impl EventEmitter<StoreEvent> for DesktopStore {}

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

    pub(super) fn send_command(&self, cmd: Command) {
        if let Some(tx) = &self.command_tx {
            let _ = tx.send(cmd);
        }
    }

    pub(super) fn send_hub_request(&self, tag: impl Into<String>, request: crate::hub::Request) {
        self.send_command(Command::HubRequest {
            tag: tag.into(),
            request: Box::new(request),
        });
    }

    pub(super) fn emit_toast(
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

    // ---------------------------------------------------------------- 密钥池、模型与策略操作

    /// 切换密钥池路由策略（如 `"failover"` / `"round_robin"`）。
    pub fn set_pool_strategy(
        &mut self,
        plugin: &str,
        pool: &str,
        strategy: &str,
        cx: &mut Context<Self>,
    ) {
        if self.model.set_pool_strategy(plugin, pool, strategy) {
            if !self.model.is_demo() {
                self.send_command(Command::SetPoolStrategy {
                    plugin: plugin.to_string(),
                    pool: pool.to_string(),
                    strategy: strategy.to_string(),
                });
            }
            cx.notify();
        }
    }

    /// 演示模式按需切换 Anthropic 主密钥 429 限流模拟（不污染默认启动态）。
    pub fn toggle_demo_429_simulation(&mut self, cx: &mut Context<Self>) {
        if self.model.toggle_demo_429_simulation() {
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
    }

    /// 按需刷新所有支持配额查询的供应商余额与滚动窗口。
    pub fn refresh_provider_quotas(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model.refresh_quotas_demo();
        } else {
            self.model.provider_quotas_loading = true;
            self.send_command(Command::RefreshProviderQuotas);
        }
        cx.notify();
    }

    /// 手动刷新供应商模型目录。
    pub fn refresh_provider_models(
        &mut self,
        plugin_id: Option<String>,
        provider_id: Option<String>,
        sync_routes: bool,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            self.model.refresh_models_demo();
        } else {
            self.model.provider_models_refreshing = true;
            self.send_command(Command::RefreshProviderModels {
                plugin_id,
                provider_id,
                sync_routes,
            });
        }
        cx.notify();
    }

    /// 启停指定供应商下的单个模型。
    pub fn set_provider_model_enabled(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        model_id: &str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(req) =
            self.model
                .set_provider_model_enabled(plugin_id, provider_id, model_id, enabled)
        {
            if !self.model.is_demo() {
                self.send_command(Command::UpdateProviderModelsSelection(req));
            }
            cx.notify();
        }
    }

    /// 保存全局及按 Agent 模型策略。
    pub fn save_model_policy(&mut self, policy: ModelPolicyDto, cx: &mut Context<Self>) {
        self.model.save_model_policy(policy.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveModelPolicy(policy));
        }
        cx.notify();
    }

    /// 保存协议转换配置。
    pub fn save_protocol(&mut self, config: ProtocolConfig, cx: &mut Context<Self>) {
        self.model.save_protocol(config.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveProtocol(config));
        }
        cx.notify();
    }

    /// 保存内置路由器配置。
    pub fn save_router_config(&mut self, config: RouterConfigDto, cx: &mut Context<Self>) {
        self.model.save_router_config(config.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveRouterConfig(config));
        }
        cx.notify();
    }

    /// 保存中间件管线配置。
    pub fn save_pipeline(&mut self, config: PipelineConfig, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SavePipeline(config));
        }
        self.model
            .show_toast("已保存中间件管线配置", StatusTone::Neutral);
        cx.notify();
    }

    // ---------------------------------------------------------------- MCP / Skills Hub 操作

    /// 启停内置 MCP Hub。
    pub fn set_mcp_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.model.set_mcp_enabled(enabled);
        if !self.model.is_demo() {
            self.send_command(Command::SetMcpEnabled(enabled));
        }
        cx.notify();
    }

    /// 启停内置 Skills Hub。
    pub fn set_skills_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.model.set_skills_enabled(enabled);
        if !self.model.is_demo() {
            self.send_command(Command::SetSkillsEnabled(enabled));
        }
        cx.notify();
    }

    /// 测试远程 MCP 服务连通性。
    pub fn test_mcp_server(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model.test_mcp_server_demo(id);
        } else {
            self.send_command(Command::TestMcpServer { id: id.to_string() });
        }
        cx.notify();
    }

    /// 保存内置联网搜索源配置。
    pub fn save_search_config(&mut self, search: SearchConfigDto, cx: &mut Context<Self>) {
        self.model.save_search_config(search.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveMcpSearch(search));
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- 二次确认不可逆危险动作

    /// 处理不可逆危险按钮点击：首次武装二次确认，再次点击同一动作立即执行。
    pub fn trigger_danger_action(
        &mut self,
        action: DangerAction,
        cx: &mut Context<Self>,
    ) -> DangerClickOutcome {
        let outcome = self.model.trigger_danger_action(action);
        if let DangerClickOutcome::Confirmed(ref confirmed) = outcome {
            self.execute_confirmed_danger(confirmed);
        }
        cx.notify();
        outcome
    }

    fn execute_confirmed_danger(&mut self, action: &DangerAction) {
        match action {
            DangerAction::RemovePoolKey {
                plugin,
                pool,
                key_id,
            } => {
                self.model.remove_pool_key(plugin, pool, *key_id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemovePoolKey {
                        plugin: plugin.clone(),
                        pool: pool.clone(),
                        key_id: *key_id,
                    });
                }
            }
            DangerAction::DeleteMcpServer { id } => {
                self.model.delete_mcp_server(id);
                if !self.model.is_demo() {
                    self.send_command(Command::DeleteMcpServer { id: id.clone() });
                }
            }
            DangerAction::RemovePlugin { id, host } => {
                self.model
                    .local_plugins
                    .installed
                    .retain(|p| !(p.id == *id && p.host == *host));
                if !self.model.is_demo() {
                    self.send_command(Command::RemovePlugin {
                        id: id.clone(),
                        host: *host,
                    });
                }
                self.model
                    .show_toast(format!("已卸载插件 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemovePeer { id } => {
                self.model.peers.retain(|p| p.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemovePeer { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已移除节点 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemoveApiKey { id } => {
                self.model.api_keys.retain(|k| k.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemoveApiKey { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已吊销密钥 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemoveAdminKey { id } => {
                self.model.admin_keys.retain(|k| k.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemoveAdminKey { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已吊销管理密钥 {id}"), StatusTone::Neutral);
            }
            DangerAction::RemoveZoneProfile { id } => {
                self.model.zone_profiles.retain(|z| z.id != *id);
                if !self.model.is_demo() {
                    self.send_command(Command::RemoveZoneProfile { id: id.clone() });
                }
                self.model
                    .show_toast(format!("已移除安全域策略 {id}"), StatusTone::Neutral);
            }
            DangerAction::ShutdownDaemon => {
                if !self.model.is_demo() {
                    self.send_command(Command::ShutdownDaemon);
                }
                self.model
                    .show_toast("已发送网关停止指令", StatusTone::Warn);
            }
        }
    }

    // ---------------------------------------------------------------- 系统抽屉操作（Plugins / Network / Logs / Sync / Federation / Updates / Prefs）

    /// 同步插件目录索引。
    pub fn sync_plugins(&mut self, force: bool, mark_seen: bool, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model
                .show_toast("演示模式下无需同步远端插件索引", StatusTone::Neutral);
        } else {
            self.model.catalog_syncing = true;
            self.send_command(Command::SyncPlugins { force, mark_seen });
        }
        cx.notify();
    }

    /// 启停指定插件。
    pub fn set_plugin_enabled(
        &mut self,
        id: String,
        host: PluginHost,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self
            .model
            .local_plugins
            .installed
            .iter_mut()
            .find(|p| p.id == id && p.host == host)
        {
            p.enabled = enabled;
        }
        if !self.model.is_demo() {
            self.send_command(Command::SetPluginEnabled { id, host, enabled });
        }
        cx.notify();
    }

    /// 切换独占槽位当前激活插件。
    pub fn switch_exclusive_plugin(
        &mut self,
        id: String,
        slot: String,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::SwitchExclusive { id, slot, host });
        }
        cx.notify();
    }

    /// 锁定或解除插件版本固定。
    pub fn set_plugin_pinned(
        &mut self,
        id: String,
        host: PluginHost,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::SetPluginPinned { id, host, pinned });
        }
        cx.notify();
    }

    /// 重载插件实例。
    pub fn reload_plugin(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::ReloadPlugin { id, host });
        }
        cx.notify();
    }

    /// 预览安装或更新插件。
    pub fn preview_plugin_update(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::PreviewUpdate { id, host });
        }
        cx.notify();
    }

    /// 预览安装索引目录插件。
    pub fn preview_plugin_install(
        &mut self,
        id: String,
        source: Option<String>,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::PreviewInstall { id, source, host });
        }
        cx.notify();
    }

    /// 确认应用已展示的插件权限审批模型。
    pub fn confirm_plugin_approval(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.model.pending_approval.take() {
            let confirmed_sha256 = dialog.new_combined_sha256.clone();
            if !self.model.is_demo() {
                self.send_command(Command::ConfirmApply {
                    dialog,
                    confirmed_sha256,
                });
            }
            cx.notify();
        }
    }

    /// 回退插件至上一版本快照。
    pub fn rollback_plugin(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::Rollback { id, host });
        }
        cx.notify();
    }

    /// 加载第三方声明式插件 UI。
    pub fn load_plugin_ui(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::LoadPluginUi(plugin_id));
        }
        cx.notify();
    }

    /// 调用第三方插件声明式动作。
    pub fn invoke_plugin_action(
        &mut self,
        plugin_id: String,
        action_id: String,
        payload: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::InvokePluginAction {
                plugin_id,
                action_id,
                payload,
            });
        }
        cx.notify();
    }

    /// 保存网络与代理配置。
    pub fn save_network_config(&mut self, config: NetworkConfigDto, cx: &mut Context<Self>) {
        self.model.network_config = config.clone();
        if !self.model.is_demo() {
            self.send_command(Command::SaveNetworkConfig(config));
        }
        self.model
            .show_toast("已保存网络代理配置", StatusTone::Neutral);
        cx.notify();
    }

    /// 探测网络代理连通性。
    pub fn test_network_proxy(
        &mut self,
        config: Option<NetworkConfigDto>,
        test_url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            let result = NetworkTestResultDto {
                test_url: test_url.unwrap_or_else(|| "https://api.github.com".into()),
                status: 200,
                latency_ms: 128,
                mode: self.model.network_config.mode.clone(),
                source: "direct".into(),
                effective_proxy: self.model.network_config.effective_proxy.clone(),
            };
            self.model.network_test_result = Some(Ok(result));
            self.model.mark_event_lit("network:proxy");
            self.model
                .show_toast("代理连接正常（HTTP 200，128ms）", StatusTone::Live);
        } else {
            self.model.network_testing = true;
            self.send_command(Command::TestNetworkProxy { config, test_url });
        }
        cx.notify();
    }

    /// 读取持久化日志文件尾部。
    pub fn load_log_tail(&mut self, file: String, lines: usize, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.model.log_tail_loading = true;
            self.send_command(Command::LoadLogTail { file, lines });
        }
        cx.notify();
    }

    /// 在系统文件管理器中打开日志目录。
    pub fn open_logs_dir(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::OpenLogsDir);
        }
        cx.notify();
    }

    /// 拉取远端 Git 同步仓库最新状态。
    pub fn sync_fetch(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncFetch);
        }
        cx.notify();
    }

    /// 执行 Git 同步拉取。
    pub fn sync_pull(&mut self, apply: bool, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncPull { apply });
        }
        cx.notify();
    }

    /// 执行 Git 同步推送。
    pub fn sync_push(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncPush { message });
        }
        cx.notify();
    }

    /// 裁决跨设备同步冲突。
    pub fn sync_resolve(
        &mut self,
        path: String,
        choice: SyncResolutionChoice,
        cx: &mut Context<Self>,
    ) {
        if !self.model.is_demo() {
            self.send_command(Command::SyncResolve { path, choice });
        }
        cx.notify();
    }

    /// 更新跨设备同步配置。
    pub fn sync_update_config(&mut self, cfg: SyncConfigDto, cx: &mut Context<Self>) {
        self.model.sync_status.config = cfg.clone();
        if !self.model.is_demo() {
            self.send_command(Command::SyncUpdateConfig(cfg));
        }
        cx.notify();
    }

    /// 探测指定远程节点连通性。
    pub fn probe_peer(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::ProbePeer { id });
        }
        cx.notify();
    }

    /// 新增远程节点。
    pub fn add_peer(&mut self, req: AddPeerRequest, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::AddPeer(req));
        }
        cx.notify();
    }

    /// 更新远程节点配置。
    pub fn update_peer(&mut self, id: String, req: UpdatePeerRequest, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::UpdatePeer { id, req });
        }
        cx.notify();
    }

    /// 创建推理 API Key。
    pub fn create_api_key(&mut self, req: NewKeyRequest, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::CreateApiKey(req));
        }
        cx.notify();
    }

    /// 创建管理面 Admin Key。
    pub fn create_admin_key(&mut self, label: String, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::CreateAdminKey { label });
        }
        cx.notify();
    }

    /// 新增安全域策略。
    pub fn add_zone_profile(&mut self, profile: ZoneProfile, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::AddZoneProfile(profile));
        }
        cx.notify();
    }

    /// 更新安全域策略。
    pub fn update_zone_profile(&mut self, profile: ZoneProfile, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::UpdateZoneProfile(profile));
        }
        cx.notify();
    }

    /// 设置开机自启。
    pub fn set_autostart(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.model.autostart = enabled;
        if !self.model.is_demo() {
            self.send_command(Command::SetAutostart(enabled));
        }
        cx.notify();
    }

    /// 更新 OTA 偏好。
    pub fn set_update_prefs(&mut self, prefs: UpdatePreferences, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::SetUpdatePrefs(prefs));
        }
        cx.notify();
    }

    /// 手动检查客户端新版本。
    pub fn ota_check(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model
                .show_toast("当前已是最新演示版本", StatusTone::Neutral);
        } else {
            self.send_command(Command::OtaCheck);
        }
        cx.notify();
    }

    /// 下载已发现的 OTA 发布包。
    pub fn ota_download(&mut self, offer: ReleaseOffer, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::OtaDownload(offer));
        }
        cx.notify();
    }

    /// 重启并应用已下载的 OTA 更新。
    pub fn ota_restart_and_apply(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::OtaRestartAndApply);
        }
        cx.notify();
    }

    /// 持久化保存桌面端偏好配置（主题、窗口几何等）。
    pub fn save_prefs(&mut self, prefs: DesktopPrefs, cx: &mut Context<Self>) {
        self.model.save_prefs(prefs.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveDesktopPrefs(prefs));
        }
        cx.notify();
    }

    /// 清理可重建缓存目录。
    pub fn clear_cache(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::ClearCache);
        }
        self.model.show_toast("已清理本地缓存", StatusTone::Neutral);
        cx.notify();
    }

    /// 重启本机网关进程。
    pub fn restart_daemon(&mut self, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::RestartDaemon);
        }
        self.model
            .show_toast("正在重启本机网关", StatusTone::Neutral);
        cx.notify();
    }

    /// 关闭窗口至系统托盘时优雅结束主窗口会话工作线程（不关闭本机网关）。
    pub fn close_for_tray(&mut self) {
        if !self.model.is_demo() {
            self.send_command(Command::CloseForTray);
        }
    }
}

// ============================================================================
// 私有辅助函数
// ============================================================================

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn push_unique(list: &mut Vec<String>, item: &str) {
    if !item.is_empty() && !list.iter().any(|x| x == item) {
        list.push(item.to_string());
    }
}

fn key_health_status(key: &zenpie_api::PoolKeyStatus) -> NodeStatus {
    let health = key.health.trim().to_ascii_lowercase();
    if matches!(
        health.as_str(),
        "error" | "invalid" | "auth_error" | "unauthorized" | "revoked"
    ) {
        return NodeStatus::Err;
    }
    if matches!(health.as_str(), "rate_limited" | "cooldown" | "degraded")
        || key.cooldown_secs.is_some_and(|s| s > 0)
    {
        return NodeStatus::Warn;
    }
    NodeStatus::Neutral
}

/// 生成 1–2 字符 Agent 缩写（与 `AgentStrip` 对齐）。
pub fn agent_short_label(agent_id: &str, name: &str) -> String {
    match normalize_agent_id(agent_id).as_str() {
        "opencode" => "OC".to_string(),
        "claude" => "CC".to_string(),
        "codex" => "CX".to_string(),
        "pi" => "PI".to_string(),
        "zed" => "ZD".to_string(),
        "dsh" => "DS".to_string(),
        _ => {
            let chars: Vec<char> = name
                .chars()
                .filter(|c| c.is_alphanumeric())
                .take(2)
                .collect();
            if chars.is_empty() {
                "AG".to_string()
            } else {
                chars.into_iter().collect::<String>().to_uppercase()
            }
        }
    }
}

pub(crate) fn apply_agent_visibility(
    assignment: &mut zenpie_decl::Assignment,
    norm_agent: &str,
    assign: bool,
    eligible_managed: &[String],
) {
    if assign {
        if !assignment.enabled {
            assignment.enabled = true;
            assignment.targets = Targets::Specific {
                agents: vec![norm_agent.to_string()],
            };
            return;
        }
        match &mut assignment.targets {
            Targets::Global => {}
            Targets::Specific { agents } => {
                if !agents.iter().any(|a| normalize_agent_id(a) == norm_agent) {
                    agents.push(norm_agent.to_string());
                }
            }
            _ => {
                assignment.targets = Targets::Specific {
                    agents: vec![norm_agent.to_string()],
                };
            }
        }
    } else {
        if !assignment.enabled {
            return;
        }
        match &mut assignment.targets {
            Targets::Global => {
                let remaining: Vec<String> = eligible_managed
                    .iter()
                    .filter(|a| a.as_str() != norm_agent)
                    .cloned()
                    .collect();
                assignment.enabled = !remaining.is_empty();
                assignment.targets = Targets::Specific { agents: remaining };
            }
            Targets::Specific { agents } => {
                agents.retain(|a| normalize_agent_id(a) != norm_agent);
                if agents.is_empty() {
                    assignment.enabled = false;
                }
            }
            _ => {
                let remaining: Vec<String> = eligible_managed
                    .iter()
                    .filter(|a| a.as_str() != norm_agent)
                    .cloned()
                    .collect();
                assignment.enabled = !remaining.is_empty();
                assignment.targets = Targets::Specific { agents: remaining };
            }
        }
    }
}

pub(crate) fn sync_mcp_config_assignment(
    mcp_config: &mut McpConfigDto,
    assignment: &zenpie_decl::Assignment,
) {
    if let Some(existing) = mcp_config
        .assignments
        .iter_mut()
        .find(|a| a.id == assignment.id)
    {
        *existing = assignment.clone();
    } else {
        mcp_config.assignments.push(assignment.clone());
    }
}

fn trace_row_to_request_trace(row: &TraceRow) -> RequestTrace {
    let hops = if row.hops.is_empty() && !row.provider.is_empty() {
        vec![TraceHop {
            target: if row.kind == "mcp" {
                "mcp".into()
            } else {
                "provider".into()
            },
            provider: Some(row.provider.clone()),
            model: Some(row.target.clone()),
            status: Some(row.status),
            latency_ms: row.total_ms,
            outcome: if row.status < 400 {
                "ok".into()
            } else {
                "failed".into()
            },
            ..TraceHop::default()
        }]
    } else {
        row.hops.clone()
    };

    RequestTrace {
        request_id: row.request_id.clone(),
        started_at_ms: row.started_at_ms,
        kind: row.kind.clone(),
        agent: if row.agent.is_empty() || row.agent.starts_with('（') {
            None
        } else {
            Some(row.agent.clone())
        },
        key_id: row.key_id.clone(),
        model: Some(row.target.clone()),
        protocol: row.protocol.clone(),
        status: row.status,
        total_ms: row.total_ms,
        ttft_ms: row.ttft_ms,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        actual_model: row.actual_model.clone(),
        served_model: row.served_model.clone(),
        reasoning_effort: row.reasoning_effort.clone(),
        reasoning_tokens: row.reasoning_tokens,
        reasoning_observed: row.reasoning_observed,
        cache_read_tokens: row.cache_read_tokens,
        cache_write_tokens: row.cache_write_tokens,
        stop_reason: row.stop_reason.clone(),
        error_summary: row.error_summary.clone(),
        hops,
        cross_zone_fallback: row.cross_zone_fallback,
        ..RequestTrace::default()
    }
}

// ============================================================================
// 单元测试与 GPUI 集成测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::AppContext as _;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::orrery::math::project_active_scene;

    #[test]
    fn demo_normal_and_worst_case_boot_cleanly_with_valid_defaults() {
        let mut normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        assert_eq!(normal.mode(), StoreMode::Demo(DemoMode::Normal));
        assert!(normal.is_demo());
        assert_eq!(normal.managed_agent_count(), (5, 6));
        assert_eq!(normal.selected_agent_id.as_deref(), Some("opencode"));
        assert_eq!(normal.pending_write_count(), 0);
        assert!(normal.current_tps() > 0.0);
        assert!(!normal.is_demo_429_simulated());

        // 平静健康默认基线：顶部三个页签均无告警色点
        assert_eq!(normal.nav_badges(), NavBadges::default());

        // 每个已接管 Agent 均具备独立真实的 TPS 与 TTFT，未接管 Agent 严格为 0.0 / None
        assert!((normal.agent_tps("opencode") - 44.0).abs() < 1e-6);
        assert_eq!(normal.agent_ttft_ms("opencode"), Some(38));
        assert!((normal.agent_tps("claude") - 31.0).abs() < 1e-6);
        assert_eq!(normal.agent_ttft_ms("claude"), Some(52));
        assert!((normal.agent_tps("codex") - 58.0).abs() < 1e-6);
        assert_eq!(normal.agent_ttft_ms("codex"), Some(29));
        assert!((normal.agent_tps("pi") - 22.0).abs() < 1e-6);
        assert_eq!(normal.agent_ttft_ms("pi"), Some(64));
        assert!((normal.agent_tps("zed") - 18.0).abs() < 1e-6);
        assert_eq!(normal.agent_ttft_ms("zed"), Some(47));
        assert_eq!(normal.agent_tps("dsh"), 0.0);
        assert_eq!(normal.agent_ttft_ms("dsh"), None);

        // 按需开启/关闭 429 限流模拟：仅在手动触发时将 Anthropic 切为 Warn 故障转移并可恢复
        assert!(normal.toggle_demo_429_simulation());
        assert!(normal.is_demo_429_simulated());
        assert_eq!(normal.nav_badges().models, Some(StatusTone::Warn));
        assert_eq!(normal.nav_badges().workbench, None);
        assert!(normal.toggle_demo_429_simulation());
        assert!(!normal.is_demo_429_simulated());
        assert_eq!(normal.nav_badges(), NavBadges::default());

        let worst = DesktopModel::from_demo(DemoMode::WorstCase, NavTab::Capabilities);
        assert_eq!(worst.mode(), StoreMode::Demo(DemoMode::WorstCase));
        assert_eq!(worst.active_tab, NavTab::Capabilities);
        assert!(worst.matrix_rows().len() >= 100);
        assert!(worst.selected_agent_id.is_some());

        let empty = DesktopModel::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench);
        assert_eq!(empty.managed_agent_count(), (0, 0));
        assert_eq!(empty.selected_agent_id, None);
        assert_eq!(empty.pending_write_count(), 0);
        assert_eq!(empty.current_tps(), 0.0);
        assert_eq!(empty.nav_badges(), NavBadges::default());

        // 系统抽屉标签与不可逆动作文案统一校验
        assert_eq!(SystemSection::Network.label(), "网络代理");
        assert_eq!(SystemSection::Sync.label(), "跨设备同步");
        assert_eq!(SystemSection::Federation.label(), "远程节点");
        assert_eq!(SystemSection::Updates.label(), "应用更新");
        assert_eq!(
            DangerAction::DeleteMcpServer { id: "demo".into() }.confirm_label(),
            "再次点击移除服务"
        );

        // refresh_quotas_demo 确定性 6 步微调循环：每次刷新都驱动游标刻度尺且在 Normal 模式下保持充裕配额
        let initial_zm = normal
            .provider_quotas()
            .entries
            .iter()
            .find(|e| e.provider_id == "zenmux-builder")
            .and_then(|e| e.quota.as_ref())
            .and_then(|q| q.windows.first())
            .and_then(|w| w.usage_percent)
            .expect("zenmux quota");
        let mut prev_zm = initial_zm;
        for _ in 0..6 {
            normal.refresh_quotas_demo();
            let cur = normal
                .provider_quotas()
                .entries
                .iter()
                .find(|e| e.provider_id == "zenmux-builder")
                .and_then(|e| e.quota.as_ref())
                .and_then(|q| q.windows.first())
                .and_then(|w| w.usage_percent)
                .expect("zenmux quota");
            assert!(
                (cur - prev_zm).abs() >= 1.0,
                "每次刷新应产生可感知的配额变动"
            );
            assert!(!normal.is_provider_quota_low("zenmux-builder"));
            prev_zm = cur;
        }
        assert!(
            (prev_zm - initial_zm).abs() < 0.1,
            "6 步循环后应回到基线配额"
        );

        // 将已接管 Agent 切为不接管后，agent_tps / agent_ttft_ms 必须严格归零 / 返回 None
        let mut private_policy = normal
            .find_agent("opencode")
            .expect("opencode")
            .policy
            .clone();
        private_policy.mode = AgentOwnershipMode::Private;
        assert!(normal.save_agent_sync_policy("opencode", private_policy));
        assert_eq!(normal.agent_tps("opencode"), 0.0);
        assert_eq!(normal.agent_ttft_ms("opencode"), None);
    }

    #[test]
    fn bidirectional_workbench_and_capabilities_toggle_stays_synchronized() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let initial_pending = model.pending_write_count();
        assert_eq!(initial_pending, 0);

        // 1. 工作台为 pi 开启未分配的 github（MCP）-> 立即变为 PendingWrite，待写入数 +1
        let outcome = model.toggle_tool_assignment("pi", Capability::Mcp, "github");
        match outcome {
            AssignmentToggleOutcome::Toggled {
                assigned,
                sync_state,
                ..
            } => {
                assert!(assigned);
                assert_eq!(sync_state, AssignmentSyncState::PendingWrite);
            }
            other => panic!("期望切换成功，实际得到：{other:?}"),
        }
        assert_eq!(model.pending_write_count(), initial_pending + 1);

        // 能力页 AgentStrip 同步反映 pi 为 PendingWrite
        let github_row = model
            .find_matrix_row_by_id("github")
            .expect("normal 数据集应包含 github")
            .clone();
        let chips = model.capability_agent_chips(&github_row);
        let pi_chip = chips
            .iter()
            .find(|c| c.id.as_ref() == "pi")
            .expect("已接管 Agent 条应包含 pi");
        assert_eq!(pi_chip.state, AgentChipState::PendingWrite);
        // 未接管的 dsh 不应出现在能力页 AgentStrip 中（Interaction Convention #7）
        assert!(!chips.iter().any(|c| c.id.as_ref() == "dsh"));

        // 2. 从能力页再次关闭 pi 的 github -> 恢复与已落盘基线一致，待写入数回到初始值
        let revert = model.toggle_tool_assignment("pi", Capability::Mcp, "github");
        match revert {
            AssignmentToggleOutcome::Toggled {
                assigned,
                sync_state,
                ..
            } => {
                assert!(!assigned);
                assert_eq!(sync_state, AssignmentSyncState::Unassigned);
            }
            other => panic!("期望取消分配成功，实际得到：{other:?}"),
        }
        assert_eq!(model.pending_write_count(), initial_pending);

        // 3. 尝试为 zed 分配 Skills（不支持组合）-> 必须显式返回原因，绝不静默修改
        let blocked = model.toggle_tool_assignment("zed", Capability::Skills, "rust-review");
        match blocked {
            AssignmentToggleOutcome::Unsupported { reason } => {
                assert!(reason.contains("Zed"));
            }
            other => panic!("期望拒绝不支持组合，实际得到：{other:?}"),
        }
        assert_eq!(model.pending_write_count(), initial_pending);
    }

    #[test]
    fn capabilities_single_cmd_shift_arrow_selection_and_batch_eligibility_summary() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
        let visible_order: Vec<String> = model
            .matrix_rows()
            .iter()
            .map(|r| r.assignment.id.clone())
            .collect();
        assert!(visible_order.len() >= 8);

        // 单击选中第一项并打开抽屉，再点同一项关闭抽屉
        model.click_capability_row(&visible_order[0]);
        assert_eq!(
            model.capabilities_selected_ids,
            vec![visible_order[0].clone()]
        );
        assert!(model.capabilities_drawer_open);
        model.click_capability_row(&visible_order[0]);
        assert!(!model.capabilities_drawer_open);

        // 方向键只移动选择，不主动打开抽屉
        let moved = model.move_selection(1, &visible_order);
        assert_eq!(moved, Some(visible_order[1].clone()));
        assert!(!model.capabilities_drawer_open);

        // 回车打开抽屉后，方向键移动选择且抽屉保持打开
        model.open_capabilities_drawer();
        assert!(model.capabilities_drawer_open);
        let moved2 = model.move_selection(1, &visible_order);
        assert_eq!(moved2, Some(visible_order[2].clone()));
        assert!(model.capabilities_drawer_open);

        // ⌘ 单击增选一项，进入批量模式
        model.toggle_select(&visible_order[0]);
        assert!(model.is_capabilities_batch_mode());
        assert_eq!(model.capabilities_selected_ids.len(), 2);

        // Shift 范围选择：从 context7 到 rust-review（跨 MCP 与 Skills）
        model.select_single("context7");
        model.select_range("rust-review", &visible_order);
        assert!(model.is_capabilities_batch_mode());
        assert!(model.is_capability_selected("context7"));
        assert!(model.is_capability_selected("rust-review"));

        // 检查批量资格汇总：Zed 应把 Skills 计入 skipped 并给出明确原因
        let summaries = model.capabilities_batch_summary();
        let zed_summary = summaries
            .iter()
            .find(|s| s.agent_id == "zed")
            .expect("批量汇总应包含已接管的 zed");
        assert!(
            !zed_summary.eligibility.skipped.is_empty(),
            "选中含 Skills 时 Zed 必须明确列出跳过的组合与原因"
        );
        assert!(
            zed_summary
                .eligibility
                .skipped
                .iter()
                .all(|s| s.reason.contains("Zed"))
        );

        // 执行批量分配给 Zed：MCP 生效、Skills 显式报告跳过
        let report = model.batch_assign_selected_to_agent("zed", true);
        assert_eq!(report.agent_id, "zed");
        assert!(!report.skipped.is_empty());
        assert!(report.applied_count > 0);
    }

    #[test]
    fn sync_diff_plan_preview_apply_and_rollback_cycle_works_end_to_end() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);

        // 先为 claude 产生一条待写入能力分配，再从能力页点击「预览 Diff」
        let toggled = model.toggle_tool_assignment("claude", Capability::Skills, "docstrata");
        assert!(matches!(toggled, AssignmentToggleOutcome::Toggled { .. }));

        // 从能力页点击「预览 Diff」：跳转工作台、选中 claude 并打开 SyncDiffSession
        let planned = model.open_agent_diff("claude");
        assert!(planned.is_some());
        assert_eq!(model.active_tab, NavTab::Workbench);
        assert_eq!(model.selected_agent_id.as_deref(), Some("claude"));

        let session = model
            .sync_diff_modal
            .as_ref()
            .expect("演示模式应立即产出 Sync Diff 预览");
        assert_eq!(session.agent_id, "claude");
        assert!(session.is_ready_to_apply());
        let diff = session.diff.as_ref().expect("应已计算 PreviewDiff");
        assert!(diff.summary.files_changed >= 1);

        let before_claude_pending = model.agent_pending_count("claude");
        assert!(before_claude_pending >= 1);
        let prev_snapshot = model
            .find_agent("claude")
            .and_then(|a| a.last_snapshot.clone());

        // 确认落盘：清空 claude 待写入计数、关闭模态、记录新快照并点亮 1.4s live 事件
        let new_snapshot = model
            .apply_current_sync_diff_demo()
            .expect("应成功写入并生成新快照");
        assert!(model.sync_diff_modal.is_none());
        assert_eq!(model.agent_pending_count("claude"), 0);
        assert_eq!(
            model
                .find_agent("claude")
                .and_then(|a| a.last_snapshot.as_deref()),
            Some(new_snapshot.as_str())
        );
        assert!(model.is_event_lit("agent:claude", model.now_ms()));

        // 验证 1.4s 事件亮起衰减曲线
        assert!(model.event_lit_intensity("agent:claude", model.now_ms()) > 0.99);
        model.advance_demo_clock_ms(700);
        assert!(model.is_event_lit("agent:claude", model.now_ms()));
        let mid = model.event_lit_intensity("agent:claude", model.now_ms());
        assert!((mid - 0.5).abs() < 0.05);
        model.advance_demo_clock_ms(700);
        assert!(!model.is_event_lit("agent:claude", model.now_ms()));
        assert_eq!(
            model.event_lit_intensity("agent:claude", model.now_ms()),
            0.0
        );

        // 一键回滚：恢复 claude 的待写入状态与旧快照
        let rolled_back = model.rollback_agent_sync_demo("claude", Some(&new_snapshot));
        assert!(rolled_back);
        assert_eq!(model.agent_pending_count("claude"), before_claude_pending);
        assert_eq!(
            model
                .find_agent("claude")
                .and_then(|a| a.last_snapshot.clone()),
            prev_snapshot
        );
    }

    #[test]
    fn cross_page_jump_and_topmost_first_escape_order() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);

        // 从工作台或天体仪点击密钥池 -> 跳转模型页并打开该池抽屉
        model.open_pool_in_models("zenmux-builder");
        assert_eq!(model.active_tab, NavTab::Models);
        assert_eq!(model.models_drawer_pool.as_deref(), Some("zenmux-builder"));
        assert!(model.has_any_right_drawer_open());

        // 单抽屉互斥：打开系统抽屉自动关闭模型页抽屉，绝不双抽屉叠加
        model.open_system_drawer(SystemSection::Network);
        assert_eq!(model.system_drawer, Some(SystemSection::Network));
        assert!(model.models_drawer_pool.is_none());

        // 依次叠加：同步 Diff 模态 -> 危险二次确认 -> 命令面板
        model.begin_plan_agent_sync("claude", false);
        assert!(model.sync_diff_modal.is_some());

        let danger = DangerAction::RemovePoolKey {
            plugin: "provider-zenmux".into(),
            pool: "zenmux-builder".into(),
            key_id: 1,
        };
        assert_eq!(
            model.trigger_danger_action(danger.clone()),
            DangerClickOutcome::Armed(danger.clone())
        );
        assert!(model.is_danger_armed(&danger));

        model.set_command_palette_open(true);
        assert!(model.command_palette_open);

        // Esc 1：先关命令面板
        assert!(model.handle_escape());
        assert!(!model.command_palette_open);
        assert!(model.pending_danger_confirm.is_some());

        // Esc 2：再关危险二次确认
        assert!(model.handle_escape());
        assert!(model.pending_danger_confirm.is_none());
        assert!(model.sync_diff_modal.is_some());

        // Esc 3：再关同步 Diff 模态
        assert!(model.handle_escape());
        assert!(model.sync_diff_modal.is_none());
        assert!(model.system_drawer.is_some());

        // Esc 4：再关系统抽屉
        assert!(model.handle_escape());
        assert!(model.system_drawer.is_none());
        assert!(!model.has_any_right_drawer_open());

        // Esc 5：无浮层可关，返回 false
        assert!(!model.handle_escape());

        // 单独验证当前页详情抽屉的 Esc 关闭
        model.open_pool_in_models("zenmux-builder");
        assert!(model.handle_escape());
        assert!(model.models_drawer_pool.is_none());
    }

    #[test]
    fn pool_strategy_switch_and_key_mutations_update_meter_segments_and_orrery() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

        // Anthropic 在 Normal 夹具中为 failover，2 把健康密钥 -> [Active, Standby]
        let anthropic = model
            .find_pool("anthropic")
            .expect("normal 数据集应包含 anthropic 池")
            .clone();
        let before_segs = model.pool_meter_segments(&anthropic);
        assert_eq!(before_segs[0], KeySegmentState::Active);
        assert!(before_segs.contains(&KeySegmentState::Standby));

        // 切换为 round_robin -> 所有健康启用密钥均变为 Active
        assert!(model.set_pool_strategy("provider-std", "anthropic", "round_robin"));
        let after_pool = model
            .find_pool("anthropic")
            .expect("anthropic 池应存在")
            .clone();
        let after_segs = model.pool_meter_segments(&after_pool);
        assert!(!after_segs.contains(&KeySegmentState::Standby));
        assert!(
            after_segs
                .iter()
                .filter(|s| **s == KeySegmentState::Active)
                .count()
                >= 2
        );

        // 停用第 2 把密钥 -> 计量竖条变 Disabled，天体仪中该 Key 不生成卫星但仍计入总数
        let before_scene = project_active_scene(&model.orrery_scene_input());
        let before_anthropic = before_scene
            .pools
            .iter()
            .find(|p| p.id == "anthropic")
            .expect("anthropic 池应出现在天体仪上");
        assert_eq!(before_anthropic.total_keys, 3);
        assert_eq!(before_anthropic.available_keys, 2);

        let key2_id = after_pool.keys[1].id;
        model
            .key_meta
            .entry(("provider-std".into(), "anthropic".into(), key2_id))
            .or_default()
            .disabled = true;
        let disabled_pool = model
            .find_pool("anthropic")
            .expect("anthropic 池应存在")
            .clone();
        let disabled_segs = model.pool_meter_segments(&disabled_pool);
        assert_eq!(disabled_segs[1], KeySegmentState::Disabled);

        let scene_input = model.orrery_scene_input();
        let active = project_active_scene(&scene_input);
        let projected_anthropic = active
            .pools
            .iter()
            .find(|p| p.id == "anthropic")
            .expect("被接管 Agent 使用的 anthropic 池应出现在天体仪上");
        assert_eq!(projected_anthropic.total_keys, 3);
        assert_eq!(projected_anthropic.available_keys, 1);

        // 永久移除已停用的第 3 把密钥 -> 总密钥数减至 2
        let key3_id = disabled_pool.keys[2].id;
        assert!(model.remove_pool_key("provider-std", "anthropic", key3_id));
        let after_remove = project_active_scene(&model.orrery_scene_input());
        let projected_after_remove = after_remove
            .pools
            .iter()
            .find(|p| p.id == "anthropic")
            .expect("anthropic 池仍应存在");
        assert_eq!(projected_after_remove.total_keys, 2);
        assert_eq!(projected_after_remove.available_keys, 1);
    }

    #[test]
    fn orrery_scene_projection_filters_unmanaged_agents_and_unused_resources() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let input = model.orrery_scene_input();
        let active = project_active_scene(&input);

        // 6 个 Agent 中仅 5 个已接管，dsh 为 Private 不应出现在天体仪上
        assert_eq!(active.agents.len(), 5);
        assert!(!active.agents.iter().any(|a| a.id == "dsh"));

        // MiniMax CN 未被任何已接管 Agent 路由使用，不应出现在天体仪上
        assert!(!active.pools.iter().any(|p| p.id == "minimax-cn"));

        // 天体仪可用密钥口径与工作台路由条、模型页严格一致（排除停用与限流密钥）
        for projected in &active.pools {
            let kp = model
                .find_pool(&projected.id)
                .expect("天体仪激活池应存在于 keypools");
            assert_eq!(
                (projected.available_keys, projected.total_keys),
                model.pool_available_key_counts(kp),
                "密钥池 {} 的天体仪可用计数应与工作台/模型页完全一致",
                projected.id
            );
        }
        let zenmux = active
            .pools
            .iter()
            .find(|p| p.id == "zenmux-builder")
            .expect("zenmux-builder 池应出现在天体仪上");
        assert_eq!((zenmux.available_keys, zenmux.total_keys), (3, 3));
        assert_eq!(zenmux.status, NodeStatus::Neutral);
        let anthropic = active
            .pools
            .iter()
            .find(|p| p.id == "anthropic")
            .expect("anthropic 池应出现在天体仪上");
        assert_eq!((anthropic.available_keys, anthropic.total_keys), (2, 3));
        assert_eq!(anthropic.status, NodeStatus::Neutral);
        let openai = active
            .pools
            .iter()
            .find(|p| p.id == "openai")
            .expect("openai 应在激活池中");
        assert_eq!(openai.status, NodeStatus::Neutral);

        // 手动触发 429 模拟后，仅 Anthropic 变为 Warn（可用密钥降至 1/3），其余池保持 Neutral
        assert!(model.toggle_demo_429_simulation());
        let failover_scene = project_active_scene(&model.orrery_scene_input());
        let anthropic_warn = failover_scene
            .pools
            .iter()
            .find(|p| p.id == "anthropic")
            .expect("anthropic 应在激活池中");
        assert_eq!(anthropic_warn.status, NodeStatus::Warn);
        assert_eq!(
            (anthropic_warn.available_keys, anthropic_warn.total_keys),
            (1, 3)
        );
        let openai_still_calm = failover_scene
            .pools
            .iter()
            .find(|p| p.id == "openai")
            .expect("openai 仍在激活池中");
        assert_eq!(openai_still_calm.status, NodeStatus::Neutral);

        // 未分配的 linear-docs / sql-tuning 不应出现在天体仪工具星点中
        assert!(!active.tools.iter().any(|t| t.id == "linear-docs"));
        assert!(!active.tools.iter().any(|t| t.id == "sql-tuning"));
        assert!(
            active
                .tools
                .iter()
                .any(|t| t.id == "context7" && t.kind == ToolKind::Mcp)
        );
        assert!(
            active
                .tools
                .iter()
                .any(|t| t.id == "web_search" && t.kind == ToolKind::WebSearch)
        );
        assert!(
            active
                .tools
                .iter()
                .any(|t| t.id == "rust-review" && t.kind == ToolKind::Skill)
        );

        // 近期真实追踪可映射为天体仪路由光点
        let routes = model.recent_orrery_routes();
        assert!(!routes.is_empty());
    }

    #[gpui_kit::test]
    fn desktop_store_entity_bridges_live_channel_updates_and_commands(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();

        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        let demo = DemoDataset::normal();
        upd_tx
            .send(Update::SseConnected(true))
            .expect("send sse connected");
        upd_tx
            .send(Update::Overview(demo.to_live_overview()))
            .expect("send overview");
        upd_tx
            .send(Update::Agents(demo.to_live_agents()))
            .expect("send agents");
        upd_tx
            .send(Update::KeyPools(demo.keypools.clone()))
            .expect("send keypools");
        upd_tx
            .send(Update::Snapshot(
                Vec::new(),
                demo.matrix_rows.clone(),
                demo.agents.iter().map(|a| a.agent_id.clone()).collect(),
            ))
            .expect("send snapshot");

        cx.run_until_parked();

        store.read_with(cx, |s, _| {
            assert_eq!(s.mode(), StoreMode::Live);
            assert!(s.model().is_sse_connected());
            assert_eq!(s.model().managed_agent_count(), (5, 6));
            assert_eq!(s.model().keypools().len(), demo.keypools.len());
        });

        // 在 Live 模式下触发切换工具分配、刷新配额、切换路由策略与二次确认删除
        store.update(cx, |s, cx| {
            let outcome = s.toggle_tool_assignment("pi", Capability::Mcp, "github", cx);
            assert!(matches!(outcome, AssignmentToggleOutcome::Toggled { .. }));
            s.refresh_provider_quotas(cx);
            s.set_pool_strategy("provider-std", "anthropic", "round_robin", cx);

            let del = DangerAction::DeleteMcpServer {
                id: "linear-docs".into(),
            };
            assert!(matches!(
                s.trigger_danger_action(del.clone(), cx),
                DangerClickOutcome::Armed(_)
            ));
            assert!(matches!(
                s.trigger_danger_action(del, cx),
                DangerClickOutcome::Confirmed(_)
            ));
        });

        let mut received = Vec::new();
        while let Ok(cmd) = cmd_rx.try_recv() {
            received.push(cmd);
        }
        assert!(received.iter().any(|c| matches!(c, Command::SaveMatrix(_))));
        assert!(
            received
                .iter()
                .any(|c| matches!(c, Command::RefreshProviderQuotas))
        );
        assert!(
            received
                .iter()
                .any(|c| matches!(c, Command::SetPoolStrategy { .. }))
        );
        assert!(
            received
                .iter()
                .any(|c| matches!(c, Command::DeleteMcpServer { id } if id == "linear-docs"))
        );
    }

    #[gpui_kit::test]
    fn desktop_store_demo_mode_mutates_without_daemon(cx: &mut gpui_kit::TestAppContext) {
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));

        store.update(cx, |s, cx| {
            assert!(s.model().is_demo());
            let before_usage = s
                .model()
                .provider_quotas()
                .entries
                .iter()
                .find(|e| e.provider_id == "zenmux-builder")
                .and_then(|e| e.quota.as_ref())
                .and_then(|q| q.windows.first())
                .and_then(|w| w.usage_percent)
                .expect("zenmux 初始配额应存在");
            s.refresh_provider_quotas(cx);
            assert!(s.model().is_event_lit("quotas", s.model().now_ms()));
            let after_usage = s
                .model()
                .provider_quotas()
                .entries
                .iter()
                .find(|e| e.provider_id == "zenmux-builder")
                .and_then(|e| e.quota.as_ref())
                .and_then(|q| q.windows.first())
                .and_then(|w| w.usage_percent)
                .expect("刷新后 zenmux 配额应存在");
            assert!(
                (after_usage - before_usage).abs() >= 1.0,
                "刷新演示配额应微调用量占比以驱动游标弹簧（before={before_usage}, after={after_usage}）"
            );

            // 验证 DesktopStore 按需切换 429 限流模拟
            assert!(!s.model().is_demo_429_simulated());
            s.toggle_demo_429_simulation(cx);
            assert!(s.model().is_demo_429_simulated());
            s.toggle_demo_429_simulation(cx);
            assert!(!s.model().is_demo_429_simulated());

            s.set_provider_model_enabled("provider-std", "openai", "gpt-5.4", false, cx);
            let openai_entry = s
                .model()
                .provider_models()
                .providers
                .iter()
                .find(|p| p.provider_id == "openai")
                .expect("openai 目录应存在");
            assert_eq!(openai_entry.enabled_count, 0);

            s.set_mcp_enabled(false, cx);
            assert!(!s.model().is_mcp_enabled());
            s.set_skills_enabled(false, cx);
            assert!(!s.model().is_skills_enabled());

            s.test_mcp_server("context7", cx);
            let test_res = s
                .model()
                .mcp_test_result("context7")
                .expect("演示模式测活应立即返回结果");
            assert!(test_res.ok);
            assert!(s.model().is_event_lit("mcp:context7", s.model().now_ms()));
        });
    }

    #[gpui_kit::test]
    fn desktop_store_live_sync_diff_and_trace_routes_work_end_to_end(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();

        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Capabilities, cmd_tx, upd_rx, cx));

        let demo = DemoDataset::normal();
        upd_tx
            .send(Update::Agents(demo.to_live_agents()))
            .expect("send agents");
        upd_tx
            .send(Update::KeyPools(demo.keypools.clone()))
            .expect("send keypools");
        upd_tx
            .send(Update::Snapshot(
                Vec::new(),
                demo.matrix_rows.clone(),
                demo.agents.iter().map(|a| a.agent_id.clone()).collect(),
            ))
            .expect("send snapshot");
        cx.run_until_parked();

        // 1. 能力页触发 open_agent_diff -> 切换至工作台并发送 PlanAgentSync
        store.update(cx, |s, cx| {
            s.open_agent_diff("claude", cx);
            assert_eq!(s.model().active_tab, NavTab::Workbench);
            assert_eq!(s.model().selected_agent_id.as_deref(), Some("claude"));
            let modal = s
                .model()
                .sync_diff_modal
                .as_ref()
                .expect("实时模式应先打开加载中的 Diff 模态");
            assert!(modal.loading);
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("PlanAgentSync command"),
            Command::PlanAgentSync { ref plugin_id, .. } if plugin_id == "agent-claude"
        ));

        // 2. 后端返回 AgentPreview -> 自动计算 PreviewDiff 并进入可应用态
        let preview = demo
            .previews
            .get("agent-claude")
            .expect("normal 夹具应包含 agent-claude 预览")
            .clone();
        upd_tx
            .send(Update::AgentPreview {
                plugin_id: "agent-claude".into(),
                preview,
            })
            .expect("send agent preview");
        cx.run_until_parked();

        store.update(cx, |s, cx| {
            let modal = s
                .model()
                .sync_diff_modal
                .as_ref()
                .expect("模态应已填充预览");
            assert!(modal.is_ready_to_apply());
            assert!(modal.diff.is_some());
            assert!(s.apply_sync_diff(cx));
            assert!(
                s.model()
                    .sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.applying)
            );
        });
        assert!(matches!(
            cmd_rx.try_recv().expect("ApplyAgentSync command"),
            Command::ApplyAgentSync { ref plugin_id, .. } if plugin_id == "agent-claude"
        ));

        // 3. 后端返回 AgentSynced -> 关闭模态、写入新快照并点亮 live 事件
        upd_tx
            .send(Update::AgentSynced {
                plugin_id: "agent-claude".into(),
                snapshot: "snap-live-99".into(),
            })
            .expect("send agent synced");
        cx.run_until_parked();

        store.read_with(cx, |s, _| {
            assert!(s.model().sync_diff_modal.is_none());
            assert_eq!(
                s.model()
                    .find_agent("claude")
                    .and_then(|a| a.last_snapshot.as_deref()),
                Some("snap-live-99")
            );
            assert!(s.model().is_event_lit("agent:claude", s.model().now_ms()));
        });

        // 4. 后端推送近期真实 TraceRow -> 产出天体仪 RouteRequest 与真实 TPS
        let now_ms = current_unix_ms();
        let live_row = TraceRow {
            request_id: "req_live_001".into(),
            started_at_ms: now_ms.saturating_sub(4_000),
            kind: "inference".into(),
            agent: "claude".into(),
            target: "claude-opus-4-6".into(),
            provider: "anthropic".into(),
            status: 200,
            total_ms: 2_250,
            ttft_ms: Some(250),
            output_tokens: Some(240),
            ..TraceRow::default()
        };
        upd_tx
            .send(Update::Traces(vec![live_row]))
            .expect("send live traces");
        cx.run_until_parked();

        store.update(cx, |s, _| {
            // 240 tokens / (2250 - 250 = 2000ms) = 120.0 TPS
            let tps = s.model().current_tps();
            assert!((tps - 120.0).abs() < 1e-6, "期望 120.0 TPS，实际 {tps}");
            let routes = s.model.drain_new_orrery_routes();
            assert_eq!(routes.len(), 1);
            assert_eq!(routes[0].agent_id, "claude");
            assert_eq!(routes[0].pool_id, "anthropic");
        });
    }

    #[test]
    fn phase_a_foundation_unprobed_demo_fixtures_and_reactive_updates() {
        // 1. 首次启动未探测本机 Agent 模式
        let unprobed = DesktopModel::new_demo_unprobed(DemoMode::Normal);
        assert!(!unprobed.is_agents_probed());
        assert!(unprobed.agents().is_empty());
        assert!(unprobed.selected_agent_id.is_none());
        assert!(!unprobed.demo_unprobed_agents.is_empty());

        // 2. Normal 演示夹具完整水合（远程节点模型/工具、多跳追踪、插件 UI、快照、漂移路径）
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        assert!(model.is_agents_probed());
        assert!(
            model
                .detailed_models()
                .iter()
                .any(|m| m.id == "hk-gpu/deepseek-r1" && m.owned_by == "peer:hk-gpu")
        );
        assert!(model.find_matrix_row_by_id("peer:hk-gpu").is_some());
        assert!(
            model
                .trace_rows()
                .iter()
                .any(|t| t.request_id == "req_demo_fallback_08" && t.hops.len() == 2)
        );
        assert!(model.plugin_ui("middleware-redact").is_some());
        assert!(!model.peers().is_empty());
        assert!(model.demo_drift_paths.contains_key("agent-claude"));

        // 3. 响应式 Update：Drift / HubOutcome / SyncSnapshotExported / SyncSnapshotImported
        let drift_events = model.apply_update(Update::AgentSyncDrift {
            plugin_id: "agent-claude".into(),
            path: "~/.claude/CLAUDE.md".into(),
            message: "~/.claude/CLAUDE.md 已被手动修改，已暂停自动覆盖".into(),
        });
        assert!(!drift_events.is_empty());
        assert_eq!(model.sync_drift_path(), Some("~/.claude/CLAUDE.md"));
        assert_eq!(
            model
                .sync_diff_modal
                .as_ref()
                .and_then(|m| m.drift_path.as_deref()),
            Some("~/.claude/CLAUDE.md")
        );

        model.apply_update(Update::HubOutcome {
            tag: "oauth:github-copilot".into(),
            done: true,
            result: Ok(crate::hub::Response::ProviderAuthorized(
                serde_json::json!({
                    "verification_uri": "https://github.com/login/device",
                    "user_code": "ABCD-1234",
                    "expires_in": 900
                }),
            )),
        });
        let flow = model.oauth_flow().expect("oauth flow");
        assert_eq!(flow.stage, OAuthFlowStage::AwaitingUser);
        assert_eq!(flow.user_code.as_deref(), Some("ABCD-1234"));

        model.apply_update(Update::SyncSnapshotExported(Ok("{\"files\":{}}".into())));
        assert_eq!(model.sync_snapshot_export(), Some("{\"files\":{}}"));

        model.apply_update(Update::SyncSnapshotImported(Ok("已导入 2 个配置项".into())));
        assert_eq!(
            model.sync_snapshot_import_status(),
            Some(&Ok("已导入 2 个配置项".to_string()))
        );
    }

    #[test]
    fn dual_entry_context_bus_single_drawer_exclusion_and_live_p0_5_contract() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);

        // 1. 双入口上下文总线：从工作台带来源 Agent 跳往模型页，关闭抽屉并置自动聚焦标志
        model.open_system_drawer(SystemSection::Network);
        assert!(model.has_any_right_drawer_open());
        model.jump_to_intake_for_agent("agent-claude", NavTab::Models);
        assert_eq!(model.active_tab, NavTab::Models);
        assert!(!model.has_any_right_drawer_open());
        assert_eq!(model.intake_origin_agent(), Some("claude"));
        assert!(!model.take_focus_intake_for(NavTab::Capabilities));
        assert!(model.take_focus_intake_for(NavTab::Models));
        assert!(!model.take_focus_intake_for(NavTab::Models));

        // 2. open_pending_sync_diff 从任意页签就地弹出（优先 intake_origin_agent，不强切页签）
        let _ = model.toggle_tool_assignment("claude", Capability::Mcp, "fetch");
        assert!(model.open_pending_sync_diff(None).is_some());
        assert_eq!(model.active_tab, NavTab::Models);
        assert_eq!(
            model.sync_diff_modal.as_ref().map(|m| m.agent_id.as_str()),
            Some("claude")
        );
        assert_eq!(model.take_intake_origin_agent().as_deref(), Some("claude"));
        model.close_sync_diff_modal();

        // 3. P0 #5：ProviderAuthorized 优先读取 auth_id / auth-id，回退 state / device_code
        model.apply_update(Update::HubOutcome {
            tag: "oauth:authorize:copilot".into(),
            done: true,
            result: Ok(crate::hub::Response::ProviderAuthorized(
                serde_json::json!({
                    "verification_uri": "https://github.com/login/device",
                    "user_code": "AUTH-7777",
                    "auth_id": "primary-auth-id-01",
                    "state": "legacy-state",
                    "device_code": "legacy-device"
                }),
            )),
        });
        assert_eq!(
            model.oauth_flow().and_then(|f| f.state_token.as_deref()),
            Some("primary-auth-id-01")
        );

        // 4. P0 #5：Live McpServerSaved 与 Response::Added 自动关闭对应抽屉并写入高亮 ID
        model.intake_drawer = Some(IntakeDraftState::default());
        model.apply_update(Update::HubOutcome {
            tag: "mcp:save".into(),
            done: true,
            result: Ok(crate::hub::Response::McpServerSaved(
                zenpie_api::McpServerInfo {
                    plugin_id: "mcp-hub".into(),
                    id: "notion-live".into(),
                    label: "Notion".into(),
                    url: "https://mcp.notion.com/mcp".into(),
                    auth_pool: None,
                    auth_headers: Vec::new(),
                    source: None,
                },
            )),
        });
        assert!(model.intake_drawer().is_none());
        assert_eq!(model.newly_added_highlight_id(), Some("notion-live"));

        model.custom_provider_drawer = Some(CustomProviderDraft {
            id: "acme-vllm".into(),
            label: "Acme vLLM".into(),
            protocol: "openai".into(),
            base_url: "http://127.0.0.1:8000/v1".into(),
            initial_api_key: String::new(),
            editing_id: None,
            saving: true,
            error: None,
        });
        model.apply_update(Update::HubOutcome {
            tag: "provider_std:save:acme-vllm".into(),
            done: true,
            result: Ok(crate::hub::Response::Added("已保存".into())),
        });
        assert!(model.custom_provider_drawer().is_none());
        assert_eq!(model.newly_added_highlight_id(), Some("acme-vllm"));
    }
}
