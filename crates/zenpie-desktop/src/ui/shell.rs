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

mod command_items;
mod orrery_bridge;
mod overlays;
mod staging_bar;
mod topbar;
mod types;

#[cfg(test)]
mod tests_core;
#[cfg(test)]
mod tests_interactions;
#[cfg(test)]
mod tests_workflows;

use std::fmt;
use std::time::{Duration, Instant};

use gpui_kit::base::{Presence, Transition, transition};
use gpui_kit::component::command::CommandState;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Subscription, Task,
    TestSupportExt as _, Window, actions, div, px,
};

use self::orrery_bridge::DEMO_ROUTE_SEQ_START;
use self::overlays::{TOAST_AUTO_DISMISS_DURATION, ToastRenderState};
use self::staging_bar::{StagingBarInput, StagingBarSnapshot};
pub use self::types::{AppShellOptions, NavBadges, NavTab, parse_orrery_pose};
use crate::demo::DemoMode;
use crate::orrery::CameraPose;
use crate::theme::{apply_theme, zp_mode, zp_tokens};
use crate::tokens::{ThemeMode, px_to_rems};
use crate::ui::capabilities::CapabilitiesView;
use crate::ui::components::{StatusTone, responsive_drawer_width};
use crate::ui::models::ModelsView;
use crate::ui::orrery_hero::{OrreryCallRecord, OrreryHeroEvent, OrreryHeroView};
use crate::ui::plugins_view::PluginsView;
use crate::ui::runtime_console::RuntimeConsoleView;
use crate::ui::state::{DesktopStore, RuntimeConsoleTab, StoreEvent};
use crate::ui::sync_modal::SyncDiffModal;
use crate::ui::system_drawer::SystemDrawerView;
use crate::ui::workbench::{WorkbenchEvent, WorkbenchView};

const SHELL_KEY_CONTEXT: &str = "ZenPieShell";

/// 判断 `⌘K` 命令面板内输入或粘贴的文本是否为可识别的供应商凭据、`.env` 片段、
/// `mcpServers` JSON、`http(s)://` MCP 地址或 GitHub `owner/repo`，并返回对应的目标导入页签。
pub(crate) fn classify_command_palette_paste(raw: &str) -> Option<NavTab> {
    command_items::classify_paste(raw)
}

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
        ZoomInUi,
        ZoomOutUi,
        ResetUiZoom,
    ]
);

/// 注册 `AppShell` 全局快捷键（应在启动阶段、菜单构造前调用一次）。
pub fn bind_shell_keys(cx: &mut App) {
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-k", ToggleCommandPalette, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-k", ToggleCommandPalette, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("escape", DismissOverlay, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-1", SwitchWorkbench, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-1", SwitchWorkbench, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-2", SwitchModels, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-2", SwitchModels, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-3", SwitchCapabilities, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-3", SwitchCapabilities, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-4", SwitchPlugins, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-4", SwitchPlugins, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("cmd-[", NavigateBack, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("alt-left", NavigateBack, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-shift-d", OpenStagingDiff, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-d", OpenStagingDiff, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-=", ZoomInUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-+", ZoomInUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-shift-=", ZoomInUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd--", ZoomOutUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-0", ResetUiZoom, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-=", ZoomInUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-+", ZoomInUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-=", ZoomInUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl--", ZoomOutUi, Some(SHELL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-0", ResetUiZoom, Some(SHELL_KEY_CONTEXT)),
    ]);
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
    applied_rem_px: f32,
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
                        this.tab_switch_from_keyboard = false;
                        this.store.update(cx, |s, cx| {
                            s.open_pool_in_models(&pool_id, cx);
                        });
                    });
                })
                .on_agent_click(move |agent_id, _, cx| {
                    let agent_id = agent_id.to_string();
                    let _ = weak_for_agent.update(cx, |this, cx| {
                        this.tab_switch_from_keyboard = false;
                        this.store.update(cx, |s, cx| {
                            let _ = s.select_agent(&agent_id, cx);
                            s.set_active_tab(NavTab::Workbench, cx);
                        });
                    });
                })
                .on_tool_click(move |tool_id, _, cx| {
                    let tool_id = tool_id.to_string();
                    let _ = weak_for_tool.update(cx, |this, cx| {
                        this.tab_switch_from_keyboard = false;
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
            applied_rem_px: 0.0,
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

    pub(super) fn effective_reduced_motion(&self, cx: &App) -> bool {
        self.reduced_motion_override
            .unwrap_or_else(|| cx.reduce_motion())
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
}

impl Focusable for AppShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target_rem = self.store.read(cx).model().ui_scale_rem_px();
        if (self.applied_rem_px - target_rem).abs() > 0.01 {
            window.set_rem_size(px(target_rem));
            gpui_kit::component::Theme::update(cx, |t| t.font_size = px(target_rem));
            self.applied_rem_px = target_rem;
        }
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let m = tokens.motion;
        let reduced_motion = self.effective_reduced_motion(cx);

        let (
            active_tab,
            runtime_console_open,
            system_drawer_open,
            system_drawer_instant_open,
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
                model.system_drawer_instant_swap(),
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
        let overlay_pos_dur = if reduced_motion {
            Duration::ZERO
        } else {
            m.drawer_exit
        };
        let target_right_inset = if right_overlay_open {
            responsive_drawer_width(window, cx)
        } else {
            px(0.0)
        };
        let overlay_right_inset = transition(
            "shell-overlay-right-inset",
            target_right_inset,
            Transition::new(overlay_pos_dur).easing(m.gpui_ease_drawer()),
            window,
            cx,
        );

        let staging = self.sample_staging_bar(
            StagingBarInput {
                palette_open,
                sync_modal_open,
                sync_applying,
                dirty_agents,
                total_staged_changes,
                last_applied_sync,
                reduced_motion,
            },
            window,
            cx,
        );
        let target_toast_bottom = if right_overlay_open || staging.snapshot.is_some() {
            px_to_rems(68.0).to_pixels(window.rem_size())
        } else {
            tokens.spacing.xl.to_pixels(window.rem_size())
        };
        let toast_bottom = transition(
            "shell-toast-bottom",
            target_toast_bottom,
            Transition::new(overlay_pos_dur).easing(m.gpui_ease_drawer()),
            window,
            cx,
        );
        let toast = self.sample_toast(reduced_motion, window, cx);
        let focus_for_modal = self.focus_handle.clone();

        // SystemDrawer 由单一稳定包裹节点 + Presence 驱动 240ms 进（⌘K 时 0ms）/ 180ms ease-drawer 退场
        let sys_presence_dur =
            if reduced_motion || (system_drawer_open && system_drawer_instant_open) {
                Duration::ZERO
            } else if system_drawer_open {
                m.drawer_enter
            } else {
                m.drawer_exit
            };
        let sys_presence = Presence::new("shell-system-drawer-presence", system_drawer_open)
            .transition(Transition::new(sys_presence_dur).easing(m.gpui_ease_drawer()))
            .sample(window, cx);
        let sys_drawer_visible = system_drawer_open || sys_presence.should_render();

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
                this.tab_switch_from_keyboard = true;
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
            .on_action(cx.listener(|this, _: &ZoomInUi, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.adjust_ui_scale_step(1, cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ZoomOutUi, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.adjust_ui_scale_step(-1, cx);
                });
            }))
            .on_action(cx.listener(|this, _: &ResetUiZoom, _, cx| {
                this.store.update(cx, |s, cx| {
                    s.reset_ui_scale(cx);
                });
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
                    // 保持单一稳定包裹 ID，避免开/关切换导致内部 DetailDrawer 的 keyed Presence 重置跳变；
                    // 退场期剥离 test_support 与鼠标拦截器，确保右侧 468px 区域立即点击穿透。
                    .when(sys_drawer_visible, |this| {
                        let overlay = div()
                            .id("shell-system-drawer-overlay")
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .flex()
                            .when(system_drawer_open, |el| {
                                el.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(|_, _, cx| {
                                    cx.stop_propagation();
                                })
                            })
                            .child(self.system_drawer.clone());
                        if system_drawer_open {
                            this.child(overlay.test_support())
                        } else {
                            this.child(overlay)
                        }
                    }),
            )
            // 3. 全局底部悬浮 `预览 Diff` 暂存台（5 态状态机，跨全应用一致心智）
            .when_some(staging.snapshot, |this, snap| {
                this.child(self.render_staging_bar(
                    snap,
                    staging.present,
                    staging.progress,
                    staging.opacity,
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
            .when_some(toast.toast, |this, (msg, tone)| {
                this.child(self.render_toast(
                    ToastRenderState {
                        msg,
                        tone,
                        progress: toast.progress,
                        opacity: toast.opacity,
                        interactive: !self.toast_exiting,
                        right_inset: overlay_right_inset,
                        bottom: toast_bottom,
                    },
                    cx,
                ))
            })
    }
}
