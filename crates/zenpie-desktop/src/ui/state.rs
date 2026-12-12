//! ZenPie 桌面端统一状态仓库（`DesktopStore`）与纯 Rust 状态核心（`DesktopModel`）。
//!
//! 职责边界：
//! - **双源绑定**：
//!   - 实时模式（[`StoreMode::Live`]）：经 `session::connect()` 连接本机双宿主（`zenpied` + `zenpie-agent`），
//!     在 GPUI 前台异步任务中批量消费 `Update` 更新 [`DesktopModel`] 并触发 `cx.notify()`，所有用户写操作转译为 `Command`；
//!   - 离线演示模式（[`StoreMode::Demo`]）：直接加载 `DemoDataset::for_mode`（支持 `Normal` 与 `WorstCase`），
//!     零网关连接，全部交互（工具分配、批量分配、路由策略、停用/删除密钥、刷新配额、启停模型、编辑策略、
//!     Plan/Diff/Apply/Rollback、启停 MCP/Skills Hub）均在内存立即生效并产生真实 Diff、提示条与 1.4s 事件亮起时间戳。
//! - **跨页上下文与单一真源**：
//!   - 维护导航状态、Agent 选中、模型详情抽屉、能力多选与批量模式、同步 Diff 确认模态、系统抽屉与二次确认；
//!   - 工作台勾选网格与能力页 Agent 条共用同一份 `matrix_rows` + `synced_assignments` + [`CapabilityEligibility`]，
//!     双向修改自动保持 `pending_assignments`、页头计数与导航提示点严格一致；
//!   - 严格按 `DESIGN.md` `The Topmost First Rule` 逐层响应 `Esc`。
//! - **天体仪实时投影**：直接由业务状态投影 `OrrerySceneInput`、[`RouteRequest`] 与真实滑动窗口 TPS。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui_kit::{EventEmitter, Task};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{Preview, skills_discovery};
use zenpie_api::{
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpConfigDto, McpServerInfo,
    McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, PeerInfo,
    PipelineStatus, PoolStatus, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaResponse, RequestTrace, RouterConfigDto, SearchConfigDto,
    SourceInfo, Status as GatewayStatus, StorageStats, SyncStatus, WebSearchPolicyDto, ZoneProfile,
    mcp_registry,
};

use crate::agent_sync::{AgentSyncPolicy, GlobalRulesSnapshot};
use crate::demo::{
    CapabilityEligibility, DemoAgent, DemoKeyMeta, DemoSkillMeta, PendingAssignmentChange,
};
use crate::federation::TraceRow;
use crate::matrix::{Capability, MatrixRow};
use crate::orrery::math::RouteRequest;
use crate::plugins::{ApprovalDialogModel, LocalPluginsSnapshot, RemoteCatalogSnapshot};
use crate::prefs::DesktopPrefs;
use crate::session::{Command, IssuedKeyBanner, OtaSnapshot};
use crate::shell::CapabilityPlugin;
use crate::ui::shell::NavTab;
use crate::win_install::InstallInfo;

mod helpers;
mod model_init;
mod model_internal;
mod model_nav_selection;
mod model_pools_hub;
mod model_projections;
mod model_queries;
mod model_sync_danger;
mod model_updates;
mod store_actions;
mod store_core;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_store;
mod types;

pub use helpers::agent_short_label;
pub(crate) use helpers::{apply_agent_visibility, sync_mcp_config_assignment};
pub(in crate::ui) use types::DemoRollbackSnapshot;
pub use types::{
    AssignmentToggleOutcome, BatchAgentRowSummary, BatchApplyReport, CapabilityPluginStatus,
    CustomProviderDraft, DangerAction, DangerClickOutcome, DirtyAgentSummary, IntakeDraftState,
    IntakeTab, LastAppliedSyncNotice, NavReturnContext, OAuthFlowStage, OAuthFlowState,
    PluginUiEntry, RuntimeConsoleTab, StoreEvent, StoreMode, SyncDiffSession, SystemSection,
    ToastMessage, TraceFilter,
};

/// 真实事件触发后数字或控件以 `live` 色亮起并褪回中性色的标准时长（`DESIGN.md`：1.4 秒）。
pub const EVENT_LIT_DURATION_MS: u64 = 1_400;

/// 供应商剩余配额低于此阈值（百分比）时触发 `warn` 状态线索（`DESIGN.md` Vernier Scale：45%）。
pub const QUOTA_WARN_REMAINING_PCT: f64 = 45.0;

// ============================================================================
// DesktopModel：纯 Rust 可测核心状态机
// ============================================================================

/// ZenPie 桌面端纯 Rust 领域状态核心。
///
/// 与 GPUI 运行时完全解耦，可在普通 `#[test]` 中全覆盖验证全部状态转换、
/// 跨页跳转、Esc 层级关闭、双向分配一致性、Sync Diff 生命周期与天体仪投影。
#[derive(Debug, Clone)]
pub struct DesktopModel {
    pub(in crate::ui) mode: StoreMode,
    pub(in crate::ui) demo_now_ms: u64,
    pub(in crate::ui) sse_connected: bool,
    pub(in crate::ui) quit_requested: bool,
    pub(in crate::ui) last_error: Option<String>,

    // ---- 导航与跨页上下文 ----
    /// 当前激活顶层页签（`工作台 | 模型 | 能力 | 插件`）。
    pub active_tab: NavTab,
    /// 顶栏右侧状态胶囊承载的全画布「运行控制台」是否展开（非顶级业务页签）。
    pub runtime_console_open: bool,
    /// 运行控制台当前页内二级页签（`请求记录 | 运行日志`）。
    pub runtime_console_tab: RuntimeConsoleTab,
    /// 从天体仪或其他入口钻取至运行控制台时要求聚焦并展开的 `request_id`。
    pub(in crate::ui) focused_trace_request_id: Option<String>,
    /// 跨页钻取返回栈（支持 `← 返回` 与 `⌘[` 还原离开前完整现场）。
    pub(in crate::ui) nav_back_stack: Vec<NavReturnContext>,
    /// 顶层插件页当前打开的详情抽屉对应的插件 ID（`None` 表示抽屉关闭）。
    pub(in crate::ui) plugins_drawer_id: Option<String>,
    /// 顶层插件页「订阅源管理」右侧抽屉是否打开。
    pub(in crate::ui) plugin_sources_drawer_open: bool,
    /// 顶层插件页「官方目录」右侧抽屉是否打开。
    pub(in crate::ui) plugin_catalog_drawer_open: bool,
    /// 插件安装前权限预览的异步请求序号（用于丢弃过期响应）。
    pub(in crate::ui) install_preview_request_id: u64,
    /// 正在后台加载安装前权限预览的插件 ID。
    pub(in crate::ui) install_preview_loading: Option<String>,
    /// 最近一次落盘完成态快照（驱动全局悬浮暂存台完成态 `Applied` 与快捷回滚）。
    pub(in crate::ui) last_applied_sync: Option<LastAppliedSyncNotice>,
    /// 全局规则上次落盘基线内容（用于一键撤销暂存还原 `AGENTS.md`）。
    pub(in crate::ui) synced_global_rules_content: String,
    /// 各 Agent 上次落盘时的 `AGENTS.md` 内容基线（用于逐 Agent 精准判定规则脏态与多 Agent 连续确认）。
    pub(in crate::ui) synced_rules_by_agent: BTreeMap<String, String>,
    /// 初始发现的默认 Agent 排序（供侧栏「恢复默认排序」使用）。
    pub(in crate::ui) default_agent_order: Vec<String>,
    /// 当前选中的 Agent 规范化短标识（如 `"claude"`）。
    pub selected_agent_id: Option<String>,
    /// 模型页当前打开的详情抽屉对应的密钥池名称。
    pub models_drawer_pool: Option<String>,
    /// 能力页当前选中的工具 ID 列表（支持单选与多选批量模式）。
    pub capabilities_selected_ids: Vec<String>,
    pub(in crate::ui) capabilities_selection_anchor: Option<String>,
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
    pub(in crate::ui) next_toast_id: u64,
    /// 真实事件亮起时间戳表（键为业务对象，值为 Unix 毫秒，1.4s 内以 `live` 色高亮）。
    pub(in crate::ui) event_lit: BTreeMap<String, u64>,
    pub(in crate::ui) prefs: DesktopPrefs,

    // ---- 五路扩展模块共享视图状态 ----
    // 工作台
    pub(in crate::ui) trace_drawer_open: bool,
    pub(in crate::ui) trace_filter: TraceFilter,
    pub(in crate::ui) expanded_trace_id: Option<String>,
    pub(in crate::ui) agents_probed_override: Option<bool>,
    pub(in crate::ui) demo_unprobed_agents: Vec<DemoAgent>,
    // 能力页
    pub(in crate::ui) search_drawer_open: bool,
    pub(in crate::ui) intake_drawer: Option<IntakeDraftState>,
    // 模型页
    pub(in crate::ui) advanced_routing_drawer_open: bool,
    pub(in crate::ui) custom_provider_drawer: Option<CustomProviderDraft>,
    pub(in crate::ui) oauth_flow: Option<OAuthFlowState>,
    // 系统抽屉
    pub(in crate::ui) sync_snapshot_export: Option<String>,
    pub(in crate::ui) sync_snapshot_import_status: Option<Result<String, String>>,
    pub(in crate::ui) selected_log_level: Option<String>,
    pub(in crate::ui) log_search_query: String,
    pub(in crate::ui) selected_plugin_ui_id: Option<String>,
    // 同步 Diff / 外部漂移（Drift）
    pub(in crate::ui) sync_drift_path: Option<String>,
    pub(in crate::ui) sync_drift_skip_paths: BTreeSet<String>,
    pub(in crate::ui) sync_drift_overwrite_paths: BTreeSet<String>,
    // 双入口上下文总线与跨抽屉动效协同
    pub(in crate::ui) intake_origin_agent: Option<String>,
    pub(in crate::ui) focus_intake_tab: Option<NavTab>,
    pub(in crate::ui) newly_added_highlight_id: Option<String>,
    pub(in crate::ui) system_drawer_instant_swap: bool,
    pub(in crate::ui) queued_paste_payload: Option<String>,

    // ---- 核心领域数据 ----
    pub(in crate::ui) gateway_status: Option<GatewayStatus>,
    pub(in crate::ui) agents: Vec<DemoAgent>,
    pub(in crate::ui) local_agent_ids: Vec<String>,
    pub(in crate::ui) capability_plugins: Vec<CapabilityPlugin>,
    pub(in crate::ui) provider_descriptors: Vec<ProviderDescriptorInfo>,
    pub(in crate::ui) provider_capabilities: Vec<ProviderCapabilityInfo>,
    pub(in crate::ui) provider_models: ProviderModelsResponse,
    pub(in crate::ui) provider_models_refreshing: bool,
    pub(in crate::ui) detailed_models: Vec<InferenceModelItem>,
    pub(in crate::ui) keypools: Vec<PoolStatus>,
    pub(in crate::ui) key_meta: BTreeMap<(String, String, u64), DemoKeyMeta>,
    pub(in crate::ui) provider_quotas: ProviderQuotaResponse,
    pub(in crate::ui) provider_quotas_loading: bool,
    pub(in crate::ui) mcp_servers: Vec<McpServerInfo>,
    pub(in crate::ui) mcp_config: McpConfigDto,
    pub(in crate::ui) mcp_search: SearchConfigDto,
    pub(in crate::ui) web_search_policy: WebSearchPolicyDto,
    pub(in crate::ui) mcp_settings: serde_json::Value,
    pub(in crate::ui) mcp_test_results: BTreeMap<String, McpServerTestResult>,
    pub(in crate::ui) skills: Vec<DemoSkillMeta>,
    pub(in crate::ui) matrix_rows: Vec<MatrixRow>,
    /// 已写入各 Agent 原生配置文件的基线分配真值：`(norm_agent_id, capability, tool_id) -> bool`。
    pub(in crate::ui) synced_assignments: BTreeMap<(String, Capability, String), bool>,
    /// 已写入各 Agent 原生配置文件的同步策略基线（用于判断接管模式 / 默认模型是否真实发生变更）。
    pub(in crate::ui) synced_policies: BTreeMap<String, AgentSyncPolicy>,
    /// 尚未写入 Agent 原生配置的待同步变更清单（严格由 `matrix_rows` 与 `synced_assignments` 派生）。
    pub(in crate::ui) pending_assignments: Vec<PendingAssignmentChange>,
    pub(in crate::ui) eligibility: CapabilityEligibility,
    pub(in crate::ui) protocol_status: ProtocolStatus,
    pub(in crate::ui) pipeline_status: Option<PipelineStatus>,
    pub(in crate::ui) model_policy: ModelPolicyDto,
    pub(in crate::ui) router_config: RouterConfigDto,
    pub(in crate::ui) router_settings: serde_json::Value,
    pub(in crate::ui) provider_std_settings: serde_json::Value,
    pub(in crate::ui) global_rules: GlobalRulesSnapshot,
    pub(in crate::ui) raw_traces: Vec<RequestTrace>,
    pub(in crate::ui) trace_rows: Vec<TraceRow>,
    pub(in crate::ui) seen_trace_ids: BTreeSet<String>,
    pub(in crate::ui) pending_orrery_routes: Vec<RouteRequest>,
    pub(in crate::ui) next_route_seq: u64,

    // ---- 次级系统抽屉数据 ----
    pub(in crate::ui) local_plugins: LocalPluginsSnapshot,
    pub(in crate::ui) local_plugins_loaded: bool,
    pub(in crate::ui) remote_catalog: RemoteCatalogSnapshot,
    pub(in crate::ui) plugin_sources: Vec<SourceInfo>,
    pub(in crate::ui) catalog_syncing: bool,
    pub(in crate::ui) pending_approval: Option<ApprovalDialogModel>,
    pub(in crate::ui) plugin_ui_cache: BTreeMap<String, PluginUiEntry>,
    pub(in crate::ui) network_config: NetworkConfigDto,
    pub(in crate::ui) network_testing: bool,
    /// Live 模式下已发出、尚未收到结果的连通性测试（`mcp:{id}`、`peer:{id}`）。
    pub(in crate::ui) probing: BTreeSet<String>,
    pub(in crate::ui) network_test_result: Option<Result<NetworkTestResultDto, String>>,
    pub(in crate::ui) log_files: Vec<LogFileInfo>,
    pub(in crate::ui) log_tail_loading: bool,
    pub(in crate::ui) log_tail: Option<(String, String)>,
    pub(in crate::ui) logs: Vec<LogEntry>,
    pub(in crate::ui) storage: Option<StorageStats>,
    pub(in crate::ui) sync_status: SyncStatus,
    pub(in crate::ui) generated_sync_key: Option<String>,
    pub(in crate::ui) peers: Vec<PeerInfo>,
    pub(in crate::ui) api_keys: Vec<KeySummary>,
    pub(in crate::ui) admin_keys: Vec<KeySummary>,
    pub(in crate::ui) zone_profiles: Vec<ZoneProfile>,
    pub(in crate::ui) issued_key_banner: Option<IssuedKeyBanner>,
    pub(in crate::ui) autostart: bool,
    pub(in crate::ui) ota: Option<OtaSnapshot>,
    pub(in crate::ui) install_info: Option<InstallInfo>,

    // ---- 离线演示专用夹具与回滚快照 ----
    pub(in crate::ui) demo_previews: BTreeMap<String, Preview>,
    pub(in crate::ui) demo_rollback_snapshots: BTreeMap<(String, String), DemoRollbackSnapshot>,
    pub(in crate::ui) demo_snapshot_seq: u64,
    pub(in crate::ui) demo_quota_refresh_seq: u64,
    pub(in crate::ui) demo_mcp_registry: Vec<mcp_registry::Listing>,
    pub(in crate::ui) demo_skills_search: Vec<skills_discovery::SearchHit>,
    pub(in crate::ui) demo_sample_skill_review: Option<Arc<skills_discovery::Review>>,
    pub(in crate::ui) demo_sample_approval: Option<ApprovalDialogModel>,
    pub(in crate::ui) demo_sync_snapshot_json: String,
    pub(in crate::ui) demo_drift_paths: BTreeMap<String, String>,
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
    pub(in crate::ui) model: DesktopModel,
    pub(in crate::ui) command_tx: Option<UnboundedSender<Command>>,
    pub(in crate::ui) _drain_task: Option<Task<()>>,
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
