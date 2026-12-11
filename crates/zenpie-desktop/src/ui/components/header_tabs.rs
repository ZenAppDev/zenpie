//! 分段下划线导航（`SegmentedUnderline`）与实材质页头（`PageHead`）。

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use gpui_kit::base::{ElementExt as _, Transition, transition};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, ClickEvent, ElementId, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Pixels, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div, px,
};

use super::motion::{SelectHandler, StatusTone, inset_focus_shadow};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

// ============================================================================
// 3. SegmentedUnderline
// ============================================================================

/// 分段下划线控件单个条目。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentItem {
    /// 稳定业务标识。
    pub id: SharedString,
    /// 展示标签。
    pub label: SharedString,
    /// 可选计数（以 `ink-3` 弱化显示）。
    pub count: Option<usize>,
    /// 可选 5px 状态提示点（仅 `Warn` / `Err`）。
    pub status_dot: Option<StatusTone>,
}

impl SegmentItem {
    /// 创建基本分段条目。
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            count: None,
            status_dot: None,
        }
    }

    /// 附加计数。
    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count);
        self
    }

    /// 附加 5px 状态提示点。
    pub fn status_dot(mut self, tone: StatusTone) -> Self {
        self.status_dot = Some(tone);
        self
    }
}

/// 带 1.5px 下划线的分段控件（`DESIGN.md` Navigation 节，禁止胶囊底色）。
#[derive(IntoElement)]
pub struct SegmentedUnderline {
    id: ElementId,
    items: Vec<SegmentItem>,
    active_id: SharedString,
    on_select: Option<SelectHandler>,
}

impl SegmentedUnderline {
    /// 创建分段控件。
    pub fn new(
        id: impl Into<ElementId>,
        items: Vec<SegmentItem>,
        active_id: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            items,
            active_id: active_id.into(),
            on_select: None,
        }
    }

    /// 注册切换回调。
    pub fn on_select(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

#[derive(Debug, Clone, Default)]
struct SegmentBounds {
    container: Bounds<Pixels>,
    items: Vec<Bounds<Pixels>>,
    measured: bool,
}

impl SegmentBounds {
    fn new(len: usize) -> Self {
        Self {
            container: Bounds::default(),
            items: vec![Bounds::default(); len],
            measured: false,
        }
    }

    fn resize(&mut self, len: usize) {
        if self.items.len() != len {
            self.items.resize(len, Bounds::default());
        }
    }
}

impl RenderOnce for SegmentedUnderline {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let on_select = self.on_select;
        let group_id = self.id.clone();
        let num_items = self.items.len();
        let active_ix = self.items.iter().position(|item| item.id == self.active_id);

        let bounds_rc = window
            .use_keyed_state((group_id.clone(), "bounds"), cx, |_, _| {
                Rc::new(RefCell::new(SegmentBounds::new(num_items)))
            })
            .read(cx)
            .clone();
        bounds_rc.borrow_mut().resize(num_items);

        let dot_slot_pad = px_to_rems(7.0);
        let dot_slot_pad_px = dot_slot_pad.to_pixels(window.rem_size());
        let measured_active = active_ix.and_then(|ix| {
            let b = bounds_rc.borrow();
            let item_b = b.items.get(ix)?;
            if b.container.size.width > px(0.0) && item_b.size.width > px(0.0) {
                Some((
                    item_b.origin.x - b.container.origin.x,
                    (item_b.size.width - dot_slot_pad_px).max(px(0.0)),
                ))
            } else {
                None
            }
        });

        // 记录最近一次切换是否由键盘触发（Emil 高频键盘规则 + DESIGN.md：键盘切换 0ms 直切，鼠标点击 200ms ease-out）
        let kb_nav_state = window.use_keyed_state((group_id.clone(), "kb-nav"), cx, |_, _| false);
        let kb_nav = *kb_nav_state.read(cx);

        // 200ms ease-out 可打断滑动下划线（键盘切换或 reduced_motion 下 0ms 直切，零动画帧）
        let sliding_indicator = measured_active.map(|(target_left, target_width)| {
            let underline_dur = if kb_nav {
                std::time::Duration::ZERO
            } else {
                tokens.motion.nav_underline
            };
            let policy = Transition::new(underline_dur).easing(tokens.motion.gpui_ease_out());
            let left = transition(
                (group_id.clone(), "underline-left"),
                target_left,
                policy.clone(),
                window,
                cx,
            );
            let width = transition(
                (group_id.clone(), "underline-width"),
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
        let has_sliding = sliding_indicator.is_some();

        let container_bounds = bounds_rc.clone();
        let focus_stroke_width = tokens.layout.focus_stroke_width;
        let nav_entries: Rc<Vec<(SharedString, FocusHandle)>> = Rc::new(
            self.items
                .iter()
                .map(|item| {
                    let fh = window
                        .use_keyed_state((group_id.clone(), item.id.clone()), cx, |_, cx| {
                            cx.focus_handle().tab_stop(true)
                        })
                        .read(cx)
                        .clone();
                    (item.id.clone(), fh)
                })
                .collect(),
        );
        let mut rendered_items = Vec::with_capacity(num_items);

        for (ix, item) in self.items.into_iter().enumerate() {
            let active = active_ix == Some(ix);
            let item_id = item.id.clone();
            let handler = on_select.clone();
            let item_bounds = bounds_rc.clone();
            let focus_handle = nav_entries[ix].1.clone();
            let nav_for_key = Rc::clone(&nav_entries);

            let dot_color = match item.status_dot {
                Some(StatusTone::Warn) => Some(c.warn),
                Some(StatusTone::Err) => Some(c.err),
                Some(StatusTone::Live) => Some(c.live),
                Some(StatusTone::Neutral) | None => None,
            };
            let text_color = if active { c.ink } else { c.ink_3 };
            let hover_color = if active { c.ink } else { c.ink_2 };

            rendered_items.push(
                div()
                    .id((group_id.clone(), item.id.clone()))
                    .test_support()
                    .role(Role::Tab)
                    .aria_selected(active)
                    .relative()
                    .h(tokens.height.control)
                    .pl_0()
                    .pr(dot_slot_pad)
                    .rounded(tokens.radius.sm)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(tokens.spacing.xs)
                    .whitespace_nowrap()
                    .text_color(text_color)
                    .zp_text(tokens.typography.control, &fonts)
                    .track_focus(&focus_handle)
                    .hover(move |s| s.text_color(hover_color))
                    .focus_visible(move |s| s.shadow(inset_focus_shadow(c.ink, focus_stroke_width)))
                    .when_some(handler, |this, cb| {
                        let cb_key = cb.clone();
                        let item_id_key = item_id.clone();
                        let kb_for_click = kb_nav_state.clone();
                        let kb_for_key = kb_nav_state.clone();
                        this.on_click(move |ev, window, cx| {
                            if !matches!(ev, ClickEvent::Keyboard(_)) {
                                kb_for_click.update(cx, |v, _| *v = false);
                                cb(&item_id, window, cx);
                            }
                        })
                        .on_key_down(
                            move |ev: &KeyDownEvent, window, cx| {
                                if ev.keystroke.modifiers.modified() {
                                    return;
                                }
                                match ev.keystroke.key.as_str() {
                                    "enter" | "space" | " " if !ev.is_held => {
                                        kb_for_key.update(cx, |v, _| *v = true);
                                        cb_key(&item_id_key, window, cx);
                                        cx.stop_propagation();
                                    }
                                    "left" | "arrowleft" if nav_for_key.len() > 1 => {
                                        let prev_ix = if ix == 0 {
                                            nav_for_key.len() - 1
                                        } else {
                                            ix - 1
                                        };
                                        let (prev_id, prev_fh) = &nav_for_key[prev_ix];
                                        kb_for_key.update(cx, |v, _| *v = true);
                                        window.focus(prev_fh, cx);
                                        cb_key(prev_id, window, cx);
                                        cx.stop_propagation();
                                    }
                                    "right" | "arrowright" if nav_for_key.len() > 1 => {
                                        let next_ix = (ix + 1) % nav_for_key.len();
                                        let (next_id, next_fh) = &nav_for_key[next_ix];
                                        kb_for_key.update(cx, |v, _| *v = true);
                                        window.focus(next_fh, cx);
                                        cb_key(next_id, window, cx);
                                        cx.stop_propagation();
                                    }
                                    _ => {}
                                }
                            },
                        )
                    })
                    .on_prepaint(move |bounds, _, _| {
                        let mut b = item_bounds.borrow_mut();
                        if let Some(slot) = b.items.get_mut(ix) {
                            *slot = bounds;
                        }
                    })
                    .child(item.label)
                    .when_some(item.count, |this, n| {
                        this.child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(n.to_string()),
                        )
                    })
                    // 绝对定位固定槽位 + 透明度显隐：状态点落在右侧预留槽内，既不裁切也不挤动邻居
                    .child(
                        div()
                            .absolute()
                            .top_1()
                            .right_0()
                            .size(tokens.layout.status_dot_size)
                            .rounded(tokens.radius.full)
                            .bg(dot_color.unwrap_or(c.warn))
                            .opacity(if dot_color.is_some() { 1.0 } else { 0.0 }),
                    )
                    // 首帧尚未量测 bounds 时先以静态底线兜底，确保无头首帧即完整呈现
                    .when(active && !has_sliding, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right(dot_slot_pad)
                                .bottom_0()
                                .h(tokens.layout.underline_height)
                                .bg(c.ink),
                        )
                    }),
            );
        }

        h_flex()
            .id(self.id)
            .role(Role::TabList)
            .relative()
            .items_center()
            .gap(px_to_rems(13.0))
            .on_prepaint(move |bounds, window, cx| {
                let mut b = container_bounds.borrow_mut();
                let was_measured = b.measured;
                b.container = bounds;
                if !was_measured && bounds.size.width > px(0.0) {
                    b.measured = true;
                    if !cx.reduce_motion() {
                        window.request_animation_frame();
                    }
                }
            })
            .children(rendered_items)
            .when_some(sliding_indicator, |this, bar| this.child(bar))
    }
}

impl fmt::Debug for SegmentedUnderline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SegmentedUnderline")
            .field("id", &self.id)
            .field("items", &self.items)
            .field("active_id", &self.active_id)
            .finish()
    }
}

// ============================================================================
// 4. PageHead
// ============================================================================

/// `PageHead` 键值项（Label 键名 + Name 值）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PageHeadKv {
    /// 键名（11px `ink-3`）。
    pub key: SharedString,
    /// 键值（13px Medium）。
    pub value: SharedString,
    /// 状态色调（常态 `Neutral` 为 `ink`，警示 `Warn`，错误 `Err`）。
    pub tone: StatusTone,
}

impl PageHeadKv {
    /// 创建中性键值项。
    pub fn new(key: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            tone: StatusTone::Neutral,
        }
    }

    /// 设置状态色调。
    pub fn tone(mut self, tone: StatusTone) -> Self {
        self.tone = tone;
        self
    }
}

/// 86px 实材质页头（`DESIGN.md` Page Head 节）。
///
/// 左侧为每页唯一的一处 24px Geist Pixel Square 主读数（可选拆分 11px `ink-3` 分母与单位）
/// + 最多两组键值；右侧为页级全局控制。
#[derive(IntoElement)]
pub struct PageHead {
    readout: SharedString,
    pub(super) readout_denominator: Option<SharedString>,
    readout_unit: Option<SharedString>,
    pub(super) readout_tone: StatusTone,
    kvs: Vec<PageHeadKv>,
    controls: Vec<AnyElement>,
}

impl PageHead {
    /// 创建页头并设置唯一的 24px 像素主读数。
    pub fn new(readout: impl Into<SharedString>) -> Self {
        Self {
            readout: readout.into(),
            readout_denominator: None,
            readout_unit: None,
            readout_tone: StatusTone::Neutral,
            kvs: Vec::new(),
            controls: Vec::new(),
        }
    }

    /// 为主读数附加分母（11px `ink-3`，例如 `"16"` 或 `"/ 16"`，自动规范为 `"/ 16"` 样式）。
    pub fn readout_denominator(mut self, denominator: impl Into<SharedString>) -> Self {
        self.readout_denominator = Some(denominator.into());
        self
    }

    /// 为主读数附加单位标签（11px `ink-3`）。
    pub fn readout_unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.readout_unit = Some(unit.into());
        self
    }

    /// 设置主读数状态色调（例如 429 限流时传 `StatusTone::Warn`）。
    pub fn readout_tone(mut self, tone: StatusTone) -> Self {
        self.readout_tone = tone;
        self
    }

    /// 添加一组键值对（规范建议最多两组）。
    pub fn kv(mut self, kv: PageHeadKv) -> Self {
        if self.kvs.len() < 2 {
            self.kvs.push(kv);
        }
        self
    }

    /// 向右侧控制区添加一个控件。
    pub fn control(mut self, el: impl IntoElement) -> Self {
        self.controls.push(el.into_any_element());
        self
    }
}

impl RenderOnce for PageHead {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let readout_color = match self.readout_tone {
            StatusTone::Neutral => c.ink,
            StatusTone::Live => c.live_fg,
            StatusTone::Warn => c.warn_fg,
            StatusTone::Err => c.err_fg,
        };
        let formatted_denom = self.readout_denominator.map(|denom| {
            let trimmed = denom.trim();
            if trimmed.starts_with('/') {
                SharedString::from(trimmed.to_owned())
            } else {
                SharedString::from(format!("/ {trimmed}"))
            }
        });

        h_flex()
            .w_full()
            .h(tokens.height.page_head)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.xl)
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.xl)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_baseline()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .min_w(px_to_rems(32.0))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(readout_color)
                                    .zp_text(tokens.typography.readout, &fonts)
                                    .zp_tabular_nums()
                                    .child(self.readout),
                            )
                            .when_some(formatted_denom, |this, denom| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .zp_tabular_nums()
                                        .child(denom),
                                )
                            })
                            .when_some(self.readout_unit, |this, unit| {
                                this.child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(unit),
                                )
                            }),
                    )
                    .children(self.kvs.into_iter().map(|kv| {
                        let val_color = match kv.tone {
                            StatusTone::Neutral => c.ink,
                            StatusTone::Live => c.live_fg,
                            StatusTone::Warn => c.warn_fg,
                            StatusTone::Err => c.err_fg,
                        };
                        v_flex()
                            .flex_shrink_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(kv.key),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(val_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .zp_tabular_nums()
                                    .child(kv.value),
                            )
                    })),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .children(self.controls),
            )
    }
}

impl fmt::Debug for PageHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageHead")
            .field("readout", &self.readout)
            .field("readout_denominator", &self.readout_denominator)
            .field("readout_unit", &self.readout_unit)
            .field("readout_tone", &self.readout_tone)
            .field("kvs", &self.kvs)
            .finish()
    }
}
