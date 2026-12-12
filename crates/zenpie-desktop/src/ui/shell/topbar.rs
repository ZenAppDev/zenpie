//! 顶栏（44px `TitleBar`）：品牌标、4 顶层页签（滑动下划线 + 提示点）、网关状态胶囊、主题与系统设置入口。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{ElementExt as _, Transition, transition};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{IconName, TitleBar, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Bounds, BoxShadow, ClickEvent, Context, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled,
    TestSupportExt as _, Window, div, px, svg,
};

use super::orrery_bridge::aggregate_key_counts;
use super::{AppShell, NavTab};
use crate::demo::DemoMode;
use crate::icons::ZENPIE_MARK_ICON;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_mode, zp_tokens};
use crate::tokens::{ThemeMode, px_to_rems};
use crate::ui::components::{
    KeySegmentState, StatusTone, ZpButton, use_smooth_hover_with_motion, zp_tooltip_delay,
    zp_tooltip_mark_left, zp_tooltip_mark_shown, zp_tooltip_suppress,
};
use crate::ui::state::{DesktopModel, StoreMode, SystemSection};

/// 顶栏网关状态指示器语义档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GatewayHealth {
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

/// 计算顶栏网关状态指示器档位及当前处于 429 限流冷却的密钥数。
pub(super) fn compute_gateway_health(model: &DesktopModel) -> (GatewayHealth, usize) {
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
pub(super) fn nav_badge_tooltip(
    model: &DesktopModel,
    tab: NavTab,
    tone: StatusTone,
) -> SharedString {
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

impl AppShell {
    pub(super) fn render_topbar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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

        let demo_toggle_label = match store_mode {
            StoreMode::Demo(DemoMode::Normal) => Some("常规数据"),
            StoreMode::Demo(DemoMode::WorstCase) => Some("极端数据"),
            StoreMode::Demo(DemoMode::Empty) => Some("空态数据"),
            StoreMode::Demo(DemoMode::Single) => Some("单项数据"),
            StoreMode::Live => None,
        };

        let endpoint_part = gw_status
            .as_ref()
            .map(|gw| gw.inference_addr.as_str())
            .unwrap_or("未连接");
        let keys_part = key_counts
            .map(|(avail, total)| format!("可用密钥 {avail}（共 {total}）"))
            .unwrap_or_else(|| "密钥未就绪".to_string());
        let uptime_part = gw_status
            .as_ref()
            .map(|gw| format!("，已运行 {}", format_uptime(gw.uptime_secs)))
            .unwrap_or_default();

        let (gw_dot_color, gw_text_color, gw_hover_color, gw_label, gw_tip) = match gateway_health {
            GatewayHealth::Running => (
                c.live,
                c.ink_2,
                c.ink,
                "运行中",
                SharedString::from(format!("{endpoint_part}，{keys_part}{uptime_part}")),
            ),
            GatewayHealth::Failover => (
                c.warn,
                c.warn_fg,
                c.warn_fg,
                "故障转移",
                SharedString::from(format!(
                    "{rate_limited_keys} 把密钥触发 429 限流，{endpoint_part}，{keys_part}"
                )),
            ),
            GatewayHealth::Disconnected => (
                c.err,
                c.err_fg,
                c.err_fg,
                "未连接",
                SharedString::from("本机网关未连接"),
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
            .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                if !matches!(ev, ClickEvent::Keyboard(_)) {
                    this.store.update(cx, |s, cx| s.toggle_runtime_console(cx));
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if !ev.is_held
                    && !ev.keystroke.modifiers.modified()
                    && matches!(ev.keystroke.key.as_str(), "enter" | "space" | " ")
                {
                    zp_tooltip_suppress(cx);
                    this.store.update(cx, |s, cx| s.toggle_runtime_console(cx));
                    cx.stop_propagation();
                }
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
                                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                                        if !matches!(ev, ClickEvent::Keyboard(_)) {
                                            this.tab_switch_from_keyboard = false;
                                            this.set_active_tab(tab, cx);
                                        }
                                    }))
                                    .on_key_down(cx.listener(
                                        move |this, ev: &KeyDownEvent, _, cx| {
                                            if !ev.is_held
                                                && !ev.keystroke.modifiers.modified()
                                                && matches!(
                                                    ev.keystroke.key.as_str(),
                                                    "enter" | "space" | " "
                                                )
                                            {
                                                zp_tooltip_suppress(cx);
                                                this.tab_switch_from_keyboard = true;
                                                this.set_active_tab(tab, cx);
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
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
                                            .top(tokens.spacing.md)
                                            .right(tokens.spacing.sm)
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
                    .when_some(demo_toggle_label, |this, label| {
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
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_demo_mode(window, cx);
                                        })),
                                ),
                        )
                    })
                    // 命令面板入口
                    .child(
                        ZpButton::new("topbar-cmd-k")
                            .ghost()
                            .small()
                            .smooth_hover(true)
                            .label(if cfg!(target_os = "macos") {
                                "⌘K"
                            } else {
                                "Ctrl+K"
                            })
                            .tooltip(if cfg!(target_os = "macos") {
                                "打开命令面板（⌘K）"
                            } else {
                                "打开命令面板（Ctrl+K）"
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_palette(window, cx);
                            })),
                    )
                    // 1px 柔和竖向分隔线
                    .child(
                        div()
                            .mx(tokens.spacing.xxs)
                            .w(px(1.0))
                            .h(tokens.spacing.md)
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
                            .accessibility_label("系统设置")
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
}
