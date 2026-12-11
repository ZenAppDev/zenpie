//! ZenPie 桌面端窗口壳（`AppShell`）。
//!
//! 结构遵循 `DESIGN.md` Layout、Fixed Position、Topmost First 与 Navigation 规范：
//! - 顶部 44px `TitleBar`（`bench` 底 + 底部 `line` 发丝线 + macOS 红绿灯留空），
//!   左侧承载 ZenPie 官方单色 SVG 品牌标 + `"ZenPie"` 字标与 4 个顶层页签（`工作台` / `模型` / `能力` / `插件`）；
//! - 激活页签底部 `200ms ease-out` 滑动 `1.5px` `ink` 下划线（遵循 `reduced_motion`，打开全画布运行控制台时收起左栏激活态），
//!   右上角按 `DesktopModel::nav_badges()` 以绝对定位固定槽显示 `5px` `warn` / `err` 提示点并附带描述性 Tooltip；
//! - 右侧克制无噪控件：仅演示模式下显示幽灵样式 `常规数据` / `极端数据` 切换（无边框，实时模式隐藏）、`⌘K` 命令面板、`1px` 竖线分隔、
//!   固定 `86px` 网关状态胶囊（`• 运行中` / `• 故障转移` / `• 未连接`，单击直接切换全画布 `RuntimeConsoleView`「请求记录 | 运行日志」）、
//!   纯图标动作导向主题切换（浅色显示月亮切深色，深色显示太阳切浅色）与纯图标系统设置抽屉入口（`网络 / 同步 / 远程节点 / 更新`）；
//! - 主内容区按页签或全画布运行控制台切换并经 `AnyView::cached` 隔离静止页视图：工作台为天体仪 `OrreryHeroView` + `WorkbenchView`（双向联动悬停游标/收起姿态，单击调用记录直达运行控制台瀑布流），
//!   模型页为 `ModelsView`，能力页为 `CapabilitiesView`，插件页为 `PluginsView`，运行控制台为 `RuntimeConsoleView`；
//! - 全局浮层严格按 Z-order 叠加：当前页与页内 468px 抽屉 → 透明外击弹回遮罩 + `SystemDrawerView` → 全局悬浮 `预览 Diff` 暂存台（5 态状态机）→ `SyncDiffModal`（Proof Sheet，带 `scrim`）→ `Command` 命令面板（`scrim` + `FocusTrapElement`，0ms 开关）→ `Toast`（`Presence` 驱动 220ms 进 / 140ms 出 + 非错误 3.5s 悬停暂停）；
//! - `Esc` 严格遵循 `The Topmost First Rule` 经 `DesktopStore::handle_escape()` 逐层关闭并归还焦点，`⌘[` / `Alt+←` 沿跨页返回栈原路返回。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::{
    ElementExt as _, FocusTrapElement as _, IndexPath, Presence, PresencePhase, Transition,
    transition,
};
use gpui_kit::component::command::{
    Command as KitCommand, CommandGroup, CommandItem, CommandState,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyView, App, AppContext as _, AsyncApp, Bounds, BoxShadow, Context, Entity,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyBinding, MouseButton,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _,
    StyleRefinement, Styled, Subscription, Task, TestSupportExt as _, Window, actions, div, px,
    svg,
};

use crate::demo::{DEMO_REFERENCE_NOW_MS, DemoMode};
use crate::federation::TraceRow;
use crate::icons::{ZENPIE_MARK_ICON, agent_icon_path};
use crate::orrery::{AgentOrreryMeta, CameraPose, NodeStatus, OrrerySceneInput, RouteRequest};
use crate::theme::{ZpTextStyled as _, apply_theme, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::{ThemeMode, px_to_rems};
use crate::ui::capabilities::CapabilitiesView;
use crate::ui::components::{
    CommandPaletteItem, KeySegmentState, OverflowTooltipText, StatusTone, ZpButton,
    crisp_exit_easing, opacity_leads_motion, responsive_drawer_width, use_smooth_hover_with_motion,
    zp_tooltip_delay, zp_tooltip_mark_left, zp_tooltip_mark_shown, zp_tooltip_suppress,
};
use crate::ui::models::ModelsView;
use crate::ui::orrery_hero::{OrreryCallRecord, OrreryHeroEvent, OrreryHeroView};
use crate::ui::plugins_view::PluginsView;
use crate::ui::runtime_console::RuntimeConsoleView;
use crate::ui::state::{
    DesktopModel, DesktopStore, DirtyAgentSummary, LastAppliedSyncNotice, RuntimeConsoleTab,
    StoreEvent, StoreMode, SystemSection,
};
use crate::ui::sync_modal::SyncDiffModal;
use crate::ui::system_drawer::SystemDrawerView;
use crate::ui::workbench::{WorkbenchEvent, WorkbenchView};

const SHELL_KEY_CONTEXT: &str = "ZenPieShell";

/// 天体仪展开态底部展示的真实调用摘要上限。
const MAX_ORRERY_RECENT_CALLS: usize = 3;

/// 非错误 Toast 默认自动淡出倒计时（3.5s，悬停时暂停）。
const TOAST_AUTO_DISMISS_DURATION: Duration = Duration::from_millis(3_500);

/// 指针离开 Toast 后保留的最短剩余展示时间，避免离开瞬间立刻消失。
const TOAST_HOVER_RESUME_MIN: Duration = Duration::from_millis(500);

/// Toast 退场动画时长（140ms `ease-out`）。
const TOAST_EXIT_DURATION: Duration = Duration::from_millis(140);

/// 离线演示模式专属低频静默路由发射周期（4.6s，与参考原型一致；实时模式永不启用）。
const DEMO_ROUTE_INTERVAL: Duration = Duration::from_millis(4_600);

/// 落盘完成态悬浮暂存台自动收起时长（4s）。
const APPLIED_SYNC_BAR_DURATION: Duration = Duration::from_secs(4);

/// 演示模式合成路由起始 ID，避开真实追踪窗口的低序号。
const DEMO_ROUTE_SEQ_START: u64 = 10_000;

actions!(
    zenpie_shell,
    [
        ToggleCommandPalette,
        DismissOverlay,
        SwitchWorkbench,
        SwitchModels,
        SwitchCapabilities,
        SwitchPlugins,
        NavigateBack,
        OpenStagingDiff,
        ToggleTheme,
    ]
);

/// 注册 `AppShell` 全局快捷键（应在启动阶段、菜单构造前调用一次）。
pub fn bind_shell_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-k", ToggleCommandPalette, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-k", ToggleCommandPalette, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("escape", DismissOverlay, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-1", SwitchWorkbench, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-1", SwitchWorkbench, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-2", SwitchModels, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-2", SwitchModels, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-3", SwitchCapabilities, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-3", SwitchCapabilities, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-4", SwitchPlugins, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-4", SwitchPlugins, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-[", NavigateBack, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("alt-left", NavigateBack, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-shift-d", OpenStagingDiff, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-d", OpenStagingDiff, Some(SHELL_KEY_CONTEXT)),
    ]);
}

/// 从 CLI `--orrery` 参数解析天体仪初始镜头姿态。
pub fn parse_orrery_pose(raw: &str) -> Option<CameraPose> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "expanded" => Some(CameraPose::Expanded),
        "operational" => Some(CameraPose::Operational),
        _ => None,
    }
}

/// 顶栏四个核心导航页签（`工作台 / 模型 / 能力 / 插件`；运行态观测由右侧状态胶囊全画布控制台承载）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavTab {
    /// 工作台（以 Agent 为核心实体）。
    #[default]
    Workbench,
    /// 模型（密钥池与路由资源库）。
    Models,
    /// 能力（MCP / 联网搜索 / Skills / 规则资源库）。
    Capabilities,
    /// 插件（内置中枢、独占能力槽位、双宿主已装插件与远端目录）。
    Plugins,
}

impl NavTab {
    /// 全部顶层页签（按固定顺序排列）。
    pub const ALL: [Self; 4] = [
        Self::Workbench,
        Self::Models,
        Self::Capabilities,
        Self::Plugins,
    ];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Models => "models",
            Self::Capabilities => "capabilities",
            Self::Plugins => "plugins",
        }
    }

    /// 中文界面标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workbench => "工作台",
            Self::Models => "模型",
            Self::Capabilities => "能力",
            Self::Plugins => "插件",
        }
    }

    /// 从 CLI `--page` 参数解析。
    pub fn from_cli_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "workbench" => Some(Self::Workbench),
            "models" => Some(Self::Models),
            "capabilities" => Some(Self::Capabilities),
            "plugins" => Some(Self::Plugins),
            _ => None,
        }
    }
}

/// 各顶层页签右上角待处理提示点状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NavBadges {
    /// 工作台提示点（如待同步 Diff）。
    pub workbench: Option<StatusTone>,
    /// 模型页提示点（如限流 429 或低配额）。
    pub models: Option<StatusTone>,
    /// 能力页提示点（如待写入变更）。
    pub capabilities: Option<StatusTone>,
    /// 插件页提示点（如待权限审批、异常或可更新插件）。
    pub plugins: Option<StatusTone>,
}

impl NavBadges {
    /// 读取指定页签的提示点色调。
    pub const fn for_tab(&self, tab: NavTab) -> Option<StatusTone> {
        match tab {
            NavTab::Workbench => self.workbench,
            NavTab::Models => self.models,
            NavTab::Capabilities => self.capabilities,
            NavTab::Plugins => self.plugins,
        }
    }
}

/// `AppShell` 初始化配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AppShellOptions {
    /// 初始页签。
    pub initial_tab: NavTab,
    /// 是否处于离线演示模式（`--demo`）。
    pub demo_mode: bool,
    /// 是否启用极端数据压测模式（`--worst-case`）。
    pub worst_case: bool,
    /// 天体仪 Hero 初始镜头姿态（`--orrery expanded|operational`）。
    pub initial_orrery_pose: CameraPose,
}

impl Default for AppShellOptions {
    fn default() -> Self {
        Self {
            initial_tab: NavTab::Workbench,
            demo_mode: false,
            worst_case: false,
            initial_orrery_pose: CameraPose::Expanded,
        }
    }
}

impl AppShellOptions {
    /// 创建默认配置。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置初始页签。
    pub fn with_initial_tab(mut self, tab: NavTab) -> Self {
        self.initial_tab = tab;
        self
    }

    /// 设置是否开启离线演示模式。
    pub fn demo_mode(mut self, enabled: bool) -> Self {
        self.demo_mode = enabled;
        self
    }

    /// 设置是否开启极端数据压测模式。
    pub fn worst_case(mut self, enabled: bool) -> Self {
        self.worst_case = enabled;
        self
    }

    /// 设置天体仪 Hero 初始镜头姿态。
    pub fn with_orrery_pose(mut self, pose: CameraPose) -> Self {
        self.initial_orrery_pose = pose;
        self
    }

    /// 返回生效的离线演示数据集模式；`None` 表示连接实时本机双宿主。
    pub const fn effective_demo_mode(&self) -> Option<DemoMode> {
        if self.worst_case {
            Some(DemoMode::WorstCase)
        } else if self.demo_mode {
            Some(DemoMode::Normal)
        } else {
            None
        }
    }
}

/// 顶栏网关状态指示器语义档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GatewayHealth {
    /// 网关已连接且无密钥限流。
    Running,
    /// 网关已连接，但存在 429 限流密钥触发故障转移。
    Failover,
    /// 未连接本机网关或心跳离线。
    Disconnected,
}

/// 顶栏导航页签几何测量缓存（用于 `200ms ease-out` 滑动 1.5px 下划线）。
#[derive(Debug, Clone, Default)]
struct NavTabBounds {
    container: Bounds<Pixels>,
    items: [Bounds<Pixels>; 4],
    measured: bool,
}

/// 将 Unix 毫秒时间戳格式化为确定性 `HH:MM:SS`（UTC 钟面，零 C / 零 unsafe）。
fn format_timestamp_hms(epoch_ms: u64) -> String {
    let total_secs = epoch_ms / 1_000;
    let day_secs = total_secs % 86_400;
    let hours = day_secs / 3_600;
    let minutes = (day_secs % 3_600) / 60;
    let seconds = day_secs % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// 将运行时长秒数格式化为紧凑人类可读标签。
fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

/// 计算单条追踪记录在天体仪 4 列调用日志中的目标短标签（工具取服务名，推理取紧凑模型代号）。
fn short_call_target(row: &TraceRow, model: &DesktopModel, is_tool: bool) -> String {
    if is_tool {
        let raw = row.target.trim();
        if !raw.is_empty() && raw != "—" {
            return raw.split('/').next().unwrap_or(raw).to_string();
        }
        return if row.provider.trim().is_empty() {
            "MCP".to_string()
        } else {
            row.provider.clone()
        };
    }
    let raw = row
        .actual_model
        .as_deref()
        .filter(|s| !s.trim().is_empty() && s.trim() != "—")
        .unwrap_or(row.target.as_str())
        .trim();
    if !raw.is_empty() && raw != "—" {
        let after_vendor = raw.rsplit('/').next().unwrap_or(raw);
        return after_vendor
            .strip_prefix("claude-")
            .unwrap_or(after_vendor)
            .to_string();
    }
    if !row.provider.trim().is_empty() {
        model.pool_label(&row.provider)
    } else {
        "—".to_string()
    }
}

/// 从 `DesktopModel` 投影天体仪左下角展示的最近真实调用摘要（最多 3 条，4 列对齐，按时间倒序）。
fn build_orrery_call_records(model: &DesktopModel) -> Vec<OrreryCallRecord> {
    let rows = model.trace_rows();
    let mut indices: Vec<usize> = (0..rows.len()).collect();
    indices.sort_by(|&a, &b| rows[b].started_at_ms.cmp(&rows[a].started_at_ms));

    indices
        .into_iter()
        .take(MAX_ORRERY_RECENT_CALLS)
        .map(|ix| {
            let row = &rows[ix];
            let agent_label = model
                .find_agent(&row.agent)
                .map_or_else(|| row.agent.clone(), |a| a.name.clone());
            let is_tool =
                row.kind.eq_ignore_ascii_case("mcp") || row.provider.eq_ignore_ascii_case("mcp");
            let target_label = short_call_target(row, model, is_tool);
            let status = if row.status == 429 || row.hops.iter().any(|h| h.status == Some(429)) {
                NodeStatus::Warn
            } else if row.status >= 500 || row.status == 401 || row.status == 403 {
                NodeStatus::Err
            } else {
                NodeStatus::Neutral
            };
            let mut record = OrreryCallRecord::new(
                row.request_id.clone(),
                agent_label,
                target_label,
                row.total_ms,
                status,
            )
            .with_is_tool(is_tool);
            if row.started_at_ms > 0 {
                record = record.with_timestamp(format_timestamp_hms(row.started_at_ms));
            }
            record
        })
        .collect()
}

/// 提取最近一次具备真实首字耗时记录的 TTFT（毫秒）。
fn latest_ttft_ms(model: &DesktopModel) -> Option<u64> {
    model
        .trace_rows()
        .iter()
        .filter(|row| row.ttft_ms.is_some())
        .max_by_key(|row| row.started_at_ms)
        .and_then(|row| row.ttft_ms)
}

/// 聚合天体仪与网关状态浮层展示的 `(可用密钥数, 总密钥数)`（优先统计已激活密钥池）。
fn aggregate_key_counts(model: &DesktopModel) -> Option<(usize, usize)> {
    let active = model.active_pools();
    let (avail, total) = if !active.is_empty() {
        active.into_iter().fold((0usize, 0usize), |(a, t), kp| {
            let (ka, kt) = model.pool_available_key_counts(kp);
            (a + ka, t + kt)
        })
    } else {
        model
            .keypools()
            .iter()
            .fold((0usize, 0usize), |(a, t), kp| {
                let (ka, kt) = model.pool_available_key_counts(kp);
                (a + ka, t + kt)
            })
    };
    (total > 0).then_some((avail, total))
}

/// 投影各已接管 Agent 在天体仪上的对象级状态色（与工作台侧栏口径一致）。
fn build_agent_statuses(
    model: &DesktopModel,
    scene: &OrrerySceneInput,
) -> HashMap<String, NodeStatus> {
    let pool_statuses: HashMap<&str, NodeStatus> = scene
        .pools
        .iter()
        .map(|p| (p.id.as_str(), p.status))
        .collect();
    let mut statuses = HashMap::with_capacity(scene.agents.len());
    for agent_input in &scene.agents {
        let mut pool_worst = NodeStatus::Neutral;
        for pid in &agent_input.pool_ids {
            match pool_statuses.get(pid.as_str()).copied() {
                Some(NodeStatus::Err) => {
                    pool_worst = NodeStatus::Err;
                    break;
                }
                Some(NodeStatus::Warn) => pool_worst = NodeStatus::Warn,
                _ => {}
            }
        }
        let has_pending = model.agent_pending_count(&agent_input.id) > 0
            || model
                .find_agent(&agent_input.id)
                .is_some_and(|a| a.pending_sync);
        let status = if pool_worst == NodeStatus::Err {
            NodeStatus::Err
        } else if has_pending || pool_worst == NodeStatus::Warn {
            NodeStatus::Warn
        } else if model.agent_tps(&agent_input.id) > 0.0 {
            NodeStatus::Live
        } else {
            NodeStatus::Neutral
        };
        statuses.insert(agent_input.id.clone(), status);
    }
    statuses
}

/// 计算顶栏网关状态指示器档位及当前处于 429 限流冷却的密钥数。
fn compute_gateway_health(model: &DesktopModel) -> (GatewayHealth, usize) {
    if model.gateway_status().is_none() {
        return (GatewayHealth::Disconnected, 0);
    }
    let rate_limited_keys = model
        .keypools()
        .iter()
        .flat_map(|kp| model.pool_meter_segments(kp))
        .filter(|seg| matches!(seg, KeySegmentState::RateLimited))
        .count();
    if rate_limited_keys > 0 {
        (GatewayHealth::Failover, rate_limited_keys)
    } else {
        (GatewayHealth::Running, 0)
    }
}

/// 为顶栏导航页签的 5px 状态提示点生成描述性悬停文案（消除无标签色点，修复 F9）。
fn nav_badge_tooltip(model: &DesktopModel, tab: NavTab, tone: StatusTone) -> SharedString {
    let pending_writes = model.pending_write_count();
    let pending_agents = model
        .managed_agents()
        .into_iter()
        .filter(|a| a.pending_sync)
        .count();
    match tab {
        NavTab::Workbench => {
            if pending_writes > 0 {
                SharedString::from(format!("{pending_writes} 项待写入"))
            } else if pending_agents > 0 {
                SharedString::from(format!("{pending_agents} 个 Agent 待写入"))
            } else {
                SharedString::from("存在待写入变更")
            }
        }
        NavTab::Models => {
            let has_429 = model.keypools().iter().any(|kp| {
                model
                    .pool_meter_segments(kp)
                    .into_iter()
                    .any(|s| matches!(s, KeySegmentState::RateLimited))
            });
            let has_low_quota = model
                .keypools()
                .iter()
                .any(|kp| model.is_provider_quota_low(&kp.pool));
            match tone {
                StatusTone::Err => SharedString::from("密钥池存在异常密钥"),
                StatusTone::Warn if has_429 && has_low_quota => {
                    SharedString::from("密钥池存在限流且配额偏低")
                }
                StatusTone::Warn if has_429 => SharedString::from("密钥池存在限流"),
                StatusTone::Warn if has_low_quota => SharedString::from("供应商配额低于 45%"),
                StatusTone::Warn => SharedString::from("密钥池存在告警"),
                StatusTone::Live | StatusTone::Neutral => SharedString::from("模型状态更新"),
            }
        }
        NavTab::Capabilities => {
            if pending_writes > 0 {
                SharedString::from(format!("{pending_writes} 项待写入"))
            } else {
                SharedString::from("能力分配待写入")
            }
        }
        NavTab::Plugins => {
            if model.pending_approval().is_some() {
                SharedString::from("有插件变更等待权限确认")
            } else {
                match tone {
                    StatusTone::Err => SharedString::from("存在异常插件"),
                    StatusTone::Warn => SharedString::from("有插件可更新或待确认"),
                    StatusTone::Live | StatusTone::Neutral => SharedString::from("插件状态更新"),
                }
            }
        }
    }
}

/// 挑选最优先用于 `预览 Diff` 命令的已接管 Agent（优先当前选中的有待写入项的 Agent）。
fn primary_diff_agent_id(model: &DesktopModel) -> Option<String> {
    model
        .selected_agent()
        .filter(|a| {
            a.is_managed() && (model.agent_pending_count(&a.agent_id) > 0 || a.pending_sync)
        })
        .map(|a| a.agent_id.clone())
        .or_else(|| {
            model
                .pending_assignments()
                .first()
                .map(|p| p.agent_id.clone())
        })
        .or_else(|| {
            model
                .managed_agents()
                .into_iter()
                .find(|a| a.pending_sync)
                .map(|a| a.agent_id.clone())
        })
        .or_else(|| {
            model
                .selected_agent()
                .filter(|a| a.is_managed())
                .map(|a| a.agent_id.clone())
        })
        .or_else(|| {
            model
                .managed_agents()
                .into_iter()
                .next()
                .map(|a| a.agent_id.clone())
        })
}

/// 按透明度缩放浮层投影，避免淡入/淡出过渡期投影穿透半透明底面形成暗块。
#[inline]
fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
    let factor = strength.clamp(0.0, 1.0);
    shadows
        .iter()
        .cloned()
        .map(|mut s| {
            s.color.a *= factor;
            s
        })
        .collect()
}

/// 判断 `⌘K` 命令面板内输入或粘贴的文本是否为可识别的供应商凭据、`.env` 片段、
/// `mcpServers` JSON、`http(s)://` MCP 地址或 GitHub `owner/repo`，并返回对应的目标导入页签。
pub(crate) fn classify_command_palette_paste(raw: &str) -> Option<NavTab> {
    let trimmed = raw.trim();
    if trimmed.len() < 4 {
        return None;
    }

    // 1. 先检查 `.env` 赋值（多行或单行 `KEY=VALUE`，含 API Key / Base URL）-> 模型页
    let looks_like_env = trimmed.lines().any(|line| {
        let l = line.trim();
        let l = l.strip_prefix("export ").map_or(l, str::trim);
        if let Some((lhs, rhs)) = l.split_once('=') {
            let key = lhs.trim();
            let val = rhs
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_end_matches(';');
            let valid_key = key.len() >= 3
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            let semantic_key = key.contains("KEY")
                || key.contains("TOKEN")
                || key.contains("SECRET")
                || key.contains("BASE_URL")
                || key.contains("API_URL")
                || key.contains("ENDPOINT");
            valid_key && semantic_key && !val.is_empty()
        } else {
            false
        }
    });
    if looks_like_env {
        return Some(NavTab::Models);
    }

    // 2. 裸 API Key / `Bearer sk-...` 凭据前缀 -> 模型页
    let looks_like_api_key = trimmed.split_whitespace().any(|tok| {
        let clean = tok
            .trim_matches('"')
            .trim_matches('\'')
            .trim_end_matches('\\');
        clean.len() >= 8
            && (clean.starts_with("sk-")
                || clean.starts_with("sk_")
                || clean.starts_with("zm-")
                || clean.starts_with("mm-")
                || clean.starts_with("gsk_")
                || clean.starts_with("xai-")
                || clean.starts_with("AIza"))
    });
    if looks_like_api_key {
        return Some(NavTab::Models);
    }

    // 3. `mcpServers` JSON、`http(s)://` MCP 地址、GitHub `owner/repo` -> 能力页
    if crate::ui::state_capabilities::classify_intake_input(trimmed).is_ok() {
        return Some(NavTab::Capabilities);
    }

    None
}

/// 精简模型标识用于天体仪调用日志目标列展示。
fn compact_model_short_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let after_vendor = trimmed.rsplit('/').next().unwrap_or(trimmed);
    after_vendor
        .strip_prefix("claude-")
        .unwrap_or(after_vendor)
        .to_string()
}

/// 投影全部 Agent 的天体仪悬停遥测元数据（TPS / TTFT），供画布悬停与侧栏悬停双向共享。
fn build_agent_metas(model: &DesktopModel) -> HashMap<String, AgentOrreryMeta> {
    model
        .agents()
        .iter()
        .map(|agent| {
            (
                agent.agent_id.clone(),
                AgentOrreryMeta {
                    tps: model.agent_tps(&agent.agent_id),
                    ttft_ms: model.agent_ttft_ms(&agent.agent_id),
                },
            )
        })
        .collect()
}

/// 计算当前选中 Agent 应驱动天体仪游标与 TTFT 读数的基线值。
///
/// - 若存在选中 Agent 且已接管：使用该 Agent 自身的实时 TPS / TTFT；
/// - 若存在选中 Agent 但为不接管态（如 `dsh`）：返回 `(0.0, None)` 使游标静默显示 `—`；
/// - 仅当无选中 Agent 时回退到全局窗口 TPS 与最近 TTFT。
fn selected_orrery_telemetry(model: &DesktopModel) -> (f64, Option<u64>) {
    if let Some(agent) = model.selected_agent() {
        if agent.is_managed() {
            (
                model.agent_tps(&agent.agent_id),
                model.agent_ttft_ms(&agent.agent_id).map(u64::from),
            )
        } else {
            (0.0, None)
        }
    } else {
        (model.current_tps(), latest_ttft_ms(model))
    }
}

struct ShellCommandDef {
    id: &'static str,
    label: SharedString,
    category: &'static str,
    keywords: Vec<SharedString>,
    icon: LucideIcon,
    shortcut: Option<&'static str>,
    action: Option<Box<dyn Action>>,
}

struct ShellCommandGroup {
    heading: &'static str,
    items: Vec<ShellCommandDef>,
}

/// 全局悬浮 `预览 Diff` 暂存台的 5 态内容快照（供 `Presence` 140ms 退场期保留真实内容）。
#[derive(Clone)]
enum StagingBarSnapshot {
    Dirty {
        agents: Vec<DirtyAgentSummary>,
        total_changes: usize,
        has_drift: bool,
    },
    Applying,
    Applied(LastAppliedSyncNotice),
}

/// ZenPie 桌面端主窗口壳视图。
pub struct AppShell {
    store: Entity<DesktopStore>,
    orrery: Entity<OrreryHeroView>,
    workbench: Entity<WorkbenchView>,
    models: Entity<ModelsView>,
    capabilities: Entity<CapabilitiesView>,
    plugins: Entity<PluginsView>,
    runtime_console: Entity<RuntimeConsoleView>,
    system_drawer: Entity<SystemDrawerView>,
    options: AppShellOptions,
    focus_handle: FocusHandle,
    palette_focus_handle: FocusHandle,
    command_state: Entity<CommandState>,
    last_palette_query: SharedString,
    orrery_seeded: bool,
    orrery_dirty: bool,
    demo_route_seq: u64,
    demo_route_cursor: usize,
    demo_call_records: Vec<OrreryCallRecord>,
    demo_route_task: Option<Task<()>>,
    shell_toast: Option<(SharedString, StatusTone)>,
    last_toast_snapshot: Option<(SharedString, StatusTone)>,
    last_store_toast_id: u64,
    toast_gen: u64,
    toast_exiting: bool,
    toast_hovered: bool,
    toast_remaining: Duration,
    toast_timer_started_at: Option<Instant>,
    toast_auto_dismiss_task: Option<Task<()>>,
    last_staging_snapshot: Option<StagingBarSnapshot>,
    last_seen_applied_at_ms: u64,
    applied_sync_clear_task: Option<Task<()>>,
    tab_switch_from_keyboard: bool,
    reduced_motion_override: Option<bool>,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for AppShell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppShell")
            .field("options", &self.options)
            .field("orrery_dirty", &self.orrery_dirty)
            .field("has_shell_toast", &self.shell_toast.is_some())
            .field("toast_exiting", &self.toast_exiting)
            .field("toast_hovered", &self.toast_hovered)
            .finish()
    }
}

impl AppShell {
    /// 构建主窗口壳：演示模式使用 [`DesktopStore::new_demo`]，实时模式连接 [`DesktopStore::connect_live`]。
    pub fn new(options: AppShellOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = match options.effective_demo_mode() {
            Some(mode) => cx.new(|cx| DesktopStore::new_demo(mode, options.initial_tab, cx)),
            None => cx.new(|cx| DesktopStore::connect_live(options.initial_tab, cx)),
        };
        Self::with_store(store, options, window, cx)
    }

    /// 使用外部构造的 [`DesktopStore`] 构建主窗口壳（供 `main.rs` 显式双源初始化与无头集成测试复用）。
    pub fn with_store(
        store: Entity<DesktopStore>,
        options: AppShellOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let palette_focus_handle = cx.focus_handle().tab_stop(true);
        let command_state = cx.new(|cx| CommandState::new(window, cx));

        let weak_for_pool = cx.weak_entity();
        let weak_for_agent = cx.weak_entity();
        let weak_for_tool = cx.weak_entity();
        let orrery = cx.new(|cx| {
            let mut hero = OrreryHeroView::new(cx)
                .on_pool_click(move |pool_id, _, cx| {
                    let pool_id = pool_id.to_string();
                    let _ = weak_for_pool.update(cx, |this, cx| {
                        this.store.update(cx, |s, cx| {
                            s.open_pool_in_models(&pool_id, cx);
                        });
                    });
                })
                .on_agent_click(move |agent_id, _, cx| {
                    let agent_id = agent_id.to_string();
                    let _ = weak_for_agent.update(cx, |this, cx| {
                        this.store.update(cx, |s, cx| {
                            let _ = s.select_agent(&agent_id, cx);
                            s.set_active_tab(NavTab::Workbench, cx);
                        });
                    });
                })
                .on_tool_click(move |tool_id, _, cx| {
                    let tool_id = tool_id.to_string();
                    let _ = weak_for_tool.update(cx, |this, cx| {
                        this.store.update(cx, |s, cx| {
                            s.open_capability_in_capabilities(&tool_id, cx);
                        });
                    });
                });
            if options.initial_orrery_pose != CameraPose::Expanded {
                hero.set_pose(options.initial_orrery_pose, cx);
                hero.tick(1.0, 1400.0, cx);
                hero.complete_startup(cx);
            }
            hero
        });

        let workbench = cx.new(|cx| {
            WorkbenchView::new(store.clone(), window, cx).with_embedded_sync_modal(false)
        });
        let models = cx.new(|cx| ModelsView::new(store.clone(), window, cx));
        let capabilities = cx.new(|cx| CapabilitiesView::new(store.clone(), window, cx));
        let plugins = cx.new(|cx| PluginsView::new(store.clone(), window, cx));
        let runtime_console = cx.new(|cx| RuntimeConsoleView::new(store.clone(), window, cx));
        let system_drawer = cx.new(|cx| SystemDrawerView::new(store.clone(), cx));

        let last_store_toast_id = store.read(cx).model().toast.as_ref().map_or(0, |t| t.id);

        let subscriptions =
            Self::build_subscriptions(&store, &orrery, &workbench, &command_state, cx);

        let mut shell = Self {
            store,
            orrery,
            workbench,
            models,
            capabilities,
            plugins,
            runtime_console,
            system_drawer,
            options,
            focus_handle,
            palette_focus_handle,
            command_state,
            last_palette_query: SharedString::default(),
            orrery_seeded: false,
            orrery_dirty: false,
            demo_route_seq: DEMO_ROUTE_SEQ_START,
            demo_route_cursor: 0,
            demo_call_records: Vec::new(),
            demo_route_task: None,
            shell_toast: None,
            last_toast_snapshot: None,
            last_store_toast_id,
            toast_gen: 0,
            toast_exiting: false,
            toast_hovered: false,
            toast_remaining: TOAST_AUTO_DISMISS_DURATION,
            toast_timer_started_at: None,
            toast_auto_dismiss_task: None,
            last_staging_snapshot: None,
            last_seen_applied_at_ms: 0,
            applied_sync_clear_task: None,
            tab_switch_from_keyboard: false,
            reduced_motion_override: None,
            _subscriptions: subscriptions,
        };
        if shell.active_tab(cx) == NavTab::Workbench {
            shell.sync_orrery_from_store(true, cx);
            shell.orrery_seeded = true;
        } else {
            shell.orrery_dirty = true;
        }
        shell.ensure_demo_route_timer(cx);
        shell
    }

    fn build_subscriptions(
        store: &Entity<DesktopStore>,
        orrery: &Entity<OrreryHeroView>,
        workbench: &Entity<WorkbenchView>,
        command_state: &Entity<CommandState>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let cmd_obs = cx.observe(command_state, |this, state, cx| {
            let next_q = state.read(cx).query(cx);
            if next_q != this.last_palette_query {
                this.last_palette_query = next_q;
                cx.notify();
            }
        });
        let store_obs = cx.observe(store, |this, _, cx| {
            this.sync_shell_overlay_and_toast_from_store(cx);
            if this.active_tab(cx) == NavTab::Workbench {
                let seed = !this.orrery_seeded;
                this.sync_orrery_from_store(seed, cx);
                this.orrery_seeded = true;
                this.orrery_dirty = false;
            } else {
                this.orrery_dirty = true;
            }
            cx.notify();
        });
        let store_sub = cx.subscribe(store, |this, _, event, cx| match event {
            StoreEvent::RoutesObserved(routes) => {
                if this.active_tab(cx) == NavTab::Workbench {
                    this.orrery.update(cx, |hero, cx| {
                        for req in routes {
                            hero.launch_route(req.clone(), cx);
                        }
                    });
                } else {
                    this.orrery_dirty = true;
                }
            }
            StoreEvent::ToastShown(toast) => {
                this.last_store_toast_id = toast.id;
                this.shell_toast = None;
                this.last_toast_snapshot =
                    Some((SharedString::from(toast.message.clone()), toast.tone));
                this.arm_toast_lifecycle(toast.tone, cx);
                cx.notify();
            }
            StoreEvent::ErrorOccurred(_) => {
                cx.notify();
            }
            StoreEvent::QuitRequested => {
                cx.quit();
            }
        });
        let orrery_sub = cx.subscribe(orrery, |this, _, event, cx| match event {
            OrreryHeroEvent::PoseChanged(_) => {
                cx.notify();
            }
            OrreryHeroEvent::AgentHovered(opt_id) => {
                this.sync_orrery_hover_preview(opt_id.as_deref(), false, cx);
            }
            OrreryHeroEvent::CallRecordClicked(req_id) => {
                let req_id = req_id.clone();
                this.store.update(cx, |s, cx| {
                    s.open_runtime_console(RuntimeConsoleTab::Traces, Some(req_id), cx);
                });
            }
            _ => {}
        });
        let workbench_sub = cx.subscribe(workbench, |this, _, event, cx| match event {
            WorkbenchEvent::HoverAgent(opt_id) => {
                this.sync_orrery_hover_preview(opt_id.as_deref(), true, cx);
            }
            WorkbenchEvent::RequestCollapseHero => {
                this.collapse_orrery_if_expanded(cx);
            }
            WorkbenchEvent::DemoActionTriggered { agent_id, tool_id } => {
                if this.is_demo_mode(cx) {
                    let _ = this.emit_demo_route(Some(agent_id), tool_id.as_deref(), cx);
                }
            }
        });
        vec![cmd_obs, store_obs, store_sub, orrery_sub, workbench_sub]
    }

    /// 双向同步工作台侧栏或天体仪画布悬停的 Agent 游标 TPS 与 TTFT 预览。
    fn sync_orrery_hover_preview(
        &mut self,
        agent_id: Option<&str>,
        update_conduit_hover: bool,
        cx: &mut Context<Self>,
    ) {
        let (preview_tps, preview_ttft) = match agent_id {
            Some(id) => {
                let model = self.store.read(cx).model();
                (Some(model.agent_tps(id)), model.agent_ttft_ms(id))
            }
            None => (None, None),
        };
        let hovered_owned = agent_id.map(str::to_string);
        self.orrery.update(cx, |hero, cx| {
            if update_conduit_hover {
                hero.set_hovered_agent(hovered_owned, cx);
            }
            hero.set_preview_tps(preview_tps, cx);
            hero.set_preview_ttft(preview_ttft, cx);
        });
    }

    /// 工作台发生滚动/展开模型选择器/勾选工具时，若天体仪处于展开态则平滑收起至 86px 操作态。
    fn collapse_orrery_if_expanded(&mut self, cx: &mut Context<Self>) {
        if self.orrery.read(cx).pose() == CameraPose::Expanded {
            self.orrery.update(cx, |hero, cx| {
                hero.set_pose(CameraPose::Operational, cx);
            });
        }
    }

    /// 合并离线演示实时合成调用记录与追踪窗口记录，去重并限制至最近 3 条。
    ///
    /// 当本机 Agent 尚未探测（`!model.is_agents_probed()`）时严格抑制演示调用流，保持首屏安静。
    fn combined_recent_calls(&self, model: &DesktopModel) -> Vec<OrreryCallRecord> {
        if self.options.effective_demo_mode().is_some() && !model.is_agents_probed() {
            return Vec::new();
        }
        let mut combined = Vec::with_capacity(MAX_ORRERY_RECENT_CALLS);
        for rec in &self.demo_call_records {
            if combined.len() >= MAX_ORRERY_RECENT_CALLS {
                break;
            }
            combined.push(rec.clone());
        }
        for rec in build_orrery_call_records(model) {
            if combined.len() >= MAX_ORRERY_RECENT_CALLS {
                break;
            }
            if !combined.iter().any(|existing| existing.id == rec.id) {
                combined.push(rec);
            }
        }
        combined
    }

    /// 仅同步壳层浮层互斥、落盘完成态倒计时与 Toast 生命周期（不依赖天体仪是否在当前页可见）。
    fn sync_shell_overlay_and_toast_from_store(&mut self, cx: &mut Context<Self>) {
        let (store_toast, applied_at_ms) = {
            let model = self.store.read(cx).model();
            (
                model.toast.clone(),
                model.last_applied_sync().map(|n| n.applied_at_ms),
            )
        };

        match applied_at_ms {
            Some(ts) if ts != self.last_seen_applied_at_ms => {
                self.last_seen_applied_at_ms = ts;
                self.applied_sync_clear_task =
                    Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                        cx.background_executor()
                            .timer(APPLIED_SYNC_BAR_DURATION)
                            .await;
                        let _ = this.update(cx, |shell, cx| {
                            if shell.last_seen_applied_at_ms == ts {
                                shell
                                    .store
                                    .update(cx, |s, cx| s.clear_last_applied_sync(cx));
                                shell.applied_sync_clear_task = None;
                            }
                        });
                    }));
            }
            None if self.applied_sync_clear_task.is_some() => {
                self.applied_sync_clear_task = None;
            }
            _ => {}
        }

        match store_toast {
            Some(toast) if toast.id != self.last_store_toast_id => {
                self.last_store_toast_id = toast.id;
                self.shell_toast = None;
                self.last_toast_snapshot =
                    Some((SharedString::from(toast.message.clone()), toast.tone));
                self.arm_toast_lifecycle(toast.tone, cx);
            }
            None if self.shell_toast.is_none() && self.toast_auto_dismiss_task.is_some() => {
                self.reset_toast_timers();
            }
            _ => {}
        }
    }

    fn sync_orrery_from_store(&mut self, seed_initial_routes: bool, cx: &mut Context<Self>) {
        let (
            scene,
            tps,
            ttft_ms,
            key_counts,
            agent_statuses,
            agent_metas,
            recent_calls,
            initial_routes,
        ) = {
            let model = self.store.read(cx).model();
            let scene = model.orrery_scene_input();
            let agent_statuses = build_agent_statuses(model, &scene);
            let agent_metas = build_agent_metas(model);
            let (tps, ttft_ms) = selected_orrery_telemetry(model);
            let initial_routes =
                if seed_initial_routes && (!model.is_demo() || model.is_agents_probed()) {
                    model
                        .recent_orrery_routes()
                        .into_iter()
                        .rev()
                        .take(1)
                        .collect()
                } else {
                    Vec::new()
                };
            (
                scene,
                tps,
                ttft_ms,
                aggregate_key_counts(model),
                agent_statuses,
                agent_metas,
                self.combined_recent_calls(model),
                initial_routes,
            )
        };

        self.orrery.update(cx, |hero, cx| {
            hero.sync_scene(&scene, cx);
            hero.set_agent_metas(agent_metas, cx);
            hero.set_tps(tps, cx);
            hero.set_ttft_ms(ttft_ms, cx);
            match key_counts {
                Some((avail, total)) => hero.set_key_counts(avail, total, cx),
                None => hero.clear_key_counts(cx),
            }
            hero.set_agent_statuses(agent_statuses, cx);
            hero.set_recent_calls(recent_calls, cx);
            for route in initial_routes {
                hero.launch_route(route, cx);
            }
        });
    }

    /// 离线演示模式下判定低频演示路由定时器当前是否应暂停发射。
    fn is_demo_route_paused(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        !model.is_agents_probed()
            || model.active_tab != NavTab::Workbench
            || model.is_runtime_console_open()
            || self.effective_reduced_motion(cx)
            || self.orrery.read(cx).is_reduced_motion()
            || model.command_palette_open
            || model.sync_diff_modal.is_some()
            || model.system_drawer.is_some()
    }

    /// 仅在 `--demo` 模式下启动 4.6s 低频平静演示路由定时器（实时模式严格永不启用）。
    fn ensure_demo_route_timer(&mut self, cx: &mut Context<Self>) {
        if !self.is_demo_mode(cx) {
            self.demo_route_task = None;
            return;
        }
        if self.demo_route_task.is_some() {
            return;
        }
        self.demo_route_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor().timer(DEMO_ROUTE_INTERVAL).await;
                let keep_going = this
                    .update(cx, |shell, cx| {
                        if !shell.is_demo_mode(cx) {
                            shell.demo_route_task = None;
                            return false;
                        }
                        if !shell.is_demo_route_paused(cx) {
                            let _ = shell.emit_demo_route(None, None, cx);
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    /// 仅在离线演示模式下向天体仪发射一条真实路由光点并同步更新调用日志。
    fn emit_demo_route(
        &mut self,
        preferred_agent_id: Option<&str>,
        preferred_tool_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_demo_mode(cx) || !self.store.read(cx).model().is_agents_probed() {
            return false;
        }
        let next_seq = self.demo_route_seq.saturating_add(1);
        let built = {
            let model = self.store.read(cx).model();
            let scene = model.orrery_scene_input();
            let managed: Vec<_> = scene
                .agents
                .iter()
                .filter(|a| a.takeover.is_managed() && !a.pool_ids.is_empty())
                .collect();
            if managed.is_empty() {
                None
            } else {
                let agent = preferred_agent_id
                    .and_then(|target| {
                        managed
                            .iter()
                            .copied()
                            .find(|a| a.id.eq_ignore_ascii_case(target))
                    })
                    .unwrap_or_else(|| {
                        let picked = managed[self.demo_route_cursor % managed.len()];
                        self.demo_route_cursor = self.demo_route_cursor.wrapping_add(1);
                        picked
                    });
                let pool_id = agent.pool_ids[0].clone();
                let tool_id = match preferred_tool_id {
                    Some(tid) => {
                        let known = scene.tools.iter().any(|t| t.id == tid)
                            || agent.enabled_tool_ids.iter().any(|t| t == tid);
                        known.then(|| tid.to_string())
                    }
                    None => {
                        if next_seq % 3 == 1 && !agent.enabled_tool_ids.is_empty() {
                            let idx = (next_seq as usize) % agent.enabled_tool_ids.len();
                            Some(agent.enabled_tool_ids[idx].clone())
                        } else {
                            None
                        }
                    }
                };
                let status = scene
                    .pools
                    .iter()
                    .find(|p| p.id == pool_id)
                    .map_or(NodeStatus::Neutral, |p| p.status);
                let agent_meta = model.find_agent(&agent.id);
                let agent_label = agent_meta
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| agent.label.clone());
                let target_label = if let Some(ref tid) = tool_id {
                    tid.clone()
                } else {
                    agent_meta
                        .and_then(|a| a.policy.default_model.as_deref())
                        .map(compact_model_short_label)
                        .unwrap_or_else(|| model.pool_label(&pool_id))
                };
                let latency_ms = if tool_id.is_some() {
                    148
                } else {
                    model.agent_ttft_ms(&agent.id).map_or(42, u64::from)
                };
                let ts_ms = DEMO_REFERENCE_NOW_MS
                    .saturating_add(next_seq.saturating_sub(DEMO_ROUTE_SEQ_START) * 4_600);
                let request_id = format!("demo-route-{next_seq}");
                let record = OrreryCallRecord::new(
                    request_id.clone(),
                    agent_label.clone(),
                    target_label.clone(),
                    latency_ms,
                    status,
                )
                .with_is_tool(tool_id.is_some())
                .with_timestamp(format_timestamp_hms(ts_ms));
                let request = RouteRequest {
                    id: next_seq,
                    agent_id: agent.id.clone(),
                    pool_id: pool_id.clone(),
                    tool_id: tool_id.clone(),
                    status,
                };
                Some((
                    request,
                    record,
                    (
                        request_id,
                        agent_label,
                        target_label,
                        pool_id,
                        latency_ms,
                        tool_id.is_some(),
                        status == NodeStatus::Warn,
                        ts_ms,
                    ),
                ))
            }
        };

        let Some((
            request,
            record,
            (req_id, agent_lbl, target_lbl, pool_id, latency_ms, is_tool, is_warn, ts_ms),
        )) = built
        else {
            return false;
        };
        self.demo_route_seq = next_seq;
        let launched = self
            .orrery
            .update(cx, |hero, cx| hero.launch_route(request, cx));
        if launched {
            self.store.update(cx, |s, cx| {
                s.record_demo_synthetic_trace(
                    req_id, agent_lbl, target_lbl, pool_id, latency_ms, is_tool, is_warn, ts_ms, cx,
                );
            });
            self.demo_call_records.insert(0, record);
            self.demo_call_records.truncate(MAX_ORRERY_RECENT_CALLS);
            let recent = self.combined_recent_calls(self.store.read(cx).model());
            self.orrery.update(cx, |hero, cx| {
                hero.set_recent_calls(recent, cx);
            });
        }
        launched
    }

    fn effective_reduced_motion(&self, cx: &App) -> bool {
        self.reduced_motion_override
            .unwrap_or_else(|| cx.reduce_motion())
    }

    fn reset_toast_timers(&mut self) {
        self.toast_auto_dismiss_task = None;
        self.toast_timer_started_at = None;
        self.toast_hovered = false;
        self.toast_remaining = TOAST_AUTO_DISMISS_DURATION;
    }

    fn arm_toast_lifecycle(&mut self, tone: StatusTone, cx: &mut Context<Self>) {
        self.toast_gen = self.toast_gen.wrapping_add(1);
        self.toast_exiting = false;
        self.toast_auto_dismiss_task = None;
        self.toast_timer_started_at = None;
        self.toast_remaining = TOAST_AUTO_DISMISS_DURATION;
        if tone != StatusTone::Err && !self.toast_hovered {
            self.schedule_toast_auto_dismiss(cx);
        }
    }

    fn schedule_toast_auto_dismiss(&mut self, cx: &mut Context<Self>) {
        let generation = self.toast_gen;
        let wait = self.toast_remaining;
        self.toast_timer_started_at = Some(Instant::now());
        self.toast_auto_dismiss_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |shell, cx| {
                if shell.toast_gen == generation && !shell.toast_hovered {
                    shell.begin_toast_exit(cx);
                }
            });
        }));
    }

    /// 触发当前 Toast 退出（由 `gpui_kit::base::Presence` 驱动 140ms 淡出退场，`reduced_motion` 下立即卸载）。
    pub fn begin_toast_exit(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.active_toast(cx) else {
            return;
        };
        self.last_toast_snapshot = Some(current);
        self.toast_auto_dismiss_task = None;
        self.toast_timer_started_at = None;
        self.toast_hovered = false;
        self.toast_remaining = TOAST_AUTO_DISMISS_DURATION;
        self.shell_toast = None;
        self.store.update(cx, |s, cx| s.dismiss_toast(cx));
        if self.effective_reduced_motion(cx) {
            self.toast_exiting = false;
            self.last_toast_snapshot = None;
        } else {
            self.toast_exiting = true;
        }
        cx.notify();
    }

    /// 更新 Toast 指针悬停态（悬停时暂停 3.5s 自动淡出计时，移开后恢复倒计时）。
    pub fn set_toast_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.toast_hovered == hovered {
            return;
        }
        self.toast_hovered = hovered;
        if hovered {
            if let Some(started) = self.toast_timer_started_at.take() {
                self.toast_remaining = self
                    .toast_remaining
                    .saturating_sub(started.elapsed())
                    .max(TOAST_HOVER_RESUME_MIN);
            }
            self.toast_auto_dismiss_task = None;
        } else if !self.toast_exiting
            && let Some((_, tone)) = self.active_toast(cx)
            && tone != StatusTone::Err
        {
            self.schedule_toast_auto_dismiss(cx);
        }
    }

    // ---------------------------------------------------------------- 公共状态访问与操作

    /// 获取统一状态仓库句柄。
    pub fn store(&self) -> &Entity<DesktopStore> {
        &self.store
    }

    /// 获取天体仪 Hero 视图句柄。
    pub fn orrery(&self) -> &Entity<OrreryHeroView> {
        &self.orrery
    }

    /// 获取工作台视图句柄。
    pub fn workbench(&self) -> &Entity<WorkbenchView> {
        &self.workbench
    }

    /// 获取模型页视图句柄。
    pub fn models(&self) -> &Entity<ModelsView> {
        &self.models
    }

    /// 获取能力页视图句柄。
    pub fn capabilities(&self) -> &Entity<CapabilitiesView> {
        &self.capabilities
    }

    /// 获取顶层插件页视图句柄。
    pub fn plugins(&self) -> &Entity<PluginsView> {
        &self.plugins
    }

    /// 获取全画布运行控制台视图句柄。
    pub fn runtime_console(&self) -> &Entity<RuntimeConsoleView> {
        &self.runtime_console
    }

    /// 获取系统设置抽屉视图句柄。
    pub fn system_drawer(&self) -> &Entity<SystemDrawerView> {
        &self.system_drawer
    }

    /// 当前激活页签。
    pub fn active_tab(&self, cx: &App) -> NavTab {
        self.store.read(cx).model().active_tab
    }

    /// 当前全画布运行控制台是否处于打开态。
    pub fn is_runtime_console_open(&self, cx: &App) -> bool {
        self.store.read(cx).model().is_runtime_console_open()
    }

    /// 是否处于离线演示模式。
    pub fn is_demo_mode(&self, cx: &App) -> bool {
        self.store.read(cx).mode().is_demo()
    }

    /// 当前命令面板是否打开。
    pub fn is_palette_open(&self, cx: &App) -> bool {
        self.store.read(cx).model().command_palette_open
    }

    /// 当前 Toast 是否处于 140ms `Presence` 退场动画阶段。
    pub fn is_toast_closing(&self) -> bool {
        self.toast_exiting
    }

    /// 离线演示模式低频路由定时器当前是否已挂载（实时模式恒为 `false`）。
    pub fn has_demo_route_timer(&self) -> bool {
        self.demo_route_task.is_some()
    }

    /// 获取命令面板底层状态实体（供无头测试检查检索与键盘导航）。
    pub fn command_state(&self) -> &Entity<CommandState> {
        &self.command_state
    }

    /// 显式覆盖壳体 `reduced_motion` 标志（`None` 表示跟随系统设置；供确定性测试使用）。
    pub fn set_reduced_motion(&mut self, reduced: Option<bool>, cx: &mut Context<Self>) {
        self.reduced_motion_override = reduced;
        cx.notify();
    }

    /// 切换顶层页签。
    pub fn set_active_tab(&mut self, tab: NavTab, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| s.set_active_tab(tab, cx));
    }

    /// 切换浅色 / 深色主题，并在实时模式下将偏好持久化到 `DesktopPrefs`。
    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) -> ThemeMode {
        let next = zp_mode(cx).toggled();
        apply_theme(next, cx);
        if !self.is_demo_mode(cx) {
            let mut prefs = self.store.read(cx).model().prefs().clone();
            prefs.set_theme_mode(next);
            self.store.update(cx, |s, cx| s.save_prefs(prefs, cx));
        }
        let label = match next {
            ThemeMode::Light => "已切换为浅色主题",
            ThemeMode::Dark => "已切换为深色主题",
        };
        self.show_toast(label, StatusTone::Neutral, cx);
        next
    }

    /// 仅在演示模式下循环切换 `常规数据 → 极端数据 → 空态数据 → 单项数据`。
    pub fn toggle_demo_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current_demo) = self.store.read(cx).mode().demo_mode() else {
            return;
        };
        let next_demo = current_demo.next();
        let current_tab = self.active_tab(cx);

        let new_store = cx.new(|cx| DesktopStore::new_demo(next_demo, current_tab, cx));
        let new_workbench = cx.new(|cx| {
            WorkbenchView::new(new_store.clone(), window, cx).with_embedded_sync_modal(false)
        });
        let new_models = cx.new(|cx| ModelsView::new(new_store.clone(), window, cx));
        let new_capabilities = cx.new(|cx| CapabilitiesView::new(new_store.clone(), window, cx));
        let new_plugins = cx.new(|cx| PluginsView::new(new_store.clone(), window, cx));
        let new_runtime_console =
            cx.new(|cx| RuntimeConsoleView::new(new_store.clone(), window, cx));
        let new_system_drawer = cx.new(|cx| SystemDrawerView::new(new_store.clone(), cx));

        let subscriptions = Self::build_subscriptions(
            &new_store,
            &self.orrery,
            &new_workbench,
            &self.command_state,
            cx,
        );

        self.store = new_store;
        self.workbench = new_workbench;
        self.models = new_models;
        self.capabilities = new_capabilities;
        self.plugins = new_plugins;
        self.runtime_console = new_runtime_console;
        self.system_drawer = new_system_drawer;
        self.options.demo_mode = true;
        self.options.worst_case = next_demo == DemoMode::WorstCase;
        self.last_store_toast_id = 0;
        self.last_staging_snapshot = None;
        self.last_seen_applied_at_ms = 0;
        self.applied_sync_clear_task = None;
        self.demo_call_records.clear();
        self.demo_route_cursor = 0;
        self._subscriptions = subscriptions;

        if current_tab == NavTab::Workbench {
            self.sync_orrery_from_store(true, cx);
            self.orrery_seeded = true;
            self.orrery_dirty = false;
        } else {
            self.orrery_seeded = false;
            self.orrery_dirty = true;
        }
        self.ensure_demo_route_timer(cx);
        let msg = match next_demo {
            DemoMode::Normal => "已切换为常规演示数据",
            DemoMode::WorstCase => "已切换为极端测试数据",
            DemoMode::Empty => "已切换为空态测试数据",
            DemoMode::Single => "已切换为单项测试数据",
        };
        self.show_toast(msg, StatusTone::Neutral, cx);
    }

    /// 打开或关闭命令面板（0ms 立即切换，关闭时焦点归还壳体）。
    pub fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_open = !self.is_palette_open(cx);
        self.store
            .update(cx, |s, cx| s.set_command_palette_open(next_open, cx));
        if next_open {
            self.command_state.update(cx, |state, cx| {
                state.set_query("", window, cx);
                state.focus(window, cx);
            });
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// 关闭命令面板并归还焦点。
    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_palette_open(cx) {
            self.store
                .update(cx, |s, cx| s.set_command_palette_open(false, cx));
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// 按 `The Topmost First Rule` 执行一次 `Esc` 逐层关闭。
    pub fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_palette_open(cx) {
            self.close_palette(window, cx);
            return true;
        }
        let sync_applying = {
            let model = self.store.read(cx).model();
            model.pending_danger_confirm.is_none()
                && model.sync_diff_modal.as_ref().is_some_and(|m| m.applying)
        };
        if sync_applying {
            return true;
        }
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled {
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return true;
        }
        if self.active_toast(cx).is_some() {
            self.dismiss_toast(cx);
            return true;
        }
        false
    }

    /// 显示一条底部确认提示条（非错误提示自动启动 3.5s 悬停可暂停倒计时）。
    pub fn show_toast(
        &mut self,
        message: impl Into<SharedString>,
        tone: StatusTone,
        cx: &mut Context<Self>,
    ) {
        let msg = message.into();
        self.shell_toast = Some((msg.clone(), tone));
        self.last_toast_snapshot = Some((msg, tone));
        self.arm_toast_lifecycle(tone, cx);
        cx.notify();
    }

    /// 立即关闭当前底部提示条并取消自动淡出计时器。
    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        let had_exiting = self.toast_exiting;
        self.reset_toast_timers();
        self.toast_exiting = false;
        self.last_toast_snapshot = None;
        let had_shell = self.shell_toast.take().is_some();
        self.store.update(cx, |s, cx| s.dismiss_toast(cx));
        if had_shell || had_exiting {
            cx.notify();
        }
    }

    /// 读取当前应展示的底部提示条（壳体提示优先于旧仓库提示）。
    pub fn active_toast(&self, cx: &App) -> Option<(SharedString, StatusTone)> {
        if let Some(toast) = self.shell_toast.clone() {
            return Some(toast);
        }
        self.store
            .read(cx)
            .model()
            .toast
            .as_ref()
            .map(|t| (SharedString::from(t.message.clone()), t.tone))
    }

    fn command_groups(&self, cx: &App) -> Vec<ShellCommandGroup> {
        let kw = |items: &[&'static str]| -> Vec<SharedString> {
            items.iter().copied().map(SharedString::from).collect()
        };
        let raw_query = self.command_state.read(cx).query(cx).trim().to_string();
        let paste_target = classify_command_palette_paste(&raw_query);

        let mode = zp_mode(cx);
        let (toggle_theme_label, theme_icon) = match mode {
            ThemeMode::Light => ("切换到深色主题", LucideIcon::Moon),
            ThemeMode::Dark => ("切换到浅色主题", LucideIcon::Sun),
        };
        let (orrery_pose_label, orrery_icon) = match self.orrery.read(cx).pose() {
            CameraPose::Expanded => ("收起天体仪", LucideIcon::ChevronUp),
            CameraPose::Operational => ("展开天体仪", LucideIcon::ChevronDown),
        };
        let (store_mode, pending_count, demo_429_active) = {
            let s = self.store.read(cx);
            let m = s.model();
            (
                s.mode(),
                m.total_staged_changes_count(),
                m.is_demo_429_simulated(),
            )
        };
        let diff_label = if pending_count > 0 {
            format!("预览待写入 Diff（{pending_count} 处）")
        } else {
            "预览配置同步 Diff".to_string()
        };

        let mut groups = Vec::with_capacity(5);
        if let Some(target_tab) = paste_target {
            let icon = match target_tab {
                NavTab::Models => LucideIcon::Cpu,
                NavTab::Capabilities => LucideIcon::Wrench,
                NavTab::Plugins => LucideIcon::Plug,
                NavTab::Workbench => LucideIcon::Sparkles,
            };
            groups.push(ShellCommandGroup {
                heading: "智能识别",
                items: vec![ShellCommandDef {
                    id: "paste-import-config",
                    label: "识别并导入粘贴的配置…".into(),
                    category: "智能识别",
                    keywords: vec![
                        SharedString::from(raw_query),
                        SharedString::from("paste-import-config"),
                        SharedString::from("识别"),
                        SharedString::from("导入"),
                    ],
                    icon,
                    shortcut: Some("↵"),
                    action: None,
                }],
            });
        }

        groups.extend([
            ShellCommandGroup {
                heading: "导航",
                items: vec![
                    ShellCommandDef {
                        id: "nav-workbench",
                        label: "前往工作台".into(),
                        category: "导航",
                        keywords: kw(&["nav-workbench", "workbench", "工作台", "导航", "agent"]),
                        icon: LucideIcon::Layers,
                        shortcut: Some("⌘1"),
                        action: Some(Box::new(SwitchWorkbench)),
                    },
                    ShellCommandDef {
                        id: "nav-models",
                        label: "前往模型".into(),
                        category: "导航",
                        keywords: kw(&["nav-models", "models", "模型", "密钥池", "导航"]),
                        icon: LucideIcon::Cpu,
                        shortcut: Some("⌘2"),
                        action: Some(Box::new(SwitchModels)),
                    },
                    ShellCommandDef {
                        id: "nav-capabilities",
                        label: "前往能力".into(),
                        category: "导航",
                        keywords: kw(&[
                            "nav-capabilities",
                            "capabilities",
                            "能力",
                            "mcp",
                            "skills",
                            "规则",
                            "导航",
                        ]),
                        icon: LucideIcon::Wrench,
                        shortcut: Some("⌘3"),
                        action: Some(Box::new(SwitchCapabilities)),
                    },
                    ShellCommandDef {
                        id: "nav-plugins",
                        label: "前往插件".into(),
                        category: "导航",
                        keywords: kw(&["nav-plugins", "plugins", "插件", "槽位", "目录", "导航"]),
                        icon: LucideIcon::Plug,
                        shortcut: Some("⌘4"),
                        action: Some(Box::new(SwitchPlugins)),
                    },
                ],
            },
            ShellCommandGroup {
                heading: "天体仪与视图",
                items: vec![
                    ShellCommandDef {
                        id: "toggle-orrery-pose",
                        label: orrery_pose_label.into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "toggle-orrery-pose",
                            "orrery",
                            "天体仪",
                            "收起",
                            "展开",
                            "视图",
                        ]),
                        icon: orrery_icon,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "preview-diff",
                        label: diff_label.into(),
                        category: "天体仪与视图",
                        keywords: kw(&["preview-diff", "diff", "同步", "预览", "写入"]),
                        icon: LucideIcon::FileText,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "open-traces",
                        label: "请求记录".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "open-traces",
                            "trace",
                            "traces",
                            "请求记录",
                            "调用追踪",
                            "追踪",
                        ]),
                        icon: LucideIcon::Terminal,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "open-advanced-routing",
                        label: "高级路由".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "open-advanced-routing",
                            "routing",
                            "router",
                            "高级路由",
                            "路由",
                            "模型",
                        ]),
                        icon: LucideIcon::Layers,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "open-search-sources",
                        label: "配置搜索源".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "open-search-sources",
                            "search",
                            "websearch",
                            "配置搜索源",
                            "联网搜索",
                            "搜索源",
                            "能力",
                        ]),
                        icon: LucideIcon::Globe,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "probe-local-agents",
                        label: "检测本机 Agent".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "probe-local-agents",
                            "probe",
                            "detect",
                            "agent",
                            "检测本机 Agent",
                            "检测",
                            "探测",
                        ]),
                        icon: LucideIcon::RefreshCw,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "refresh-quotas",
                        label: "刷新供应商配额".into(),
                        category: "天体仪与视图",
                        keywords: kw(&["refresh-quotas", "quota", "配额", "刷新", "模型"]),
                        icon: LucideIcon::RefreshCw,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "toggle-theme",
                        label: toggle_theme_label.into(),
                        category: "天体仪与视图",
                        keywords: kw(&["toggle-theme", "theme", "主题", "浅色", "深色", "外观"]),
                        icon: theme_icon,
                        shortcut: None,
                        action: None,
                    },
                ],
            },
            ShellCommandGroup {
                heading: "系统与诊断",
                items: vec![
                    ShellCommandDef {
                        id: "system-plugins",
                        label: "插件管理".into(),
                        category: "系统与诊断",
                        keywords: kw(&["system-plugins", "plugins", "插件", "系统"]),
                        icon: LucideIcon::Plug,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-network",
                        label: "网络代理".into(),
                        category: "系统与诊断",
                        keywords: kw(&[
                            "system-network",
                            "network",
                            "proxy",
                            "网络",
                            "代理",
                            "系统",
                        ]),
                        icon: LucideIcon::Globe,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-logs",
                        label: "运行日志".into(),
                        category: "系统与诊断",
                        keywords: kw(&["system-logs", "logs", "日志", "系统", "诊断"]),
                        icon: LucideIcon::Terminal,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-sync",
                        label: "跨设备同步".into(),
                        category: "系统与诊断",
                        keywords: kw(&["system-sync", "sync", "git", "同步", "系统"]),
                        icon: LucideIcon::RefreshCw,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-federation",
                        label: "远程节点".into(),
                        category: "系统与诊断",
                        keywords: kw(&[
                            "system-federation",
                            "federation",
                            "peers",
                            "远程节点",
                            "节点",
                            "系统",
                        ]),
                        icon: LucideIcon::Database,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-updates",
                        label: "检查更新".into(),
                        category: "系统与诊断",
                        keywords: kw(&["system-updates", "updates", "ota", "更新", "系统"]),
                        icon: LucideIcon::Settings,
                        shortcut: None,
                        action: None,
                    },
                ],
            },
        ]);

        if let StoreMode::Demo(demo_mode) = store_mode {
            let demo_429_label = if demo_429_active {
                "恢复正常路由状态"
            } else {
                "模拟 429 限流故障转移"
            };
            let demo_mode_label = match demo_mode {
                DemoMode::Normal => "切换为极端测试数据",
                DemoMode::WorstCase => "切换为空态测试数据",
                DemoMode::Empty => "切换为单项测试数据",
                DemoMode::Single => "切换为常规数据",
            };
            groups.push(ShellCommandGroup {
                heading: "演示控制",
                items: vec![
                    ShellCommandDef {
                        id: "toggle-demo-429",
                        label: demo_429_label.into(),
                        category: "演示控制",
                        keywords: kw(&[
                            "toggle-demo-429",
                            "429",
                            "限流",
                            "故障转移",
                            "failover",
                            "演示",
                        ]),
                        icon: LucideIcon::CircleAlert,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "toggle-demo-mode",
                        label: demo_mode_label.into(),
                        category: "演示控制",
                        keywords: kw(&[
                            "toggle-demo-mode",
                            "demo",
                            "极端",
                            "常规",
                            "空态",
                            "单项",
                            "测试数据",
                            "演示",
                        ]),
                        icon: LucideIcon::Sparkles,
                        shortcut: None,
                        action: None,
                    },
                ],
            });
        }

        groups
    }

    /// 读取当前命令面板筛选后的命令条目列表。
    pub fn filtered_commands(&self, cx: &App) -> Vec<CommandPaletteItem> {
        let query = self.command_state.read(cx).query(cx).trim().to_lowercase();
        self.command_groups(cx)
            .into_iter()
            .flat_map(|group| group.items.into_iter())
            .filter(|item| {
                if query.is_empty() {
                    return true;
                }
                item.label.to_lowercase().contains(&query)
                    || item.id.to_lowercase().contains(&query)
                    || item.category.to_lowercase().contains(&query)
                    || item
                        .keywords
                        .iter()
                        .any(|kw| kw.to_lowercase().contains(&query))
            })
            .map(|item| {
                let mut entry =
                    CommandPaletteItem::new(item.id, item.label).category(item.category);
                if let Some(sc) = item.shortcut {
                    entry = entry.shortcut(sc);
                }
                entry
            })
            .collect()
    }

    /// 执行一条命令面板指令。
    pub fn run_command(&mut self, command_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let raw_query = self.command_state.read(cx).query(cx).trim().to_string();
        self.close_palette(window, cx);
        match command_id {
            "paste-import-config" => {
                if let Some(target_tab) = classify_command_palette_paste(&raw_query) {
                    self.store.update(cx, |s, cx| {
                        s.queue_paste_payload(raw_query, target_tab, cx);
                    });
                    let msg = match target_tab {
                        NavTab::Models => "已转入模型页识别配置",
                        NavTab::Capabilities => "已转入能力页识别配置",
                        NavTab::Plugins => "已转入插件页",
                        NavTab::Workbench => "已转入工作台",
                    };
                    self.show_toast(msg, StatusTone::Neutral, cx);
                }
            }
            "nav-workbench" => self.set_active_tab(NavTab::Workbench, cx),
            "nav-models" => self.set_active_tab(NavTab::Models, cx),
            "nav-capabilities" => self.set_active_tab(NavTab::Capabilities, cx),
            "nav-plugins" => self.set_active_tab(NavTab::Plugins, cx),
            "toggle-orrery-pose" => {
                self.set_active_tab(NavTab::Workbench, cx);
                let next_pose = self.orrery.update(cx, |hero, cx| {
                    hero.toggle_pose(window, cx);
                    hero.pose()
                });
                let label = match next_pose {
                    CameraPose::Expanded => "已展开天体仪",
                    CameraPose::Operational => "已收起天体仪",
                };
                self.show_toast(label, StatusTone::Neutral, cx);
            }
            "preview-diff" => {
                self.open_staging_diff(cx);
            }
            "open-traces" => {
                self.store.update(cx, |s, cx| {
                    s.open_runtime_console(RuntimeConsoleTab::Traces, None, cx);
                });
            }
            "open-advanced-routing" => {
                self.store
                    .update(cx, |s, cx| s.open_advanced_routing_command(cx));
            }
            "open-search-sources" => {
                self.set_active_tab(NavTab::Capabilities, cx);
                self.store.update(cx, |s, cx| s.open_search_drawer(cx));
            }
            "probe-local-agents" => {
                self.store
                    .update(cx, |s, cx| s.probe_local_agents_command(cx));
            }
            "refresh-quotas" => {
                self.store.update(cx, |s, cx| s.refresh_provider_quotas(cx));
            }
            "system-plugins" => {
                self.set_active_tab(NavTab::Plugins, cx);
            }
            "system-network" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Network, true, cx);
                });
            }
            "system-logs" => {
                self.store.update(cx, |s, cx| {
                    s.open_runtime_console(RuntimeConsoleTab::Logs, None, cx);
                });
            }
            "system-sync" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Sync, true, cx);
                });
            }
            "system-federation" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Federation, true, cx);
                });
            }
            "system-updates" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Updates, true, cx);
                });
            }
            "toggle-theme" => {
                let _ = self.toggle_theme(cx);
            }
            "toggle-demo-429" => {
                self.store
                    .update(cx, |s, cx| s.toggle_demo_429_simulation(cx));
            }
            "toggle-demo-mode" => {
                self.toggle_demo_mode(window, cx);
            }
            _ => {}
        }
    }

    /// 打开待写入配置的 `SyncDiffModal`（优先脏 Agent，否则回退至主受管 Agent）。
    pub fn open_staging_diff(&mut self, cx: &mut Context<Self>) {
        let opened = self
            .store
            .update(cx, |s, cx| s.open_pending_sync_diff(None, cx));
        if opened {
            return;
        }
        let target_agent = primary_diff_agent_id(self.store.read(cx).model());
        if let Some(agent_id) = target_agent {
            self.store
                .update(cx, |s, cx| s.open_agent_diff(&agent_id, cx));
        } else {
            self.show_toast("暂无已接管的 Agent，无法预览变更", StatusTone::Warn, cx);
        }
    }

    fn render_topbar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let theme_mode = zp_mode(cx);
        let reduced_motion = self.effective_reduced_motion(cx);
        let (
            active_tab,
            runtime_console_open,
            badges,
            badge_tips,
            store_mode,
            gateway_health,
            rate_limited_keys,
            gw_status,
            key_counts,
        ) = {
            let s = self.store.read(cx);
            let m = s.model();
            let badges = m.nav_badges();
            let tips: [Option<SharedString>; 4] = [
                badges
                    .workbench
                    .map(|t| nav_badge_tooltip(m, NavTab::Workbench, t)),
                badges
                    .models
                    .map(|t| nav_badge_tooltip(m, NavTab::Models, t)),
                badges
                    .capabilities
                    .map(|t| nav_badge_tooltip(m, NavTab::Capabilities, t)),
                badges
                    .plugins
                    .map(|t| nav_badge_tooltip(m, NavTab::Plugins, t)),
            ];
            let (gw_health, limited_cnt) = compute_gateway_health(m);
            (
                m.active_tab,
                m.is_runtime_console_open(),
                badges,
                tips,
                s.mode(),
                gw_health,
                limited_cnt,
                m.gateway_status().cloned(),
                aggregate_key_counts(m),
            )
        };

        // 动作导向图标与悬停提示：浅色态显示月亮（点击切深色），深色态显示太阳（点击切浅色）
        let (theme_icon, theme_tip) = match theme_mode {
            ThemeMode::Light => (IconName::Moon, "切换到深色主题"),
            ThemeMode::Dark => (IconName::Sun, "切换到浅色主题"),
        };

        let demo_toggle_meta = match store_mode {
            StoreMode::Demo(DemoMode::Normal) => Some(("常规数据", "切换为极端测试数据")),
            StoreMode::Demo(DemoMode::WorstCase) => Some(("极端数据", "切换为空态测试数据")),
            StoreMode::Demo(DemoMode::Empty) => Some(("空态数据", "切换为单项测试数据")),
            StoreMode::Demo(DemoMode::Single) => Some(("单项数据", "切换为常规演示数据")),
            StoreMode::Live => None,
        };

        let endpoint_part = gw_status
            .as_ref()
            .map(|gw| gw.inference_addr.as_str())
            .unwrap_or("未连接");
        let keys_part = key_counts
            .map(|(avail, total)| format!("密钥 {avail}/{total}"))
            .unwrap_or_else(|| "密钥 —".to_string());
        let uptime_part = gw_status
            .as_ref()
            .map(|gw| format!(" · 运行 {}", format_uptime(gw.uptime_secs)))
            .unwrap_or_default();
        let console_hint = if runtime_console_open {
            "点击返回原页面"
        } else {
            "点击打开运行控制台（请求记录 / 运行日志）"
        };

        let (gw_dot_color, gw_text_color, gw_hover_color, gw_label, gw_tip) = match gateway_health {
            GatewayHealth::Running => (
                c.live,
                c.ink_2,
                c.ink,
                "运行中",
                SharedString::from(format!(
                    "网关运行中 · {endpoint_part} · {keys_part}{uptime_part} · {console_hint}"
                )),
            ),
            GatewayHealth::Failover => (
                c.warn,
                c.warn_fg,
                c.warn_fg,
                "故障转移",
                SharedString::from(format!(
                    "{rate_limited_keys} 把密钥触发 429 限流 · {endpoint_part} · {keys_part} · {console_hint}"
                )),
            ),
            GatewayHealth::Disconnected => (
                c.err,
                c.err_fg,
                c.err_fg,
                "未连接",
                SharedString::from(format!("本机网关未连接 · {console_hint}")),
            ),
        };

        let gw_hover = use_smooth_hover_with_motion(
            "topbar-gateway-status",
            !runtime_console_open,
            reduced_motion,
            window,
            cx,
        );
        let gw_trigger_focus = window
            .use_keyed_state("topbar-gateway-status-focus", cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let gw_tip_delay = zp_tooltip_delay(cx);
        let gw_hover_cb = gw_hover.on_hover();
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let gw_bg = if runtime_console_open {
            c.slab
        } else {
            gw_hover.overlay_bg(c.hover)
        };
        let gw_fg = if runtime_console_open {
            c.ink
        } else {
            gw_hover.lerp_color(gw_text_color, gw_hover_color)
        };
        let gateway_console_btn = h_flex()
            .id("topbar-gateway-status")
            .test_support()
            .track_focus(&gw_trigger_focus)
            .focus_visible(move |s| {
                s.shadow(vec![
                    BoxShadow::new(px(0.0), px(0.0), c.ink)
                        .blur_radius(px(0.0))
                        .spread_radius(focus_stroke_width)
                        .inset(),
                ])
            })
            .w(px_to_rems(86.0))
            .h(tokens.height.small_control)
            .px(tokens.spacing.sm)
            .rounded(tokens.radius.md)
            .border_1()
            .border_color(if runtime_console_open {
                c.line_strong
            } else {
                c.bench.opacity(0.0)
            })
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(tokens.spacing.xs)
            .whitespace_nowrap()
            .bg(gw_bg)
            .text_color(gw_fg)
            .zp_text(tokens.typography.control, &fonts)
            .on_hover(move |hovered, window, cx| {
                gw_hover_cb(hovered, window, cx);
                if !*hovered {
                    zp_tooltip_mark_left(cx);
                }
            })
            .active(move |s| s.bg(c.pressed))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                zp_tooltip_suppress(cx);
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |s, cx| s.toggle_runtime_console(cx));
            }))
            .tooltip_show_delay(gw_tip_delay)
            .tooltip(move |window, cx| {
                zp_tooltip_mark_shown(cx);
                Tooltip::new(gw_tip.clone()).build(window, cx)
            })
            .child(
                div()
                    .size(tokens.layout.status_dot_size)
                    .rounded(tokens.radius.full)
                    .flex_shrink_0()
                    .bg(gw_dot_color),
            )
            .child(gw_label);

        // 顶栏 4 个页签的 200ms ease-out 滑动 1.5px 下划线（进入运行控制台时收起左栏激活下划线）
        let active_ix = NavTab::ALL
            .iter()
            .position(|&tab| tab == active_tab)
            .unwrap_or(0);
        let nav_bounds_rc = window
            .use_keyed_state("topbar-nav-tabs-bounds", cx, |_, _| {
                Rc::new(RefCell::new(NavTabBounds::default()))
            })
            .read(cx)
            .clone();
        let measured_active = (!runtime_console_open)
            .then(|| {
                let b = nav_bounds_rc.borrow();
                let item_b = b.items[active_ix];
                if b.container.size.width > px(0.0) && item_b.size.width > px(0.0) {
                    Some((item_b.origin.x - b.container.origin.x, item_b.size.width))
                } else {
                    None
                }
            })
            .flatten();
        let underline_duration = if reduced_motion || self.tab_switch_from_keyboard {
            Duration::ZERO
        } else {
            tokens.motion.nav_underline
        };
        let sliding_underline = measured_active.map(|(target_left, target_width)| {
            let policy = Transition::new(underline_duration).easing(tokens.motion.gpui_ease_out());
            let left = transition(
                "topbar-nav-underline-left",
                target_left,
                policy.clone(),
                window,
                cx,
            );
            let width = transition(
                "topbar-nav-underline-width",
                target_width,
                policy,
                window,
                cx,
            );
            div()
                .absolute()
                .bottom_0()
                .left(left)
                .w(width)
                .h(tokens.layout.underline_height)
                .bg(c.ink)
        });
        let has_sliding = sliding_underline.is_some();
        let container_bounds = nav_bounds_rc.clone();

        TitleBar::new()
            .h(tokens.height.topbar)
            .bg(c.bench)
            .border_color(c.line)
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap(tokens.spacing.lg)
                    // 品牌标（ZenPie 官方单色 SVG + Name 13px ink）
                    .child(
                        h_flex()
                            .id("topbar-brand")
                            .test_support()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                svg()
                                    .path(ZENPIE_MARK_ICON)
                                    .size(px_to_rems(16.0))
                                    .text_color(c.ink)
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("ZenPie"),
                            ),
                    )
                    // 4 个顶层导航页签（滑动 1.5px 下划线 + 绝对定位固定槽 5px 提示点，零邻项推挤）
                    .child(
                        h_flex()
                            .id("topbar-nav-tabs")
                            .relative()
                            .h_full()
                            .items_center()
                            .on_prepaint(move |bounds, window, cx| {
                                let mut b = container_bounds.borrow_mut();
                                let was_measured = b.measured;
                                b.container = bounds;
                                if !was_measured && bounds.size.width > px(0.0) {
                                    b.measured = true;
                                    if !reduced_motion && !cx.reduce_motion() {
                                        window.request_animation_frame();
                                    }
                                }
                            })
                            .children(NavTab::ALL.into_iter().enumerate().map(|(ix, tab)| {
                                let active = !runtime_console_open && tab == active_tab;
                                let tab_id = SharedString::from(format!("topbar-tab-{}", tab.id()));
                                let tab_hover = use_smooth_hover_with_motion(
                                    tab_id.clone(),
                                    !active,
                                    reduced_motion,
                                    window,
                                    cx,
                                );
                                let text_color = if active {
                                    c.ink
                                } else {
                                    tab_hover.lerp_color(c.ink_3, c.ink_2)
                                };
                                let badge_color = match badges.for_tab(tab) {
                                    Some(StatusTone::Warn) => Some(c.warn),
                                    Some(StatusTone::Err) => Some(c.err),
                                    Some(StatusTone::Live) => Some(c.live),
                                    Some(StatusTone::Neutral) | None => None,
                                };
                                let badge_tip = badge_tips[ix].clone();
                                let has_badge_tip = badge_tip.is_some();
                                let badge_tip_delay = zp_tooltip_delay(cx);
                                let item_bounds = nav_bounds_rc.clone();
                                let tab_focus = window
                                    .use_keyed_state(
                                        SharedString::from(format!(
                                            "topbar-tab-{}-focus",
                                            tab.id()
                                        )),
                                        cx,
                                        |_, cx| cx.focus_handle().tab_stop(true),
                                    )
                                    .read(cx)
                                    .clone();
                                let tab_hover_cb = tab_hover.on_hover();
                                let focus_stroke_width = tokens.layout.focus_stroke_width;

                                div()
                                    .id(tab_id)
                                    .test_support()
                                    .track_focus(&tab_focus)
                                    .focus_visible(move |s| {
                                        s.shadow(vec![
                                            BoxShadow::new(px(0.0), px(0.0), c.ink)
                                                .blur_radius(px(0.0))
                                                .spread_radius(focus_stroke_width)
                                                .inset(),
                                        ])
                                    })
                                    .relative()
                                    .h_full()
                                    .px(tokens.spacing.lg)
                                    .flex()
                                    .items_center()
                                    .whitespace_nowrap()
                                    .text_color(text_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .on_hover(move |hovered, window, cx| {
                                        tab_hover_cb(hovered, window, cx);
                                        if has_badge_tip && !*hovered {
                                            zp_tooltip_mark_left(cx);
                                        }
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                        window.prevent_default();
                                        zp_tooltip_suppress(cx);
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.tab_switch_from_keyboard = false;
                                        this.set_active_tab(tab, cx);
                                    }))
                                    .when_some(badge_tip, |this, tip| {
                                        this.tooltip_show_delay(badge_tip_delay).tooltip(
                                            move |window, cx| {
                                                zp_tooltip_mark_shown(cx);
                                                Tooltip::new(tip.clone()).build(window, cx)
                                            },
                                        )
                                    })
                                    .child(
                                        div()
                                            .on_prepaint(move |bounds, _, _| {
                                                item_bounds.borrow_mut().items[ix] = bounds;
                                            })
                                            .child(tab.label()),
                                    )
                                    // 绝对定位固定角标槽：显隐仅变 opacity，绝不把相邻页签横推 7px
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "topbar-tab-dot-{}",
                                                tab.id()
                                            )))
                                            .test_support()
                                            .absolute()
                                            .top(px_to_rems(14.0))
                                            .right(px_to_rems(6.0))
                                            .size(tokens.layout.status_dot_size)
                                            .rounded(tokens.radius.full)
                                            .bg(badge_color.unwrap_or(c.ink_4))
                                            .opacity(if badge_color.is_some() { 1.0 } else { 0.0 }),
                                    )
                                    // 首帧未量测 bounds 前以静态底线兜底
                                    .when(active && !has_sliding, |this| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .left(tokens.spacing.lg)
                                                .right(tokens.spacing.lg)
                                                .bottom_0()
                                                .h(tokens.layout.underline_height)
                                                .bg(c.ink),
                                        )
                                    })
                            }))
                            .when_some(sliding_underline, |this, bar| this.child(bar)),
                    ),
            )
            .child(
                h_flex()
                    .h_full()
                    .pr(tokens.spacing.lg)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    // 演示模式专属数据集切换（无边框幽灵样式，实时模式绝不渲染）
                    .when_some(demo_toggle_meta, |this, (label, tip)| {
                        this.child(
                            div()
                                .id("topbar-demo-mode-slot")
                                .test_support()
                                .w(px_to_rems(68.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .child(
                                    ZpButton::new("topbar-demo-mode-toggle")
                                        .ghost()
                                        .small()
                                        .smooth_hover(true)
                                        .label(label)
                                        .tooltip(tip)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_demo_mode(window, cx);
                                        })),
                                ),
                        )
                    })
                    // ⌘K 命令面板入口
                    .child(
                        ZpButton::new("topbar-cmd-k")
                            .ghost()
                            .small()
                            .smooth_hover(true)
                            .label("⌘K")
                            .tooltip("打开命令面板（⌘K）")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_palette(window, cx);
                            })),
                    )
                    // 1px 柔和竖向分隔线
                    .child(
                        div()
                            .mx(tokens.spacing.xxs)
                            .w(px(1.0))
                            .h(px_to_rems(14.0))
                            .bg(c.line)
                            .flex_shrink_0(),
                    )
                    // 锁定 86px 网关运行状态胶囊（单击直接切换全画布运行控制台：请求记录 | 运行日志）
                    .child(gateway_console_btn)
                    // 纯图标主题切换（浅色显示月亮切深色，深色显示太阳切浅色）
                    .child(
                        ZpButton::new("topbar-theme-toggle")
                            .icon_only()
                            .smooth_hover(true)
                            .icon(theme_icon)
                            .tooltip(theme_tip)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.toggle_theme(cx);
                            })),
                    )
                    // 纯图标系统设置抽屉入口（网络 / 同步 / 远程节点 / 更新）
                    .child(
                        ZpButton::new("topbar-system-drawer")
                            .icon_only()
                            .smooth_hover(true)
                            .icon(IconName::Settings)
                            .when(self.store.read(cx).model().system_drawer.is_none(), |btn| {
                                btn.tooltip("系统设置")
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                let is_open = this.store.read(cx).model().system_drawer.is_some();
                                this.store.update(cx, |s, cx| {
                                    if is_open {
                                        s.close_system_drawer(cx);
                                    } else {
                                        s.open_system_drawer(SystemSection::Network, cx);
                                    }
                                });
                            })),
                    ),
            )
    }

    fn render_command_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let groups = self.command_groups(cx);

        let mut confirm_ids: Vec<Vec<&'static str>> = Vec::with_capacity(groups.len());
        let mut kit_cmd = KitCommand::new(&self.command_state)
            .bordered(false)
            .rounded(tokens.radius.lg)
            .placeholder("搜索命令、切换页面或系统设置…")
            .aria_label("命令面板搜索")
            .max_h(px_to_rems(320.0))
            .bg(c.slab)
            .text_color(c.ink);

        for (group_ix, group) in groups.into_iter().enumerate() {
            if group_ix > 0 {
                kit_cmd = kit_cmd.separator();
            }
            let mut ids = Vec::with_capacity(group.items.len());
            let mut kit_group = CommandGroup::new().label(group.heading);
            for item in group.items {
                ids.push(item.id);
                let mut kit_item = CommandItem::new()
                    .label(item.label)
                    .icon(Icon::new(item.icon))
                    .keywords(item.keywords);
                if let Some(action) = item.action {
                    kit_item = kit_item.action(action);
                }
                kit_group = kit_group.item(kit_item);
            }
            confirm_ids.push(ids);
            kit_cmd = kit_cmd.group(kit_group);
        }

        let confirm_ids = Rc::new(confirm_ids);
        let weak_query = cx.weak_entity();
        let weak_confirm = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        let kit_cmd = kit_cmd
            .on_query(move |query, _window, cx| {
                let next_q = SharedString::from(query.to_string());
                let _ = weak_query.update(cx, |this, cx| {
                    this.last_palette_query = next_q;
                    cx.notify();
                });
            })
            .on_confirm(move |path: IndexPath, window, cx| {
                if let Some(&cmd_id) = confirm_ids.get(path.section).and_then(|g| g.get(path.row)) {
                    let _ = weak_confirm.update(cx, |this, cx| {
                        this.run_command(cmd_id, window, cx);
                    });
                }
            })
            .on_cancel(move |window, cx| {
                let _ = weak_cancel.update(cx, |this, cx| {
                    this.close_palette(window, cx);
                });
            });

        // 0ms 即时开关（DESIGN.md:308），保留 scrim 遮罩与 FocusTrapElement 焦点环陷阱
        div()
            .id("shell-command-palette-backdrop")
            .test_support()
            .absolute()
            .inset_0()
            .bg(c.scrim)
            .flex()
            .justify_center()
            .items_start()
            .pt(px_to_rems(96.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_palette(window, cx);
                }),
            )
            .child(
                div()
                    .id("shell-command-palette")
                    .test_support()
                    .w(tokens.layout.command_palette_width)
                    .bg(c.slab)
                    .rounded(tokens.radius.lg)
                    .shadow(tokens.shadow.overlay_shadows())
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(kit_cmd)
                    .focus_trap("shell-command-palette", &self.palette_focus_handle),
            )
    }

    fn render_active_page(
        &self,
        active_tab: NavTab,
        runtime_console_open: bool,
    ) -> impl IntoElement {
        let cached_style = StyleRefinement::default().size_full();
        if runtime_console_open {
            return div()
                .id("shell-page-runtime-console")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(AnyView::from(self.runtime_console.clone()).cached(cached_style))
                .into_any_element();
        }
        match active_tab {
            NavTab::Workbench => v_flex()
                .id("shell-page-workbench")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    div()
                        .id("shell-orrery-slot")
                        .w_full()
                        .flex_shrink_0()
                        .child(self.orrery.clone()),
                )
                .child(
                    div()
                        .id("shell-workbench-slot")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(AnyView::from(self.workbench.clone()).cached(cached_style)),
                )
                .into_any_element(),
            NavTab::Models => div()
                .id("shell-page-models")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(AnyView::from(self.models.clone()).cached(cached_style))
                .into_any_element(),
            NavTab::Capabilities => div()
                .id("shell-page-capabilities")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(AnyView::from(self.capabilities.clone()).cached(cached_style))
                .into_any_element(),
            NavTab::Plugins => div()
                .id("shell-page-plugins")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(AnyView::from(self.plugins.clone()).cached(cached_style))
                .into_any_element(),
        }
    }

    fn render_staging_bar(
        &self,
        snapshot: StagingBarSnapshot,
        interactive: bool,
        progress: f32,
        right_inset: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let opacity = if interactive {
            opacity_leads_motion(progress)
        } else {
            progress
        };
        let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), opacity.powi(3));

        let (bg, border, dot_color) = match &snapshot {
            StagingBarSnapshot::Dirty {
                has_drift: true, ..
            } => (c.warn_soft, c.warn_line, c.warn),
            StagingBarSnapshot::Dirty {
                has_drift: false, ..
            } => (c.slab, c.line_strong, c.warn),
            StagingBarSnapshot::Applying => (c.slab, c.line_strong, c.ink_3),
            StagingBarSnapshot::Applied(_) => (c.slab, c.line_strong, c.live),
        };

        let bar_id = if interactive {
            "shell-staging-bar"
        } else {
            "shell-staging-bar-exiting"
        };

        let mut pill = h_flex()
            .id(bar_id)
            .relative()
            .top(px(14.0 * (1.0 - progress)))
            .opacity(opacity)
            .h(px_to_rems(40.0))
            .px(tokens.spacing.md)
            .rounded(tokens.radius.lg)
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow(shadows)
            .items_center()
            .gap(tokens.spacing.sm)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                div()
                    .size(tokens.layout.status_dot_size)
                    .rounded(tokens.radius.full)
                    .flex_shrink_0()
                    .bg(dot_color),
            );

        match snapshot {
            StagingBarSnapshot::Dirty {
                agents,
                total_changes,
                has_drift,
            } => {
                let visible_icons = agents.iter().take(4);
                let overflow_agents = agents.len().saturating_sub(4);
                let status_text = if has_drift {
                    format!("存在外部改动冲突 · {total_changes} 处待处理")
                } else {
                    format!("{total_changes} 处配置待写入")
                };
                let preview_label = if has_drift {
                    "处理冲突 Diff"
                } else {
                    "预览 Diff"
                };

                pill = pill
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .children(visible_icons.map(|agent| {
                                svg()
                                    .path(agent_icon_path(&agent.plugin_id))
                                    .size(px_to_rems(13.0))
                                    .text_color(c.ink_2)
                                    .flex_shrink_0()
                            }))
                            .when(overflow_agents > 0, |this| {
                                this.child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("+{overflow_agents}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(if has_drift { c.warn_fg } else { c.ink })
                            .zp_text(tokens.typography.control, &fonts)
                            .zp_tabular_nums()
                            .child(status_text),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px_to_rems(14.0))
                            .bg(c.line)
                            .flex_shrink_0(),
                    )
                    .child(
                        ZpButton::new("shell-staging-discard")
                            .ghost()
                            .small()
                            .label("撤销暂存")
                            .disabled(!interactive)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store
                                    .update(cx, |s, cx| s.discard_all_staged_changes(cx));
                            })),
                    )
                    .child(
                        ZpButton::new("shell-staging-preview")
                            .primary()
                            .small()
                            .label(preview_label)
                            .disabled(!interactive)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_staging_diff(cx);
                            })),
                    );
            }
            StagingBarSnapshot::Applying => {
                pill = pill.child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.control, &fonts)
                        .child("正在写入配置…"),
                );
            }
            StagingBarSnapshot::Applied(notice) => {
                let done_text = if notice.is_unsync {
                    format!("已解除接管 {}", notice.agent_name)
                } else {
                    format!("已写入 {}", notice.agent_name)
                };
                let rollback_plugin = notice.plugin_id.clone();
                let rollback_snap = notice.snapshot_id.clone();

                pill = pill
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.control, &fonts)
                            .child(done_text),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px_to_rems(14.0))
                            .bg(c.line)
                            .flex_shrink_0(),
                    )
                    .child(
                        ZpButton::new("shell-staging-rollback")
                            .ghost()
                            .small()
                            .label("还原快照")
                            .disabled(!interactive)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let pid = rollback_plugin.clone();
                                let sid = rollback_snap.clone();
                                this.store.update(cx, |s, cx| {
                                    let _ = s.rollback_agent_sync(&pid, Some(sid), cx);
                                    s.clear_last_applied_sync(cx);
                                });
                            })),
                    )
                    .child(
                        ZpButton::new("shell-staging-dismiss")
                            .icon_only()
                            .icon(IconName::Close)
                            .disabled(!interactive)
                            .tooltip("关闭提示")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.store.update(cx, |s, cx| s.clear_last_applied_sync(cx));
                            })),
                    );
            }
        }

        let pill_el = if interactive {
            pill.test_support().into_any_element()
        } else {
            pill.into_any_element()
        };

        div()
            .id(if interactive {
                "shell-staging-wrap"
            } else {
                "shell-staging-wrap-exiting"
            })
            .absolute()
            .left_0()
            .right(right_inset)
            .bottom(tokens.spacing.lg)
            .flex()
            .justify_center()
            .child(pill_el)
    }
}

impl Focusable for AppShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let m = tokens.motion;
        let reduced_motion = self.effective_reduced_motion(cx);

        let (
            active_tab,
            runtime_console_open,
            system_drawer_open,
            has_right_drawer_open,
            sync_modal_open,
            sync_applying,
            palette_open,
            dirty_agents,
            total_staged_changes,
            last_applied_sync,
        ) = {
            let model = self.store.read(cx).model();
            let dirty = model.dirty_agents_summary();
            let total: usize = dirty.iter().map(|d| d.change_count).sum();
            (
                model.active_tab,
                model.is_runtime_console_open(),
                model.system_drawer.is_some(),
                model.has_any_right_drawer_open(),
                model.sync_diff_modal.is_some(),
                model.sync_diff_modal.as_ref().is_some_and(|s| s.applying),
                model.command_palette_open,
                dirty,
                total,
                model.last_applied_sync().cloned(),
            )
        };
        let right_overlay_open = has_right_drawer_open || sync_modal_open;
        let overlay_right_inset = if right_overlay_open {
            responsive_drawer_width(window, cx)
        } else {
            px(0.0)
        };

        // 全局悬浮 `预览 Diff` 暂存台 5 态状态机（Clean / Dirty / Conflict / Reviewing|Applying / Applied）
        let live_staging_snapshot = if palette_open || (sync_modal_open && !sync_applying) {
            None
        } else if sync_applying {
            Some(StagingBarSnapshot::Applying)
        } else if !dirty_agents.is_empty() {
            let has_drift = dirty_agents.iter().any(|d| d.has_drift);
            Some(StagingBarSnapshot::Dirty {
                agents: dirty_agents,
                total_changes: total_staged_changes,
                has_drift,
            })
        } else {
            last_applied_sync.map(StagingBarSnapshot::Applied)
        };
        if let Some(ref snap) = live_staging_snapshot {
            self.last_staging_snapshot = Some(snap.clone());
        }
        let staging_present = live_staging_snapshot.is_some();
        let staging_dur = if reduced_motion {
            Duration::ZERO
        } else if staging_present {
            m.toast_enter
        } else {
            TOAST_EXIT_DURATION
        };
        let staging_easing = if staging_present {
            m.gpui_ease_out()
        } else {
            crisp_exit_easing()
        };
        let staging_presence = Presence::new("shell-staging-presence", staging_present)
            .transition(Transition::new(staging_dur).easing(staging_easing))
            .sample(window, cx);
        if !staging_presence.should_render() {
            self.last_staging_snapshot = None;
        }
        let staging_progress = staging_presence.progress.clamp(0.0, 1.0);
        let rendered_staging = staging_presence
            .should_render()
            .then(|| live_staging_snapshot.or_else(|| self.last_staging_snapshot.clone()))
            .flatten();

        let toast_bottom = if right_overlay_open || rendered_staging.is_some() {
            px_to_rems(68.0)
        } else {
            tokens.spacing.xl
        };

        // Toast 由 gpui_kit::base::Presence 原生驱动进出场（220ms ease-out 进 / 140ms ease-out 出，可中途打断）
        let active_toast = self.active_toast(cx);
        if let Some(ref current) = active_toast {
            self.last_toast_snapshot = Some(current.clone());
        }
        let toast_present = active_toast.is_some();
        let toast_dur = if reduced_motion {
            Duration::ZERO
        } else if toast_present {
            m.toast_enter
        } else {
            TOAST_EXIT_DURATION
        };
        let toast_easing = if toast_present {
            m.gpui_ease_out()
        } else {
            crisp_exit_easing()
        };
        let toast_presence = Presence::new("shell-toast-presence", toast_present)
            .transition(Transition::new(toast_dur).easing(toast_easing))
            .sample(window, cx);
        self.toast_exiting = matches!(toast_presence.phase, PresencePhase::Exiting);
        if !toast_presence.should_render() {
            self.last_toast_snapshot = None;
        }
        let rendered_toast = toast_presence
            .should_render()
            .then(|| active_toast.or_else(|| self.last_toast_snapshot.clone()))
            .flatten();
        let toast_progress = toast_presence.progress.clamp(0.0, 1.0);
        let toast_opacity = if toast_present {
            opacity_leads_motion(toast_progress)
        } else {
            toast_progress
        };
        let toast_shadows = scale_shadows(&tokens.shadow.overlay_shadows(), toast_opacity.powi(3));

        let focus_for_modal = self.focus_handle.clone();

        // SystemDrawer 由 Presence 驱动 240ms 进 / 180ms ease-drawer 退场（退场态脱离 test_support，不拦截 Esc/点击）
        let sys_presence_dur = if reduced_motion {
            Duration::ZERO
        } else if system_drawer_open {
            m.drawer_enter
        } else {
            m.drawer_exit
        };
        let sys_presence = Presence::new("shell-system-drawer-presence", system_drawer_open)
            .transition(Transition::new(sys_presence_dur).easing(m.gpui_ease_drawer()))
            .sample(window, cx);
        let sys_drawer_exiting = !system_drawer_open && sys_presence.should_render();

        v_flex()
            .id("zenpie-app-shell")
            .test_support()
            .key_context(SHELL_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(c.bench)
            .text_color(c.ink)
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.toggle_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                let _ = this.handle_escape(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchWorkbench, _, cx| {
                this.tab_switch_from_keyboard = true;
                this.set_active_tab(NavTab::Workbench, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchModels, _, cx| {
                this.tab_switch_from_keyboard = true;
                this.set_active_tab(NavTab::Models, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchCapabilities, _, cx| {
                this.tab_switch_from_keyboard = true;
                this.set_active_tab(NavTab::Capabilities, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchPlugins, _, cx| {
                this.tab_switch_from_keyboard = true;
                this.set_active_tab(NavTab::Plugins, cx);
            }))
            .on_action(cx.listener(|this, _: &NavigateBack, _, cx| {
                this.store.update(cx, |s, cx| {
                    let _ = s.navigate_back(cx);
                });
            }))
            .on_action(cx.listener(|this, _: &OpenStagingDiff, _, cx| {
                this.open_staging_diff(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, _, cx| {
                let _ = this.toggle_theme(cx);
            }))
            // 1. 44px 固定顶栏（4 顶层页签 + 右侧运行状态控制台胶囊 + 主题 + 系统设置）
            .child(self.render_topbar(window, cx))
            // 2. 主体视口（AnyView::cached 隔离页面 / 运行控制台 + 外击弹回遮罩 + 系统设置抽屉）
            .child(
                div()
                    .id("shell-body")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(c.bench)
                    .child(self.render_active_page(active_tab, runtime_console_open))
                    // 设置抽屉打开时点击主界面任意区域自动弹回（Light-Dismiss，不误触底层控件）
                    .when(system_drawer_open, |this| {
                        this.child(
                            div()
                                .id("shell-system-drawer-backdrop")
                                .test_support()
                                .absolute()
                                .inset_0()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.store.update(cx, |s, cx| s.close_system_drawer(cx));
                                    }),
                                ),
                        )
                    })
                    .when(system_drawer_open, |this| {
                        this.child(
                            div()
                                .id("shell-system-drawer-overlay")
                                .test_support()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(|_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(self.system_drawer.clone()),
                        )
                    })
                    .when(sys_drawer_exiting, |this| {
                        this.child(
                            div()
                                .id("shell-system-drawer-exiting")
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .child(self.system_drawer.clone()),
                        )
                    }),
            )
            // 3. 全局底部悬浮 `预览 Diff` 暂存台（5 态状态机，跨全应用一致心智）
            .when_some(rendered_staging, |this, snap| {
                this.child(self.render_staging_bar(
                    snap,
                    staging_present,
                    staging_progress,
                    overlay_right_inset,
                    cx,
                ))
            })
            // 4. 全局 SyncDiffModal（Proof Sheet，带 scrim 遮罩与 180ms Presence 退场，叠于抽屉之上）
            .child(
                SyncDiffModal::new(&self.store).on_dismiss(move |window, cx| {
                    window.focus(&focus_for_modal, cx);
                }),
            )
            // 5. 全局 ⌘K 命令面板（gpui-component Command + scrim + FocusTrapElement，0ms 即时开关）
            .when(palette_open, |this| {
                this.child(self.render_command_palette(cx))
            })
            // 6. 全局底部居中 28px Toast（最高 Z 层级；悬浮暂存台或抽屉打开时自动抬高至 68px 零重叠）
            .when_some(rendered_toast, |this, (msg, tone)| {
                let dot_color = match tone {
                    StatusTone::Neutral => None,
                    StatusTone::Live => Some(c.live),
                    StatusTone::Warn => Some(c.warn),
                    StatusTone::Err => Some(c.err),
                };
                this.child(
                    div()
                        .id("shell-toast-wrap")
                        .test_support()
                        .absolute()
                        .left_0()
                        .right(overlay_right_inset)
                        .bottom(toast_bottom)
                        .flex()
                        .justify_center()
                        .child(
                            h_flex()
                                .id("shell-toast-dismiss")
                                .relative()
                                .top(px(14.0 * (1.0 - toast_progress)))
                                .opacity(toast_opacity)
                                .max_w(px_to_rems(460.0))
                                .h(tokens.height.control)
                                .px(tokens.spacing.md)
                                .rounded(tokens.radius.md)
                                .bg(c.ink)
                                .shadow(toast_shadows)
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .on_hover(cx.listener(|this, &hovered, _, cx| {
                                    this.set_toast_hovered(hovered, cx);
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.begin_toast_exit(cx);
                                }))
                                .when_some(dot_color, |this, dc| {
                                    this.child(
                                        div()
                                            .size(tokens.layout.status_dot_size)
                                            .rounded(tokens.radius.full)
                                            .flex_shrink_0()
                                            .bg(dc),
                                    )
                                })
                                .child(
                                    OverflowTooltipText::new("shell-toast-msg", msg)
                                        .role(tokens.typography.control)
                                        .color(c.ink_inv),
                                ),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, point, size};

    use super::*;
    use crate::demo::DemoDataset;
    use crate::matrix::Capability;
    use crate::orrery::HitTarget;
    use crate::session::{Command, Update};
    use crate::theme::register_fonts;
    use crate::ui::capabilities::bind_capabilities_keys;
    use crate::ui::models::bind_models_keys;
    use crate::ui::workbench::bind_workbench_keys;

    #[test]
    fn nav_tab_and_orrery_pose_cli_parsing_cover_all_variants() {
        assert_eq!(NavTab::from_cli_str("workbench"), Some(NavTab::Workbench));
        assert_eq!(NavTab::from_cli_str("Models"), Some(NavTab::Models));
        assert_eq!(
            NavTab::from_cli_str("capabilities"),
            Some(NavTab::Capabilities)
        );
        assert_eq!(NavTab::from_cli_str("plugins"), Some(NavTab::Plugins));
        assert_eq!(NavTab::from_cli_str("unknown"), None);

        assert_eq!(parse_orrery_pose("expanded"), Some(CameraPose::Expanded));
        assert_eq!(
            parse_orrery_pose("OPERATIONAL"),
            Some(CameraPose::Operational)
        );
        assert_eq!(parse_orrery_pose("invalid"), None);
    }

    #[test]
    fn orrery_telemetry_timestamps_gateway_health_and_badge_tooltips_are_accurate() {
        assert_eq!(format_timestamp_hms(0), "00:00:00");
        assert_eq!(
            format_timestamp_hms(crate::demo::DEMO_REFERENCE_NOW_MS - 6_500),
            "15:59:53"
        );

        let mut normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let calls = build_orrery_call_records(&normal);
        assert_eq!(calls.len(), 3);
        for rec in &calls {
            let ts = rec
                .timestamp
                .as_deref()
                .expect("真实追踪应包含 HH:MM:SS 时间戳");
            assert_eq!(ts.len(), 8);
            assert_eq!(&ts[2..3], ":");
            assert_eq!(&ts[5..6], ":");
        }
        assert!(!calls[0].is_tool);
        assert_eq!(calls[0].pool_label.as_ref(), "sonnet-4-6");
        assert!(calls[1].is_tool);
        assert_eq!(calls[1].pool_label.as_ref(), "context7");

        // 平静默认启动态：无 429 限流、无待写入角标、选中 Agent (opencode) 遥测正确
        assert_eq!(latest_ttft_ms(&normal), Some(38));
        assert_eq!(selected_orrery_telemetry(&normal), (44.0, Some(38)));
        assert_eq!(aggregate_key_counts(&normal), Some((7, 8)));

        let (health, limited) = compute_gateway_health(&normal);
        assert_eq!(health, GatewayHealth::Running);
        assert_eq!(limited, 0);

        let calm_badges = normal.nav_badges();
        assert_eq!(calm_badges.workbench, None);
        assert_eq!(calm_badges.models, None);
        assert_eq!(calm_badges.capabilities, None);

        // 按需开启 429 模拟与工具变更后，故障转移状态与角标 Tooltip 精确联动
        assert!(normal.toggle_demo_429_simulation());
        let (failover_health, failover_limited) = compute_gateway_health(&normal);
        assert_eq!(failover_health, GatewayHealth::Failover);
        assert_eq!(failover_limited, 1);

        let first_mcp_id = normal
            .matrix_rows()
            .iter()
            .find(|r| r.capability == Capability::Mcp)
            .expect("normal demo has mcp row")
            .assignment
            .id
            .clone();
        let _ = normal.toggle_tool_assignment("claude", Capability::Mcp, &first_mcp_id);

        let badges = normal.nav_badges();
        let wb_tone = badges.workbench.expect("存在待写入后工作台应有提示点");
        let wb_tip = nav_badge_tooltip(&normal, NavTab::Workbench, wb_tone);
        assert!(
            wb_tip.contains("待写入"),
            "工作台提示点 tooltip 应说明待写入状态，实际：{wb_tip}"
        );
        let models_tone = badges.models.expect("开启 429 模拟后模型页应有告警点");
        let models_tip = nav_badge_tooltip(&normal, NavTab::Models, models_tone);
        assert!(
            models_tip.contains("限流"),
            "模型页提示点 tooltip 应说明限流原因，实际：{models_tip}"
        );
        let caps_tone = badges.capabilities.expect("存在待写入后能力页应有提示点");
        let caps_tip = nav_badge_tooltip(&normal, NavTab::Capabilities, caps_tone);
        assert!(
            caps_tip.contains("待写入"),
            "能力页提示点 tooltip 应说明待写入状态，实际：{caps_tip}"
        );

        let empty = DesktopModel::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench);
        assert_eq!(latest_ttft_ms(&empty), None);
        assert_eq!(aggregate_key_counts(&empty), None);

        let single = DesktopModel::from_demo_dataset(DemoDataset::single_item(), NavTab::Workbench);
        assert_eq!(compute_gateway_health(&single), (GatewayHealth::Running, 0));

        let live_disconnected = DesktopModel::new_live(NavTab::Workbench);
        assert_eq!(
            compute_gateway_health(&live_disconnected),
            (GatewayHealth::Disconnected, 0)
        );
    }

    #[gpui_kit::test]
    async fn app_shell_boots_normal_and_worst_case_across_sizes_and_themes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
            bind_models_keys(cx);
            bind_capabilities_keys(cx);
        });

        let cases = [
            (
                DemoMode::Normal,
                ThemeMode::Light,
                1400.0,
                880.0,
                CameraPose::Expanded,
            ),
            (
                DemoMode::Normal,
                ThemeMode::Dark,
                960.0,
                640.0,
                CameraPose::Operational,
            ),
            (
                DemoMode::WorstCase,
                ThemeMode::Light,
                960.0,
                640.0,
                CameraPose::Expanded,
            ),
            (
                DemoMode::WorstCase,
                ThemeMode::Dark,
                1400.0,
                880.0,
                CameraPose::Operational,
            ),
        ];

        for (demo_mode, theme_mode, width, height, pose) in cases {
            cx.update(|cx| apply_theme(theme_mode, cx));
            let opts = AppShellOptions::new()
                .with_initial_tab(NavTab::Workbench)
                .demo_mode(true)
                .worst_case(demo_mode == DemoMode::WorstCase)
                .with_orrery_pose(pose);

            let (handle, shell) = cx
                .update(|cx| {
                    gpui_kit::open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                Default::default(),
                                size(px(width), px(height)),
                            ))),
                            ..Default::default()
                        },
                        cx,
                        move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                    )
                })
                .await
                .expect("open AppShell window");

            cx.update_window(handle, |_, window, cx| {
                // 启用确定性 reduced_motion 以保证无头渲染稳定
                let orrery = shell.read(cx).orrery().clone();
                orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));

                // 1. 渲染工作台页（验证天体仪高度与工作台未塌缩）
                window.render_frame(cx);
                let hero_bounds = window.find("orrery-hero").bounds();
                let wb_bounds = window.find("workbench-page").bounds();
                let expected_hero_h = match pose {
                    CameraPose::Expanded => 344.0,
                    CameraPose::Operational => 86.0,
                };
                assert!(
                    (f32::from(hero_bounds.size.height) - expected_hero_h).abs() < 1.5,
                    "hero height mismatch for {pose:?}: got {}",
                    f32::from(hero_bounds.size.height)
                );
                assert!(
                    f32::from(wb_bounds.size.height) > 200.0,
                    "workbench collapsed at {width}x{height}: got {}",
                    f32::from(wb_bounds.size.height)
                );

                // 演示模式下顶栏存在品牌标、网关状态指示器与无框数据集切换入口
                assert!(window.try_find("topbar-brand").is_some());
                assert!(window.try_find("topbar-gateway-status").is_some());
                assert!(window.try_find("topbar-demo-mode-slot").is_some());
                assert!(orrery.read(cx).ttft_ms().is_some());
                assert!(orrery.read(cx).key_counts().is_some());

                // 点击网关状态指示器应切换全画布运行控制台，按 Esc 关闭返回原页
                window.click("topbar-gateway-status", cx);
                window.render_frame(cx);
                assert!(
                    shell
                        .read(cx)
                        .store()
                        .read(cx)
                        .model()
                        .is_runtime_console_open()
                );
                assert!(window.try_find("shell-page-runtime-console").is_some());
                assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
                window.render_frame(cx);
                assert!(
                    !shell
                        .read(cx)
                        .store()
                        .read(cx)
                        .model()
                        .is_runtime_console_open()
                );
                assert!(window.try_find("shell-page-runtime-console").is_none());

                // 2. 点击顶栏模型页签并渲染
                window.click("topbar-tab-models", cx);
                window.render_frame(cx);
                assert_eq!(shell.read(cx).active_tab(cx), NavTab::Models);
                assert!(window.try_find("shell-page-models").is_some());

                // 3. 点击顶栏能力页签并渲染
                window.click("topbar-tab-capabilities", cx);
                window.render_frame(cx);
                assert_eq!(shell.read(cx).active_tab(cx), NavTab::Capabilities);
                assert!(window.try_find("shell-page-capabilities").is_some());
            })
            .expect("update AppShell window");
        }
    }

    #[gpui_kit::test]
    async fn cross_page_flows_and_topmost_first_escape_chain(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
            bind_models_keys(cx);
            bind_capabilities_keys(cx);
        });

        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true);

        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open AppShell integration window");

        let mut first_pool_id = String::new();

        // 步骤 1：在天体仪画布上真实鼠标点击密钥池行星 → 跳转模型页并打开对应供应商抽屉
        cx.update_window(handle, |_, window, cx| {
            let orrery = shell.read(cx).orrery().clone();
            orrery.update(cx, |h, cx| {
                h.set_reduced_motion(Some(true), cx);
                h.complete_startup(cx);
            });
            window.render_frame(cx);

            let hero_origin = window.find("orrery-hero").bounds().origin;
            let regions = orrery.read(cx).last_hit_regions();
            let pool_region = regions
                .iter()
                .find(|r| matches!(r.target, HitTarget::Pool(_)))
                .expect("orrery exposes clickable pool region");
            if let HitTarget::Pool(id) = &pool_region.target {
                first_pool_id = id.clone();
            }
            let pool_pt = point(
                hero_origin.x + px(pool_region.center.x as f32),
                hero_origin.y + px(pool_region.center.y as f32),
            );
            window.pointer_down(pool_pt, MouseButton::Left, cx);
            window.pointer_up(pool_pt, MouseButton::Left, cx);
            window.render_frame(cx);

            let store = shell.read(cx).store().clone();
            assert_eq!(shell.read(cx).active_tab(cx), NavTab::Models);
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some(first_pool_id.as_str())
            );
        })
        .expect("pool click flow");

        // 步骤 2：切回工作台并在天体仪上真实点击西侧 Agent 节点 → 选中对应 Agent
        cx.update_window(handle, |_, window, cx| {
            shell.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
            window.render_frame(cx);

            let orrery = shell.read(cx).orrery().clone();
            let hero_origin = window.find("orrery-hero").bounds().origin;
            let regions = orrery.read(cx).last_hit_regions();
            let agent_region = regions
                .iter()
                .find(|r| matches!(r.target, HitTarget::Agent(_)))
                .expect("orrery exposes clickable agent region");
            let clicked_agent_id = match &agent_region.target {
                HitTarget::Agent(id) => id.clone(),
                _ => unreachable!(),
            };
            let agent_pt = point(
                hero_origin.x + px(agent_region.center.x as f32),
                hero_origin.y + px(agent_region.center.y as f32),
            );
            window.pointer_down(agent_pt, MouseButton::Left, cx);
            window.pointer_up(agent_pt, MouseButton::Left, cx);
            window.render_frame(cx);

            let store = shell.read(cx).store().clone();
            assert_eq!(shell.read(cx).active_tab(cx), NavTab::Workbench);
            assert_eq!(
                store.read(cx).model().selected_agent_id.as_deref(),
                Some(clicked_agent_id.as_str())
            );
        })
        .expect("agent click flow");

        // 步骤 3：工作台工具勾选 → 能力页待同步提示点 → ⌘K 触发 SyncDiffModal 并应用
        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            store.update(cx, |s, cx| {
                assert!(s.select_agent("claude", cx));
            });
            let first_mcp_id = store
                .read(cx)
                .model()
                .matrix_rows()
                .iter()
                .find(|r| r.capability == Capability::Mcp)
                .expect("demo has mcp row")
                .assignment
                .id
                .clone();
            store.update(cx, |s, cx| {
                let _ = s.toggle_tool_assignment("claude", Capability::Mcp, &first_mcp_id, cx);
            });
            window.render_frame(cx);
            let badges = store.read(cx).model().nav_badges();
            assert_eq!(badges.workbench, Some(StatusTone::Warn));
            assert_eq!(badges.capabilities, Some(StatusTone::Warn));

            shell.update(cx, |s, cx| s.toggle_palette(window, cx));
            window.render_frame(cx);
            assert!(shell.read(cx).is_palette_open(cx));
            assert!(shell.read(cx).filtered_commands(cx).len() >= 13);

            shell.update(cx, |s, cx| s.run_command("preview-diff", window, cx));
            window.render_frame(cx);
            assert!(!shell.read(cx).is_palette_open(cx));
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .sync_diff_modal
                    .as_ref()
                    .map(|m| m.agent_id.as_str()),
                Some("claude")
            );
            assert!(window.try_find("sync-diff-modal").is_some());

            let applied = store.update(cx, |s, cx| s.apply_sync_diff(cx));
            assert!(applied);
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_none());
            assert_eq!(store.read(cx).model().agent_pending_count("claude"), 0);
        })
        .expect("tool toggle and sync diff flow");

        // 步骤 4：单抽屉互斥 + ⌘K → SystemDrawer → 严格 Topmost-First Escape 逐层关闭链路
        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            store.update(cx, |s, cx| {
                s.open_pool_in_models(&first_pool_id, cx);
                assert_eq!(
                    s.model().models_drawer_pool.as_deref(),
                    Some(first_pool_id.as_str())
                );
                // 单抽屉互斥：打开系统抽屉自动关闭模型页抽屉
                s.open_system_drawer(SystemSection::Network, cx);
                s.plan_agent_sync("claude", cx);
            });
            shell.update(cx, |s, cx| s.toggle_palette(window, cx));
            window.render_frame(cx);

            assert!(store.read(cx).model().command_palette_open);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            assert_eq!(
                store.read(cx).model().system_drawer,
                Some(SystemSection::Network)
            );
            assert!(store.read(cx).model().models_drawer_pool.is_none());
            assert!(window.try_find("shell-system-drawer-overlay").is_some());

            // Esc 1：关闭 CommandPalette
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(!store.read(cx).model().command_palette_open);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            assert!(store.read(cx).model().system_drawer.is_some());

            // Esc 2：关闭 SyncDiffModal
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_none());
            assert!(store.read(cx).model().system_drawer.is_some());

            // Esc 3：关闭 SystemDrawer
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(store.read(cx).model().system_drawer.is_none());

            // 单独验证 Models 详情抽屉的 Esc 关闭
            store.update(cx, |s, cx| s.open_pool_in_models(&first_pool_id, cx));
            window.render_frame(cx);
            assert!(store.read(cx).model().models_drawer_pool.is_some());
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(store.read(cx).model().models_drawer_pool.is_none());

            // 步骤 5：命令面板切换主题与 DemoMode 压测切换
            shell.update(cx, |s, cx| s.run_command("toggle-theme", window, cx));
            assert_eq!(zp_mode(cx), ThemeMode::Dark);
            assert!(shell.read(cx).active_toast(cx).is_some());

            shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
            window.render_frame(cx);
            assert_eq!(
                shell.read(cx).store().read(cx).mode(),
                StoreMode::Demo(DemoMode::WorstCase)
            );
        })
        .expect("topmost-first escape and demo toggle");
    }

    #[gpui_kit::test]
    async fn live_mode_hides_demo_toggle_and_persists_theme_prefs(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
        });

        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let (_upd_tx, upd_rx) = tokio::sync::mpsc::unbounded_channel::<Update>();

        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
        let store_for_win = store.clone();
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| {
                        cx.new(|cx| {
                            AppShell::with_store(
                                store_for_win,
                                AppShellOptions::new().with_initial_tab(NavTab::Workbench),
                                window,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open live AppShell window");

        cx.update_window(handle, |_, window, cx| {
            let orrery = shell.read(cx).orrery().clone();
            orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));
            window.render_frame(cx);

            // 实时模式绝不渲染演示数据切换按钮，但展示未连接网关指示器
            assert!(!shell.read(cx).is_demo_mode(cx));
            assert!(window.try_find("topbar-demo-mode-slot").is_none());
            assert!(window.try_find("topbar-gateway-status").is_some());

            // 切换主题后应向实时会话发送 SaveDesktopPrefs
            shell.update(cx, |s, cx| {
                let next = s.toggle_theme(cx);
                assert_eq!(next, ThemeMode::Dark);
            });
            let cmd = cmd_rx.try_recv().expect("SaveDesktopPrefs emitted");
            match cmd {
                Command::SaveDesktopPrefs(prefs) => {
                    assert_eq!(prefs.theme_mode(), ThemeMode::Dark);
                }
                other => panic!("unexpected command: {other:?}"),
            }
        })
        .expect("live mode checks");
    }

    #[gpui_kit::test]
    async fn orrery_core_click_toggles_pose_and_workbench_keys_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
            bind_models_keys(cx);
            bind_capabilities_keys(cx);
        });

        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true);
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open AppShell window");

        cx.update_window(handle, |_, window, cx| {
            let orrery = shell.read(cx).orrery().clone();
            orrery.update(cx, |h, cx| {
                h.set_reduced_motion(Some(true), cx);
                h.complete_startup(cx);
            });
            window.render_frame(cx);
            assert_eq!(orrery.read(cx).pose(), CameraPose::Expanded);

            // 点击 ZenPie 点云核心（HitTarget::Core）应切换展开态 ↔ 操作态
            let hero_origin = window.find("orrery-hero").bounds().origin;
            let core_region = orrery
                .read(cx)
                .last_hit_regions()
                .into_iter()
                .find(|r| matches!(r.target, HitTarget::Core))
                .expect("orrery exposes clickable core region");
            let core_pt = point(
                hero_origin.x + px(core_region.center.x as f32),
                hero_origin.y + px(core_region.center.y as f32),
            );
            window.pointer_down(core_pt, MouseButton::Left, cx);
            window.pointer_up(core_pt, MouseButton::Left, cx);
            window.render_frame(cx);
            assert_eq!(orrery.read(cx).pose(), CameraPose::Operational);

            // 再次点击操作态核心应切回展开态
            let core_region_ops = orrery
                .read(cx)
                .last_hit_regions()
                .into_iter()
                .find(|r| matches!(r.target, HitTarget::Core))
                .expect("operational orrery exposes core region");
            let core_pt_ops = point(
                hero_origin.x + px(core_region_ops.center.x as f32),
                hero_origin.y + px(core_region_ops.center.y as f32),
            );
            window.pointer_down(core_pt_ops, MouseButton::Left, cx);
            window.pointer_up(core_pt_ops, MouseButton::Left, cx);
            window.render_frame(cx);
            assert_eq!(orrery.read(cx).pose(), CameraPose::Expanded);

            // 点击顶栏网关状态胶囊直接切换全画布运行控制台（请求记录 | 运行日志），再按 Esc 返回原页面
            window.click("topbar-gateway-status", cx);
            window.render_frame(cx);
            assert!(shell.read(cx).is_runtime_console_open(cx));
            assert!(window.try_find("shell-page-runtime-console").is_some());
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(!shell.read(cx).is_runtime_console_open(cx));
            assert!(window.try_find("shell-page-workbench").is_some());

            // 打开系统设置抽屉后，点击主内容区外击遮罩应自动弹回抽屉
            let store_h = shell.read(cx).store().clone();
            store_h.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Federation, cx);
            });
            window.render_frame(cx);
            assert_eq!(
                shell.read(cx).store().read(cx).model().system_drawer,
                Some(SystemSection::Federation)
            );
            assert!(window.try_find("shell-system-drawer-backdrop").is_some());
            let backdrop_bounds = window.find("shell-system-drawer-backdrop").bounds();
            let outside_pt = point(
                backdrop_bounds.origin.x + px(40.0),
                backdrop_bounds.origin.y + px(80.0),
            );
            window.pointer_down(outside_pt, MouseButton::Left, cx);
            window.pointer_up(outside_pt, MouseButton::Left, cx);
            window.render_frame(cx);
            assert!(
                shell
                    .read(cx)
                    .store()
                    .read(cx)
                    .model()
                    .system_drawer
                    .is_none(),
                "点击主界面任意区域应自动弹回系统设置抽屉"
            );

            // 验证工作台键盘导航（bind_workbench_keys）已接通：聚焦工作台后按 ↓ 切换选中 Agent
            let wb_focus = shell.read(cx).workbench().read(cx).focus_handle(cx);
            let before_agent = shell
                .read(cx)
                .store()
                .read(cx)
                .model()
                .selected_agent_id
                .clone();
            window.focus(&wb_focus, cx);
            window.dispatch_keystroke(gpui_kit::Keystroke::parse("down").expect("down key"), cx);
            window.render_frame(cx);
            let after_agent = shell
                .read(cx)
                .store()
                .read(cx)
                .model()
                .selected_agent_id
                .clone();
            assert_ne!(
                before_agent, after_agent,
                "工作台键盘 ↓ 应切换到下一个 Agent"
            );
        })
        .expect("core click and workbench key flow");
    }

    #[gpui_kit::test]
    async fn toast_auto_dismiss_hover_pause_and_exit_animation_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
        });

        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true);
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open AppShell toast window");

        // 1. 非错误 Store Toast：3.5s 后触发 Presence 140ms 退场态，退场完毕后彻底卸载
        cx.update_window(handle, |_, window, cx| {
            let orrery = shell.read(cx).orrery().clone();
            orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));
            let first_mcp_id = shell
                .read(cx)
                .store()
                .read(cx)
                .model()
                .matrix_rows()
                .iter()
                .find(|r| r.capability == Capability::Mcp)
                .expect("demo has mcp row")
                .assignment
                .id
                .clone();
            shell.update(cx, |s, cx| {
                s.set_reduced_motion(Some(false), cx);
                s.store().update(cx, |st, cx| {
                    let _ = st.toggle_tool_assignment("claude", Capability::Mcp, &first_mcp_id, cx);
                });
            });
            window.render_frame(cx);
            assert!(shell.read(cx).store().read(cx).model().toast.is_some());
            assert!(shell.read(cx).active_toast(cx).is_some());
            assert!(window.try_find("shell-toast-wrap").is_some());
            assert!(!shell.read(cx).is_toast_closing());
        })
        .expect("show store toast");

        // 完成 220ms 进场后再推进至 3.5s 自动关闭点
        cx.background_executor
            .advance_clock(Duration::from_millis(300));
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("toast entered frame");

        cx.background_executor
            .advance_clock(Duration::from_millis(3_300));
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            assert!(shell.read(cx).store().read(cx).model().toast.is_none());
            window.render_frame(cx);
            assert!(
                shell.read(cx).is_toast_closing(),
                "3.5s 到期后应由 Presence 驱动 140ms 退场动画"
            );
            assert!(
                window.try_find("shell-toast-wrap").is_some(),
                "140ms 退场期间 Toast 仍应挂载渲染"
            );
        })
        .expect("toast closing frame");

        cx.background_executor
            .advance_clock(Duration::from_millis(160));
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(shell.read(cx).active_toast(cx).is_none());
            assert!(!shell.read(cx).is_toast_closing());
            assert!(window.try_find("shell-toast-wrap").is_none());
            assert!(shell.read(cx).store().read(cx).model().toast.is_none());
        })
        .expect("toast cleared after 140ms presence exit");

        // 2. 悬停暂停自动淡出，移开后恢复计时
        cx.update_window(handle, |_, window, cx| {
            shell.update(cx, |s, cx| {
                s.show_toast("悬停测试", StatusTone::Live, cx);
                s.set_toast_hovered(true, cx);
            });
            window.render_frame(cx);
        })
        .expect("hover toast");

        cx.background_executor
            .advance_clock(Duration::from_millis(5_000));
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                shell.read(cx).active_toast(cx).is_some(),
                "悬停期间 Toast 不得自动淡出"
            );
            assert!(!shell.read(cx).is_toast_closing());
            shell.update(cx, |s, cx| s.set_toast_hovered(false, cx));
        })
        .expect("unhover toast");

        cx.background_executor
            .advance_clock(Duration::from_millis(3_600));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("unhover exit start");
        cx.background_executor
            .advance_clock(Duration::from_millis(160));
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(shell.read(cx).active_toast(cx).is_none());
            assert!(window.try_find("shell-toast-wrap").is_none());
        })
        .expect("toast dismissed after unhover");

        // 3. reduced_motion 下 3.5s 到期直接卸载，不等待 140ms 动画
        cx.update_window(handle, |_, window, cx| {
            shell.update(cx, |s, cx| {
                s.set_reduced_motion(Some(true), cx);
                s.show_toast("直切关闭测试", StatusTone::Neutral, cx);
            });
            window.render_frame(cx);
        })
        .expect("reduced motion toast");

        cx.background_executor
            .advance_clock(Duration::from_millis(3_500));
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(shell.read(cx).active_toast(cx).is_none());
            assert!(!shell.read(cx).is_toast_closing());
            assert!(window.try_find("shell-toast-wrap").is_none());
        })
        .expect("reduced motion instant clear");

        // 4. 错误 Toast 永不自动淡出，必须手动关闭
        cx.update_window(handle, |_, window, cx| {
            shell.update(cx, |s, cx| {
                s.set_reduced_motion(Some(false), cx);
                s.show_toast("写入失败：权限不足", StatusTone::Err, cx);
            });
            window.render_frame(cx);
        })
        .expect("error toast");

        cx.background_executor
            .advance_clock(Duration::from_millis(10_000));
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                shell.read(cx).active_toast(cx).is_some(),
                "错误级 Toast 不应自动淡出"
            );
            assert!(!shell.read(cx).is_toast_closing());
            shell.update(cx, |s, cx| s.dismiss_toast(cx));
            assert!(shell.read(cx).active_toast(cx).is_none());
        })
        .expect("error toast manual dismiss");
    }

    #[gpui_kit::test]
    async fn workbench_events_drive_orrery_vernier_collapse_and_demo_routes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
        });

        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true);
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open AppShell window");

        let (orrery, wb, store) = cx
            .update_window(handle, |_, window, cx| {
                let orrery = shell.read(cx).orrery().clone();
                let wb = shell.read(cx).workbench().clone();
                let store = shell.read(cx).store().clone();
                orrery.update(cx, |h, cx| {
                    h.set_reduced_motion(Some(false), cx);
                    h.complete_startup(cx);
                });
                window.render_frame(cx);

                // 默认选中 opencode：游标目标 44.0 TPS，TTFT 38ms
                assert!((orrery.read(cx).tps_target() - 44.0).abs() < 1e-6);
                assert_eq!(orrery.read(cx).ttft_ms(), Some(38));

                // 1. 真实鼠标悬停工作台侧栏 codex 行 -> 发出 WorkbenchEvent::HoverAgent
                window.hover("wb-agent-row:agent-codex", cx);
                (orrery, wb, store)
            })
            .expect("hover codex row");

        // 1. 验证 codex 悬停驱动游标预览目标切至 58.0 TPS，TTFT 29ms
        cx.update_window(handle, |_, window, cx| {
            assert!((orrery.read(cx).tps_target() - 58.0).abs() < 1e-6);
            assert_eq!(orrery.read(cx).preview_ttft(), Some(29));
            assert_eq!(orrery.read(cx).effective_ttft_ms(), Some(29));

            // 2. 真实鼠标悬停不接管 Agent (dsh) 行 -> 游标归零显示 '—'，TTFT 归空
            window.hover("wb-agent-row:agent-dsh", cx);
        })
        .expect("hover dsh row");

        cx.update_window(handle, |_, _, cx| {
            assert_eq!(orrery.read(cx).tps_target(), 0.0);
            assert_eq!(orrery.read(cx).preview_ttft(), None);
            assert_eq!(orrery.read(cx).effective_ttft_ms(), None);

            // 3. 移出侧栏悬停 -> 回到选中 Agent (opencode) 44.0 TPS / 38ms
            wb.update(cx, |_, cx| {
                cx.emit(WorkbenchEvent::HoverAgent(None));
            });
        })
        .expect("unhover sidebar");

        cx.update_window(handle, |_, _, cx| {
            assert!((orrery.read(cx).tps_target() - 44.0).abs() < 1e-6);
            assert_eq!(orrery.read(cx).preview_ttft(), None);
            assert_eq!(orrery.read(cx).effective_ttft_ms(), Some(38));

            // 4. 选中不接管 Agent (dsh) -> 游标目标归零 '—'
            store.update(cx, |s, cx| {
                assert!(s.select_agent("dsh", cx));
            });
        })
        .expect("select dsh");

        cx.update_window(handle, |_, _, cx| {
            assert_eq!(orrery.read(cx).tps_target(), 0.0);
            assert_eq!(orrery.read(cx).ttft_ms(), None);

            // 切回 claude -> 31.0 TPS / 52ms
            store.update(cx, |s, cx| {
                assert!(s.select_agent("claude", cx));
            });
        })
        .expect("select claude");

        cx.update_window(handle, |_, _, cx| {
            assert!((orrery.read(cx).tps_target() - 31.0).abs() < 1e-6);
            assert_eq!(orrery.read(cx).ttft_ms(), Some(52));

            // 5. RequestCollapseHero -> 展开态平滑切至操作态 86px
            assert_eq!(orrery.read(cx).pose(), CameraPose::Expanded);
            wb.update(cx, |_, cx| {
                cx.emit(WorkbenchEvent::RequestCollapseHero);
            });
        })
        .expect("emit collapse hero");

        let before_routes = cx
            .update_window(handle, |_, _, cx| {
                assert_eq!(orrery.read(cx).pose(), CameraPose::Operational);
                let before = orrery.read(cx).active_route_count();
                // 6. DemoActionTriggered -> 仅演示模式下发射一条真实天体仪路由
                wb.update(cx, |_, cx| {
                    cx.emit(WorkbenchEvent::DemoActionTriggered {
                        agent_id: "claude".into(),
                        tool_id: Some("context7".into()),
                    });
                });
                before
            })
            .expect("emit demo action");

        cx.update_window(handle, |_, _, cx| {
            assert!(
                orrery.read(cx).active_route_count() > before_routes,
                "Demo 交互应发射天体仪路由光点"
            );
        })
        .expect("workbench <-> orrery bidirectional wiring");
    }

    #[gpui_kit::test]
    async fn command_palette_popover_429_toggle_and_fixed_position_guards(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
        });

        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true);
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open AppShell window");

        cx.update_window(handle, |_, window, cx| {
            let orrery = shell.read(cx).orrery().clone();
            orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));
            shell.update(cx, |s, cx| s.set_reduced_motion(Some(true), cx));
            window.render_frame(cx);

            // 记录平静态下顶栏页签与网关按钮精确坐标（验证 Fixed Position Rule）
            let models_tab_before = window.find("topbar-tab-models").bounds();
            let caps_tab_before = window.find("topbar-tab-capabilities").bounds();
            let gw_btn_before = window.find("topbar-gateway-status").bounds();
            assert!(
                (f32::from(gw_btn_before.size.width) - 86.0).abs() < 1.5,
                "网关状态按钮应锁定 86px 宽度，实际 {}",
                f32::from(gw_btn_before.size.width)
            );

            // 1. 打开 ⌘K 命令面板：校验 480px 宽度、原生 FocusTrap 与 CommandState 检索
            shell.update(cx, |s, cx| s.toggle_palette(window, cx));
            window.render_frame(cx);
            let palette_bounds = window.find("shell-command-palette").bounds();
            assert!((f32::from(palette_bounds.size.width) - 480.0).abs() < 1.5);
            assert!(gpui_kit::base::active_focus_trap(window, cx).is_some());

            let cmd_state = shell.read(cx).command_state().clone();
            cmd_state.update(cx, |st, cx| st.set_query("429", window, cx));
            window.render_frame(cx);
            let filtered = shell.read(cx).filtered_commands(cx);
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].id.as_ref(), "toggle-demo-429");
            assert_eq!(filtered[0].title.as_ref(), "模拟 429 限流故障转移");

            // 2. 执行 429 限流模拟：校验状态切换且顶栏按钮/页签零位移
            shell.update(cx, |s, cx| s.run_command("toggle-demo-429", window, cx));
            window.render_frame(cx);
            assert!(!shell.read(cx).is_palette_open(cx));
            assert!(
                shell
                    .read(cx)
                    .store()
                    .read(cx)
                    .model()
                    .is_demo_429_simulated()
            );

            let models_tab_after = window.find("topbar-tab-models").bounds();
            let caps_tab_after = window.find("topbar-tab-capabilities").bounds();
            let gw_btn_after = window.find("topbar-gateway-status").bounds();
            assert_eq!(models_tab_before.origin.x, models_tab_after.origin.x);
            assert_eq!(caps_tab_before.origin.x, caps_tab_after.origin.x);
            assert_eq!(gw_btn_before.origin.x, gw_btn_after.origin.x);
            assert!((f32::from(gw_btn_after.size.width) - 86.0).abs() < 1.5);

            // 3. 点击顶栏网关状态按钮切换全画布运行控制台并支持 Esc 返回
            window.click("topbar-gateway-status", cx);
            window.render_frame(cx);
            assert!(shell.read(cx).is_runtime_console_open(cx));
            assert!(window.try_find("shell-page-runtime-console").is_some());
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(!shell.read(cx).is_runtime_console_open(cx));

            // 4. 再次执行 toggle-demo-429 应恢复正常路由状态
            shell.update(cx, |s, cx| s.run_command("toggle-demo-429", window, cx));
            assert!(
                !shell
                    .read(cx)
                    .store()
                    .read(cx)
                    .model()
                    .is_demo_429_simulated()
            );
        })
        .expect("command palette, popover, and fixed position checks");
    }

    #[gpui_kit::test]
    async fn demo_periodic_route_timer_pauses_properly_and_never_runs_in_live_mode(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
        });

        // 1. Live 模式严格不挂载演示路由定时器（Real Event Rule）
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let (_upd_tx, upd_rx) = tokio::sync::mpsc::unbounded_channel::<Update>();
        let live_store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
        let live_store_win = live_store.clone();
        let (live_handle, live_shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| {
                        cx.new(|cx| {
                            AppShell::with_store(
                                live_store_win,
                                AppShellOptions::new().with_initial_tab(NavTab::Workbench),
                                window,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open live shell");
        cx.update_window(live_handle, |_, _, cx| {
            assert!(
                !live_shell.read(cx).has_demo_route_timer(),
                "实时模式绝不得启动演示路由定时器"
            );
        })
        .expect("live check");

        // 2. Demo 模式下：切离工作台暂停，回到工作台且非 reduced_motion 后 4.6s 触发路由
        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Models)
            .demo_mode(true);
        let (demo_handle, demo_shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open demo shell");

        cx.update_window(demo_handle, |_, _, cx| {
            assert!(demo_shell.read(cx).has_demo_route_timer());
            assert_eq!(
                demo_shell.read(cx).orrery().read(cx).active_route_count(),
                0
            );
        })
        .expect("demo initial models tab");

        // 在模型页等待 4.6s：定时器暂停发射，路由计数保持 0
        cx.background_executor
            .advance_clock(Duration::from_millis(4_700));
        cx.run_until_parked();
        cx.update_window(demo_handle, |_, _, cx| {
            assert_eq!(
                demo_shell.read(cx).orrery().read(cx).active_route_count(),
                0,
                "离开工作台页签时演示路由定时器必须暂停"
            );
            // 切回工作台、完成开场并关闭 reduced_motion
            demo_shell.update(cx, |s, cx| {
                s.set_reduced_motion(Some(false), cx);
                s.orrery().update(cx, |h, cx| {
                    h.set_reduced_motion(Some(false), cx);
                    h.complete_startup(cx);
                });
                s.set_active_tab(NavTab::Workbench, cx);
            });
        })
        .expect("switch to workbench");

        let before = cx
            .update_window(demo_handle, |_, _, cx| {
                demo_shell.read(cx).orrery().read(cx).active_route_count()
            })
            .expect("read before count");

        cx.background_executor
            .advance_clock(Duration::from_millis(4_700));
        cx.run_until_parked();

        cx.update_window(demo_handle, |_, _, cx| {
            assert!(
                demo_shell.read(cx).orrery().read(cx).active_route_count() > before,
                "工作台激活且无遮罩时 4.6s 演示定时器应发射平静路由"
            );
        })
        .expect("demo periodic route fired");
    }

    #[gpui_kit::test]
    async fn command_palette_includes_updated_terminology_and_navigation_commands(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
        });

        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true);
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open command palette shell");

        cx.update_window(handle, |_, window, cx| {
            let items = shell.read(cx).filtered_commands(cx);
            let labels: Vec<&str> = items.iter().map(|i| i.title.as_ref()).collect();
            for required in [
                "远程节点",
                "请求记录",
                "高级路由",
                "配置搜索源",
                "检测本机 Agent",
            ] {
                assert!(
                    labels.contains(&required),
                    "⌘K 命令面板应包含 `{required}`，当前列表：{labels:?}"
                );
            }
            for forbidden in ["联邦", "备援", "对等节点"] {
                assert!(
                    !labels.iter().any(|l| l.contains(forbidden)),
                    "⌘K 命令面板不得出现禁用术语 `{forbidden}`：{labels:?}"
                );
            }

            let store = shell.read(cx).store().clone();
            shell.update(cx, |s, cx| s.run_command("open-traces", window, cx));
            assert!(store.read(cx).model().is_runtime_console_open());
            assert_eq!(
                store.read(cx).model().runtime_console_tab(),
                RuntimeConsoleTab::Traces
            );

            shell.update(cx, |s, cx| {
                s.run_command("open-advanced-routing", window, cx);
            });
            assert!(!store.read(cx).model().is_runtime_console_open());
            assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
            assert!(store.read(cx).model().is_advanced_routing_drawer_open());

            shell.update(cx, |s, cx| {
                s.run_command("open-search-sources", window, cx);
            });
            assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
            assert!(store.read(cx).model().is_search_drawer_open());
            assert!(store.update(cx, |s, cx| s.handle_escape(cx)));
            assert!(!store.read(cx).model().is_search_drawer_open());

            shell.update(cx, |s, cx| s.run_command("nav-plugins", window, cx));
            assert_eq!(store.read(cx).model().active_tab, NavTab::Plugins);

            shell.update(cx, |s, cx| s.run_command("probe-local-agents", window, cx));
            assert_eq!(store.read(cx).model().active_tab, NavTab::Workbench);
            assert!(store.read(cx).model().is_agents_probed());

            // ⌘K 打开运行日志应进入全画布运行控制台的 Logs 页签
            shell.update(cx, |s, cx| s.run_command("system-logs", window, cx));
            assert!(store.read(cx).model().is_runtime_console_open());
            assert_eq!(
                store.read(cx).model().runtime_console_tab(),
                RuntimeConsoleTab::Logs
            );
            // ⌘K 打开系统分区应标记 system_drawer_instant_swap = true（0ms 直切）
            shell.update(cx, |s, cx| s.run_command("system-network", window, cx));
            assert_eq!(
                store.read(cx).model().system_drawer,
                Some(SystemSection::Network)
            );
            assert!(store.read(cx).model().system_drawer_instant_swap());

            // ⌘K 粘贴任意 API Key / MCP URL：打开面板 -> 输入/粘贴 -> 渲染帧自动刷新 KitCommand 列表并置顶“识别并导入粘贴的配置…”
            shell.update(cx, |s, cx| s.toggle_palette(window, cx));
            window.render_frame(cx);
            assert!(shell.read(cx).is_palette_open(cx));
            shell.update(cx, |s, cx| {
                s.command_state.update(cx, |st, cx| {
                    st.set_query("sk-ant-api03-pasteanywhere9999", window, cx);
                });
            });
            window.render_frame(cx);
            // 校验已渲染的 CommandState 顶部命中项即为动态注入的“智能识别”组（section 0, row 0）
            assert_eq!(
                shell.read(cx).command_state().read(cx).selected_index(),
                Some(IndexPath::new(0).section(0))
            );
            let paste_items = shell.read(cx).filtered_commands(cx);
            assert_eq!(
                paste_items.first().map(|i| i.title.as_ref()),
                Some("识别并导入粘贴的配置…")
            );
            shell.update(cx, |s, cx| {
                s.run_command("paste-import-config", window, cx);
            });
            assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
            assert_eq!(
                store.read(cx).model().queued_paste_payload(),
                Some("sk-ant-api03-pasteanywhere9999")
            );

            // 开发期数据集切换 4 态循环：Normal -> WorstCase -> Empty -> Single -> Normal
            shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
            assert_eq!(
                shell.read(cx).store().read(cx).mode(),
                StoreMode::Demo(DemoMode::WorstCase)
            );
            shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
            assert_eq!(
                shell.read(cx).store().read(cx).mode(),
                StoreMode::Demo(DemoMode::Empty)
            );
            shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
            assert_eq!(
                shell.read(cx).store().read(cx).mode(),
                StoreMode::Demo(DemoMode::Single)
            );
            shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
            assert_eq!(
                shell.read(cx).store().read(cx).mode(),
                StoreMode::Demo(DemoMode::Normal)
            );
        })
        .expect("verify command palette items and actions");
    }

    #[test]
    fn command_palette_paste_classifier_routes_models_and_capabilities() {
        assert_eq!(
            classify_command_palette_paste("sk-ant-api03-secretvalue1234"),
            Some(NavTab::Models)
        );
        assert_eq!(
            classify_command_palette_paste("OPENAI_API_KEY=sk-test-00000000"),
            Some(NavTab::Models)
        );
        assert_eq!(
            classify_command_palette_paste(
                r#"{"mcpServers":{"context7":{"url":"https://mcp.context7.com/mcp"}}}"#
            ),
            Some(NavTab::Capabilities)
        );
        assert_eq!(
            classify_command_palette_paste("https://mcp.notion.com/mcp"),
            Some(NavTab::Capabilities)
        );
        assert_eq!(
            classify_command_palette_paste("ZenAppDev/zenpie-skills"),
            Some(NavTab::Capabilities)
        );
        assert_eq!(classify_command_palette_paste("工作台"), None);
    }

    /// 端到端双起点 KLM 集成测试（session 29517f0c 客观验收门禁）：
    /// - **Loop A（工作台 Agent 优先 → 原位补货 → 仅预绑来源 Agent → 1 次点击弹出 SyncDiffModal，全程 ≤ 3 次点击、0 次重复选 Agent）**；
    /// - **Loop B（货架 / ⌘K 全局粘贴直通 → 0 预选 → 1 次点击行内 AgentStrip 绑定 → 1 次点击页头预览 Diff 弹出 SyncDiffModal，全程 ≤ 3 次点击、0 折返）**。
    #[gpui_kit::test]
    async fn dual_entry_klm_loop_a_and_loop_b_complete_within_three_clicks(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
            bind_models_keys(cx);
            bind_capabilities_keys(cx);
        });

        let opts = AppShellOptions::new()
            .demo_mode(true)
            .with_initial_tab(NavTab::Workbench)
            .with_orrery_pose(CameraPose::Operational);
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open dual-entry KLM integration window");

        // ----------------------------------------------------------------
        // Loop A-1（能力原位补货）：工作台选中 codex -> 点击「+ 添加能力」-> 粘贴 MCP URL 提交 -> 仅预绑 codex -> 1 次点击页头预览 Diff
        // ----------------------------------------------------------------
        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            store.update(cx, |s, cx| {
                assert!(s.select_agent("codex", cx));
            });
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Workbench);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .selected_agent()
                    .map(|a| a.agent_id.as_str()),
                Some("codex")
            );
            assert_eq!(store.read(cx).model().pending_write_count(), 0);

            // 点击 1：在工作台点击「+ 添加能力」原位跳入能力页，携带 intake_origin_agent = codex 并自动聚焦 44px 输入条
            window.click("wb-tools-add-capability-slot", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
            assert_eq!(store.read(cx).model().intake_origin_agent(), Some("codex"));
            let cap_view = shell.read(cx).capabilities().clone();
            assert!(
                cap_view
                    .read(cx)
                    .intake_input()
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "Loop A 跳入能力页后必须自动聚焦 44px 智能输入条"
            );

            // 粘贴（不计点击）并点击 2：提交 MCP 地址 -> 仅预选 codex（0 其它 Agent 受影响），确认接入
            let cap_input = cap_view.read(cx).intake_input().clone();
            cap_input.update(cx, |inp, cx| {
                inp.set_value("https://mcp.linear.example.com/mcp", window, cx);
            });
            cap_view.update(cx, |v, cx| v.submit_intake(window, cx));
            window.render_frame(cx);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("intake drawer should open for MCP URL");
                assert_eq!(draft.selected_agents.len(), 1);
                assert!(draft.selected_agents.contains("codex"));
            }
            window.click("cap-intake-confirm-manual-wrap", cx);
            window.render_frame(cx);

            // 校验仅 codex 产生待写入（0 其它 Agent 被触碰）
            assert_eq!(store.read(cx).model().agent_pending_count("codex"), 1);
            assert_eq!(store.read(cx).model().agent_pending_count("claude"), 0);
            assert_eq!(store.read(cx).model().agent_pending_count("opencode"), 0);
            assert_eq!(store.read(cx).model().agent_pending_count("pi"), 0);
            assert_eq!(store.read(cx).model().agent_pending_count("zed"), 0);

            // 点击 3：1 次点击全局悬浮暂存条「预览 Diff」就地弹出 codex 的 SyncDiffModal
            window.click("shell-staging-preview", cx);
            window.render_frame(cx);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .sync_diff_modal
                    .as_ref()
                    .map(|m| m.agent_id.as_str()),
                Some("codex")
            );
            assert!(window.try_find("sync-diff-modal").is_some());
            assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().pending_write_count(), 0);
        })
        .expect("Loop A capabilities flow");

        // ----------------------------------------------------------------
        // Loop A-2（模型原位补货）：回到工作台选中 codex -> 打开模型选择器点击「+ 接入新密钥」-> 粘贴密钥提交 -> 仅预绑 codex -> 1 次点击页头预览 Diff
        // ----------------------------------------------------------------
        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            shell.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
            store.update(cx, |s, cx| {
                assert!(s.select_agent("codex", cx));
            });
            window.render_frame(cx);

            // 打开模型选择器并点击「+ 接入新密钥」
            window.click("wb-model-picker-trigger", cx);
            window.render_frame(cx);
            window.click("wb-model-picker-add-key-slot", cx);
            window.render_frame(cx);

            assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
            assert_eq!(store.read(cx).model().intake_origin_agent(), Some("codex"));
            let models_view = shell.read(cx).models().clone();
            assert!(
                models_view
                    .read(cx)
                    .intake_input()
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "Loop A 跳入模型页后必须自动聚焦 44px 智能输入条"
            );

            // 粘贴 MiniMax 密钥并提交 -> 自动仅绑定 codex，不触碰其它 Agent
            let models_input = models_view.read(cx).intake_input().clone();
            models_input.update(cx, |inp, cx| {
                inp.set_value("mm-cn-loopatest0001", window, cx);
            });
            window.render_frame(cx);
            window.click("models-intake-submit-wrap", cx);
            window.render_frame(cx);

            assert_eq!(store.read(cx).model().intake_origin_agent(), None);
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_agent("codex")
                    .is_some_and(|a| a.pending_sync)
            );
            assert!(
                !store
                    .read(cx)
                    .model()
                    .find_agent("claude")
                    .is_some_and(|a| a.pending_sync)
            );
            assert!(
                !store
                    .read(cx)
                    .model()
                    .find_agent("opencode")
                    .is_some_and(|a| a.pending_sync)
            );

            // 1 次点击全局悬浮暂存台「预览 Diff」就地打开 codex 的 SyncDiffModal
            window.click("shell-staging-preview", cx);
            window.render_frame(cx);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .sync_diff_modal
                    .as_ref()
                    .map(|m| m.agent_id.as_str()),
                Some("codex")
            );
            assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().total_pending_write_count(), 0);
        })
        .expect("Loop A models flow");

        // ----------------------------------------------------------------
        // Loop B-1（⌘K 全局粘贴直通能力页）：⌘K 粘贴 mcpServers JSON -> 0 预选确认接入 -> 1 次点击行内 AgentStrip 绑定 claude -> 1 次点击页头预览 Diff
        // ----------------------------------------------------------------
        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            shell.update(cx, |s, cx| s.toggle_palette(window, cx));
            window.render_frame(cx);
            shell.update(cx, |s, cx| {
                s.command_state.update(cx, |st, cx| {
                    st.set_query(
                        r#"{"mcpServers":{"stripe-k":{"url":"https://mcp.stripe.example.com/mcp"}}}"#,
                        window,
                        cx,
                    );
                });
            });
            window.render_frame(cx);
            assert_eq!(
                shell.read(cx).command_state().read(cx).selected_index(),
                Some(IndexPath::new(0).section(0))
            );

            // 点击/回车 1：确认「识别并导入粘贴的配置…」-> 自动跳转能力页并打开批量导入预览，0 预选
            shell.update(cx, |s, cx| {
                s.run_command("paste-import-config", window, cx);
            });
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("⌘K paste should open capabilities intake drawer");
                assert!(
                    draft.selected_agents.is_empty(),
                    "Loop B 全局粘贴直通不得擅自预选任何 Agent"
                );
            }

            // 确认接入（0 绑定）
            window.click("cap-intake-confirm-manual-wrap", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().pending_write_count(), 0);

            // 点击 2：1 次点击新增行上的行内 AgentStrip 芯片将 stripe-k 分配给 claude
            window.click(
                (gpui_kit::ElementId::from("cap-strip-mcp-stripe-k"), "claude"),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().agent_pending_count("claude"), 1);

            // 点击 3：1 次点击全局悬浮暂存条「预览 Diff」就地打开 claude 的 SyncDiffModal（0 折返）
            window.click("shell-staging-preview", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .sync_diff_modal
                    .as_ref()
                    .map(|m| m.agent_id.as_str()),
                Some("claude")
            );
            assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().total_pending_write_count(), 0);
        })
        .expect("Loop B capabilities ⌘K paste flow");

        // ----------------------------------------------------------------
        // Loop B-2（⌘K 全局粘贴直通模型页）：⌘K 粘贴 API Key -> 入池且 0 自动绑定 -> 1 次点击行内 AgentStrip 绑定 codex -> 1 次点击页头预览 Diff
        // ----------------------------------------------------------------
        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            let ant_keys_before = store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic pool")
                .keys
                .len();

            shell.update(cx, |s, cx| s.toggle_palette(window, cx));
            window.render_frame(cx);
            shell.update(cx, |s, cx| {
                s.command_state.update(cx, |st, cx| {
                    st.set_query("sk-ant-api03-loopbtest0000", window, cx);
                });
            });
            window.render_frame(cx);
            assert_eq!(
                shell.read(cx).command_state().read(cx).selected_index(),
                Some(IndexPath::new(0).section(0))
            );

            // 点击/回车 1：确认导入 -> 自动转入模型页并真实入池，不擅自改动任何 Agent 绑定
            shell.update(cx, |s, cx| {
                s.run_command("paste-import-config", window, cx);
            });
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic pool")
                    .keys
                    .len(),
                ant_keys_before + 1
            );
            assert_eq!(store.read(cx).model().total_pending_write_count(), 0);

            // 点击 2：1 次点击行内 AgentStrip 芯片将 anthropic 绑定给 codex
            window.click(
                (
                    gpui_kit::ElementId::from("models-agents-anthropic"),
                    "codex",
                ),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().total_pending_write_count(), 1);

            // 点击 3：1 次点击全局悬浮暂存台「预览 Diff」就地弹出 codex 的 SyncDiffModal（0 折返）
            window.click("shell-staging-preview", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .sync_diff_modal
                    .as_ref()
                    .map(|m| m.agent_id.as_str()),
                Some("codex")
            );
            assert!(window.try_find("sync-diff-modal").is_some());
        })
        .expect("Loop B models ⌘K paste flow");
    }

    #[gpui_kit::test]
    async fn plugins_tab_orrery_call_drilldown_and_global_staging_bar_state_machine(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
            bind_workbench_keys(cx);
            bind_models_keys(cx);
            bind_capabilities_keys(cx);
            crate::ui::plugins_view::bind_plugins_keys(cx);
        });

        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true);
        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open AppShell");

        cx.update_window(handle, |_, window, cx| {
            shell.update(cx, |s, cx| s.set_reduced_motion(Some(true), cx));
            let store = shell.read(cx).store().clone();
            window.render_frame(cx);

            // 1. 顶层「插件」页签点击即切至 PluginsView（⌘4 同级独立视图）
            assert!(window.try_find("topbar-tab-plugins").is_some());
            window.click("topbar-tab-plugins", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Plugins);
            assert!(window.try_find("shell-page-plugins").is_some());

            // 2. 切回工作台并发射一条演示合成路由，触发 CallRecordClicked 应直达运行控制台并支持 ⌘[ 返回
            window.click("topbar-tab-workbench", cx);
            window.render_frame(cx);
            assert!(shell.update(cx, |s, cx| s.emit_demo_route(Some("claude"), None, cx)));
            let synthetic_id = format!("demo-route-{}", shell.read(cx).demo_route_seq);
            assert!(
                store
                    .read(cx)
                    .model()
                    .trace_rows()
                    .iter()
                    .any(|r| r.request_id == synthetic_id),
                "演示合成路由必须同步写入 trace_rows 以便点击后立即聚焦瀑布流"
            );
            let orrery_h = shell.read(cx).orrery().clone();
            orrery_h.update(cx, |_, cx| {
                cx.emit(OrreryHeroEvent::CallRecordClicked(synthetic_id.clone()));
            });
        })
        .expect("emit CallRecordClicked from orrery");

        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            window.render_frame(cx);
            assert!(store.read(cx).model().is_runtime_console_open());
            assert_eq!(
                store.read(cx).model().runtime_console_tab(),
                RuntimeConsoleTab::Traces
            );
            assert!(window.try_find("shell-page-runtime-console").is_some());

            // NavigateBack 原路返回工作台
            store.update(cx, |s, cx| {
                assert!(s.navigate_back(cx));
            });
            window.render_frame(cx);
            assert!(!store.read(cx).model().is_runtime_console_open());
            assert_eq!(store.read(cx).model().active_tab, NavTab::Workbench);

            // 3. 全局悬浮暂存台 5 态：Clean 隐藏 -> Dirty 出现 -> Reviewing 隐藏 -> Applied 展示并可关闭 -> Discard 清零
            assert!(window.try_find("shell-staging-bar").is_none());
            store.update(cx, |s, cx| {
                assert!(s.toggle_agent_global_rules_sync("opencode", cx));
            });
            window.render_frame(cx);
            assert!(window.try_find("shell-staging-bar").is_some());
            assert!(window.try_find("shell-staging-preview").is_some());
            assert!(window.try_find("shell-staging-discard").is_some());

            // Reviewing 态：打开 SyncDiffModal 时隐藏悬浮条
            window.click("shell-staging-preview", cx);
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            assert!(window.try_find("shell-staging-bar").is_none());

            // Applied 态：应用落盘后转为完成态并展示「还原快照」
            assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_none());
            assert!(window.try_find("shell-staging-bar").is_some());
            assert!(window.try_find("shell-staging-rollback").is_some());

            // 点击关闭按钮回到 Clean 态
            window.click("shell-staging-dismiss", cx);
            window.render_frame(cx);
            assert!(window.try_find("shell-staging-bar").is_none());

            // 再次制造脏态并点「撤销暂存」应一键清零
            store.update(cx, |s, cx| {
                assert!(s.toggle_agent_global_rules_sync("opencode", cx));
            });
            window.render_frame(cx);
            assert!(window.try_find("shell-staging-discard").is_some());
            window.click("shell-staging-discard", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().total_staged_changes_count(), 0);
            assert!(window.try_find("shell-staging-bar").is_none());
        })
        .expect("plugins tab, orrery drilldown, and staging bar state machine");
    }
}
