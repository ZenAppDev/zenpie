//! ZenPie 桌面端窗口壳（`AppShell`）。
//!
//! 结构遵循 `DESIGN.md` Layout、Fixed Position、Topmost First 与 Navigation 规范：
//! - 顶部 44px `TitleBar`（`bench` 底 + 底部 `line` 发丝线 + macOS 红绿灯留空），
//!   左侧承载品牌字标与 3 个顶层页签（`工作台` / `模型` / `能力`），绝不新增第 4 个页签；
//! - 激活页签底部 1.5px `ink` 下划线，右上角按 `DesktopModel::nav_badges()` 显示 5px `warn` / `err` 提示点；
//! - 右侧固定位置控件：演示模式下显示 `常规数据` / `极端数据` 数据集切换（实时模式隐藏）、`⌘K` 命令面板、`系统` 抽屉入口与 `浅色` / `深色` 主题切换；
//! - 主内容区按页签切换：工作台为天体仪 `OrreryHeroView` + `WorkbenchView`（嵌入式模态关闭，由 `AppShell` 全局挂载），
//!   模型页为 `ModelsView`，能力页为 `CapabilitiesView`；
//! - 全局浮层严格按 Z-order 叠加：当前页与页内 468px 抽屉 → `SystemDrawerView` → `SyncDiffModal`（带 `scrim`）→ `CommandPalette`（带 `scrim`，0ms 开关）→ `Toast`；
//! - `Esc` 严格遵循 `The Topmost First Rule` 经 `DesktopStore::handle_escape()` 逐层关闭并归还焦点。

use std::fmt;

use gpui_kit::component::input::InputState;
use gpui_kit::component::{IconName, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _, Window, actions, div,
    px,
};

use crate::demo::DemoMode;
use crate::orrery::{CameraPose, NodeStatus};
use crate::theme::{ZpTextStyled as _, apply_theme, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::{ThemeMode, px_to_rems};
use crate::ui::capabilities::CapabilitiesView;
use crate::ui::components::{
    CommandPalette, CommandPaletteItem, StatusTone, Toast, ZpButton,
};
use crate::ui::models::ModelsView;
use crate::ui::orrery_hero::{OrreryCallRecord, OrreryHeroEvent, OrreryHeroView};
use crate::ui::state::{DesktopModel, DesktopStore, StoreEvent, StoreMode, SystemSection};
use crate::ui::sync_modal::SyncDiffModal;
use crate::ui::system_drawer::SystemDrawerView;
use crate::ui::workbench::WorkbenchView;

const SHELL_KEY_CONTEXT: &str = "ZenPieShell";

/// 天体仪展开态底部展示的真实调用摘要上限。
const MAX_ORRERY_RECENT_CALLS: usize = 3;

actions!(
    zenpie_shell,
    [
        ToggleCommandPalette,
        DismissOverlay,
        SelectNextCommand,
        SelectPrevCommand,
        ConfirmCommand,
        SwitchWorkbench,
        SwitchModels,
        SwitchCapabilities,
        ToggleTheme,
    ]
);

/// 注册 `AppShell` 全局快捷键（应在启动阶段、菜单构造前调用一次）。
pub fn bind_shell_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-k", ToggleCommandPalette, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-k", ToggleCommandPalette, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("escape", DismissOverlay, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextCommand, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("up", SelectPrevCommand, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("enter", ConfirmCommand, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-1", SwitchWorkbench, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-2", SwitchModels, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-3", SwitchCapabilities, Some(SHELL_KEY_CONTEXT)),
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

/// 顶栏三个核心导航页签（遵循 `The Agent-First Rule`，不为 MCP/Skills/CLI 单开顶层页签）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavTab {
    /// 工作台（以 Agent 为核心实体）。
    #[default]
    Workbench,
    /// 模型（密钥池与路由资源库）。
    Models,
    /// 能力（MCP / Skills / CLI 资源库）。
    Capabilities,
}

impl NavTab {
    /// 全部顶层页签（按固定顺序排列）。
    pub const ALL: [Self; 3] = [Self::Workbench, Self::Models, Self::Capabilities];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Models => "models",
            Self::Capabilities => "capabilities",
        }
    }

    /// 中文界面标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workbench => "工作台",
            Self::Models => "模型",
            Self::Capabilities => "能力",
        }
    }

    /// 从 CLI `--page` 参数解析。
    pub fn from_cli_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "workbench" => Some(Self::Workbench),
            "models" => Some(Self::Models),
            "capabilities" => Some(Self::Capabilities),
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
}

impl NavBadges {
    /// 读取指定页签的提示点色调。
    pub const fn for_tab(&self, tab: NavTab) -> Option<StatusTone> {
        match tab {
            NavTab::Workbench => self.workbench,
            NavTab::Models => self.models,
            NavTab::Capabilities => self.capabilities,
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

/// 从 `DesktopModel` 投影天体仪左下角展示的最近真实调用摘要（最多 3 条，按时间倒序）。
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
            let pool_label = if row.provider.trim().is_empty() {
                row.target.clone()
            } else {
                model.pool_label(&row.provider)
            };
            let status = if row.status == 429 || row.hops.iter().any(|h| h.status == Some(429)) {
                NodeStatus::Warn
            } else if row.status >= 500 || row.status == 401 || row.status == 403 {
                NodeStatus::Err
            } else {
                NodeStatus::Neutral
            };
            OrreryCallRecord::new(
                row.request_id.clone(),
                agent_label,
                pool_label,
                row.total_ms,
                status,
            )
        })
        .collect()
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

/// ZenPie 桌面端主窗口壳视图。
pub struct AppShell {
    store: Entity<DesktopStore>,
    orrery: Entity<OrreryHeroView>,
    workbench: Entity<WorkbenchView>,
    models: Entity<ModelsView>,
    capabilities: Entity<CapabilitiesView>,
    system_drawer: Entity<SystemDrawerView>,
    options: AppShellOptions,
    focus_handle: FocusHandle,
    palette_input: Entity<InputState>,
    palette_selected_ix: usize,
    shell_toast: Option<(SharedString, StatusTone)>,
    last_store_toast_id: u64,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for AppShell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppShell")
            .field("options", &self.options)
            .field("palette_selected_ix", &self.palette_selected_ix)
            .field("has_shell_toast", &self.shell_toast.is_some())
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
        let palette_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索命令、切换页面或打开系统…"));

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
                            s.set_active_tab(NavTab::Capabilities, cx);
                            s.select_single(&tool_id, cx);
                            s.open_capabilities_drawer(cx);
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
        let system_drawer = cx.new(|cx| SystemDrawerView::new(store.clone(), cx));

        let last_store_toast_id = store
            .read(cx)
            .model()
            .toast
            .as_ref()
            .map_or(0, |t| t.id);

        let subscriptions = Self::build_subscriptions(&store, &orrery, &palette_input, cx);

        let mut shell = Self {
            store,
            orrery,
            workbench,
            models,
            capabilities,
            system_drawer,
            options,
            focus_handle,
            palette_input,
            palette_selected_ix: 0,
            shell_toast: None,
            last_store_toast_id,
            _subscriptions: subscriptions,
        };
        shell.sync_orrery_from_store(true, cx);
        shell
    }

    fn build_subscriptions(
        store: &Entity<DesktopStore>,
        orrery: &Entity<OrreryHeroView>,
        palette_input: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let store_obs = cx.observe(store, |this, _, cx| {
            this.sync_orrery_from_store(false, cx);
            cx.notify();
        });
        let store_sub = cx.subscribe(store, |this, _, event, cx| match event {
            StoreEvent::RoutesObserved(routes) => {
                this.orrery.update(cx, |hero, cx| {
                    for req in routes {
                        hero.launch_route(req.clone(), cx);
                    }
                });
            }
            StoreEvent::ToastShown(toast) => {
                this.last_store_toast_id = toast.id;
                this.shell_toast = None;
                cx.notify();
            }
            StoreEvent::ErrorOccurred(_) => {
                cx.notify();
            }
            StoreEvent::QuitRequested => {
                cx.quit();
            }
        });
        let orrery_sub = cx.subscribe(orrery, |_, _, event, cx| {
            if matches!(event, OrreryHeroEvent::PoseChanged(_)) {
                cx.notify();
            }
        });
        let input_obs = cx.observe(palette_input, |this, _, cx| {
            this.palette_selected_ix = 0;
            cx.notify();
        });
        vec![store_obs, store_sub, orrery_sub, input_obs]
    }

    fn sync_orrery_from_store(&mut self, seed_initial_routes: bool, cx: &mut Context<Self>) {
        let (scene, tps, recent_calls, initial_routes, store_toast) = {
            let model = self.store.read(cx).model();
            let initial_routes = if seed_initial_routes {
                model
                    .recent_orrery_routes()
                    .into_iter()
                    .rev()
                    .take(MAX_ORRERY_RECENT_CALLS)
                    .collect()
            } else {
                Vec::new()
            };
            (
                model.orrery_scene_input(),
                model.current_tps(),
                build_orrery_call_records(model),
                initial_routes,
                model.toast.clone(),
            )
        };

        self.orrery.update(cx, |hero, cx| {
            hero.sync_scene(&scene, cx);
            hero.set_tps(tps, cx);
            hero.set_recent_calls(recent_calls, cx);
            for route in initial_routes {
                hero.launch_route(route, cx);
            }
        });

        if let Some(toast) = store_toast
            && toast.id != self.last_store_toast_id
        {
            self.last_store_toast_id = toast.id;
            self.shell_toast = None;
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

    /// 获取系统抽屉视图句柄。
    pub fn system_drawer(&self) -> &Entity<SystemDrawerView> {
        &self.system_drawer
    }

    /// 当前激活页签。
    pub fn active_tab(&self, cx: &App) -> NavTab {
        self.store.read(cx).model().active_tab
    }

    /// 是否处于离线演示模式。
    pub fn is_demo_mode(&self, cx: &App) -> bool {
        self.store.read(cx).mode().is_demo()
    }

    /// 当前命令面板是否打开。
    pub fn is_palette_open(&self, cx: &App) -> bool {
        self.store.read(cx).model().command_palette_open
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

    /// 仅在演示模式下切换 `DemoMode::Normal` ↔ `DemoMode::WorstCase`（供 `break-ui` 实时切换压测）。
    pub fn toggle_demo_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current_demo) = self.store.read(cx).mode().demo_mode() else {
            return;
        };
        let next_demo = match current_demo {
            DemoMode::Normal => DemoMode::WorstCase,
            DemoMode::WorstCase => DemoMode::Normal,
        };
        let current_tab = self.active_tab(cx);

        let new_store = cx.new(|cx| DesktopStore::new_demo(next_demo, current_tab, cx));
        let new_workbench = cx.new(|cx| {
            WorkbenchView::new(new_store.clone(), window, cx).with_embedded_sync_modal(false)
        });
        let new_models = cx.new(|cx| ModelsView::new(new_store.clone(), window, cx));
        let new_capabilities = cx.new(|cx| CapabilitiesView::new(new_store.clone(), window, cx));
        let new_system_drawer = cx.new(|cx| SystemDrawerView::new(new_store.clone(), cx));

        let subscriptions =
            Self::build_subscriptions(&new_store, &self.orrery, &self.palette_input, cx);

        self.store = new_store;
        self.workbench = new_workbench;
        self.models = new_models;
        self.capabilities = new_capabilities;
        self.system_drawer = new_system_drawer;
        self.options.demo_mode = true;
        self.options.worst_case = next_demo == DemoMode::WorstCase;
        self.last_store_toast_id = 0;
        self._subscriptions = subscriptions;

        self.sync_orrery_from_store(true, cx);
        let msg = match next_demo {
            DemoMode::Normal => "已切换为常规演示数据",
            DemoMode::WorstCase => "已切换为极端压测数据",
        };
        self.show_toast(msg, StatusTone::Neutral, cx);
    }

    /// 打开或关闭命令面板（0ms 立即切换，关闭时焦点归还壳体）。
    pub fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_open = !self.is_palette_open(cx);
        self.palette_selected_ix = 0;
        self.store
            .update(cx, |s, cx| s.set_command_palette_open(next_open, cx));
        if next_open {
            self.palette_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            let input_focus = self.palette_input.read(cx).focus_handle(cx);
            window.focus(&input_focus, cx);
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

    /// 显示一条底部确认提示条。
    pub fn show_toast(
        &mut self,
        message: impl Into<SharedString>,
        tone: StatusTone,
        cx: &mut Context<Self>,
    ) {
        self.shell_toast = Some((message.into(), tone));
        cx.notify();
    }

    /// 关闭当前底部提示条。
    pub fn dismiss_toast(&mut self, cx: &mut Context<Self>) {
        let had_shell = self.shell_toast.take().is_some();
        self.store.update(cx, |s, cx| s.dismiss_toast(cx));
        if had_shell {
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

    fn all_commands(&self, cx: &App) -> Vec<CommandPaletteItem> {
        let mode = zp_mode(cx);
        let toggle_theme_label = match mode {
            ThemeMode::Light => "切换到深色主题",
            ThemeMode::Dark => "切换到浅色主题",
        };
        let orrery_pose_label = match self.orrery.read(cx).pose() {
            CameraPose::Expanded => "收起天体仪（切换操作态）",
            CameraPose::Operational => "展开天体仪（切换展开态）",
        };
        let store_mode = self.store.read(cx).mode();
        let pending_count = self.store.read(cx).model().pending_write_count();
        let diff_label = if pending_count > 0 {
            format!("预览待写入 Diff（{pending_count} 项）")
        } else {
            "预览配置同步 Diff".to_string()
        };

        let mut items = vec![
            CommandPaletteItem::new("nav-workbench", "前往工作台")
                .category("导航")
                .shortcut("⌘1"),
            CommandPaletteItem::new("nav-models", "前往模型")
                .category("导航")
                .shortcut("⌘2"),
            CommandPaletteItem::new("nav-capabilities", "前往能力")
                .category("导航")
                .shortcut("⌘3"),
            CommandPaletteItem::new("toggle-orrery-pose", orrery_pose_label).category("天体仪"),
            CommandPaletteItem::new("preview-diff", diff_label).category("同步"),
            CommandPaletteItem::new("refresh-quotas", "刷新供应商配额").category("模型"),
            CommandPaletteItem::new("system-plugins", "插件管理").category("系统"),
            CommandPaletteItem::new("system-network", "网络代理").category("系统"),
            CommandPaletteItem::new("system-logs", "运行日志").category("系统"),
            CommandPaletteItem::new("system-sync", "跨设备同步").category("系统"),
            CommandPaletteItem::new("system-federation", "节点联邦").category("系统"),
            CommandPaletteItem::new("system-updates", "检查更新").category("系统"),
            CommandPaletteItem::new("toggle-theme", toggle_theme_label).category("外观"),
        ];

        if let StoreMode::Demo(demo_mode) = store_mode {
            let demo_label = match demo_mode {
                DemoMode::Normal => "切换为极端数据（break-ui）",
                DemoMode::WorstCase => "切换为常规数据",
            };
            items.push(CommandPaletteItem::new("toggle-demo-mode", demo_label).category("演示"));
        }

        items
    }

    /// 读取当前命令面板筛选后的命令条目列表。
    pub fn filtered_commands(&self, cx: &App) -> Vec<CommandPaletteItem> {
        let query = self.palette_input.read(cx).value().trim().to_lowercase();
        let all = self.all_commands(cx);
        if query.is_empty() {
            return all;
        }
        all.into_iter()
            .filter(|item| {
                item.title.to_lowercase().contains(&query)
                    || item.id.to_lowercase().contains(&query)
                    || item
                        .category
                        .as_ref()
                        .is_some_and(|c| c.to_lowercase().contains(&query))
            })
            .collect()
    }

    /// 执行一条命令面板指令。
    pub fn run_command(&mut self, command_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        match command_id {
            "nav-workbench" => self.set_active_tab(NavTab::Workbench, cx),
            "nav-models" => self.set_active_tab(NavTab::Models, cx),
            "nav-capabilities" => self.set_active_tab(NavTab::Capabilities, cx),
            "toggle-orrery-pose" => {
                self.set_active_tab(NavTab::Workbench, cx);
                let next_pose = self.orrery.update(cx, |hero, cx| {
                    hero.toggle_pose(window, cx);
                    hero.pose()
                });
                let label = match next_pose {
                    CameraPose::Expanded => "已展开天体仪",
                    CameraPose::Operational => "已收起天体仪至操作态",
                };
                self.show_toast(label, StatusTone::Neutral, cx);
            }
            "preview-diff" => {
                let target_agent = primary_diff_agent_id(self.store.read(cx).model());
                if let Some(agent_id) = target_agent {
                    self.store.update(cx, |s, cx| s.open_agent_diff(&agent_id, cx));
                } else {
                    self.show_toast("当前没有可预览 Diff 的已接管 Agent", StatusTone::Warn, cx);
                }
            }
            "refresh-quotas" => {
                self.store.update(cx, |s, cx| s.refresh_provider_quotas(cx));
            }
            "system-plugins" => {
                self.store
                    .update(cx, |s, cx| s.open_system_drawer(SystemSection::Plugins, cx));
            }
            "system-network" => {
                self.store
                    .update(cx, |s, cx| s.open_system_drawer(SystemSection::Network, cx));
            }
            "system-logs" => {
                self.store
                    .update(cx, |s, cx| s.open_system_drawer(SystemSection::Logs, cx));
            }
            "system-sync" => {
                self.store
                    .update(cx, |s, cx| s.open_system_drawer(SystemSection::Sync, cx));
            }
            "system-federation" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer(SystemSection::Federation, cx);
                });
            }
            "system-updates" => {
                self.store
                    .update(cx, |s, cx| s.open_system_drawer(SystemSection::Updates, cx));
            }
            "toggle-theme" => {
                let _ = self.toggle_theme(cx);
            }
            "toggle-demo-mode" => {
                self.toggle_demo_mode(window, cx);
            }
            _ => {}
        }
    }

    fn render_topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let theme_mode = zp_mode(cx);
        let (active_tab, badges, store_mode, system_open) = {
            let s = self.store.read(cx);
            let m = s.model();
            (
                m.active_tab,
                m.nav_badges(),
                s.mode(),
                m.system_drawer.is_some(),
            )
        };

        let (theme_icon, theme_label, theme_tip) = match theme_mode {
            ThemeMode::Light => (IconName::Sun, "浅色", "切换到深色主题"),
            ThemeMode::Dark => (IconName::Moon, "深色", "切换到浅色主题"),
        };

        let demo_toggle_meta = match store_mode {
            StoreMode::Demo(DemoMode::Normal) => Some(("常规数据", "切换至极端数据（break-ui）")),
            StoreMode::Demo(DemoMode::WorstCase) => Some(("极端数据", "切换至常规数据")),
            StoreMode::Live => None,
        };

        TitleBar::new()
            .h(tokens.height.topbar)
            .bg(c.bench)
            .border_color(c.line)
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap(tokens.spacing.lg)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.name, &fonts)
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("ZenPie"),
                    )
                    .child(
                        h_flex()
                            .h_full()
                            .items_center()
                            .children(NavTab::ALL.into_iter().map(|tab| {
                                let active = tab == active_tab;
                                let text_color = if active { c.ink } else { c.ink_3 };
                                let hover_color = if active { c.ink } else { c.ink_2 };
                                let badge_color = match badges.for_tab(tab) {
                                    Some(StatusTone::Warn) => Some(c.warn),
                                    Some(StatusTone::Err) => Some(c.err),
                                    Some(StatusTone::Live) => Some(c.live),
                                    Some(StatusTone::Neutral) | None => None,
                                };

                                div()
                                    .id(SharedString::from(format!("topbar-tab-{}", tab.id())))
                                    .test_support()
                                    .relative()
                                    .h_full()
                                    .px(tokens.spacing.lg)
                                    .flex()
                                    .items_center()
                                    .text_color(text_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .hover(move |s| s.text_color(hover_color))
                                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                                        window.prevent_default();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_active_tab(tab, cx);
                                    }))
                                    .child(
                                        h_flex()
                                            .relative()
                                            .items_start()
                                            .gap(tokens.spacing.xxs)
                                            .child(tab.label())
                                            .when_some(badge_color, |this, dc| {
                                                this.child(
                                                    div()
                                                        .mt(px(2.0))
                                                        .size(tokens.layout.status_dot_size)
                                                        .rounded(tokens.radius.full)
                                                        .bg(dc),
                                                )
                                            }),
                                    )
                                    .when(active, |this| {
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
                            })),
                    ),
            )
            .child(
                h_flex()
                    .h_full()
                    .pr(tokens.spacing.lg)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    // 演示模式专属数据集切换（固定宽度，实时模式下绝不显示）
                    .when_some(demo_toggle_meta, |this, (label, tip)| {
                        this.child(
                            div()
                                .id("topbar-demo-mode-slot")
                                .test_support()
                                .w(px_to_rems(72.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .child(
                                    ZpButton::new("topbar-demo-mode-toggle")
                                        .small()
                                        .label(label)
                                        .tooltip(tip)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_demo_mode(window, cx);
                                        })),
                                ),
                        )
                    })
                    // ⌘K 命令面板入口（固定宽度）
                    .child(
                        div()
                            .w(px_to_rems(42.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .child(
                                ZpButton::new("topbar-cmd-k")
                                    .ghost()
                                    .small()
                                    .label("⌘K")
                                    .tooltip("打开命令面板 (⌘K)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_palette(window, cx);
                                    })),
                            ),
                    )
                    // 系统抽屉入口（不新增第 4 个顶层页签）
                    .child(
                        div()
                            .w(px_to_rems(58.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .child(
                                ZpButton::new("topbar-system-drawer")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Settings)
                                    .label("系统")
                                    .tooltip(if system_open {
                                        "关闭系统抽屉 (Esc)"
                                    } else {
                                        "打开系统抽屉（插件、网络、日志、同步、联邦、更新）"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let is_open =
                                            this.store.read(cx).model().system_drawer.is_some();
                                        this.store.update(cx, |s, cx| {
                                            if is_open {
                                                s.close_system_drawer(cx);
                                            } else {
                                                s.open_system_drawer(SystemSection::Plugins, cx);
                                            }
                                        });
                                    })),
                            ),
                    )
                    // 浅色 / 深色主题切换（固定宽度）
                    .child(
                        div()
                            .w(px_to_rems(58.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .child(
                                ZpButton::new("topbar-theme-toggle")
                                    .ghost()
                                    .small()
                                    .icon(theme_icon)
                                    .label(theme_label)
                                    .tooltip(theme_tip)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let _ = this.toggle_theme(cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_active_page(&self, active_tab: NavTab) -> impl IntoElement {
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
                        .child(self.workbench.clone()),
                )
                .into_any_element(),
            NavTab::Models => div()
                .id("shell-page-models")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(self.models.clone())
                .into_any_element(),
            NavTab::Capabilities => div()
                .id("shell-page-capabilities")
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(self.capabilities.clone())
                .into_any_element(),
        }
    }
}

impl Focusable for AppShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AppShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let (active_tab, system_drawer_open, sync_modal_open, palette_open) = {
            let model = self.store.read(cx).model();
            (
                model.active_tab,
                model.system_drawer.is_some(),
                model.sync_diff_modal.is_some(),
                model.command_palette_open,
            )
        };

        let commands = if palette_open {
            self.filtered_commands(cx)
        } else {
            Vec::new()
        };
        let command_count = commands.len();
        let selected_ix = if command_count == 0 {
            0
        } else {
            self.palette_selected_ix.min(command_count - 1)
        };

        let active_toast = self.active_toast(cx);
        let focus_for_modal = self.focus_handle.clone();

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
            .on_action(cx.listener(|this, _: &SelectNextCommand, _, cx| {
                if !this.is_palette_open(cx) {
                    return;
                }
                let len = this.filtered_commands(cx).len();
                if len > 0 {
                    this.palette_selected_ix = (this.palette_selected_ix + 1) % len;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevCommand, _, cx| {
                if !this.is_palette_open(cx) {
                    return;
                }
                let len = this.filtered_commands(cx).len();
                if len > 0 {
                    this.palette_selected_ix = (this.palette_selected_ix + len - 1) % len;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ConfirmCommand, window, cx| {
                if !this.is_palette_open(cx) {
                    return;
                }
                let items = this.filtered_commands(cx);
                let ix = this
                    .palette_selected_ix
                    .min(items.len().saturating_sub(1));
                if let Some(item) = items.get(ix) {
                    let id = item.id.clone();
                    this.run_command(&id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SwitchWorkbench, _, cx| {
                this.set_active_tab(NavTab::Workbench, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchModels, _, cx| {
                this.set_active_tab(NavTab::Models, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchCapabilities, _, cx| {
                this.set_active_tab(NavTab::Capabilities, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, _, cx| {
                let _ = this.toggle_theme(cx);
            }))
            // 1. 44px 固定顶栏
            .child(self.render_topbar(cx))
            // 2. 主体视口（页面 + 页内抽屉 → 系统抽屉）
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
                    .child(self.render_active_page(active_tab))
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
                                .child(self.system_drawer.clone()),
                        )
                    }),
            )
            // 3. 全局 SyncDiffModal（带 scrim 遮罩，叠于抽屉之上）
            .when(sync_modal_open, |this| {
                this.child(SyncDiffModal::new(&self.store).on_dismiss(move |window, cx| {
                    window.focus(&focus_for_modal, cx);
                }))
            })
            // 4. 全局 ⌘K 命令面板（带 scrim 遮罩，0ms 立即开关）
            .when(palette_open, |this| {
                this.child(
                    CommandPalette::new(
                        "shell-command-palette",
                        &self.palette_input,
                        commands,
                        selected_ix,
                    )
                    .on_select(cx.listener(|this, id: &SharedString, window, cx| {
                        this.run_command(id, window, cx);
                    }))
                    .on_dismiss(cx.listener(|this, _, window, cx| {
                        this.close_palette(window, cx);
                    })),
                )
            })
            // 5. 全局底部居中 28px Toast（最高 Z 层级）
            .when_some(active_toast, |this, (msg, tone)| {
                this.child(
                    div()
                        .id("shell-toast-wrap")
                        .test_support()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(tokens.spacing.xl)
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("shell-toast-dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_toast(cx);
                                }))
                                .child(Toast::new("shell-toast", msg).tone(tone)),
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
    use crate::matrix::Capability;
    use crate::orrery::HitTarget;
    use crate::session::{Command, Update};
    use crate::theme::register_fonts;
    use crate::ui::capabilities::bind_capabilities_keys;
    use crate::ui::models::bind_models_keys;

    #[test]
    fn nav_tab_and_orrery_pose_cli_parsing_cover_all_variants() {
        assert_eq!(NavTab::from_cli_str("workbench"), Some(NavTab::Workbench));
        assert_eq!(NavTab::from_cli_str("Models"), Some(NavTab::Models));
        assert_eq!(
            NavTab::from_cli_str("capabilities"),
            Some(NavTab::Capabilities)
        );
        assert_eq!(NavTab::from_cli_str("unknown"), None);

        assert_eq!(parse_orrery_pose("expanded"), Some(CameraPose::Expanded));
        assert_eq!(
            parse_orrery_pose("OPERATIONAL"),
            Some(CameraPose::Operational)
        );
        assert_eq!(parse_orrery_pose("invalid"), None);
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

                // 演示模式下顶栏存在数据集切换入口
                assert!(window.try_find("topbar-demo-mode-slot").is_some());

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

        // 步骤 4：⌘K → SystemDrawer → 严格 Topmost-First Escape 逐层关闭链路
        cx.update_window(handle, |_, window, cx| {
            let store = shell.read(cx).store().clone();
            store.update(cx, |s, cx| {
                s.open_pool_in_models(&first_pool_id, cx);
                s.open_system_drawer(SystemSection::Plugins, cx);
                s.plan_agent_sync("claude", cx);
            });
            shell.update(cx, |s, cx| s.toggle_palette(window, cx));
            window.render_frame(cx);

            assert!(store.read(cx).model().command_palette_open);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            assert_eq!(
                store.read(cx).model().system_drawer,
                Some(SystemSection::Plugins)
            );
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some(first_pool_id.as_str())
            );
            assert!(window.try_find("shell-system-drawer-overlay").is_some());

            // Esc 1：关闭 CommandPalette
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(!store.read(cx).model().command_palette_open);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            assert!(store.read(cx).model().system_drawer.is_some());
            assert!(store.read(cx).model().models_drawer_pool.is_some());

            // Esc 2：关闭 SyncDiffModal
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_none());
            assert!(store.read(cx).model().system_drawer.is_some());
            assert!(store.read(cx).model().models_drawer_pool.is_some());

            // Esc 3：关闭 SystemDrawer
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(store.read(cx).model().system_drawer.is_none());
            assert!(store.read(cx).model().models_drawer_pool.is_some());

            // Esc 4：关闭 Models 详情抽屉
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

        let store = cx.new(|cx| {
            DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx)
        });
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

            // 实时模式绝不渲染演示数据切换按钮
            assert!(!shell.read(cx).is_demo_mode(cx));
            assert!(window.try_find("topbar-demo-mode-slot").is_none());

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
}
