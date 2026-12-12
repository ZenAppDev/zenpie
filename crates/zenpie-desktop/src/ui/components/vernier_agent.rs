//! Agent 分配条（`AgentStrip`）与游标刻度尺（`VernierScaleView`）。

use std::fmt;
use std::rc::Rc;

#[cfg(test)]
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::{Popover as BasePopover, Presence, Transition};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, Bounds, ClickEvent, ElementId, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, ParentElement as _, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, canvas, div, fill, point, px, size, svg,
};

use super::motion::{
    LeadingOpacitySpec, POPOVER_SLIDE_OFFSET_PX, SelectHandler, inset_focus_shadow,
    sample_leading_opacity, scale_shadows, zp_tooltip_delay, zp_tooltip_mark_left,
    zp_tooltip_mark_shown, zp_tooltip_suppress,
};
use crate::theme::{ZpTextStyled as _, tabular_nums_features, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

// ============================================================================
// 9. AgentStrip
// ============================================================================

/// 能力页 Agent 条单格状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentChipState {
    /// 已分配并已写入：实色。
    Assigned,
    /// 未分配：淡色（`ink-3` @ 0.45 透明度，浅深双主题可读）。
    Unassigned,
    /// 已修改为待写入：实色 + 右上角 `warn` 4px 方点。
    PendingWrite,
    /// 已修改为待移除：淡色 + 右上角 `warn` 4px 方点。
    PendingRemove,
    /// 不支持该能力：无框居中 `7×1px` 短横线，悬停说明原因。
    Unsupported(SharedString),
}

/// Agent 条单个芯片数据。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentChip {
    /// Agent 稳定业务标识（如 `"claude-code"`）。
    pub id: SharedString,
    /// 1–2 字符缩写或代号（仅在未提供 `icon_path` 时作为无框极简回退）。
    pub short_label: SharedString,
    /// 完整名称（用于悬停提示）。
    pub full_name: SharedString,
    /// 可选单色品牌 SVG 图标路径（优先渲染 14px 无框单色 SVG）。
    pub icon_path: Option<SharedString>,
    /// 当前分配状态。
    pub state: AgentChipState,
}

impl AgentChip {
    /// 构造 Agent 芯片。
    pub fn new(
        id: impl Into<SharedString>,
        short_label: impl Into<SharedString>,
        full_name: impl Into<SharedString>,
        state: AgentChipState,
    ) -> Self {
        Self {
            id: id.into(),
            short_label: short_label.into(),
            full_name: full_name.into(),
            icon_path: None,
            state,
        }
    }

    /// 设置无框单色品牌 SVG 图标路径。
    pub fn icon_path(mut self, path: impl Into<SharedString>) -> Self {
        self.icon_path = Some(path.into());
        self
    }
}

/// `AgentStrip` 默认最多直接展示的槽位数（超出时优先展示活跃/待同步项并收拢至交互式 `+N` 弹层）。
pub const MAX_VISIBLE_AGENT_CHIPS: usize = 6;

/// 能力页与模型页 Agent 分配条（`DESIGN.md` Agent Strip 节：22px 无框单色品牌图标、右上角 `warn` 方点、不支持显示无框 7×1px 短横线）。
///
/// - 当 `agents.len() > max_visible` 时，在保持原有 `agent_order` 相对顺序的前提下，
///   将活跃/待同步（`Assigned | PendingWrite | PendingRemove`）优先前置，
///   其余项收拢为交互式 `+N` 弹层触发器，点击即可在原位一步切换任意 Agent 分配而无需打开侧抽屉；
/// - 当 `on_toggle` 为 `None`（只读态）时不渲染按钮悬停态，避免误导用户可点击。
#[derive(IntoElement)]
pub struct AgentStrip {
    id: ElementId,
    agents: Vec<AgentChip>,
    max_visible: usize,
    on_toggle: Option<SelectHandler>,
}

impl AgentStrip {
    /// 创建 Agent 分配条。
    pub fn new(id: impl Into<ElementId>, agents: Vec<AgentChip>) -> Self {
        Self {
            id: id.into(),
            agents,
            max_visible: MAX_VISIBLE_AGENT_CHIPS,
            on_toggle: None,
        }
    }

    /// 设置最多直接展示的 Agent 槽位数（下限 `2`，超出时末尾 1 格用于交互式 `+N` 弹层）。
    pub fn max_visible(mut self, max: usize) -> Self {
        self.max_visible = max.max(2);
        self
    }

    /// 注册单格切换回调（不支持项不触发；提供回调后各交互格自动获得键盘焦点与 Space/Enter 切换）。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

/// 生成 `AgentStrip` 单格悬停提示文案（统一采用全角冒号，禁止 `·` 中点拼接）。
#[inline]
pub(crate) fn agent_chip_tooltip(full_name: &str, state: &AgentChipState) -> SharedString {
    match state {
        AgentChipState::Assigned => SharedString::from(format!("{full_name}：已写入")),
        AgentChipState::Unassigned => SharedString::from(format!("{full_name}：未分配")),
        AgentChipState::PendingWrite => SharedString::from(format!("{full_name}：待写入")),
        AgentChipState::PendingRemove => SharedString::from(format!("{full_name}：待移除")),
        AgentChipState::Unsupported(reason) => SharedString::from(format!("{full_name}：{reason}")),
    }
}

fn is_chip_priority_active(state: &AgentChipState) -> bool {
    matches!(
        state,
        AgentChipState::Assigned | AgentChipState::PendingWrite | AgentChipState::PendingRemove
    )
}

fn is_chip_pending(state: &AgentChipState) -> bool {
    matches!(
        state,
        AgentChipState::PendingWrite | AgentChipState::PendingRemove
    )
}

impl RenderOnce for AgentStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let strip_id = self.id.clone();
        let on_toggle = self.on_toggle;
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let max_visible = self.max_visible.max(2);

        let all_agents = self.agents;
        let has_overflow = all_agents.len() > max_visible;
        let (visible_chips, overflow_chips): (Vec<AgentChip>, Vec<AgentChip>) = if !has_overflow {
            (all_agents.clone(), Vec::new())
        } else {
            let visible_cap = max_visible.saturating_sub(1).max(1);
            let mut active_indices = Vec::new();
            let mut rest_indices = Vec::new();
            for (idx, chip) in all_agents.iter().enumerate() {
                if is_chip_priority_active(&chip.state) {
                    active_indices.push(idx);
                } else {
                    rest_indices.push(idx);
                }
            }
            let mut visible_indices = Vec::with_capacity(visible_cap);
            for idx in active_indices.into_iter().chain(rest_indices) {
                if visible_indices.len() < visible_cap {
                    visible_indices.push(idx);
                } else {
                    break;
                }
            }
            let visible = visible_indices
                .iter()
                .map(|&i| all_agents[i].clone())
                .collect::<Vec<_>>();
            let overflow = all_agents
                .iter()
                .enumerate()
                .filter(|(i, _)| !visible_indices.contains(i))
                .map(|(_, chip)| chip.clone())
                .collect::<Vec<_>>();
            (visible, overflow)
        };

        let mut rendered_chips =
            Vec::with_capacity(visible_chips.len() + usize::from(has_overflow));
        for chip in visible_chips {
            let chip_id = chip.id.clone();
            let handler = on_toggle.clone();
            let is_unsupported = matches!(chip.state, AgentChipState::Unsupported(_));
            let interactive = !is_unsupported && handler.is_some();

            let (fg, has_warn_dot) = match &chip.state {
                AgentChipState::Assigned => (c.ink, false),
                AgentChipState::Unassigned => (c.ink_3.opacity(0.45), false),
                AgentChipState::PendingWrite => (c.ink, true),
                AgentChipState::PendingRemove => (c.ink_3.opacity(0.45), true),
                AgentChipState::Unsupported(_) => (c.ink_3.opacity(0.55), false),
            };
            let tip = agent_chip_tooltip(chip.full_name.as_ref(), &chip.state);

            let focus_handle = interactive.then(|| {
                window
                    .use_keyed_state((strip_id.clone(), chip.id.clone()), cx, |_, cx| {
                        cx.focus_handle().tab_stop(true)
                    })
                    .read(cx)
                    .clone()
            });

            let glyph: AnyElement = if is_unsupported {
                // 无框居中 7×1px 水平短横线（ag-na），绝不加方框
                div().w(px(7.0)).h(px(1.0)).bg(fg).into_any_element()
            } else if let Some(path) = chip.icon_path {
                svg()
                    .path(path)
                    .size(px_to_rems(14.0))
                    .text_color(fg)
                    .flex_shrink_0()
                    .into_any_element()
            } else {
                // 仅在未提供 icon_path 时的无框极简单字母/缩写回退
                div()
                    .text_color(fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(chip.short_label)
                    .into_any_element()
            };

            let chip_el = div()
                .id((strip_id.clone(), chip.id))
                .relative()
                .size(tokens.layout.agent_square_size)
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .when_some(focus_handle, |this, fh| {
                    this.track_focus(&fh).focus_visible(move |s| {
                        s.shadow(inset_focus_shadow(c.ink, focus_stroke_width))
                    })
                })
                .when(interactive, |this| {
                    this.hover(move |s| s.bg(c.hover))
                        .active(move |s| s.bg(c.pressed))
                        .when_some(handler, |this, cb| {
                            let cb_key = cb.clone();
                            let chip_id_key = chip_id.clone();
                            this.on_click(move |ev, window, cx| {
                                if !matches!(ev, ClickEvent::Keyboard(_)) {
                                    zp_tooltip_suppress(cx);
                                    cb(&chip_id, window, cx);
                                }
                            })
                            .on_key_down(
                                move |ev: &KeyDownEvent, window, cx| {
                                    if !ev.is_held
                                        && !ev.keystroke.modifiers.modified()
                                        && matches!(
                                            ev.keystroke.key.as_str(),
                                            "enter" | "space" | " "
                                        )
                                    {
                                        zp_tooltip_suppress(cx);
                                        cb_key(&chip_id_key, window, cx);
                                        cx.stop_propagation();
                                    }
                                },
                            )
                        })
                })
                .on_hover(|hovered, _, cx| {
                    if !*hovered {
                        zp_tooltip_mark_left(cx);
                    }
                })
                .tooltip_show_delay(zp_tooltip_delay(cx))
                .tooltip(move |window, cx| {
                    zp_tooltip_mark_shown(cx);
                    Tooltip::new(tip.clone()).build(window, cx)
                })
                .child(glyph)
                .when(has_warn_dot, |this| {
                    // 右上角 4px 方点（The Square Pixel Rule）
                    this.child(
                        div()
                            .absolute()
                            .top(px(1.0))
                            .right(px(1.0))
                            .size(px(4.0))
                            .bg(c.warn),
                    )
                });
            #[cfg(test)]
            let chip_el = chip_el.test_support();
            rendered_chips.push(chip_el.into_any_element());
        }

        if has_overflow {
            let overflow_count = overflow_chips.len();
            let overflow_has_pending = overflow_chips
                .iter()
                .any(|chip| is_chip_pending(&chip.state));
            let overflow_names: Vec<&str> = overflow_chips
                .iter()
                .take(5)
                .map(|chip| chip.full_name.as_ref())
                .collect();
            let overflow_tip = SharedString::from(if overflow_count > overflow_names.len() {
                format!(
                    "另外 {overflow_count} 个 Agent：{} 等（点击展开全部）",
                    overflow_names.join("、")
                )
            } else {
                format!(
                    "另外 {overflow_count} 个 Agent：{}（点击展开全部）",
                    overflow_names.join("、")
                )
            });

            let open_state = window.use_keyed_state(
                (strip_id.clone(), SharedString::from("overflow-open")),
                cx,
                |_, _| false,
            );
            let is_open = *open_state.read(cx);
            let m = tokens.motion;
            let pop_presence = Presence::new(
                (strip_id.clone(), SharedString::from("overflow-presence")),
                is_open,
            )
            .transition(
                Transition::new(if is_open {
                    m.popover_enter
                } else {
                    m.popover_exit
                })
                .easing(m.gpui_ease_out()),
            )
            .sample(window, cx);
            let pop_progress = pop_presence.progress.clamp(0.0, 1.0);
            let pop_closing = !is_open;
            let pop_opacity = sample_leading_opacity(
                (strip_id.clone(), SharedString::from("overflow-panel")),
                LeadingOpacitySpec {
                    present: is_open,
                    enter_dur: m.popover_enter,
                    exit_dur: m.popover_exit,
                    easing: m.gpui_ease_out(),
                    reduced_motion: false,
                },
                window,
                cx,
            );
            let open_state_for_change = open_state.clone();
            let vp = window.viewport_size();
            let safe_bounds = Bounds::new(
                point(px(12.0), px(12.0)),
                size(
                    (vp.width - px(24.0)).max(px(280.0)),
                    (vp.height - px(24.0)).max(px(220.0)),
                ),
            );
            let trigger_id = (strip_id.clone(), SharedString::from("overflow"));
            let panel_id = (strip_id.clone(), SharedString::from("overflow-panel"));
            let popover_id = (strip_id.clone(), SharedString::from("overflow-popover"));
            let panel_strip_id = strip_id.clone();
            let panel_agents = all_agents;
            let panel_on_toggle = on_toggle;
            let panel_has_toggle = panel_on_toggle.is_some();

            let overflow_popover = BasePopover::new(popover_id)
                .anchor(Anchor::BottomRight)
                .offset(px(6.0))
                .boundary(safe_bounds)
                .open(pop_presence.should_render())
                .on_open_change(move |next_open: &bool, _, cx| {
                    let next = *next_open;
                    open_state_for_change.update(cx, |cur, cx| {
                        if *cur != next {
                            *cur = next;
                            cx.notify();
                        }
                    });
                })
                .trigger_with(move |pop_open, _window, cx| {
                    let t = zp_tokens(cx);
                    let tc = t.colors;
                    let tf = zp_fonts(cx);
                    let btn = div()
                        .id(trigger_id.clone())
                        .relative()
                        .min_w(t.layout.agent_square_size)
                        .h(t.layout.agent_square_size)
                        .px(px(4.0))
                        .rounded(t.radius.sm)
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(if pop_open {
                            tc.hover
                        } else {
                            tc.hover.opacity(0.0)
                        })
                        .hover(move |s| s.bg(tc.hover))
                        .active(move |s| s.bg(tc.pressed))
                        .text_color(if pop_open { tc.ink } else { tc.ink_2 })
                        .zp_text(t.typography.mono, &tf)
                        .font_features(tabular_nums_features())
                        .when(!pop_open, |this| {
                            let tip = overflow_tip.clone();
                            this.on_hover(|hovered, _, cx| {
                                if !*hovered {
                                    zp_tooltip_mark_left(cx);
                                }
                            })
                            .tooltip_show_delay(zp_tooltip_delay(cx))
                            .tooltip(move |window, cx| {
                                zp_tooltip_mark_shown(cx);
                                Tooltip::new(tip.clone()).build(window, cx)
                            })
                        })
                        .child(format!("+{overflow_count}"))
                        .when(overflow_has_pending, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .top(px(1.0))
                                    .right(px(1.0))
                                    .size(px(4.0))
                                    .bg(tc.warn),
                            )
                        });
                    #[cfg(test)]
                    let btn = btn.test_support();
                    btn.into_any_element()
                })
                .content(move |_pop_state, _window, cx| {
                    let t = zp_tokens(cx);
                    let tc = t.colors;
                    let tf = zp_fonts(cx);
                    let header_title = if panel_has_toggle {
                        "分配给 Agent"
                    } else {
                        "已关联 Agent"
                    };

                    let mut rows = Vec::with_capacity(panel_agents.len());
                    for chip in &panel_agents {
                        let chip_id = chip.id.clone();
                        let row_handler = panel_on_toggle.clone();
                        let is_unsupported = matches!(chip.state, AgentChipState::Unsupported(_));
                        let interactive = !pop_closing && !is_unsupported && row_handler.is_some();
                        let (fg, trailing): (Hsla, AnyElement) = match &chip.state {
                            AgentChipState::Assigned => (
                                tc.ink,
                                Icon::new(IconName::Check)
                                    .size(px_to_rems(12.0))
                                    .text_color(tc.ink)
                                    .into_any_element(),
                            ),
                            AgentChipState::Unassigned => {
                                (tc.ink_2, div().w(px(12.0)).into_any_element())
                            }
                            AgentChipState::PendingWrite => (
                                tc.ink,
                                h_flex()
                                    .items_center()
                                    .gap(t.spacing.xs)
                                    .child(div().size(px(4.0)).bg(tc.warn))
                                    .child(
                                        Icon::new(IconName::Check)
                                            .size(px_to_rems(12.0))
                                            .text_color(tc.ink),
                                    )
                                    .into_any_element(),
                            ),
                            AgentChipState::PendingRemove => (
                                tc.ink_3,
                                h_flex()
                                    .items_center()
                                    .gap(t.spacing.xs)
                                    .child(div().size(px(4.0)).bg(tc.warn))
                                    .child(
                                        div()
                                            .text_color(tc.ink_3)
                                            .zp_text(t.typography.label, &tf)
                                            .child("待移除"),
                                    )
                                    .into_any_element(),
                            ),
                            AgentChipState::Unsupported(_) => (
                                tc.ink_3.opacity(0.65),
                                div()
                                    .text_color(tc.ink_3)
                                    .zp_text(t.typography.label, &tf)
                                    .child("不支持")
                                    .into_any_element(),
                            ),
                        };

                        let icon_el: AnyElement = if let Some(path) = chip.icon_path.clone() {
                            svg()
                                .path(path)
                                .size(px_to_rems(14.0))
                                .text_color(fg)
                                .flex_shrink_0()
                                .into_any_element()
                        } else {
                            div()
                                .w(px_to_rems(14.0))
                                .text_color(fg)
                                .zp_text(t.typography.label, &tf)
                                .child(chip.short_label.clone())
                                .into_any_element()
                        };

                        let row_el = h_flex()
                            .id((
                                panel_strip_id.clone(),
                                SharedString::from(format!("overflow-row:{}", chip.id)),
                            ))
                            .h(px_to_rems(28.0))
                            .px(t.spacing.sm)
                            .rounded(t.radius.sm)
                            .items_center()
                            .justify_between()
                            .gap(t.spacing.sm)
                            .when(interactive, |this| {
                                this.hover(move |s| s.bg(tc.hover_on(tc.slab)))
                                    .active(move |s| s.bg(tc.pressed_on(tc.slab)))
                                    .when_some(row_handler, |this, cb| {
                                        this.on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            zp_tooltip_suppress(cx);
                                            cb(&chip_id, window, cx);
                                        })
                                    })
                            })
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(t.spacing.sm)
                                    .child(icon_el)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_color(fg)
                                            .zp_text(t.typography.control, &tf)
                                            .child(chip.full_name.clone()),
                                    ),
                            )
                            .child(trailing);
                        #[cfg(test)]
                        let row_el = row_el.test_support();
                        rows.push(row_el);
                    }

                    let panel_y = if cx.reduce_motion() {
                        px(0.0)
                    } else {
                        px(-POPOVER_SLIDE_OFFSET_PX * (1.0 - pop_progress))
                    };
                    let panel = v_flex()
                        .id(panel_id.clone())
                        .relative()
                        .top(panel_y)
                        .opacity(pop_opacity)
                        .w(px_to_rems(232.0))
                        .bg(tc.slab)
                        .rounded(t.radius.lg)
                        .shadow(scale_shadows(
                            &t.shadow.overlay_shadows(),
                            pop_opacity.powi(3),
                        ))
                        .p(t.spacing.xs)
                        .gap(t.spacing.xxs)
                        .when(!pop_closing, |this| {
                            this.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                        })
                        .child(
                            div()
                                .px(t.spacing.sm)
                                .py(t.spacing.xs)
                                .text_color(tc.ink_3)
                                .zp_text(t.typography.label, &tf)
                                .child(header_title),
                        )
                        .child(
                            v_flex()
                                .max_h(px_to_rems(276.0))
                                .overflow_y_scrollbar()
                                .gap(t.spacing.xxs)
                                .children(rows),
                        );
                    #[cfg(test)]
                    let panel = panel.test_support();
                    panel.into_any_element()
                });

            rendered_chips.push(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(overflow_popover)
                    .into_any_element(),
            );
        }

        h_flex()
            .id(self.id)
            .items_center()
            .gap(tokens.spacing.xs)
            .children(rendered_chips)
    }
}

impl fmt::Debug for AgentStrip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentStrip")
            .field("id", &self.id)
            .field("agents", &self.agents)
            .finish()
    }
}

// ============================================================================
// 10. VernierScaleView
// ============================================================================

/// 游标刻度尺尖端指针色调。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VernierTone {
    /// 配额常规态：尖端用 `ink`（若 `value < 0.45` 自动用 `Warn`）。
    #[default]
    Quota,
    /// 天体仪 TPS 运行态：尖端用 `live`。
    Live,
    /// 强制警示态：尖端用 `warn`。
    Warn,
}

/// 根据归一化读数与刻度总数计算尖端刻度索引；`None` 或非有限值时返回 `None`（0 格点亮）。
#[inline]
pub(crate) fn vernier_scale_tip_index(value: Option<f32>, tick_count: usize) -> Option<usize> {
    let val = value?;
    if !val.is_finite() || tick_count == 0 {
        return None;
    }
    let max_ix = tick_count.saturating_sub(1);
    let clamped = val.clamp(0.0, 1.0);
    Some(((clamped * max_ix as f32).round() as usize).min(max_ix))
}

/// 游标刻度尺视图（`DESIGN.md` Vernier Scale 节）。
///
/// 使用单一轻量 `canvas` 元素直接绘制全部刻度（将每行 20 个 Taffy 布局节点压缩为 1 个）：
/// 刻度宽 `1.5px`、间距 `2.5px`、方角（`0px` 圆角）、垂直居中对称游标样式：
/// 普通刻度 `4px`、主刻度 `7px`、尖端指针 `8px`、未点亮刻度按浅/深主题做可读弱化。
/// 阻尼振子物理积分由 `orrery::spring` 驱动，本视图接收当前归一化位置 `0.0..=1.0` 或 `None`（非活跃 0 点亮）。
#[derive(IntoElement)]
pub struct VernierScaleView {
    id: ElementId,
    value: Option<f32>,
    pub(super) tick_count: usize,
    pub(super) major_every: usize,
    tone: VernierTone,
    readout_text: Option<SharedString>,
}

impl VernierScaleView {
    /// 创建游标刻度尺（默认 20 格对称游标刻度，每 5 格及末格为主刻度）。
    pub fn new(id: impl Into<ElementId>, value: f32) -> Self {
        Self {
            id: id.into(),
            value: value.is_finite().then(|| value.clamp(0.0, 1.0)),
            tick_count: 20,
            major_every: 5,
            tone: VernierTone::Quota,
            readout_text: None,
        }
    }

    /// 创建可空读数的游标刻度尺：`None` 表示无读数 / 非活跃（0 格点亮，全部呈中性弱化刻度）。
    pub fn optional(id: impl Into<ElementId>, value: Option<f32>) -> Self {
        Self {
            id: id.into(),
            value: value.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0)),
            tick_count: 20,
            major_every: 5,
            tone: VernierTone::Quota,
            readout_text: None,
        }
    }

    /// 创建非活跃态游标刻度尺（0 格点亮，适用于未接管 Agent 或 0 流量态）。
    pub fn inactive(id: impl Into<ElementId>) -> Self {
        Self::optional(id, None)
    }

    /// 设置总刻度数（至少 2 格）。
    pub fn tick_count(mut self, count: usize) -> Self {
        self.tick_count = count.max(2);
        self
    }

    /// 设置主刻度步长。
    pub fn major_every(mut self, step: usize) -> Self {
        self.major_every = step.max(1);
        self
    }

    /// 设置尖端指针色调。
    pub fn tone(mut self, tone: VernierTone) -> Self {
        self.tone = tone;
        self
    }

    /// 附加右侧数值读数（等宽数字对齐，永不截断）。
    pub fn readout(mut self, text: impl Into<SharedString>) -> Self {
        self.readout_text = Some(text.into());
        self
    }
}

impl RenderOnce for VernierScaleView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let tick_count = self.tick_count;
        let major_every = self.major_every;
        let max_ix = tick_count.saturating_sub(1);
        let tip_ix = vernier_scale_tip_index(self.value, tick_count);

        let tip_color = match self.tone {
            VernierTone::Live => c.live,
            VernierTone::Warn => c.warn,
            VernierTone::Quota => {
                if self.value.is_some_and(|v| v < 0.45) {
                    c.warn
                } else {
                    c.ink
                }
            }
        };

        let tick_w = tokens.layout.vernier_tick_width;
        let tick_gap = tokens.layout.vernier_tick_gap;
        let minor_h = tokens.layout.vernier_minor_height;
        let major_h = tokens.layout.vernier_major_height;
        let tip_h = tokens.layout.vernier_tip_height;
        let lit_color = c.ink_2;
        let unlit_color = if tokens.mode.is_dark() {
            c.ink_3.opacity(0.42)
        } else {
            c.line_strong.opacity(0.65)
        };

        let total_w = tick_w * (tick_count as f32) + tick_gap * (max_ix as f32);
        let tick_w_f = f32::from(tick_w);
        let pitch = tick_w_f + f32::from(tick_gap);
        let minor_h_f = f32::from(minor_h);
        let major_h_f = f32::from(major_h);
        let tip_h_f = f32::from(tip_h);

        let ticks_canvas = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let scale = window.scale_factor().max(1.0);
                let snap = |v: f32| (v * scale).round() / scale;
                let origin_x = f32::from(bounds.origin.x);
                let center_y = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;

                for ix in 0..tick_count {
                    let is_tip = tip_ix == Some(ix);
                    let is_major = ix % major_every == 0 || ix == max_ix;
                    let is_lit = tip_ix.is_some_and(|tip| ix < tip);

                    let h = if is_tip {
                        tip_h_f
                    } else if is_major {
                        major_h_f
                    } else {
                        minor_h_f
                    };
                    let color = if is_tip {
                        tip_color
                    } else if is_lit {
                        lit_color
                    } else {
                        unlit_color
                    };

                    let x = snap(origin_x + (ix as f32) * pitch);
                    let y = snap(center_y - h * 0.5);
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(y)), size(px(tick_w_f), px(h))),
                        color,
                    ));
                }
            },
        )
        .w(total_w)
        .h(tip_h)
        .flex_shrink_0();

        h_flex()
            .id(self.id.clone())
            .flex_shrink_0()
            .items_center()
            .gap(tokens.spacing.sm)
            .child(ticks_canvas)
            .when_some(self.readout_text, |this, text| {
                // 配额态由 warn 尖端承担警示，读数保持安静的 ink-3；显式 Warn/Live 使用 WCAG AA *_fg 染色
                let text_color = match self.tone {
                    VernierTone::Warn => c.warn_fg,
                    VernierTone::Live => c.live_fg,
                    VernierTone::Quota => c.ink_3,
                };
                this.child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(text_color)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(text),
                )
            })
    }
}

impl fmt::Debug for VernierScaleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VernierScaleView")
            .field("id", &self.id)
            .field("value", &self.value)
            .field("tick_count", &self.tick_count)
            .field("tone", &self.tone)
            .finish()
    }
}
