//! ZenPie 桌面端窗口壳（`AppShell`）。
//!
//! 结构遵循 `DESIGN.md` Layout 与 Navigation 规范：
//! - 顶部 44px `TitleBar`（`bench` 底 + 底部 `line` 发丝线），承载品牌字标与 3 个顶层页签（工作台 / 模型 / 能力）；
//! - 激活页签底部 1.5px `ink` 下划线，支持 5px `warn` / `err` 待处理提示点；
//! - 右侧固定 `⌘K` 命令面板入口与浅/深主题切换按钮；
//! - 3 个干净的页面插槽，为 M2 接入真实工作台 / 模型 / 能力视图预留清晰边界；
//! - `⌘K` 呼出 480px `CommandPalette`（0ms 开关无动画，带 `scrim` 遮罩），`Esc` 遵循 `The Topmost First Rule` 关闭最上层并归还焦点。

use std::fmt;

use gpui_kit::component::input::InputState;
use gpui_kit::component::{IconName, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, actions, div, px,
};

use crate::theme::{ZpTextStyled as _, apply_theme, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::ThemeMode;
use crate::ui::components::{
    CommandPalette, CommandPaletteItem, PageHead, PageHeadKv, StatusTone, Toast, ZpButton,
};

const SHELL_KEY_CONTEXT: &str = "ZenPieShell";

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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AppShellOptions {
    /// 初始页签。
    pub initial_tab: NavTab,
    /// 是否处于离线演示模式（`--demo`）。
    pub demo_mode: bool,
    /// 是否启用极端数据压测模式（`--worst-case`）。
    pub worst_case: bool,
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
}

/// ZenPie 桌面端主窗口壳视图。
pub struct AppShell {
    active_tab: NavTab,
    badges: NavBadges,
    options: AppShellOptions,
    focus_handle: FocusHandle,
    palette_open: bool,
    palette_input: Entity<InputState>,
    palette_selected_ix: usize,
    toast: Option<(SharedString, StatusTone)>,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for AppShell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppShell")
            .field("active_tab", &self.active_tab)
            .field("badges", &self.badges)
            .field("options", &self.options)
            .field("palette_open", &self.palette_open)
            .finish()
    }
}

impl AppShell {
    /// 构建主窗口壳，并初始化命令面板输入状态。
    pub fn new(options: AppShellOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let palette_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索命令、切换页面或更改外观…"));
        let sub = cx.observe(&palette_input, |this, _, cx| {
            this.palette_selected_ix = 0;
            cx.notify();
        });
        let badges = if options.demo_mode {
            NavBadges {
                workbench: Some(StatusTone::Warn),
                models: None,
                capabilities: None,
            }
        } else {
            NavBadges::default()
        };
        Self {
            active_tab: options.initial_tab,
            badges,
            options,
            focus_handle,
            palette_open: false,
            palette_input,
            palette_selected_ix: 0,
            toast: None,
            _subscriptions: vec![sub],
        }
    }

    /// 当前激活页签。
    pub fn active_tab(&self) -> NavTab {
        self.active_tab
    }

    /// 切换顶层页签。
    pub fn set_active_tab(&mut self, tab: NavTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            cx.notify();
        }
    }

    /// 更新顶栏页签提示点。
    pub fn set_badges(&mut self, badges: NavBadges, cx: &mut Context<Self>) {
        if self.badges != badges {
            self.badges = badges;
            cx.notify();
        }
    }

    /// 打开或关闭命令面板（0ms 立即切换，关闭时焦点归还壳体）。
    pub fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = !self.palette_open;
        self.palette_selected_ix = 0;
        if self.palette_open {
            let input_focus = self.palette_input.read(cx).focus_handle(cx);
            window.focus(&input_focus, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// 关闭命令面板并归还焦点。
    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette_open {
            self.palette_open = false;
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    /// 显示一条底部确认提示条。
    pub fn show_toast(
        &mut self,
        message: impl Into<SharedString>,
        tone: StatusTone,
        cx: &mut Context<Self>,
    ) {
        self.toast = Some((message.into(), tone));
        cx.notify();
    }

    fn all_commands(mode: ThemeMode) -> Vec<CommandPaletteItem> {
        let toggle_theme_label = match mode {
            ThemeMode::Light => "切换到深色主题",
            ThemeMode::Dark => "切换到浅色主题",
        };
        vec![
            CommandPaletteItem::new("nav-workbench", "前往工作台")
                .category("导航")
                .shortcut("⌘1"),
            CommandPaletteItem::new("nav-models", "前往模型")
                .category("导航")
                .shortcut("⌘2"),
            CommandPaletteItem::new("nav-capabilities", "前往能力")
                .category("导航")
                .shortcut("⌘3"),
            CommandPaletteItem::new("toggle-theme", toggle_theme_label).category("外观"),
        ]
    }

    fn filtered_commands(&self, cx: &App) -> Vec<CommandPaletteItem> {
        let query = self.palette_input.read(cx).value().trim().to_lowercase();
        let all = Self::all_commands(zp_mode(cx));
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

    fn run_command(&mut self, command_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(window, cx);
        match command_id {
            "nav-workbench" => self.set_active_tab(NavTab::Workbench, cx),
            "nav-models" => self.set_active_tab(NavTab::Models, cx),
            "nav-capabilities" => self.set_active_tab(NavTab::Capabilities, cx),
            "toggle-theme" => {
                let next = zp_mode(cx).toggled();
                apply_theme(next, cx);
                let label = match next {
                    ThemeMode::Light => "已切换为浅色主题",
                    ThemeMode::Dark => "已切换为深色主题",
                };
                self.show_toast(label, StatusTone::Neutral, cx);
            }
            _ => {}
        }
    }

    fn render_topbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let mode = zp_mode(cx);

        let theme_icon = match mode {
            ThemeMode::Light => IconName::Moon,
            ThemeMode::Dark => IconName::Sun,
        };
        let theme_tip = match mode {
            ThemeMode::Light => "切换到深色主题",
            ThemeMode::Dark => "切换到浅色主题",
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
                                let active = tab == self.active_tab;
                                let text_color = if active { c.ink } else { c.ink_3 };
                                let hover_color = if active { c.ink } else { c.ink_2 };
                                let badge_color = match self.badges.for_tab(tab) {
                                    Some(StatusTone::Warn) => Some(c.warn),
                                    Some(StatusTone::Err) => Some(c.err),
                                    Some(StatusTone::Live) => Some(c.live),
                                    Some(StatusTone::Neutral) | None => None,
                                };

                                div()
                                    .id(SharedString::from(format!("topbar-tab-{}", tab.id())))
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
                    .when(self.options.demo_mode, |this| {
                        this.child(
                            div()
                                .px(tokens.spacing.sm)
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("演示模式"),
                        )
                    })
                    .child(
                        ZpButton::new("topbar-cmd-k")
                            .ghost()
                            .small()
                            .label("⌘K")
                            .tooltip("打开命令面板 (⌘K)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_palette(window, cx);
                            })),
                    )
                    .child(
                        ZpButton::new("topbar-theme-toggle")
                            .icon_only()
                            .icon(theme_icon)
                            .tooltip(theme_tip)
                            .on_click(cx.listener(|_, _, _, cx| {
                                let next = zp_mode(cx).toggled();
                                apply_theme(next, cx);
                            })),
                    ),
            )
    }

    fn render_page_slot(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let (readout, unit, kv1, kv2, slot_label) = match self.active_tab {
            NavTab::Workbench => (
                "0",
                "TPS",
                PageHeadKv::new("已接管 Agent", "0 / 0"),
                PageHeadKv::new("待写入变更", "0"),
                "工作台页面插槽（M2 接入 Agent 侧栏与详情区）",
            ),
            NavTab::Models => (
                "0",
                "可用密钥",
                PageHeadKv::new("密钥池", "0"),
                PageHeadKv::new("路由策略", "故障转移"),
                "模型页面插槽（M2 接入密钥池列表与详情抽屉）",
            ),
            NavTab::Capabilities => (
                "0",
                "能力项",
                PageHeadKv::new("接管的 Agent", "0 / 0"),
                PageHeadKv::new("待写入变更", "0"),
                "能力页面插槽（M2 接入 MCP / Skills / CLI 列表与分配条）",
            ),
        };

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(c.bench)
            .child(
                PageHead::new(readout)
                    .readout_unit(unit)
                    .kv(kv1)
                    .kv(kv2)
                    .control(
                        ZpButton::new(SharedString::from(format!(
                            "slot-cmd-{}",
                            self.active_tab.id()
                        )))
                        .small()
                        .label("命令面板")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_palette(window, cx);
                        })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xl)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.body, &fonts)
                            .child(slot_label),
                    ),
            )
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
        let commands = if self.palette_open {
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

        v_flex()
            .id("zenpie-app-shell")
            .key_context(SHELL_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(c.bench)
            .text_color(c.ink)
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.toggle_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                // The Topmost First Rule：先关命令面板，再关提示条
                if this.palette_open {
                    this.close_palette(window, cx);
                } else if this.toast.is_some() {
                    this.toast = None;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &SelectNextCommand, _, cx| {
                if !this.palette_open {
                    return;
                }
                let len = this.filtered_commands(cx).len();
                if len > 0 {
                    this.palette_selected_ix = (this.palette_selected_ix + 1) % len;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevCommand, _, cx| {
                if !this.palette_open {
                    return;
                }
                let len = this.filtered_commands(cx).len();
                if len > 0 {
                    this.palette_selected_ix = (this.palette_selected_ix + len - 1) % len;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ConfirmCommand, window, cx| {
                if !this.palette_open {
                    return;
                }
                let items = this.filtered_commands(cx);
                if let Some(item) = items.get(this.palette_selected_ix) {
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
            .on_action(cx.listener(|_, _: &ToggleTheme, _, cx| {
                let next = zp_mode(cx).toggled();
                apply_theme(next, cx);
            }))
            .child(self.render_topbar(cx))
            .child(self.render_page_slot(cx))
            // 底部居中提示条
            .when_some(self.toast.clone(), |this, (msg, tone)| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(tokens.spacing.xl)
                        .flex()
                        .justify_center()
                        .child(Toast::new("shell-toast", msg).tone(tone)),
                )
            })
            // 顶层 ⌘K 命令面板（0ms 开关）
            .when(self.palette_open, |this| {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_tab_cli_parsing_covers_all_three_tabs() {
        assert_eq!(NavTab::from_cli_str("workbench"), Some(NavTab::Workbench));
        assert_eq!(NavTab::from_cli_str("Models"), Some(NavTab::Models));
        assert_eq!(
            NavTab::from_cli_str("capabilities"),
            Some(NavTab::Capabilities)
        );
        assert_eq!(NavTab::from_cli_str("unknown"), None);
    }

    #[gpui_kit::test]
    fn app_shell_renders_switches_tabs_and_toggles_command_palette(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
        });
        let (shell, vcx) = cx.add_window_view(|window, cx| {
            AppShell::new(
                AppShellOptions::new()
                    .with_initial_tab(NavTab::Workbench)
                    .demo_mode(true),
                window,
                cx,
            )
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let s = shell.read(cx);
            assert_eq!(s.active_tab(), NavTab::Workbench);
            assert!(!s.palette_open);
        });

        vcx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.set_active_tab(NavTab::Models, cx);
                s.toggle_palette(window, cx);
            });
            window.draw(cx).clear(cx);
            let s = shell.read(cx);
            assert_eq!(s.active_tab(), NavTab::Models);
            assert!(s.palette_open);
            assert_eq!(s.filtered_commands(cx).len(), 4);
        });

        vcx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.run_command("toggle-theme", window, cx);
            });
            assert_eq!(zp_mode(cx), ThemeMode::Dark);
            window.draw(cx).clear(cx);
            let s = shell.read(cx);
            assert!(!s.palette_open);
            assert!(s.toast.is_some());
        });
    }
}
