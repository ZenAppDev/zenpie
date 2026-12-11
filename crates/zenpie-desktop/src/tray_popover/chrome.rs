//! Header, pill tab strip, inline pagination pill, tonal surface primitive, quit menu overlay,
//! and edge-aware footer for [`TrayPopoverView`].

use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::tray::{
    OpenButtonPlacement, TrayEvent, TraySnapshot, TrayUpdatePhase, format_endpoint_url,
    open_button_placement,
};
use crate::ui::motion::state_layer_hover;

use super::{
    TABULAR_NUMS, TrayPopoverView, c, normalize_tab, scaled_rem, status_dot_color, strip_leading_v,
    visible_tabs, weight,
};

impl TrayPopoverView {
    /// Compact inline pagination pill (`‹ 1/N ›`) shown only when a tab has more than one page.
    pub(super) fn render_pager(
        &self,
        id_prefix: &'static str,
        page: usize,
        total_pages: usize,
        on_prev: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        on_next: impl Fn(&mut Self, &ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if total_pages <= 1 {
            return None;
        }
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let can_prev = page > 0;
        let can_next = page + 1 < total_pages;
        Some(
            div()
                .flex_none()
                .h(px(22.))
                .px(px(2.))
                .rounded_full()
                .bg(c(p.surface_container_high).opacity(if p.is_dark() { 0.72 } else { 0.88 }))
                .flex()
                .items_center()
                .gap(px(2.))
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-prev")))
                        .debug_selector(move || format!("{id_prefix}-prev"))
                        .size(px(18.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_prev, |d| {
                            d.cursor_pointer().hover(move |h| h.bg(hover_bg))
                        })
                        .when(!can_prev, |d| d.opacity(0.35))
                        .child(
                            Icon::new(IconName::ChevronLeft)
                                .size(px(11.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(on_prev)),
                )
                .child(
                    div()
                        .px(px(4.))
                        .text_size(scaled_rem(11.))
                        .font_weight(weight(500))
                        .font_features(TABULAR_NUMS.clone())
                        .text_color(c(p.text_secondary))
                        .whitespace_nowrap()
                        .child(format!("{}/{}", page + 1, total_pages)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-next")))
                        .debug_selector(move || format!("{id_prefix}-next"))
                        .size(px(18.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_next, |d| {
                            d.cursor_pointer().hover(move |h| h.bg(hover_bg))
                        })
                        .when(!can_next, |d| d.opacity(0.35))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(11.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(on_next)),
                ),
        )
    }

    pub(super) fn status_dot(&self, color: u32) -> Div {
        div().size(px(7.)).flex_none().rounded_full().bg(c(color))
    }

    pub(super) fn status_color(&self, snap: &TraySnapshot) -> u32 {
        status_dot_color(&self.palette, snap)
    }

    fn status_pill_label(&self, snap: &TraySnapshot) -> &'static str {
        if snap.gateway_busy {
            "处理中"
        } else if snap.summary.gateway_running {
            "运行中"
        } else {
            "已暂停"
        }
    }

    fn open_main_button(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, true);
        div()
            .id(id)
            .flex_none()
            .h(px(30.))
            .px(px(12.))
            .rounded_full()
            .bg(c(p.primary_container))
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .text_size(scaled_rem(12.5))
                    .font_weight(weight(500))
                    .line_height(scaled_rem(16.))
                    .text_color(c(p.on_primary_container))
                    .whitespace_nowrap()
                    .child("打开主窗口"),
            )
            .child(
                Icon::new(IconName::ArrowRight)
                    .size(px(12.))
                    .text_color(c(p.on_primary_container)),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, window, _cx| {
                this.emit(TrayEvent::OpenMainWindow(None));
                this.dismiss(window);
            }))
    }

    pub(super) fn render_header(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let brand_img = if p.is_dark() {
            self.brand_dark.clone()
        } else {
            self.brand_light.clone()
        };
        let url = format_endpoint_url(&snap.summary.gateway_addr);
        let place_open_in_header = open_button_placement(self.edge) == OpenButtonPlacement::Header;
        let status_color = self.status_color(snap);
        let status_pill_bg = c(status_color).opacity(if p.is_dark() { 0.18 } else { 0.12 });

        let right_controls = if place_open_in_header {
            let copied = self.copied_endpoint;
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id("tray-header-copy-port-top")
                        .size(px(28.))
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(if copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            })
                            .size(px(13.))
                            .text_color(c(if copied {
                                p.ok
                            } else {
                                p.text_secondary
                            })),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.copy_endpoint(url.clone(), cx);
                        })),
                )
                .child(
                    div()
                        .id("tray-header-refresh")
                        .size(px(28.))
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .size(px(13.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(TrayEvent::RefreshNow);
                        })),
                )
                .child(self.open_main_button("tray-open-main-header", cx))
        } else {
            let copied = self.copied_endpoint;
            let pill_bg =
                c(p.surface_container_high).opacity(if p.is_dark() { 0.78 } else { 0.88 });
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .id("tray-header-copy-port")
                        .h(px(28.))
                        .when(copied, |d| d.px(px(10.)).bg(pill_bg).gap(px(5.)))
                        .when(!copied, |d| d.w(px(28.)).justify_center())
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .child(
                            Icon::new(if copied {
                                IconName::Check
                            } else {
                                IconName::Copy
                            })
                            .size(px(13.))
                            .text_color(c(if copied {
                                p.ok
                            } else {
                                p.text_secondary
                            })),
                        )
                        .when(copied, |d| {
                            d.child(
                                div()
                                    .text_size(scaled_rem(11.5))
                                    .font_weight(weight(500))
                                    .line_height(scaled_rem(15.))
                                    .text_color(c(p.ok))
                                    .whitespace_nowrap()
                                    .child("已复制"),
                            )
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.copy_endpoint(url.clone(), cx);
                        })),
                )
                .child(
                    div()
                        .id("tray-header-refresh-bottom")
                        .size(px(28.))
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::RefreshCw)
                                .size(px(13.))
                                .text_color(c(p.text_secondary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                            this.emit(TrayEvent::RefreshNow);
                        })),
                )
        };

        div()
            .h(px(48.))
            .w_full()
            .px(px(16.))
            .flex_none()
            .debug_selector(|| "tray-popover-header".to_string())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(img(brand_img).size(px(20.)).flex_none().rounded(px(5.)))
                    .child(
                        div()
                            .text_size(scaled_rem(15.))
                            .font_weight(weight(600))
                            .line_height(scaled_rem(20.))
                            .text_color(c(p.text_primary))
                            .whitespace_nowrap()
                            .child("ZenPie"),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(px(22.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(status_pill_bg)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .size(px(6.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(c(status_color)),
                            )
                            .child(
                                div()
                                    .text_size(scaled_rem(11.5))
                                    .font_weight(weight(500))
                                    .line_height(scaled_rem(15.))
                                    .text_color(c(status_color))
                                    .whitespace_nowrap()
                                    .child(self.status_pill_label(snap)),
                            ),
                    )
                    .when(snap.demo_mode, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .h(px(20.))
                                .px(px(6.))
                                .rounded_full()
                                .bg(c(p.surface_container_high).opacity(0.75))
                                .flex()
                                .items_center()
                                .text_size(scaled_rem(11.))
                                .text_color(c(p.text_tertiary))
                                .whitespace_nowrap()
                                .child("演示"),
                        )
                    }),
            )
            .child(right_controls)
    }

    pub(super) fn render_tabs(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let tabs = visible_tabs(snap.summary.mcp_enabled, snap.summary.skills_enabled);
        let active_tab = normalize_tab(
            self.tab,
            snap.summary.mcp_enabled,
            snap.summary.skills_enabled,
        );
        let track_bg = c(p.surface_container_high).opacity(if p.is_dark() { 0.72 } else { 0.84 });
        let track_border = c(p.hairline).opacity(if p.is_dark() { 0.45 } else { 0.65 });
        let hover_bg = state_layer_hover(&p, false);
        let snap_clone = snap.clone();

        div().w_full().px(px(16.)).pb(px(10.)).flex_none().child(
            div()
                .w_full()
                .h(px(36.))
                .p(px(3.))
                .rounded_full()
                .bg(track_bg)
                .border_1()
                .border_color(track_border)
                .debug_selector(|| "tray-popover-tabs-track".to_string())
                .flex()
                .items_center()
                .gap(px(2.))
                .children(tabs.into_iter().map(move |tab| {
                    let is_active = tab == active_tab;
                    let s_for_click = snap_clone.clone();
                    let fg = if is_active {
                        p.on_primary_container
                    } else {
                        p.text_secondary
                    };
                    div()
                        .id(SharedString::from(format!("tray-tab-{}", tab.key())))
                        .flex_1()
                        .min_w_0()
                        .h(px(28.))
                        .px(px(8.))
                        .rounded_full()
                        .when(is_active, |d| d.bg(c(p.primary_container)))
                        .when(!is_active, |d| d.hover(move |h| h.bg(hover_bg)))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.))
                        .child(Icon::new(tab.icon()).size(px(13.)).text_color(c(fg)))
                        .child(
                            div()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(if is_active { 600 } else { 500 }))
                                .line_height(scaled_rem(16.))
                                .text_color(c(fg))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(tab.label()),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            this.select_tab(tab, &s_for_click, cx);
                        }))
                })),
        )
    }

    pub(super) fn tonal_panel(&self) -> Div {
        let p = self.palette;
        let alpha = if p.is_dark() { 0.74 } else { 0.88 };
        div()
            .w_full()
            .flex_shrink_0()
            .rounded(px(12.))
            .bg(c(p.canvas).opacity(alpha))
            .border_1()
            .border_color(c(p.hairline).opacity(if p.is_dark() { 0.55 } else { 0.75 }))
            .overflow_hidden()
            .flex()
            .flex_col()
    }

    pub(super) fn render_quit_menu_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let danger_hover = c(p.error).opacity(if p.is_dark() { 0.16 } else { 0.10 });
        let bg = c(p.elevated).opacity(if p.is_dark() { 0.97 } else { 0.98 });

        div()
            .id("tray-quit-menu-popover")
            .absolute()
            .right(px(16.))
            .bottom(px(52.))
            .w(px(248.))
            .rounded(px(12.))
            .bg(bg)
            .border_1()
            .border_color(c(p.hairline))
            .shadow_md()
            .p(px(5.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("tray-quit-menu-ui-only")
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(500))
                            .text_color(c(p.text_primary))
                            .child("仅退出界面"),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(11.5))
                            .text_color(c(p.text_secondary))
                            .child("保持本地服务运行，AI 工具不受影响"),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                        this.quit_menu_open = false;
                        this.emit(TrayEvent::QuitUiOnly);
                        this.dismiss(window);
                    })),
            )
            .child(div().h(px(1.)).mx(px(8.)).bg(c(p.hairline).opacity(0.75)))
            .child(
                div()
                    .id("tray-quit-menu-all")
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .hover(move |d| d.bg(danger_hover))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(scaled_rem(12.5))
                            .font_weight(weight(500))
                            .text_color(c(p.error))
                            .child("全部退出（含本地服务）"),
                    )
                    .child(
                        div()
                            .text_size(scaled_rem(11.5))
                            .text_color(c(p.text_secondary))
                            .child("停止本地服务并完全退出 ZenPie"),
                    )
                    .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                        this.quit_menu_open = false;
                        this.emit(TrayEvent::QuitAll);
                        this.dismiss(window);
                    })),
            )
    }

    pub(super) fn render_footer(
        &self,
        snap: &TraySnapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let danger_hover = c(p.error).opacity(if p.is_dark() { 0.16 } else { 0.10 });
        let place_open_in_footer = open_button_placement(self.edge) == OpenButtonPlacement::Footer;

        let left_status = match &snap.update_phase {
            TrayUpdatePhase::Downloading { version } => {
                format!("正在下载 v{}…", strip_leading_v(version))
            }
            TrayUpdatePhase::Applying { version } => {
                format!("正在重启更新 v{}…", strip_leading_v(version))
            }
            TrayUpdatePhase::Ready { version } => {
                format!("v{} 已就绪", strip_leading_v(version))
            }
            _ => {
                if let Some(ver) = snap.summary.update_version.as_deref() {
                    format!("有新版本 v{}", strip_leading_v(ver))
                } else if snap.summary.gateway_running {
                    "运行中".into()
                } else {
                    "已暂停".into()
                }
            }
        };

        let right_actions: Div = if place_open_in_footer {
            // Windows bottom taskbar: `打开主窗口` sits beside a compact `退出 ▾` menu trigger
            // revealing both `仅退出界面` and `全部退出（含本地服务）` without horizontal crowding.
            let menu_open = self.quit_menu_open;
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(self.open_main_button("tray-open-main-footer", cx))
                .child(
                    div()
                        .id("tray-footer-quit-trigger")
                        .flex_none()
                        .h(px(30.))
                        .px(px(10.))
                        .rounded_full()
                        .when(menu_open, |d| d.bg(c(p.surface_container_high)))
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(scaled_rem(12.5))
                                .font_weight(weight(500))
                                .text_color(c(p.text_secondary))
                                .whitespace_nowrap()
                                .child("退出"),
                        )
                        .child(
                            Icon::new(IconName::ChevronDown)
                                .size(px(11.))
                                .text_color(c(p.text_tertiary)),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.quit_menu_open = !this.quit_menu_open;
                            cx.notify();
                        })),
                )
        } else {
            // macOS top menu bar: `打开主窗口` is in the top header, leaving ample footer space
            // for direct one-click `仅退出界面` and `全部退出` controls.
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .id("tray-footer-quit-ui")
                        .flex_none()
                        .h(px(28.))
                        .px(px(9.))
                        .rounded_full()
                        .hover(move |d| d.bg(hover_bg))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.text_secondary))
                                .whitespace_nowrap()
                                .child("仅退出界面"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitUiOnly);
                            this.dismiss(window);
                        })),
                )
                .child(
                    div()
                        .id("tray-footer-quit-all")
                        .flex_none()
                        .h(px(28.))
                        .px(px(9.))
                        .rounded_full()
                        .hover(move |d| d.bg(danger_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .text_size(scaled_rem(12.))
                                .font_weight(weight(500))
                                .text_color(c(p.error))
                                .whitespace_nowrap()
                                .child("全部退出"),
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, window, _| {
                            this.emit(TrayEvent::QuitAll);
                            this.dismiss(window);
                        })),
                )
        };

        let footer_bg = c(p.surface_container).opacity(if p.is_dark() { 0.42 } else { 0.56 });
        let has_update = snap.summary.update_version.is_some();
        let update_busy = snap.update_phase.is_busy();
        let footer_label = if has_update || update_busy {
            left_status
        } else {
            format!("{left_status} · v{}", strip_leading_v(&snap.version))
        };

        div()
            .h(px(46.))
            .w_full()
            .px(px(16.))
            .flex_none()
            .debug_selector(|| "tray-popover-footer".to_string())
            .bg(footer_bg)
            .border_t_1()
            .border_color(c(p.hairline).opacity(if p.is_dark() { 0.55 } else { 0.72 }))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .id("tray-footer-status-update")
                    .flex_1()
                    .min_w_0()
                    .h(px(28.))
                    .px(px(6.))
                    .ml(px(-6.))
                    .rounded_full()
                    .hover(move |d| d.bg(hover_bg))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(self.status_dot(if has_update {
                        p.accent
                    } else {
                        self.status_color(snap)
                    }))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(if has_update { 500 } else { 400 }))
                            .font_features(TABULAR_NUMS.clone())
                            .text_color(c(if has_update {
                                p.accent_text
                            } else {
                                p.text_secondary
                            }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(footer_label),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                        if !update_busy {
                            this.emit(TrayEvent::UpdateNow);
                        }
                    })),
            )
            .child(right_actions)
    }
}
