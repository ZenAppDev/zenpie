//! `DesktopModel` 基础只读查询与共享视图状态访问器。

use std::collections::BTreeSet;

use zenpie_api::{
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpConfigDto, McpServerInfo,
    McpServerTestResult, ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, PeerInfo,
    PipelineStatus, PoolStatus, ProtocolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderModelsResponse, ProviderQuotaResponse, RouterConfigDto, SearchConfigDto, SourceInfo,
    Status as GatewayStatus, StorageStats, SyncStatus, ZoneProfile,
};

use super::helpers::current_unix_ms;
use super::{
    CapabilityPluginStatus, CustomProviderDraft, DesktopModel, IntakeDraftState, OAuthFlowState,
    PluginUiEntry, RuntimeConsoleTab, StoreMode, TraceFilter,
};
use crate::agent_sync::{AgentSyncPolicy, GlobalRulesSnapshot};
use crate::demo::{
    CapabilityEligibility, DemoAgent, DemoKeyMeta, DemoSkillMeta, PendingAssignmentChange,
    normalize_agent_id,
};
use crate::federation::TraceRow;
use crate::matrix::MatrixRow;
use crate::plugins::{ApprovalDialogModel, LocalPluginsSnapshot, RemoteCatalogSnapshot};
use crate::prefs::DesktopPrefs;
use crate::session::{IssuedKeyBanner, OtaSnapshot};
use crate::ui::shell::NavTab;
use crate::win_install::InstallInfo;

impl DesktopModel {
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

    /// 联网搜索源配置。
    pub fn mcp_search(&self) -> &SearchConfigDto {
        &self.mcp_search
    }

    /// 推理期联网搜索策略（`auto / native_only / emulate / off`）。
    pub fn web_search_policy(&self) -> &zenpie_api::WebSearchPolicyDto {
        &self.web_search_policy
    }

    /// 返回 `WebSearchMode` 的正式中文标签。
    pub const fn web_search_mode_label(mode: zenpie_api::WebSearchMode) -> &'static str {
        match mode {
            zenpie_api::WebSearchMode::Auto => "自动",
            zenpie_api::WebSearchMode::NativeOnly => "仅模型原生",
            zenpie_api::WebSearchMode::Emulate => "网关模拟",
            zenpie_api::WebSearchMode::Off => "关闭",
            _ => "自动",
        }
    }

    /// 指定远程 MCP 服务的最近一次连通性测试结果。
    pub fn mcp_test_result(&self, server_id: &str) -> Option<&McpServerTestResult> {
        self.mcp_test_results.get(server_id)
    }

    /// 指定能力插件的本机安装与启用状态（用于空态与反射工具引导）。
    pub fn capability_plugin_status(&self, plugin_id: &str) -> CapabilityPluginStatus {
        if !self.local_plugins_loaded {
            return CapabilityPluginStatus::Unknown;
        }
        match self
            .local_plugins
            .installed
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(plugin_id))
        {
            Some(row) if row.active => CapabilityPluginStatus::Active,
            Some(row) if !row.enabled => CapabilityPluginStatus::Disabled,
            Some(_) => CapabilityPluginStatus::NeedsAttention,
            None => CapabilityPluginStatus::NotInstalled,
        }
    }

    /// 按槽位优先检查实际承载插件的状态（尊重第三方独占槽位插件），无匹配时回退至默认官方插件 ID。
    pub fn capability_slot_status(
        &self,
        slot: &str,
        fallback_plugin_id: &str,
    ) -> (CapabilityPluginStatus, String) {
        if !self.local_plugins_loaded {
            return (
                CapabilityPluginStatus::Unknown,
                fallback_plugin_id.to_string(),
            );
        }
        let slot_plugins: Vec<_> = self
            .local_plugins
            .installed
            .iter()
            .filter(|p| p.slots.iter().any(|s| s.eq_ignore_ascii_case(slot)))
            .collect();
        if let Some(active) = slot_plugins.iter().find(|p| p.active) {
            return (CapabilityPluginStatus::Active, active.id.clone());
        }
        if let Some(installed) = slot_plugins
            .iter()
            .find(|p| p.id.eq_ignore_ascii_case(fallback_plugin_id))
            .or_else(|| slot_plugins.first())
        {
            let status = if !installed.enabled {
                CapabilityPluginStatus::Disabled
            } else {
                CapabilityPluginStatus::NeedsAttention
            };
            return (status, installed.id.clone());
        }
        (
            self.capability_plugin_status(fallback_plugin_id),
            fallback_plugin_id.to_string(),
        )
    }

    /// MCP Hub 是否已安装并启用。
    pub fn is_mcp_enabled(&self) -> bool {
        self.gateway_status
            .as_ref()
            .map_or(self.mcp_config.enabled, |s| s.mcp_enabled)
    }

    /// Skills Hub 是否已安装并启用。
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

    /// 已配置的插件索引订阅源列表。
    pub fn plugin_sources(&self) -> &[SourceInfo] {
        &self.plugin_sources
    }

    /// 顶层插件页「订阅源管理」右侧抽屉是否处于打开态。
    pub const fn is_plugin_sources_drawer_open(&self) -> bool {
        self.plugin_sources_drawer_open
    }

    /// 正在加载安装前权限预览的插件 ID（若有）。
    pub fn install_preview_loading(&self) -> Option<&str> {
        self.install_preview_loading.as_deref()
    }

    /// 插件页「官方目录」抽屉是否打开。
    pub const fn is_plugin_catalog_drawer_open(&self) -> bool {
        self.plugin_catalog_drawer_open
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

    /// 指定目标（`mcp:{id}`、`peer:{id}`）的连通性测试是否还在等结果。
    pub fn is_probing(&self, key: &str) -> bool {
        self.probing.contains(key)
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

    /// 全局界面字号缩放百分比（90% – 125%）。
    #[inline]
    pub fn ui_scale_percent(&self) -> u16 {
        crate::prefs::normalize_ui_scale_percent(self.prefs.ui_scale_percent)
    }

    /// 当前界面字号缩放对应的窗口根 `rem` 像素大小。
    #[inline]
    pub fn ui_scale_rem_px(&self) -> f32 {
        self.prefs.ui_scale_rem_px()
    }
}
