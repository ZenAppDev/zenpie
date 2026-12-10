//! 实时运行态数据模型（`LiveMatrix`）、后台会话订阅、窗口几何持久化与公共格式化工具。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    InferenceModelItem, KeySummary, LogEntry, LogFileInfo, McpServerInfo, McpServerTestResult,
    MiddlewareBinding, ModelPolicyDto, NetworkConfigDto, NetworkTestResultDto, ObserverBinding,
    PeerInfo, PipelineConfig, PipelineStatus, PluginUiDescribe, PoolStatus, ProtocolStatus,
    ProviderCapabilityInfo, ProviderDescriptorInfo, ProviderModelsResponse, ProviderQuotaResponse,
    RouterConfigDto, StatusView, StorageStats, SyncStatus, WebSearchPolicyDto, ZoneProfile,
};
use zenpie_x::ota::UpdateState;

use super::*;
use crate::agent_sync::GlobalRulesSnapshot;
use crate::federation::TraceRow;
use crate::matrix::MatrixRow;
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, RemoteCatalogSnapshot, RemoveConfirmModel,
};
use crate::prefs::DesktopPrefs;
use crate::session::{
    self, Command, IssuedKeyBanner, LiveAgentRow, LiveOverview, OtaSnapshot, Update,
};
use crate::win_install::InstallInfo;

/// 逐行 Diff 的行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffKind {
    Context,
    Removed,
    Added,
}

/// 逐行 Diff 的一行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DiffLine {
    pub(super) kind: DiffKind,
    pub(super) text: String,
}

/// 基于 LCS 计算 `before` 与 `after` 的真实逐行增删对比（超出行数保护上限时回退为整块替换）。
pub(super) fn unified_diff_lines(before: Option<&str>, after: Option<&str>) -> Vec<DiffLine> {
    let old: Vec<&str> = before.map(|s| s.lines().collect()).unwrap_or_default();
    let new: Vec<&str> = after.map(|s| s.lines().collect()).unwrap_or_default();
    if old == new {
        return Vec::new();
    }
    const MAX_LCS_LINES: usize = 400;
    if old.len() > MAX_LCS_LINES || new.len() > MAX_LCS_LINES {
        let mut out = Vec::with_capacity(old.len() + new.len());
        for l in old {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: l.to_string(),
            });
        }
        for l in new {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: l.to_string(),
            });
        }
        return out;
    }
    let m = old.len();
    let n = new.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old[i] == new[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if old[i] == new[j] {
            out.push(DiffLine {
                kind: DiffKind::Context,
                text: old[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: old[i].to_string(),
            });
            i += 1;
        } else {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: new[j].to_string(),
            });
            j += 1;
        }
    }
    while i < m {
        out.push(DiffLine {
            kind: DiffKind::Removed,
            text: old[i].to_string(),
        });
        i += 1;
    }
    while j < n {
        out.push(DiffLine {
            kind: DiffKind::Added,
            text: new[j].to_string(),
        });
        j += 1;
    }
    out
}

/// 命令面板动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PaletteAction {
    Goto(PageId),
    ToggleTheme,
    SetThemePreset(ThemePreset),
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleHideAccounts,
    ToggleSidebar,
    RefreshPlugins,
    CheckUpdates,
}

/// 命令面板候选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PaletteItem {
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) keywords: String,
    pub(super) action: PaletteAction,
}

/// 按关键词（不区分大小写、多词 AND 匹配）过滤命令面板条目。
pub(super) fn filter_palette_items(query: &str, items: &[PaletteItem]) -> Vec<PaletteItem> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        return items.to_vec();
    }
    items
        .iter()
        .filter(|item| {
            let hay = format!(
                "{} {} {}",
                item.title.to_lowercase(),
                item.subtitle.to_lowercase(),
                item.keywords.to_lowercase()
            );
            terms.iter().all(|t| hay.contains(t))
        })
        .cloned()
        .collect()
}

pub(super) type RowKey = (String, String);

pub(super) fn row_key(row: &MatrixRow) -> RowKey {
    (row.plugin_id.clone(), row.assignment.id.clone())
}

pub(super) fn pipeline_status_to_config(status: &PipelineStatus) -> PipelineConfig {
    PipelineConfig {
        middlewares: status
            .middlewares
            .iter()
            .map(|m| MiddlewareBinding {
                plugin_id: m.plugin_id.clone(),
                enabled: m.enabled,
                surfaces: m.surfaces.clone(),
                on_error: m.on_error,
                timeout_ms: m.timeout_ms,
            })
            .collect(),
        observers: status
            .observers
            .iter()
            .map(|o| ObserverBinding {
                plugin_id: o.plugin_id.clone(),
                enabled: o.enabled,
                events: o.events.clone(),
                queue_capacity: o.queue_capacity,
                flush_interval_secs: o.flush_interval_secs,
                timeout_ms: o.timeout_ms,
            })
            .collect(),
    }
}

#[derive(Debug)]
pub(super) struct LiveMatrix {
    pub(super) tx: UnboundedSender<Command>,
    pub(super) rows: Vec<MatrixRow>,
    pub(super) agents: Vec<String>,
    pub(super) selected: BTreeMap<String, String>,
    pub(super) drafts: BTreeMap<RowKey, MatrixRow>,
    /// Skills 批量勾选集合（供「全选 / 一键应用默认配置」使用）。
    pub(super) skills_checked: BTreeSet<String>,
    pub(super) overview: Option<LiveOverview>,
    pub(super) keypools: Vec<PoolStatus>,
    /// 全部活跃供应商插件声明的供应商与认证能力（即使尚未配置任何 Key 也展示）。
    pub(super) providers: Vec<ProviderDescriptorInfo>,
    /// Extended provider capability descriptors including generic `extra_pools` & protocols.
    #[allow(dead_code)]
    pub(super) provider_capabilities: Vec<ProviderCapabilityInfo>,
    /// 供应商模型目录 SWR 缓存快照（支持自动与手动刷新）。
    pub(super) provider_models: ProviderModelsResponse,
    /// Global & per-agent context window cap and reasoning effort policy.
    #[allow(dead_code)]
    pub(super) model_policy: ModelPolicyDto,
    /// Global & per-provider gateway WebSearch handling policy (`GET/PUT /api/v1/web-search/policy`).
    pub(super) web_search_policy: WebSearchPolicyDto,
    /// Enriched `/v1/models` entries with provider origins, capped limits, and reasoning efforts.
    #[allow(dead_code)]
    pub(super) detailed_models: Vec<InferenceModelItem>,
    /// 是否正在手动拉取上游供应商最新模型目录。
    pub(super) provider_models_refreshing: bool,
    /// 「模型与路由」页子标签（`0 = 供应商与凭据池`、`1 = 路由与默认模型`）。
    pub(super) models_tab: usize,
    /// 已接入的远程 MCP 服务及其脱敏鉴权头与 KeyPool 状态。
    pub(super) mcp_servers: Vec<McpServerInfo>,
    /// 当前激活 MCP 总控插件的 `default` 模块设置（用于读写联网搜索源等配置）。
    pub(super) mcp_settings: serde_json::Value,
    /// 各 MCP 服务的最近一次连通性测试结果。
    pub(super) mcp_test_results: BTreeMap<String, McpServerTestResult>,
    /// 待二次确认删除的 MCP 服务 id。
    pub(super) pending_delete_mcp: Option<String>,
    /// 当前激活路由插件（`router-core`）的 `default` 模块设置。
    pub(super) router_settings: serde_json::Value,
    /// Built-in Router typed configuration (`GET /api/v1/router`).
    #[allow(dead_code)]
    pub(super) router_config: RouterConfigDto,
    /// `provider-std` 插件的 `default` 模块设置（用于管理自定义 OpenAI/Anthropic/Gemini 实例）。
    pub(super) provider_std_settings: serde_json::Value,
    pub(super) peers: Vec<PeerInfo>,
    /// 本机推理面客户端 API Key 清单（仅元数据与安全域约束）。
    pub(super) api_keys: Vec<KeySummary>,
    /// 本机管理面 Admin Key 清单（仅元数据）。
    pub(super) admin_keys: Vec<KeySummary>,
    /// 本机安全域 Profile 策略清单。
    pub(super) zone_profiles: Vec<ZoneProfile>,
    /// 刚签发的一次性 API/管理 Key 明文展示横幅（点击“我已保存”即清除）。
    pub(super) issued_key: Option<IssuedKeyBanner>,
    pub(super) logs: Vec<LogEntry>,
    /// Persistent diagnostic log files under `~/.zenpie/logs/` (gateway + desktop).
    #[allow(dead_code)]
    pub(super) log_files: Vec<LogFileInfo>,
    /// Currently selected log file name in the log file browser.
    pub(super) selected_log_file: Option<String>,
    /// Last fetched tail text for `selected_log_file`.
    #[allow(dead_code)]
    pub(super) log_tail_content: String,
    /// Whether a log tail read is currently in flight.
    pub(super) log_tail_loading: bool,
    pub(super) traces: Vec<TraceRow>,
    /// Currently selected `request_id` for the Request Detail Sheet.
    pub(super) selected_trace_id: Option<String>,
    /// Live network/proxy configuration (`~/.zenpie/config/network.toml`).
    pub(super) network_config: NetworkConfigDto,
    /// Monotonic counter incremented each time `Update::NetworkConfig` arrives from the daemon.
    pub(super) network_config_seq: u64,
    /// Most recent proxy connectivity test outcome.
    pub(super) network_test_result: Option<Result<NetworkTestResultDto, String>>,
    /// Whether a proxy connectivity probe is currently in flight.
    pub(super) network_testing: bool,
    /// 供应商配额与余额快照（仅按需查询，绝不随 SSE 周期自动轮询）。
    pub(super) provider_quotas: Option<ProviderQuotaResponse>,
    /// 是否正在拉取供应商配额（刷新期间保留旧快照不闪空）。
    pub(super) provider_quotas_loading: bool,
    /// 后端 SSE 实时事件流当前是否已建立连接。
    pub(super) sse_connected: bool,
    /// 最近一次收到后端 SSE 监控推送的时间戳（Unix 秒）。
    pub(super) usage_last_refreshed: Option<u64>,
    pub(super) pipeline: PipelineStatus,
    pub(super) protocol: ProtocolStatus,
    pub(super) log_filter: usize,
    pub(super) autostart: bool,
    pub(super) ota: Option<OtaSnapshot>,
    /// 本机已安装插件与独占槽位（瞬时就绪，永不被远端拉取阻塞，11 规范 §4.3）。
    pub(super) local_plugins: Option<LocalPluginsSnapshot>,
    /// 远端仓库目录缓存（独立状态槽，后台 SWR 增量更新）。
    pub(super) remote_catalog: Option<RemoteCatalogSnapshot>,
    /// 远端索引是否正在后台同步中（仅切换按钮轻文案，不清空列表）。
    pub(super) catalog_syncing: bool,
    /// `~/.zenpie/` 存储与缓存空间占用统计。
    pub(super) storage: Option<StorageStats>,
    /// 跨设备同步状态（13 规范 §8.3）。
    pub(super) sync: Option<SyncStatus>,
    /// 刚生成的一次性 `SyncKey` 恢复口令（仅本地展示，点击隐藏即清除）。
    pub(super) generated_sync_key: Option<String>,
    /// 桌面端 UI 持久化偏好（`config/desktop.json`）。
    pub(super) prefs: DesktopPrefs,
    /// Plugin Center category sub-tab (`All / Provider / Agent / Middleware / Observer / Catalog`), synced with `prefs`.
    pub(super) selected_plugin_tab: PluginTab,
    /// Whether the first `Update::Snapshot` has arrived (guards `PageId::Capability(_)` fallback during cold-open).
    pub(super) snapshot_loaded: bool,
    /// One-shot agent plugin/tool ID to expand & highlight upon entering `PageId::Agents`.
    pub(super) pending_focus_agent: Option<String>,
    /// One-shot flag to open the global `AGENTS.md` editor sheet upon entering `PageId::Agents`.
    pub(super) pending_open_agents_md: bool,
    /// Authoritative active `Slot::Mcp` plugin flag (`Status.mcp_enabled`).
    pub(super) mcp_enabled: bool,
    /// Authoritative active `Slot::Skills` plugin flag (`LocalHost::active_skills_plugin().is_some()`).
    pub(super) skills_enabled: bool,
    /// Cached `zenpie-decl 1.1` describe metadata per plugin ID.
    pub(super) plugin_ui_cache: BTreeMap<String, PluginUiDescribe>,
    /// Cached `zenpie-decl 1.1` live `StatusView` snapshots per plugin ID.
    #[allow(dead_code)]
    pub(super) plugin_status_views: BTreeMap<String, StatusView>,
    /// Plugin IDs currently loading `ui-decl` metadata/views.
    pub(super) plugin_ui_loading: BTreeSet<String>,
    /// Last `ui-decl` load error message per plugin ID.
    #[allow(dead_code)]
    pub(super) plugin_ui_errors: BTreeMap<String, String>,
    /// Snapshot of Windows `~/.zenpie/bin` self-install & Desktop/Start Menu shortcut status.
    #[allow(dead_code)]
    pub(super) install_info: InstallInfo,
    pub(super) approval: Option<ApprovalDialogModel>,
    /// 插件卸载二次确认弹窗模型。
    pub(super) pending_remove: Option<RemoveConfirmModel>,
    pub(super) agent_rows: Vec<LiveAgentRow>,
    /// 全局受管指令规则（`~/.zenpie/config/AGENTS.md`）实时快照。
    pub(super) global_rules: GlobalRulesSnapshot,
    pub(super) agent_preview: Option<(String, zenpie_agent::Preview)>,
    pub(super) status: Status,
    pub(super) message: Option<String>,
}

impl LiveMatrix {
    pub(super) fn current(&self, plugin: &str) -> Option<&MatrixRow> {
        let mut rows = self.rows.iter().filter(|r| r.plugin_id == plugin);
        self.selected
            .get(plugin)
            .and_then(|id| rows.clone().find(|r| &r.assignment.id == id))
            .or_else(|| rows.next())
    }

    pub(super) fn edit(&mut self, plugin: &str, change: impl FnOnce(&mut MatrixRow)) {
        if let Some(current) = self.current(plugin).cloned() {
            let draft = self.drafts.entry(row_key(&current)).or_insert(current);
            change(draft);
        }
    }

    pub(super) fn plugin_update_count(&self) -> usize {
        self.local_plugins.as_ref().map_or(0, |s| s.update_count)
    }

    pub(super) fn is_dirty(&self, saved: &MatrixRow) -> bool {
        self.drafts
            .get(&row_key(saved))
            .is_some_and(|draft| draft != saved)
    }
}

pub(super) const OTA_CHECKING_MESSAGE: &str = "正在检查客户端更新…";
const OTA_DOWNLOADING_MESSAGE: &str = "正在下载并校验更新包…";
const APPLIED_UPDATE_HINT_PREFIX: &str = "已更新到 v";

/// Duration after which a one-time post-update TopBar notice (`已更新到 vX.Y.Z`) auto-dismisses.
pub const APPLIED_NOTICE_AUTO_DISMISS: Duration = Duration::from_secs(8);

/// Returns `true` when `hint` is a one-time post-update notice (`已更新到 vX.Y.Z`).
pub(super) fn is_applied_update_hint(hint: &str) -> bool {
    hint.starts_with(APPLIED_UPDATE_HINT_PREFIX)
}

/// Clear `ota_hint` ONLY when it holds a one-time post-update notice (`已更新到 vX.Y.Z`).
///
/// Returns `true` when cleared, or `false` if already empty or replaced by an actionable hint
/// (`更新可用 v...`, `正在下载...`, `重启以更新`).
pub(super) fn dismiss_applied_ota_hint(ota_hint: &mut Option<String>) -> bool {
    if ota_hint.as_deref().is_some_and(is_applied_update_hint) {
        *ota_hint = None;
        true
    } else {
        false
    }
}

/// Recover live shell status after a startup/reconnect failure when fresh gateway data arrives.
pub(super) fn recover_startup_connection_status(
    status: &mut Status,
    message: &mut Option<String>,
    has_overview: bool,
) {
    if *status == Status::Idle || (*status == Status::Error && !has_overview) {
        *message = None;
    }
    *status = Status::Ok;
}

/// 将后台推送的 `OtaSnapshot` 同步至 UI 状态：
/// - 离开 `Checking` / `Downloading` 时立即清除顶栏瞬态进度文案，防止状态卡死；
/// - 同步 `ota_hint`：有新提示时更新，变为 `None` 时清除旧更新/下载提示，但保留启动对账产生的一次性「已更新到 vX.Y.Z」通知。
pub(super) fn apply_ota_update(
    ota_hint: &mut Option<String>,
    live_message: &mut Option<String>,
    live_ota: &mut Option<OtaSnapshot>,
    ota: OtaSnapshot,
) {
    if let Some(hint) = &ota.topbar_hint {
        *ota_hint = Some(hint.clone());
    } else {
        let preserve_applied_notice = ota_hint.as_deref().is_some_and(is_applied_update_hint);
        if !preserve_applied_notice {
            *ota_hint = None;
        }
    }

    let clear_transient_message = match live_message.as_deref() {
        Some(OTA_CHECKING_MESSAGE) => !matches!(ota.state, UpdateState::Checking),
        Some(OTA_DOWNLOADING_MESSAGE) => !matches!(ota.state, UpdateState::Downloading { .. }),
        _ => false,
    };
    if clear_transient_message {
        *live_message = None;
    }

    *live_ota = Some(ota);
}

pub(super) fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_synced_ago(ts: Option<u64>) -> String {
    let Some(ts) = ts else {
        return "尚未同步".into();
    };
    let elapsed = zenpie_x::now_unix_secs().saturating_sub(ts);
    if elapsed < 60 {
        "刚刚同步".into()
    } else if elapsed < 3600 {
        format!("上次同步：{} 分钟前", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("上次同步：{} 小时前", elapsed / 3600)
    } else {
        format!("上次同步：{} 天前", elapsed / 86_400)
    }
}

fn initial_install_info() -> InstallInfo {
    if let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
        return crate::win_install::windows_install_info(&dirs);
    }
    InstallInfo {
        bin_dir: std::path::PathBuf::new(),
        installed_exe: std::path::PathBuf::new(),
        current_exe: std::env::current_exe().ok(),
        running_from_install_dir: false,
        installed_exe_exists: false,
        desktop_shortcut: None,
        desktop_shortcut_exists: false,
        start_menu_shortcut: None,
        start_menu_shortcut_exists: false,
        portable_override: crate::win_install::is_no_install_env_active(),
    }
}

impl ShellView {
    /// 监听窗口尺寸、位置、最大化与系统深浅外观变更。
    pub fn observe_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.system_is_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        self.refresh_palette();
        self.sync_window_theme(window, cx);

        let sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.record_window_bounds(window, cx);
        });
        self.window_bounds_sub = Some(sub);

        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            let dark = matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            if this.system_is_dark != dark {
                this.system_is_dark = dark;
                if this.appearance_mode == AppearanceMode::System {
                    this.refresh_palette();
                    this.sync_window_theme(window, cx);
                    cx.notify();
                }
            }
        });
        self.window_appearance_sub = Some(appearance_sub);
    }

    fn record_window_bounds(&mut self, window: &Window, cx: &mut Context<Self>) {
        let wb = window.window_bounds();
        let (bounds, maximized) = match wb {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) => (b, true),
            WindowBounds::Fullscreen(b) => (b, true),
        };
        let w = f32::from(bounds.size.width).max(size::MIN_WINDOW.0);
        let h = f32::from(bounds.size.height).max(size::MIN_WINDOW.1);
        let x = f32::from(bounds.origin.x);
        let y = f32::from(bounds.origin.y);

        let Some(live) = &mut self.live else { return };
        let prev = &live.prefs.window;
        let unchanged = prev.maximized == maximized
            && (prev.width - w).abs() < 2.0
            && (prev.height - h).abs() < 2.0
            && prev.x.is_some_and(|px| (px - x).abs() < 2.0)
            && prev.y.is_some_and(|py| (py - y).abs() < 2.0);
        if unchanged {
            return;
        }
        live.prefs.window.maximized = maximized;
        if !maximized {
            live.prefs.window.width = w;
            live.prefs.window.height = h;
            live.prefs.window.x = Some(x);
            live.prefs.window.y = Some(y);
        }
        // 拖动缩放窗口时 400ms 防抖写盘，避免每帧落盘
        self.bounds_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |this, _| {
                this.persist_prefs();
            });
        }));
    }

    /// 连接本机网关，通过纯事件驱动 SSE 订阅能力分配、插件中心、实时监控与状态变更（零前端轮询）。
    pub fn connect_local(&mut self, cx: &mut Context<Self>) {
        let (tx, mut updates) = session::connect();
        self.capabilities.clear();
        self.live = Some(LiveMatrix {
            tx,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            skills_checked: BTreeSet::new(),
            overview: None,
            keypools: vec![],
            providers: vec![],
            provider_capabilities: vec![],
            provider_models: ProviderModelsResponse::default(),
            model_policy: ModelPolicyDto::default(),
            web_search_policy: WebSearchPolicyDto::default(),
            detailed_models: vec![],
            provider_models_refreshing: false,
            models_tab: usize::from(self.page == PageId::Routing),
            mcp_servers: vec![],
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: serde_json::Value::Null,
            router_config: RouterConfigDto::default(),
            provider_std_settings: serde_json::Value::Null,
            peers: vec![],
            api_keys: vec![],
            admin_keys: vec![],
            zone_profiles: vec![],
            issued_key: None,
            logs: vec![],
            log_files: vec![],
            selected_log_file: None,
            log_tail_content: String::new(),
            log_tail_loading: false,
            traces: vec![],
            selected_trace_id: None,
            network_config: NetworkConfigDto::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_loading: false,
            sse_connected: false,
            usage_last_refreshed: None,
            pipeline: PipelineStatus::default(),
            protocol: ProtocolStatus::default(),
            log_filter: 0,
            autostart: false,
            ota: None,
            local_plugins: None,
            remote_catalog: None,
            catalog_syncing: false,
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: DesktopPrefs::default(),
            selected_plugin_tab: PluginTab::All,
            snapshot_loaded: false,
            pending_focus_agent: None,
            pending_open_agents_md: false,
            mcp_enabled: false,
            skills_enabled: false,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            install_info: initial_install_info(),
            approval: None,
            pending_remove: None,
            agent_rows: vec![],
            global_rules: GlobalRulesSnapshot::default(),
            agent_preview: None,
            status: Status::Idle,
            message: Some("正在连接网关…".into()),
        });
        self.rebuild_nav();
        self.on_page_entered();

        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.recv().await {
                if this
                    .update(cx, |this, cx| {
                        let Some(live) = &mut this.live else { return };
                        match update {
                            Update::Snapshot(caps, rows, agents) => {
                                this.capabilities = caps;
                                live.rows = rows;
                                live.agents = agents;
                                live.snapshot_loaded = true;
                                // 清除初始连接或启动重试失败残留的状态提示，不覆盖已连接后用户操作产生的错误提示
                                recover_startup_connection_status(
                                    &mut live.status,
                                    &mut live.message,
                                    live.overview.is_some(),
                                );
                                this.rebuild_nav();
                            }
                            Update::Overview(ov) => {
                                live.mcp_enabled = ov.status.mcp_enabled;
                                live.skills_enabled = ov.status.skills_enabled;
                                live.web_search_policy.mode = ov.status.web_search_mode;
                                live.overview = Some(ov);
                                this.rebuild_nav();
                            }
                            Update::KeyPools(pools) => {
                                live.keypools = pools;
                            }
                            Update::Providers(providers) => {
                                live.providers = providers;
                            }
                            Update::ProviderCapabilities(caps) => {
                                live.provider_capabilities = caps;
                            }
                            Update::ProviderModels(models) => {
                                live.provider_models = models;
                            }
                            Update::ProviderModelsRefreshing(loading) => {
                                live.provider_models_refreshing = loading;
                            }
                            Update::McpServers(servers) => {
                                live.mcp_servers = servers;
                                live.pending_delete_mcp = None;
                            }
                            Update::McpSettings(settings) => {
                                live.mcp_settings = settings;
                            }
                            Update::McpServerTested(res) => {
                                live.mcp_test_results.insert(res.id.clone(), res);
                            }
                            Update::RouterSettings(settings) => {
                                live.router_settings = settings;
                            }
                            Update::RouterConfig(cfg) => {
                                live.router_config = cfg;
                            }
                            Update::ProviderStdSettings(settings) => {
                                live.provider_std_settings = settings;
                            }
                            Update::ModelPolicy(policy) => {
                                live.model_policy = policy;
                            }
                            Update::WebSearchPolicy(policy) => {
                                live.web_search_policy = policy;
                            }
                            Update::DetailedModels(models) => {
                                live.detailed_models = models;
                            }
                            Update::NetworkConfig(cfg) => {
                                live.network_config = cfg;
                                live.network_config_seq = live.network_config_seq.wrapping_add(1);
                            }
                            Update::NetworkTesting(testing) => {
                                live.network_testing = testing;
                            }
                            Update::NetworkTestResult(res) => {
                                live.network_test_result = Some(res);
                            }
                            Update::LogFiles(files) => {
                                let auto_file = (this.page == PageId::Logs
                                    && live.selected_log_file.is_none()
                                    && !live.log_tail_loading)
                                    .then(|| files.first().map(|f| f.name.clone()))
                                    .flatten();
                                live.log_files = files;
                                if let Some(file) = auto_file {
                                    live.selected_log_file = Some(file.clone());
                                    live.log_tail_loading = true;
                                    let _ = live.tx.send(Command::LoadLogTail { file, lines: 200 });
                                }
                            }
                            Update::LogTailLoading(loading) => {
                                live.log_tail_loading = loading;
                            }
                            Update::LogTail { file, content } => {
                                live.selected_log_file = Some(file);
                                live.log_tail_content = content;
                            }
                            Update::PluginUiLoading { plugin_id, loading } => {
                                if loading {
                                    live.plugin_ui_loading.insert(plugin_id);
                                } else {
                                    live.plugin_ui_loading.remove(&plugin_id);
                                }
                            }
                            Update::PluginUiLoaded {
                                plugin_id,
                                describe,
                                status_view,
                                error,
                            } => {
                                if let Some(desc) = describe {
                                    live.plugin_ui_cache.insert(plugin_id.clone(), desc);
                                }
                                if let Some(view) = status_view {
                                    live.plugin_status_views.insert(plugin_id.clone(), view);
                                }
                                match error {
                                    Some(err) => {
                                        live.plugin_ui_errors.insert(plugin_id, err);
                                    }
                                    None => {
                                        live.plugin_ui_errors.remove(&plugin_id);
                                    }
                                }
                            }
                            Update::InstallInfo(info) => {
                                live.install_info = info;
                            }
                            Update::Peers(peers) => {
                                live.peers = peers;
                            }
                            Update::ApiKeys(keys) => {
                                live.api_keys = keys;
                            }
                            Update::AdminKeys(keys) => {
                                live.admin_keys = keys;
                            }
                            Update::ZoneProfiles(profiles) => {
                                live.zone_profiles = profiles;
                            }
                            Update::IssuedKey(banner) => {
                                live.issued_key = Some(banner);
                            }
                            Update::Logs(logs) => {
                                live.logs = logs;
                                live.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
                            }
                            Update::Traces(traces) => {
                                live.traces = traces;
                                live.usage_last_refreshed = Some(zenpie_x::now_unix_secs());
                            }
                            Update::ProviderQuotas(quotas) => {
                                live.provider_quotas = Some(quotas);
                            }
                            Update::ProviderQuotasLoading(loading) => {
                                live.provider_quotas_loading = loading;
                            }
                            Update::Pipeline(pipeline) => {
                                live.pipeline = pipeline;
                            }
                            Update::Protocol(protocol) => {
                                live.protocol = protocol;
                            }
                            Update::Autostart(enabled) => {
                                live.autostart = enabled;
                            }
                            Update::Ota(ota) => {
                                let prev_hint = this.ota_hint.clone();
                                apply_ota_update(
                                    &mut this.ota_hint,
                                    &mut live.message,
                                    &mut live.ota,
                                    ota,
                                );
                                if this.ota_hint != prev_hint
                                    && this.ota_hint.as_deref().is_some_and(is_applied_update_hint)
                                {
                                    this.ota_hint_dismiss_pending = true;
                                }
                                this.ensure_ota_dismiss_timer(cx);
                            }
                            Update::QuitApp => {
                                cx.quit();
                                return;
                            }
                            Update::Saved(row) => {
                                let id = row_key(&row);
                                if live.drafts.get(&id) == Some(&row) {
                                    live.drafts.remove(&id);
                                }
                                if let Some(saved) = live.rows.iter_mut().find(|r| row_key(r) == id)
                                {
                                    *saved = row;
                                } else {
                                    live.rows.push(row);
                                }
                                live.message = Some("分配已保存".into());
                            }
                            Update::SavedBatch(rows) => {
                                let count = rows.len();
                                for row in rows {
                                    let id = row_key(&row);
                                    live.drafts.remove(&id);
                                    if let Some(saved) =
                                        live.rows.iter_mut().find(|r| row_key(r) == id)
                                    {
                                        *saved = row;
                                    } else {
                                        live.rows.push(row);
                                    }
                                }
                                live.message = Some(format!("已批量更新 {count} 项配置"));
                            }
                            Update::LocalPlugins(local) => {
                                live.local_plugins = Some(local);
                            }
                            Update::RemoteCatalog(remote) => {
                                live.remote_catalog = Some(remote);
                            }
                            Update::CatalogSyncing(syncing) => {
                                live.catalog_syncing = syncing;
                            }
                            Update::Storage(stats) => {
                                live.storage = Some(stats);
                            }
                            Update::Sync(sync) => {
                                live.sync = Some(sync);
                            }
                            Update::GeneratedSyncKey(phrase) => {
                                live.generated_sync_key = Some(phrase);
                            }
                            Update::DesktopPrefs(prefs) => {
                                live.selected_plugin_tab = prefs.plugin_filter_tab;
                                live.selected = prefs.selections.clone();
                                let snapshot_prefs = prefs.clone();
                                live.prefs = prefs;
                                this.hydrate_prefs(&snapshot_prefs);
                            }
                            Update::Approval(dialog) => {
                                live.approval = Some(dialog);
                            }
                            Update::Agents(rows) => {
                                let snaps: BTreeMap<String, String> = live
                                    .agent_rows
                                    .iter()
                                    .filter_map(|r| {
                                        r.last_snapshot
                                            .as_ref()
                                            .map(|s| (r.plugin_id.clone(), s.clone()))
                                    })
                                    .collect();
                                live.agent_rows = rows
                                    .into_iter()
                                    .map(|mut r| {
                                        if r.last_snapshot.is_none() {
                                            r.last_snapshot = snaps.get(&r.plugin_id).cloned();
                                        }
                                        r
                                    })
                                    .collect();
                            }
                            Update::GlobalRules(snap) => {
                                live.global_rules = snap;
                            }
                            Update::AgentPreview { plugin_id, preview } => {
                                live.agent_preview = Some((plugin_id, preview));
                            }
                            Update::AgentSynced {
                                plugin_id,
                                snapshot,
                            } => {
                                live.agent_preview = None;
                                if let Some(r) = live
                                    .agent_rows
                                    .iter_mut()
                                    .find(|r| r.plugin_id == plugin_id)
                                {
                                    r.last_snapshot = Some(snapshot);
                                }
                            }
                            Update::ZedCredentials(cred) => {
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
                                        let _ = this.update(cx, |this, cx| {
                                            if let Some(live) = &mut this.live {
                                                live.message = Some(format!(
                                                    "同步 Zed 系统钥匙串失败（可在 Zed LLM 设置中手动填入 API Key）：{err}"
                                                ));
                                            }
                                            cx.notify();
                                        });
                                    }
                                })
                                .detach();
                            }
                            Update::SseConnected(connected) => {
                                live.sse_connected = connected;
                                if connected && live.status != Status::Ok {
                                    recover_startup_connection_status(
                                        &mut live.status,
                                        &mut live.message,
                                        live.overview.is_some(),
                                    );
                                }
                            }
                            Update::Notice(msg) => {
                                live.approval = None;
                                live.pending_remove = None;
                                live.status = Status::Ok;
                                live.message = Some(msg);
                            }
                            Update::Error(message) => {
                                live.status = Status::Error;
                                live.message = Some(message);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Return the currently displayed page (used to preserve navigation state across hide-to-tray).
    pub fn current_page(&self) -> PageId {
        self.page.clone()
    }

    /// Flush window bounds + preferences and cleanly stop the main-window background session
    /// before destroying the main GPUI window to enter low-memory tray-idle mode.
    pub fn prepare_hide_to_tray(&mut self, window: &Window) -> PageId {
        let wb = window.window_bounds();
        let (bounds, maximized) = match wb {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) => (b, true),
            WindowBounds::Fullscreen(b) => (b, true),
        };
        let w = f32::from(bounds.size.width).max(size::MIN_WINDOW.0);
        let h = f32::from(bounds.size.height).max(size::MIN_WINDOW.1);
        let x = f32::from(bounds.origin.x);
        let y = f32::from(bounds.origin.y);

        self.bounds_save_task = None;
        self.ota_hint_dismiss_task = None;
        self.ota_hint_dismiss_pending = false;
        self.font_download_task = None;
        self.downloading_fonts.clear();
        self.drop_window_subviews();
        if let Some(live) = &mut self.live {
            live.prefs.window.maximized = maximized;
            if !maximized {
                live.prefs.window.width = w;
                live.prefs.window.height = h;
                live.prefs.window.x = Some(x);
                live.prefs.window.y = Some(y);
            }
        }
        // Enqueue prefs save BEFORE CloseForTray so FIFO ordering flushes desktop.json cleanly.
        self.persist_prefs();
        if let Some(live) = &self.live {
            let _ = live.tx.send(Command::CloseForTray);
        }
        self.page.clone()
    }

    /// 将当前主题、字体、缩放、侧栏、隐私、页面与窗口几何异步写入 `config/desktop.json`（不阻塞渲染帧）。
    pub(super) fn persist_prefs(&mut self) {
        let theme_preset = self.theme_preset;
        let appearance_mode = self.appearance_mode;
        let accent = self.accent;
        let ui_font = self.ui_font.clone();
        let mono_font = self.mono_font.clone();
        let text_scale = self.text_scale;
        let close_to_tray = self.close_to_tray;
        let reduce_motion = self.reduce_motion;
        let hide_accounts = self.hide_accounts;
        let sidebar_collapsed = self.sidebar_collapsed;
        let page = self.page.clone();
        if let Some(live) = &mut self.live {
            live.prefs.theme_preset = theme_preset;
            live.prefs.appearance_mode = appearance_mode;
            live.prefs.accent = accent;
            live.prefs.ui_font = ui_font;
            live.prefs.mono_font = mono_font;
            live.prefs.text_scale = text_scale;
            live.prefs.close_to_tray = close_to_tray;
            live.prefs.reduce_motion = reduce_motion;
            live.prefs.hide_accounts = hide_accounts;
            live.prefs.sidebar_collapsed = sidebar_collapsed;
            live.prefs.set_last_page(&page);
            live.prefs.plugin_filter_tab = live.selected_plugin_tab;
            live.prefs.selections = live.selected.clone();
            let _ = live.tx.send(Command::SaveDesktopPrefs(live.prefs.clone()));
        }
    }
}

#[cfg(test)]
impl LiveMatrix {
    pub(in crate::ui) fn new_for_test() -> (Self, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let live = Self {
            tx,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            skills_checked: BTreeSet::new(),
            overview: None,
            keypools: vec![],
            providers: vec![],
            provider_capabilities: vec![],
            provider_models: Default::default(),
            model_policy: Default::default(),
            web_search_policy: Default::default(),
            detailed_models: vec![],
            provider_models_refreshing: false,
            models_tab: 0,
            mcp_servers: vec![],
            mcp_settings: serde_json::Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: serde_json::Value::Null,
            router_config: Default::default(),
            provider_std_settings: serde_json::Value::Null,
            peers: vec![],
            api_keys: vec![],
            admin_keys: vec![],
            zone_profiles: vec![],
            issued_key: None,
            logs: vec![],
            log_files: vec![],
            selected_log_file: None,
            log_tail_content: String::new(),
            log_tail_loading: false,
            traces: vec![],
            selected_trace_id: None,
            network_config: Default::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_loading: false,
            sse_connected: false,
            usage_last_refreshed: None,
            pipeline: Default::default(),
            protocol: Default::default(),
            log_filter: 0,
            autostart: false,
            ota: None,
            local_plugins: None,
            remote_catalog: None,
            catalog_syncing: false,
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: Default::default(),
            selected_plugin_tab: PluginTab::All,
            snapshot_loaded: false,
            pending_focus_agent: None,
            pending_open_agents_md: false,
            mcp_enabled: true,
            skills_enabled: false,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            install_info: initial_install_info(),
            approval: None,
            pending_remove: None,
            agent_rows: vec![],
            global_rules: Default::default(),
            agent_preview: None,
            status: Status::Ok,
            message: None,
        };
        (live, rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn unified_diff_computes_added_removed_and_context_lines() {
        let before = "line1\nold_url = \"http://old\"\nline3\n";
        let after = "line1\nnew_url = \"http://127.0.0.1:3625\"\nline3\nextra = true\n";
        let lines = unified_diff_lines(Some(before), Some(after));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Context,
            text: "line1".into(),
        }));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Removed,
            text: "old_url = \"http://old\"".into(),
        }));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Added,
            text: "new_url = \"http://127.0.0.1:3625\"".into(),
        }));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Added,
            text: "extra = true".into(),
        }));
        assert!(unified_diff_lines(Some(after), Some(after)).is_empty());
    }

    #[core::prelude::v1::test]
    fn palette_filter_matches_multi_term_case_insensitively() {
        let items = vec![
            PaletteItem {
                title: "供应商与模型".into(),
                subtitle: "管理供应商凭据池".into(),
                keywords: "models providers keypool".into(),
                action: PaletteAction::Goto(PageId::Providers),
            },
            PaletteItem {
                title: "检查客户端更新".into(),
                subtitle: "纯 Rust OTA".into(),
                keywords: "ota update check".into(),
                action: PaletteAction::CheckUpdates,
            },
        ];
        assert_eq!(filter_palette_items("", &items).len(), 2);
        let hits = filter_palette_items("OTA update", &items);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].action, PaletteAction::CheckUpdates);
        assert!(filter_palette_items("nonexistent", &items).is_empty());
    }

    fn sample_offer(version: &str) -> zenpie_x::ota::ReleaseOffer {
        zenpie_x::ota::ReleaseOffer {
            version: version.into(),
            tag: format!("v{version}"),
            asset_name: format!("zenpie-v{version}-x86_64-pc-windows-msvc.zip"),
            download_url: format!(
                "https://github.com/ZenAppDev/zenpie/releases/download/v{version}/zenpie-v{version}-x86_64-pc-windows-msvc.zip"
            ),
            checksum_url: format!(
                "https://github.com/ZenAppDev/zenpie/releases/download/v{version}/zenpie-v{version}-x86_64-pc-windows-msvc.zip.sha256"
            ),
            notes_url: None,
            is_zip: true,
        }
    }

    fn sample_prepared(version: &str) -> zenpie_x::ota::PreparedUpdate {
        zenpie_x::ota::PreparedUpdate {
            version: version.into(),
            manifest_path: std::path::PathBuf::from("manifest.json"),
            manifest: zenpie_x::ota::PendingManifest {
                version: version.into(),
                family: zenpie_x::ota::AssetFamily::Zenpie,
                entries: Vec::new(),
                relaunch_target: None,
                relaunch_args: vec!["--gui".into()],
            },
        }
    }

    fn snapshot(state: UpdateState, topbar_hint: Option<&str>) -> OtaSnapshot {
        OtaSnapshot {
            prefs: crate::updater::UpdatePreferences::default(),
            state,
            topbar_hint: topbar_hint.map(str::to_string),
            auto_disabled: false,
        }
    }

    #[core::prelude::v1::test]
    fn ota_update_clears_transient_checking_message_on_resolution() {
        let mut ota_hint = None;
        let mut live_message = Some(OTA_CHECKING_MESSAGE.to_string());
        let mut live_ota = None;

        // Checking 期间保留瞬态提示
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(UpdateState::Checking, None),
        );
        assert_eq!(live_message.as_deref(), Some(OTA_CHECKING_MESSAGE));

        // 转为 UpToDate 后立即清理「正在检查客户端更新…」
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(UpdateState::UpToDate, None),
        );
        assert_eq!(live_message, None);
        assert_eq!(ota_hint, None);

        // 转为 Available 后清理瞬态文案并更新顶栏提示
        live_message = Some(OTA_CHECKING_MESSAGE.to_string());
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(
                UpdateState::Available(sample_offer("0.4.1")),
                Some("更新可用 v0.4.1"),
            ),
        );
        assert_eq!(live_message, None);
        assert_eq!(ota_hint.as_deref(), Some("更新可用 v0.4.1"));

        // 转为 Failed 后清理瞬态文案并清除旧的更新可用顶栏提示
        live_message = Some(OTA_CHECKING_MESSAGE.to_string());
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(UpdateState::Failed("network timeout".into()), None),
        );
        assert_eq!(live_message, None);
        assert_eq!(ota_hint, None);
    }

    #[core::prelude::v1::test]
    fn ota_update_clears_downloading_message_and_preserves_applied_notice() {
        let mut ota_hint = Some("已更新到 v0.4.1".to_string());
        let mut live_message = Some("分配已保存".to_string());
        let mut live_ota = None;

        // 初始空提示不得覆盖启动对账的一次性「已更新到 vX.Y.Z」，也不得清空无关状态文案
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(UpdateState::UpToDate, None),
        );
        assert_eq!(ota_hint.as_deref(), Some("已更新到 v0.4.1"));
        assert_eq!(live_message.as_deref(), Some("分配已保存"));

        // Downloading 期间保留下载瞬态文案
        live_message = Some(OTA_DOWNLOADING_MESSAGE.to_string());
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(
                UpdateState::Downloading {
                    version: "0.4.2".into(),
                },
                Some("正在下载 v0.4.2…"),
            ),
        );
        assert_eq!(live_message.as_deref(), Some(OTA_DOWNLOADING_MESSAGE));
        assert_eq!(ota_hint.as_deref(), Some("正在下载 v0.4.2…"));

        // 转为 Ready 后立即清理下载瞬态文案并更新顶栏提示
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(
                UpdateState::Ready(sample_prepared("0.4.2")),
                Some("重启以更新"),
            ),
        );
        assert_eq!(live_message, None);
        assert_eq!(ota_hint.as_deref(), Some("重启以更新"));
    }

    #[core::prelude::v1::test]
    fn applied_update_notice_helper_only_dismisses_post_update_hints() {
        assert_eq!(APPLIED_NOTICE_AUTO_DISMISS, Duration::from_secs(8));

        assert!(is_applied_update_hint("已更新到 v0.4.5"));
        assert!(is_applied_update_hint("已更新到 v1.0.0-rc.1"));
        assert!(!is_applied_update_hint("更新可用 v0.4.6"));
        assert!(!is_applied_update_hint("正在下载 v0.4.6…"));
        assert!(!is_applied_update_hint("重启以更新"));
        assert!(!is_applied_update_hint(""));

        // Dismisses an applied notice cleanly.
        let mut hint = Some("已更新到 v0.4.5".to_string());
        assert!(dismiss_applied_ota_hint(&mut hint));
        assert_eq!(hint, None);
        // Second dismiss on None is a no-op.
        assert!(!dismiss_applied_ota_hint(&mut hint));

        // Never wipes out actionable OTA hints if they replaced the applied notice.
        for actionable in ["更新可用 v0.4.6", "正在下载 v0.4.6…", "重启以更新"] {
            let mut h = Some(actionable.to_string());
            assert!(!dismiss_applied_ota_hint(&mut h));
            assert_eq!(h.as_deref(), Some(actionable));
        }

        // Full lifecycle: applied notice survives UpToDate, then auto-dismisses; if replaced by
        // Available before dismissal, firing dismiss_applied_ota_hint keeps Available intact.
        let mut ota_hint = Some("已更新到 v0.4.5".to_string());
        let mut live_message = None;
        let mut live_ota = None;
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(UpdateState::UpToDate, None),
        );
        assert_eq!(ota_hint.as_deref(), Some("已更新到 v0.4.5"));
        assert!(dismiss_applied_ota_hint(&mut ota_hint));
        assert_eq!(ota_hint, None);

        ota_hint = Some("已更新到 v0.4.5".to_string());
        apply_ota_update(
            &mut ota_hint,
            &mut live_message,
            &mut live_ota,
            snapshot(
                UpdateState::Available(sample_offer("0.4.6")),
                Some("更新可用 v0.4.6"),
            ),
        );
        assert!(!dismiss_applied_ota_hint(&mut ota_hint));
        assert_eq!(ota_hint.as_deref(), Some("更新可用 v0.4.6"));
    }

    #[core::prelude::v1::test]
    fn startup_recovery_clears_stale_boot_error_but_preserves_post_connect_errors() {
        // Idle -> Ok clears "正在连接网关…"
        let mut status = Status::Idle;
        let mut message = Some("正在连接网关…".into());
        recover_startup_connection_status(&mut status, &mut message, false);
        assert_eq!(status, Status::Ok);
        assert_eq!(message, None);

        // Startup Error before overview hydrated -> Ok clears stale boot failure
        let mut status = Status::Error;
        let mut message = Some("本地服务未就绪".into());
        recover_startup_connection_status(&mut status, &mut message, false);
        assert_eq!(status, Status::Ok);
        assert_eq!(message, None);

        // Error AFTER overview hydrated (e.g. user action failure) -> keeps message visible
        let mut status = Status::Error;
        let mut message = Some("保存供应商配置失败".into());
        recover_startup_connection_status(&mut status, &mut message, true);
        assert_eq!(status, Status::Ok);
        assert_eq!(message.as_deref(), Some("保存供应商配置失败"));
    }
}
