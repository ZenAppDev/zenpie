//! ZenPie 基础组件与 Token 验收画廊（`--gallery`）。
//!
//! 在单窗口内展示全部颜色/表面/排版/组件及其状态（normal / hover / selected / disabled /
//! unused / warn / err / diff），供浅色与深色双主题真窗截图逐项审计。

mod sections;

use std::fmt;

use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{IconName, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, SharedString, Styled, Window, div,
};

use crate::theme::{ZpTextStyled as _, apply_theme, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::ThemeMode;
use crate::ui::components::{
    CommandPalette, CommandPaletteItem, DetailDrawer, KeySegmentState, MeterSegments, StatusTone,
    ZpButton,
};
use crate::ui::shell::{DismissOverlay, ToggleCommandPalette};

const GALLERY_KEY_CONTEXT: &str = "ZenPieShell";

/// 基础组件与设计 Token 验收视图（`zenpie-desktop --gallery`）。
pub struct GalleryView {
    focus_handle: FocusHandle,
    active_segment: SharedString,
    active_effort: SharedString,
    selected_row: Option<SharedString>,
    checked_tools: [bool; 3],
    standalone_checked: bool,
    switch_enabled: bool,
    edge_fade_scroll: ScrollHandle,
    pagehead_rate_limited: bool,
    danger_confirm_pending: bool,
    drawer_open: bool,
    palette_open: bool,
    standard_input: Entity<InputState>,
    filter_input: Entity<InputState>,
    palette_input: Entity<InputState>,
    toast_message: Option<(SharedString, StatusTone)>,
}

impl fmt::Debug for GalleryView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GalleryView")
            .field("active_segment", &self.active_segment)
            .field("active_effort", &self.active_effort)
            .field("selected_row", &self.selected_row)
            .field("drawer_open", &self.drawer_open)
            .field("palette_open", &self.palette_open)
            .finish()
    }
}

impl GalleryView {
    /// 构建组件画廊视图。
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let standard_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入密钥别名或上游地址…"));
        let filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("筛选能力或供应商…"));
        let palette_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索命令、Agent、模型或能力…"));

        Self {
            focus_handle,
            active_segment: SharedString::from("all"),
            active_effort: SharedString::from("mid"),
            selected_row: Some(SharedString::from("row-selected")),
            checked_tools: [true, false, true],
            standalone_checked: true,
            switch_enabled: true,
            edge_fade_scroll: ScrollHandle::new(),
            pagehead_rate_limited: false,
            danger_confirm_pending: false,
            drawer_open: false,
            palette_open: false,
            standard_input,
            filter_input,
            palette_input,
            toast_message: Some((
                SharedString::from("已同步 Claude Code 配置（2 项变更）"),
                StatusTone::Neutral,
            )),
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
        let font_summary = format!("{} · {} · {}", fonts.sans, fonts.mono, fonts.readout);

        TitleBar::new()
            .h(tokens.height.topbar)
            .bg(c.bench)
            .border_color(c.line)
            .child(
                h_flex()
                    .h_full()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.name, &fonts)
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("ZenPie"),
                    )
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("M1 基础组件与 Token 验收画廊"),
                    ),
            )
            .child(
                h_flex()
                    .h_full()
                    .pr(tokens.spacing.lg)
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(font_summary),
                    )
                    .child(
                        ZpButton::new("gallery-toggle-drawer")
                            .small()
                            .label(if self.drawer_open {
                                "关闭抽屉"
                            } else {
                                "预览抽屉"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.drawer_open = !this.drawer_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        ZpButton::new("gallery-toggle-palette")
                            .ghost()
                            .small()
                            .label("⌘K")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.palette_open = !this.palette_open;
                                if this.palette_open {
                                    let fh = this.palette_input.read(cx).focus_handle(cx);
                                    window.focus(&fh, cx);
                                } else {
                                    window.focus(&this.focus_handle, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        ZpButton::new("gallery-theme-toggle")
                            .icon_only()
                            .icon(theme_icon)
                            .tooltip("切换浅色 / 深色主题")
                            .on_click(cx.listener(|_, _, _, cx| {
                                apply_theme(zp_mode(cx).toggled(), cx);
                            })),
                    ),
            )
    }

    fn render_palette_items() -> Vec<CommandPaletteItem> {
        vec![
            CommandPaletteItem::new("cmd-workbench", "前往工作台")
                .category("导航")
                .shortcut("⌘1"),
            CommandPaletteItem::new("cmd-models", "前往模型")
                .category("导航")
                .shortcut("⌘2"),
            CommandPaletteItem::new("cmd-capabilities", "前往能力")
                .category("导航")
                .shortcut("⌘3"),
            CommandPaletteItem::new("cmd-preview-diff", "预览配置 Diff")
                .category("同步")
                .shortcut("⌘D"),
        ]
    }

    fn render_drawer_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let content_key = self
            .selected_row
            .clone()
            .unwrap_or_else(|| SharedString::from("row-selected"));
        let (drawer_title, drawer_sub) = match content_key.as_ref() {
            "row-normal" => ("Anthropic 官方池", "https://api.anthropic.com/v1/messages"),
            "row-unused" => (
                "OpenRouter 归档池",
                "https://openrouter.ai/api/v1/chat/completions",
            ),
            _ => (
                "ZenMux 备用池",
                "https://zenmux.ai/api/v1/chat/completions · failover",
            ),
        };

        div().absolute().top_0().right_0().bottom_0().child(
            DetailDrawer::new("gallery-drawer", drawer_title)
                .subtitle(drawer_sub)
                .content_key(content_key)
                .on_close(cx.listener(|this, _, window, cx| {
                    this.drawer_open = false;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .border_b_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child("密钥状态"),
                        )
                        .child(
                            MeterSegments::new(
                                "drawer-meter",
                                vec![
                                    KeySegmentState::RateLimited,
                                    KeySegmentState::Active,
                                    KeySegmentState::Error,
                                ],
                            )
                            .large()
                            .summary("1/3 可用"),
                        ),
                )
                .child(
                    v_flex()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .border_b_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("最近事件"),
                        )
                        .child(
                            div()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.body, &fonts)
                                .child("key-01 返回 429，请求已自动切换至 key-02。"),
                        ),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .child(ZpButton::new("drawer-test").label("测试连通"))
                        .child(ZpButton::new("drawer-save").primary().label("保存顺序")),
                ),
        )
    }
}

impl Focusable for GalleryView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for GalleryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let main_scroll = v_flex()
            .id("gallery-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .bg(c.bench)
            // 1. PageHead (86px, single 24px Geist Pixel Square numerator + 11px ink-3 denominator/unit)
            .child(self.render_page_head(cx))
            // 2. 内容区（24px 左右边距）
            .child(
                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xl)
                    .gap(tokens.spacing.xl)
                    // A. 色彩与表面 Token
                    .child(Self::render_color_tokens_section(cx))
                    // B. 排版九档角色（Geist / Geist Mono / Geist Pixel Square）
                    .child(Self::render_typography_section(cx))
                    // C. 按钮、输入框与分段下划线
                    .child(self.render_controls_section(cx))
                    // D. ListRow + MeterSegments + AgentStrip
                    .child(self.render_list_and_meter_section(cx))
                    // E. 勾选框网格、游标刻度尺与 Diff / Toast
                    .child(self.render_grid_vernier_diff_section(cx))
                    // F. 溢出感知提示、边缘渐隐与开关原语
                    .child(self.render_overflow_fade_switch_section(cx)),
            );

        v_flex()
            .id("zenpie-gallery-root")
            .key_context(GALLERY_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .bg(c.bench)
            .text_color(c.ink)
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.palette_open = !this.palette_open;
                if this.palette_open {
                    let fh = this.palette_input.read(cx).focus_handle(cx);
                    window.focus(&fh, cx);
                } else {
                    window.focus(&this.focus_handle, cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                if this.palette_open {
                    this.palette_open = false;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                } else if this.drawer_open {
                    this.drawer_open = false;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }
            }))
            .child(self.render_topbar(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(main_scroll)
                    // 468px 右侧详情抽屉（不加遮罩，左侧保持可点；240ms 滑入 + 160ms 内容切换）
                    .when(self.drawer_open, |this| {
                        this.child(self.render_drawer_overlay(cx))
                    }),
            )
            // ⌘K 命令面板
            .when(self.palette_open, |this| {
                this.child(
                    CommandPalette::new(
                        "gallery-palette",
                        &self.palette_input,
                        Self::render_palette_items(),
                        0,
                    )
                    .on_select(cx.listener(|this, id: &SharedString, window, cx| {
                        this.palette_open = false;
                        this.toast_message = Some((
                            SharedString::from(format!("已触发命令：{id}")),
                            StatusTone::Neutral,
                        ));
                        window.focus(&this.focus_handle, cx);
                        cx.notify();
                    }))
                    .on_dismiss(cx.listener(|this, _, window, cx| {
                        this.palette_open = false;
                        window.focus(&this.focus_handle, cx);
                        cx.notify();
                    })),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::shell::bind_shell_keys;

    #[gpui_kit::test]
    fn gallery_view_renders_cleanly_in_light_and_dark_themes(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_shell_keys(cx);
        });
        let (gallery, vcx) = cx.add_window_view(GalleryView::new);
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // 切换深色并打开抽屉与命令面板确认全组件可完整绘制
        vcx.update(|window, cx| {
            apply_theme(ThemeMode::Dark, cx);
            gallery.update(cx, |view, cx| {
                view.drawer_open = true;
                view.palette_open = true;
                cx.notify();
            });
            assert_eq!(zp_mode(cx), ThemeMode::Dark);
            window.draw(cx).clear(cx);
        });
    }
}
