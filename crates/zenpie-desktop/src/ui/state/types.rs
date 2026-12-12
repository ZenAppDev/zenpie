//! 桌面端状态仓库共享领域类型、枚举、会话草稿与事件定义。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use zenpie_agent::{AdoptConflictPolicy, AdoptMode, ExternalSkill, Preview, skills_discovery};
use zenpie_api::{AddMcpServerRequest, PluginUiDescribe, StatusView, mcp_registry};

use crate::agent_sync::AgentSyncPolicy;
use crate::demo::{AssignmentSyncState, BatchAgentEligibility, DemoMode, SkippedAssignment};
use crate::diff_util::{PreviewDiff, diff_preview};
use crate::matrix::{Capability, MatrixRow};
use crate::orrery::math::RouteRequest;
use crate::plugins::PluginHost;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;

/// 能力插件（`mcp-hub` / `skills-hub` / `tools-web-search` 等）在当前本机的安装与启用状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityPluginStatus {
    /// 已安装且处于活跃运行态。
    Active,
    /// 已安装但主动处于停用态。
    Disabled,
    /// 已安装且已启用，但当前未成功激活（如加载失败或待确认信任）。
    NeedsAttention,
    /// 尚未安装。
    NotInstalled,
    /// 插件清单尚未加载完成，避免误判未安装。
    Unknown,
}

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
    /// 从远程节点删除指定技能。
    DeleteRemoteNodeSkill { node_id: String, skill_id: String },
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
    /// 重启本机网关进程，正在处理的请求会中断。
    RestartDaemon,
}

impl DangerAction {
    /// 首次点击后的二次确认按钮文案，与模型页“确认移除”一致：写结果，不写“再次点击”这类手势。
    pub fn confirm_label(&self) -> &'static str {
        match self {
            Self::RemovePoolKey { .. } => "确认移除",
            Self::DeleteMcpServer { .. } => "确认移除",
            Self::DeleteRemoteNodeSkill { .. } => "确认移除",
            Self::RemovePlugin { .. } => "确认卸载",
            Self::RemovePeer { .. } => "确认移除",
            Self::RemoveApiKey { .. } => "确认吊销",
            Self::RemoveAdminKey { .. } => "确认吊销",
            Self::RemoveZoneProfile { .. } => "确认移除",
            Self::ShutdownDaemon => "确认停止",
            Self::RestartDaemon => "确认重启",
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
#[derive(Debug, Clone)]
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
    /// 用户是否已经主动点击执行本机外部技能扫描（`false` 时展示透明说明，绝不自动扫描）。
    pub external_skills_scanned: bool,
    /// 用户显式扫描后发现的本机外部技能条目。
    pub external_skills: Vec<ExternalSkill>,
    /// 待一键收编的外部技能 `primary_path` 集合。
    pub selected_external_paths: BTreeSet<PathBuf>,
    /// 收编模式（默认 `CopyOnly` 保留原件，用户可选迁入共管）。
    pub external_adopt_mode: AdoptMode,
    /// 同名 ID 冲突策略（默认自动追加编号重命名，避免误拒或静默覆盖）。
    pub external_conflict_policy: AdoptConflictPolicy,
    /// 导入时选中的目标 Agent 短标识集合。
    pub selected_agents: BTreeSet<String>,
}

impl Default for IntakeDraftState {
    fn default() -> Self {
        Self {
            tab: IntakeTab::default(),
            query: String::new(),
            raw_input: String::new(),
            loading: false,
            error: None,
            status_message: None,
            mcp_search_results: Vec::new(),
            mcp_preview: None,
            parsed_mcp_batch: Vec::new(),
            skill_search_results: Vec::new(),
            skill_candidates: None,
            skill_review: None,
            external_skills_scanned: false,
            external_skills: Vec::new(),
            selected_external_paths: BTreeSet::new(),
            external_adopt_mode: AdoptMode::CopyOnly,
            external_conflict_policy: AdoptConflictPolicy::Rename,
            selected_agents: BTreeSet::new(),
        }
    }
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
pub(in crate::ui) struct DemoRollbackSnapshot {
    pub(super) previous_snapshot: Option<String>,
    pub(super) previous_policy: AgentSyncPolicy,
    pub(super) previous_synced_policy: Option<AgentSyncPolicy>,
    pub(super) previous_synced: BTreeMap<(Capability, String), bool>,
    pub(super) previous_desired: BTreeMap<(Capability, String), bool>,
}
