mod geometry;
mod popup;
mod snapshot;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_agents;
#[cfg(test)]
mod tests_mcp_quota;
mod updates;
mod worker;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use zenpie_api::RequestTrace;

use crate::plugins::BatchUpdateOutcome;
use crate::shell::PageId;

pub use self::geometry::{
    AnchorProbe, OpenButtonPlacement, POPOVER_DEFAULT_HEIGHT, POPOVER_EDGE_GAP,
    POPOVER_FIXED_HEIGHT, POPOVER_MAX_HEIGHT, POPOVER_MIN_HEIGHT, POPOVER_SCREEN_MARGIN,
    POPOVER_WIDTH, PopoverAnchorEdge, PopoverPlacement, QUICK_MENU_MAX_HEIGHT,
    QUICK_MENU_MIN_HEIGHT, QUICK_MENU_WIDTH, RectF, TrayAnchor, compute_anchored_popup_placement,
    compute_popover_placement, compute_quick_menu_placement, infer_anchor_edge,
    logical_rect_to_physical, normalize_scale_factor, open_button_placement,
    physical_rect_to_logical, point_in_physical_rect, reconcile_tray_icon_rect,
    register_anchor_probe, resolve_anchor,
};
pub use self::popup::{
    POPUP_OUTSIDE_CLICK_GRACE, POPUP_TOGGLE_DEBOUNCE, PhysicalRect, PopupDismissDecision,
    PopupDismissTracker, PopupFocusSample, PopupFocusWatcher, PopupPlatformHooks, WIN32_WS_BORDER,
    WIN32_WS_CAPTION, WIN32_WS_DLGFRAME, WIN32_WS_EX_NOACTIVATE, WIN32_WS_EX_TOOLWINDOW,
    WIN32_WS_EX_TOPMOST, WIN32_WS_POPUP, WIN32_WS_THICKFRAME, configure_popup_hwnd_with_bounds,
    hide_popup_window, is_popup_ex_style, is_popup_window_class, popup_client_screen_rect,
    register_popup_platform_hooks, sample_popup_focus, strip_popup_frame_style,
    strip_popup_noactivate_ex_style,
};
pub use self::worker::{TraySyncHandle, spawn_tray_sync_worker_with_callbacks};

pub const MENU_ID_OPEN: &str = "zenpie.tray.open";
pub const MENU_ID_GATEWAY: &str = "zenpie.tray.gateway";
pub const MENU_ID_COPY_ADDR: &str = "zenpie.tray.copy_addr";
pub const MENU_ID_UPDATE: &str = "zenpie.tray.update";
pub const MENU_ID_QUIT_UI: &str = "zenpie.tray.quit_ui";
pub const MENU_ID_QUIT_ALL: &str = "zenpie.tray.quit_all";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    HideToTray,
    AllowClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseDecisionInput {
    pub supports_tray: bool,
    pub close_to_tray_pref: bool,
    pub explicit_quit: bool,
    pub demo_mode: bool,
    pub has_exit_after: bool,
}

pub const fn decide_window_close(input: CloseDecisionInput) -> CloseAction {
    if input.explicit_quit
        || input.demo_mode
        || input.has_exit_after
        || !input.supports_tray
        || !input.close_to_tray_pref
    {
        CloseAction::AllowClose
    } else {
        CloseAction::HideToTray
    }
}

const TRAY_CLICK_REOPEN_SUPPRESSION: Duration = Duration::from_millis(500);

pub const TRAY_QUOTA_CACHE_TTL: Duration = Duration::from_secs(60);

pub fn should_refresh_tray_quotas(last_fetched_elapsed: Option<Duration>, force: bool) -> bool {
    force || last_fetched_elapsed.is_none_or(|elapsed| elapsed >= TRAY_QUOTA_CACHE_TTL)
}

pub fn should_show_main_on_reopen(last_tray_click_elapsed: Option<Duration>) -> bool {
    last_tray_click_elapsed.is_none_or(|elapsed| elapsed >= TRAY_CLICK_REOPEN_SUPPRESSION)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitScope {
    UiOnly,
    All,
    OwnedOnly,
}

impl QuitScope {
    pub const fn should_stop_daemon(self, owned_daemon: bool) -> bool {
        match self {
            Self::UiOnly => false,
            Self::All => true,
            Self::OwnedOnly => owned_daemon,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrayEvent {
    OpenMainWindow(Option<PageId>),
    OpenAgentInMainWindow(String),
    OpenTraceInMainWindow(String),
    SetAgentContextCap { agent_id: String, cap: Option<u64> },
    ToggleGateway,
    UpdateNow,
    QuitForUpdate,
    EnsureQuotasCached,
    RefreshQuotas,
    RefreshNow,
    QuitUiOnly,
    QuitAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayStatusSummary {
    pub gateway_running: bool,
    pub gateway_addr: String,
    pub active_agents: usize,
    pub today_requests: u64,
    pub today_tokens: u64,
    pub avg_latency_ms: Option<u64>,
    pub mcp_enabled: bool,
    pub skills_enabled: bool,
    pub update_version: Option<String>,
}

impl Default for TrayStatusSummary {
    fn default() -> Self {
        Self {
            gateway_running: false,
            gateway_addr: format!("127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT),
            active_agents: 0,
            today_requests: 0,
            today_tokens: 0,
            avg_latency_ms: None,
            mcp_enabled: false,
            skills_enabled: false,
            update_version: None,
        }
    }
}

pub const TRAY_CONTEXT_PRESETS: &[(&str, u64)] = &[
    ("128K", 128_000),
    ("200K", 200_000),
    ("256K", 256_000),
    ("512K", 512_000),
    ("1M", 1_000_000),
];

pub fn matches_context_cap_preset(current: Option<u64>, preset: Option<u64>) -> bool {
    match (current, preset) {
        (None, None) => true,
        (Some(v), Some(128_000 | 131_072)) => matches!(v, 128_000 | 131_072),
        (Some(v), Some(200_000)) => v == 200_000,
        (Some(v), Some(256_000 | 262_144)) => matches!(v, 256_000 | 262_144),
        (Some(v), Some(512_000 | 524_288)) => matches!(v, 512_000 | 524_288),
        (Some(v), Some(1_000_000 | 1_048_576)) => matches!(v, 1_000_000 | 1_048_576),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

pub fn format_tray_context_cap(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_048_576) {
            format!("{}M", tokens / 1_048_576)
        } else if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) && !tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_024)
    } else if tokens >= 1_000 {
        format!("{}K", (tokens + 500) / 1_000)
    } else {
        tokens.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayAgentItem {
    pub id: String,
    pub agent_id: String,
    pub name: String,
    pub active_model: String,
    pub provider_badge: String,
    pub synced: bool,
    pub mode_label: String,
    pub context_cap: Option<u64>,
    pub global_context_cap: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrayQuotaItem {
    pub plugin_id: String,
    pub provider_id: String,
    pub label: String,
    pub used_pct: Option<f32>,
    pub remaining_text: String,
    pub reset_hint: Option<String>,
    pub healthy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMcpItem {
    pub id: String,
    pub label: String,
    pub url: String,
}

impl TrayMcpItem {
    pub fn display_tag(&self) -> &str {
        if self.id.starts_with(crate::matrix::TOOL_PREFIX) {
            "扩展工具"
        } else if self.id.starts_with(crate::matrix::PEER_PREFIX) {
            "远程服务"
        } else {
            &self.id
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayInFlightItem {
    pub request_id: String,
    pub target: String,
    pub agent_label: String,
    pub phase: zenpie_api::RequestPhase,
    pub phase_label: String,
    pub active_tool: Option<String>,
    pub output_tokens_est: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayRequestItem {
    pub request_id: String,
    pub time_label: String,
    pub target: String,
    pub agent_label: String,
    pub latency_label: String,
    pub status: u16,
    pub is_error: bool,
    pub tokens_label: Option<String>,
    pub tool_call_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TrayUpdatePhase {
    #[default]
    Idle,
    Checking,
    Downloading {
        version: String,
    },
    Applying {
        version: String,
    },
    Ready {
        version: String,
    },
    Failed(String),
}

impl TrayUpdatePhase {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Applying { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraySnapshot {
    pub summary: TrayStatusSummary,
    pub uptime_secs: u64,
    pub version: String,
    pub demo_mode: bool,
    pub gateway_busy: bool,
    pub checking_updates: bool,
    pub update_phase: TrayUpdatePhase,
    pub status_notice: Option<String>,
    pub agents: Vec<TrayAgentItem>,
    pub quotas: Vec<TrayQuotaItem>,
    pub quotas_loading: bool,
    pub mcp_servers: Vec<TrayMcpItem>,
    pub in_flight: Vec<TrayInFlightItem>,
    pub recent_requests: Vec<TrayRequestItem>,
    pub usage_available: bool,
    pub skills_count: usize,
    pub last_synced_secs: Option<u64>,
}

impl Default for TraySnapshot {
    fn default() -> Self {
        Self {
            summary: TrayStatusSummary::default(),
            uptime_secs: 0,
            version: env!("CARGO_PKG_VERSION").to_string(),
            demo_mode: false,
            gateway_busy: false,
            checking_updates: false,
            update_phase: TrayUpdatePhase::Idle,
            status_notice: None,
            agents: Vec::new(),
            quotas: Vec::new(),
            quotas_loading: false,
            mcp_servers: Vec::new(),
            in_flight: Vec::new(),
            recent_requests: Vec::new(),
            usage_available: true,
            skills_count: 0,
            last_synced_secs: None,
        }
    }
}

impl TraySnapshot {
    pub fn demo() -> Self {
        Self {
            summary: TrayStatusSummary {
                gateway_running: true,
                gateway_addr: "127.0.0.1:3625".into(),
                active_agents: 3,
                today_requests: 148,
                today_tokens: 426_800,
                avg_latency_ms: Some(412),
                mcp_enabled: true,
                skills_enabled: true,
                update_version: None,
            },
            uptime_secs: 7_920,
            version: env!("CARGO_PKG_VERSION").to_string(),
            demo_mode: true,
            gateway_busy: false,
            checking_updates: false,
            update_phase: TrayUpdatePhase::Idle,
            status_notice: None,
            agents: vec![
                TrayAgentItem {
                    id: "agent-demo-alpha".into(),
                    agent_id: "demo-alpha".into(),
                    name: "Alpha CLI".into(),
                    active_model: "model-alpha-pro".into(),
                    provider_badge: "Provider A".into(),
                    synced: true,
                    mode_label: "合并同步".into(),
                    context_cap: Some(524_288),
                    global_context_cap: Some(524_288),
                },
                TrayAgentItem {
                    id: "agent-demo-beta".into(),
                    agent_id: "demo-beta".into(),
                    name: "Beta CLI".into(),
                    active_model: "model-beta-coder".into(),
                    provider_badge: "Provider B".into(),
                    synced: true,
                    mode_label: "合并同步".into(),
                    context_cap: None,
                    global_context_cap: Some(524_288),
                },
                TrayAgentItem {
                    id: "agent-demo-gamma".into(),
                    agent_id: "demo-gamma".into(),
                    name: "Gamma CLI".into(),
                    active_model: "model-gamma-fast".into(),
                    provider_badge: "Provider C".into(),
                    synced: true,
                    mode_label: "合并同步".into(),
                    context_cap: Some(200_000),
                    global_context_cap: Some(524_288),
                },
            ],
            quotas: vec![
                TrayQuotaItem {
                    plugin_id: "provider-demo".into(),
                    provider_id: "demo-provider-a".into(),
                    label: "Provider A".into(),
                    used_pct: Some(34.0),
                    remaining_text: "剩余 66%".into(),
                    reset_hint: Some("5 小时窗口".into()),
                    healthy: true,
                },
                TrayQuotaItem {
                    plugin_id: "provider-demo".into(),
                    provider_id: "demo-provider-b".into(),
                    label: "Provider B".into(),
                    used_pct: Some(18.0),
                    remaining_text: "剩余 82%".into(),
                    reset_hint: Some("今日配额".into()),
                    healthy: true,
                },
            ],
            quotas_loading: false,
            mcp_servers: vec![
                TrayMcpItem {
                    id: "tool:demo-search".into(),
                    label: "联网搜索工具".into(),
                    url: "http://127.0.0.1:3625/mcp".into(),
                },
                TrayMcpItem {
                    id: "tool:demo-media".into(),
                    label: "多模态生成工具".into(),
                    url: "http://127.0.0.1:3625/mcp".into(),
                },
                TrayMcpItem {
                    id: "demo-docs".into(),
                    label: "文档检索服务".into(),
                    url: "https://docs.example.invalid/mcp".into(),
                },
            ],
            in_flight: Vec::new(),
            recent_requests: vec![
                TrayRequestItem {
                    request_id: "demo-req-1".into(),
                    time_label: "14:32:18".into(),
                    target: "model-alpha-pro".into(),
                    agent_label: "Alpha CLI".into(),
                    latency_label: "1.4 s".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("3.42K Token".into()),
                    tool_call_count: 2,
                },
                TrayRequestItem {
                    request_id: "demo-req-2".into(),
                    time_label: "14:31:05".into(),
                    target: "model-beta-coder".into(),
                    agent_label: "Beta CLI".into(),
                    latency_label: "680 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("1.85K Token".into()),
                    tool_call_count: 0,
                },
                TrayRequestItem {
                    request_id: "demo-req-3".into(),
                    time_label: "14:29:44".into(),
                    target: "model-gamma-fast".into(),
                    agent_label: "Gamma CLI".into(),
                    latency_label: "512 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("940 Token".into()),
                    tool_call_count: 1,
                },
                TrayRequestItem {
                    request_id: "demo-req-4".into(),
                    time_label: "14:27:19".into(),
                    target: "model-alpha-max".into(),
                    agent_label: "Alpha CLI".into(),
                    latency_label: "2.1 s".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("4.60K Token".into()),
                    tool_call_count: 3,
                },
                TrayRequestItem {
                    request_id: "demo-req-5".into(),
                    time_label: "14:24:02".into(),
                    target: "model-delta-reason".into(),
                    agent_label: "Gamma CLI".into(),
                    latency_label: "890 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("1.12K Token".into()),
                    tool_call_count: 0,
                },
                TrayRequestItem {
                    request_id: "demo-req-6".into(),
                    time_label: "14:20:33".into(),
                    target: "model-beta-coder".into(),
                    agent_label: "Beta CLI".into(),
                    latency_label: "430 ms".into(),
                    status: 200,
                    is_error: false,
                    tokens_label: Some("620 Token".into()),
                    tool_call_count: 0,
                },
            ],
            usage_available: true,
            skills_count: 5,
            last_synced_secs: Some(zenpie_x::now_unix_secs()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayMenuItem {
    Action {
        id: &'static str,
        label: String,
        enabled: bool,
    },
    Separator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuModel {
    pub items: Vec<TrayMenuItem>,
}

impl TrayMenuModel {
    pub fn from_summary(
        summary: &TrayStatusSummary,
        gateway_busy: bool,
        checking_updates: bool,
    ) -> Self {
        Self {
            items: vec![
                TrayMenuItem::Action {
                    id: MENU_ID_OPEN,
                    label: "打开 ZenPie 主窗口".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_GATEWAY,
                    label: tray_gateway_menu_label(summary, gateway_busy),
                    enabled: !gateway_busy,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_COPY_ADDR,
                    label: "复制服务地址".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_UPDATE,
                    label: tray_update_menu_label(summary, checking_updates),
                    enabled: !checking_updates,
                },
                TrayMenuItem::Separator,
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_UI,
                    label: "仅退出界面（保持本地服务运行）".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_ALL,
                    label: "全部退出（含本地服务）".into(),
                    enabled: true,
                },
            ],
        }
    }

    pub fn from_snapshot(snap: &TraySnapshot) -> Self {
        let update_busy = snap.update_phase.is_busy();
        Self {
            items: vec![
                TrayMenuItem::Action {
                    id: MENU_ID_OPEN,
                    label: "打开 ZenPie 主窗口".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_GATEWAY,
                    label: tray_gateway_menu_label(&snap.summary, snap.gateway_busy),
                    enabled: !snap.gateway_busy,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_COPY_ADDR,
                    label: "复制服务地址".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_UPDATE,
                    label: tray_update_phase_label(&snap.summary, &snap.update_phase),
                    enabled: !update_busy,
                },
                TrayMenuItem::Separator,
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_UI,
                    label: "仅退出界面（保持本地服务运行）".into(),
                    enabled: true,
                },
                TrayMenuItem::Action {
                    id: MENU_ID_QUIT_ALL,
                    label: "全部退出（含本地服务）".into(),
                    enabled: true,
                },
            ],
        }
    }
}

pub(crate) fn strip_leading_v(ver: &str) -> &str {
    ver.trim().trim_start_matches('v')
}

pub fn format_endpoint_url(addr: &str) -> String {
    crate::federation::normalize_http_url(addr)
}

pub fn tray_gateway_menu_label(summary: &TrayStatusSummary, gateway_busy: bool) -> String {
    if gateway_busy {
        if summary.gateway_running {
            "正在暂停服务…".into()
        } else {
            "正在启动服务…".into()
        }
    } else if summary.gateway_running {
        "服务运行中".into()
    } else {
        "服务已暂停（点击启动）".into()
    }
}

pub fn tray_update_menu_label(summary: &TrayStatusSummary, checking: bool) -> String {
    if checking {
        "正在检查更新…".into()
    } else if let Some(ver) = summary.update_version.as_deref() {
        format!("有新版本 v{}", strip_leading_v(ver))
    } else {
        "检查更新".into()
    }
}

pub fn tray_update_phase_label(summary: &TrayStatusSummary, phase: &TrayUpdatePhase) -> String {
    match phase {
        TrayUpdatePhase::Checking => "正在检查更新…".into(),
        TrayUpdatePhase::Downloading { version } => {
            format!("正在下载 v{}…", strip_leading_v(version))
        }
        TrayUpdatePhase::Applying { version } => {
            format!("正在重启更新 v{}…", strip_leading_v(version))
        }
        TrayUpdatePhase::Ready { version } => {
            format!("立即重启更新 v{}", strip_leading_v(version))
        }
        TrayUpdatePhase::Failed(_) => match summary.update_version.as_deref() {
            Some(ver) => format!("重试更新 v{}", strip_leading_v(ver)),
            None => "更新失败（点击重试）".into(),
        },
        TrayUpdatePhase::Idle => match summary.update_version.as_deref() {
            Some(ver) => format!("立即更新 v{}", strip_leading_v(ver)),
            None => "检查并更新".into(),
        },
    }
}

pub fn tray_update_action_hint(
    summary: &TrayStatusSummary,
    phase: &TrayUpdatePhase,
) -> &'static str {
    match phase {
        TrayUpdatePhase::Checking
        | TrayUpdatePhase::Downloading { .. }
        | TrayUpdatePhase::Applying { .. } => "进行中…",
        TrayUpdatePhase::Ready { .. } => "立即重启",
        TrayUpdatePhase::Failed(_) => "重试",
        TrayUpdatePhase::Idle => {
            if summary.update_version.is_some() {
                "直接更新"
            } else {
                "立即更新"
            }
        }
    }
}

pub fn format_tray_plugin_update_notice(outcome: &BatchUpdateOutcome) -> String {
    let applied = outcome.applied.iter().filter(|r| r.applied).count();
    let review = outcome.needs_individual_review.len();
    let failed = outcome.failed.len();
    match (applied, review, failed) {
        (0, 0, 0) => "应用与插件均已是最新版本".into(),
        (a, 0, 0) => format!("应用已是最新；已自动更新 {a} 个常规插件"),
        (0, r, 0) => format!("应用已是最新；{r} 个插件更新需在主窗口确认权限"),
        (a, r, 0) => format!("应用已是最新；已更新 {a} 个插件，另有 {r} 个需在主窗口确认权限"),
        (0, 0, f) => format!("应用已是最新；{f} 个插件更新检查失败"),
        (a, r, f) => format!("应用已是最新；已更新 {a} 个插件，{r} 个需确认，{f} 个失败"),
    }
}

pub fn tray_tooltip(summary: &TrayStatusSummary) -> String {
    let head = if summary.gateway_running {
        "ZenPie · 运行中".to_string()
    } else {
        "ZenPie · 已暂停".into()
    };
    let mut parts = Vec::new();
    if summary.today_requests > 0 {
        parts.push(format!("今日 {} 次请求", summary.today_requests));
    }
    if summary.today_tokens > 0 {
        parts.push(format!(
            "{} Token",
            format_compact_tokens(summary.today_tokens)
        ));
    }
    if summary.active_agents > 0 {
        parts.push(format!("{} 个 AI 工具", summary.active_agents));
    }
    if let Some(ver) = summary.update_version.as_deref() {
        parts.push(format!("有新版本 v{}", strip_leading_v(ver)));
    }
    if parts.is_empty() {
        head
    } else {
        format!("{head}\n{}", parts.join(" · "))
    }
}

pub fn format_compact_tokens(tokens: u64) -> String {
    crate::ui::format_token_count(tokens)
}

pub fn aggregate_today_usage(traces: &[RequestTrace], now_unix_ms: u64) -> (u64, u64, Option<u64>) {
    let day_start_ms =
        zenpie_x::local_time::local_day_start_unix_secs(now_unix_ms / 1_000).saturating_mul(1_000);
    let mut requests = 0u64;
    let mut tokens = 0u64;
    let mut inference_count = 0u64;
    let mut latency_sum = 0u64;

    for t in traces {
        if !t.via.is_empty() {
            continue;
        }
        if t.started_at_ms < day_start_ms {
            continue;
        }
        requests = requests.saturating_add(1);
        tokens = tokens
            .saturating_add(t.input_tokens.unwrap_or(0))
            .saturating_add(t.output_tokens.unwrap_or(0));
        if t.kind != "mcp" {
            inference_count = inference_count.saturating_add(1);
            latency_sum = latency_sum.saturating_add(t.total_ms);
        }
    }

    let avg_latency = latency_sum.checked_div(inference_count);
    (requests, tokens, avg_latency)
}

#[derive(Clone)]
pub struct TrayStore {
    inner: Arc<RwLock<TraySnapshot>>,
    revision: Arc<AtomicU64>,
}

impl std::fmt::Debug for TrayStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrayStore")
            .field("revision", &self.revision())
            .finish()
    }
}

impl TrayStore {
    pub fn new(initial: TraySnapshot) -> Self {
        Self {
            inner: Arc::new(RwLock::new(initial)),
            revision: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn read<R>(&self, inspect: impl FnOnce(&TraySnapshot) -> R) -> R {
        match self.inner.read() {
            Ok(guard) => inspect(&guard),
            Err(poisoned) => inspect(&poisoned.into_inner()),
        }
    }

    pub fn snapshot(&self) -> TraySnapshot {
        self.read(Clone::clone)
    }

    pub fn update(&self, mutate: impl FnOnce(&mut TraySnapshot)) -> u64 {
        if let Ok(mut guard) = self.inner.write() {
            mutate(&mut guard);
        }
        self.revision
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1)
    }
}
