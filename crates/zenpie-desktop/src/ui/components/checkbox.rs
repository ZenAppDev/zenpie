//! 方形勾选框（`ZpCheckbox`）与工作台工具勾选框网格单元（`CheckboxGridCell`）。

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

#[cfg(test)]
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::{
    Checkbox as BaseCheckbox, CheckboxIndicator as BaseCheckboxIndicator, Transition, transition,
};
use gpui_kit::component::{Icon, IconName, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, KeyDownEvent,
    KeyboardClickEvent, MouseButton, ParentElement as _, RenderOnce, Role, SharedString,
    StatefulInteractiveElement as _, Styled, Toggled, Window, div, px, svg,
};

use super::motion::{ClickHandler, inset_focus_shadow, tactile_pop_easing};
use super::overflow_fade::OverflowTooltipText;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;

// ============================================================================
// 8. ZpCheckbox & CheckboxGridCell
// ============================================================================

/// 共享方形勾选框（`DESIGN.md` Checkbox 规范：12×12px、4px 圆角、按下居中收缩至 ~0.84 比例、140ms 对勾过渡）。
///
/// 可独立用于模型可见性勾选（复基 `gpui_kit::base::Checkbox`，带 `Role::CheckBox`、键盘 `tab_stop`、
/// 内描边聚焦环与 Space/Enter 切换），也可由 `CheckboxGridCell` 以 `focusable(false)` 复用。
#[derive(IntoElement)]
pub struct ZpCheckbox {
    id: ElementId,
    pub(super) checked: bool,
    disabled: bool,
    pub(super) focusable: bool,
    accessibility_label: Option<SharedString>,
    pressed_override: Option<bool>,
    on_toggle: Option<ClickHandler>,
}

impl ZpCheckbox {
    /// 创建方形勾选框。
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            focusable: true,
            accessibility_label: None,
            pressed_override: None,
            on_toggle: None,
        }
    }

    /// 设置禁用态。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 控制是否独立参与键盘 Tab 焦点（嵌入在可聚焦整行控件中时可设为 `false` 避免重复焦点）。
    pub fn focusable(mut self, focusable: bool) -> Self {
        self.focusable = focusable;
        self
    }

    /// 设置无障碍朗读名称。
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    /// 由外层容器驱动按下态（如整格点击 `CheckboxGridCell` 时联动内部 12px → 10px 收缩动效）。
    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed_override = Some(pressed);
        self
    }

    /// 注册切换回调（禁用态下不触发）。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ZpCheckbox {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let disabled = self.disabled;
        let pressed_state = window.use_keyed_state((self.id.clone(), "pressed"), cx, |_, _| false);
        let is_pressed = !disabled
            && self
                .pressed_override
                .unwrap_or_else(|| *pressed_state.read(cx));

        // 120ms ease-out 居中收缩 12px -> ~10px（0.84 比例），固定 12×12 槽位零布局抖动
        let press_t = transition(
            (self.id.clone(), "press"),
            if is_pressed { 1.0_f32 } else { 0.0_f32 },
            Transition::new(tokens.motion.press).easing(tokens.motion.gpui_ease_out()),
            window,
            cx,
        );
        // 140ms 对勾进出过渡：勾选时保留微小控件专属触感微弹，取消勾选以 ease-out 干脆收起；reduced_motion 下自动直切
        let check_easing = if !disabled && self.checked {
            tactile_pop_easing()
        } else {
            tokens.motion.gpui_ease_out()
        };
        let check_t = transition(
            (self.id.clone(), "check-mark"),
            if !disabled && self.checked {
                1.0_f32
            } else {
                0.0_f32
            },
            Transition::new(Duration::from_millis(140)).easing(check_easing),
            window,
            cx,
        );
        let check_opacity = check_t.clamp(0.0, 1.0);

        let base_px = tokens.layout.checkbox_size.to_pixels(window.rem_size());
        let scale = 1.0 - (1.0 - tokens.motion.checkbox_press_scale) * press_t;
        let box_size = base_px * scale;
        let check_size = px(9.0 * scale * (0.65 + 0.35 * check_t.max(0.0)));
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let inner_box = BaseCheckboxIndicator::new()
            .checked(self.checked)
            .disabled(disabled)
            .relative()
            .size(box_size)
            .flex_shrink_0()
            .rounded(tokens.radius.sm)
            .flex()
            .items_center()
            .justify_center()
            .map(|this| {
                if disabled {
                    this.border_1().border_color(c.line)
                } else {
                    this.border_1()
                        .border_color(if check_opacity > 0.5 {
                            c.ink
                        } else {
                            c.line_strong
                        })
                        .when(check_opacity > 0.01, |this| {
                            this.bg(c.ink.opacity(check_opacity)).child(
                                Icon::new(IconName::Check)
                                    .size(check_size)
                                    .text_color(c.ink_inv)
                                    .opacity(check_opacity),
                            )
                        })
                }
            });

        if self.focusable {
            BaseCheckbox::new(self.id)
                .checked(self.checked)
                .disabled(disabled)
                .when_some(self.accessibility_label, |this, label| {
                    this.accessibility_label(label)
                })
                .size(tokens.layout.checkbox_size)
                .flex_shrink_0()
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .when(!disabled, |this| {
                    this.focus_visible(move |s| {
                        s.shadow(inset_focus_shadow(c.ink, focus_stroke_width))
                    })
                })
                .when(!disabled && self.pressed_override.is_none(), |this| {
                    this.on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        press_down.update(cx, |v, cx| {
                            if !*v {
                                *v = true;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        press_up.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        press_up_out.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                })
                .when_some(self.on_toggle, |this, cb| {
                    this.on_change(move |_next, ev, window, cx| cb(ev, window, cx))
                })
                .child(inner_box)
                .into_any_element()
        } else {
            div()
                .id(self.id)
                .size(tokens.layout.checkbox_size)
                .flex_shrink_0()
                .rounded(tokens.radius.sm)
                .flex()
                .items_center()
                .justify_center()
                .when(!disabled && self.pressed_override.is_none(), |this| {
                    this.on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        press_down.update(cx, |v, cx| {
                            if !*v {
                                *v = true;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        press_up.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        press_up_out.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                })
                .when_some(if disabled { None } else { self.on_toggle }, |this, cb| {
                    this.on_click(move |ev, window, cx| cb(ev, window, cx))
                })
                .child(inner_box)
                .into_any_element()
        }
    }
}

impl fmt::Debug for ZpCheckbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZpCheckbox")
            .field("id", &self.id)
            .field("checked", &self.checked)
            .field("disabled", &self.disabled)
            .field("focusable", &self.focusable)
            .finish()
    }
}

/// 工作台工具勾选框网格单元（`DESIGN.md` Checkbox Grid 节：高 48px，复用 `ZpCheckbox` 12px 4px 圆角勾选框）。
#[derive(IntoElement)]
pub struct CheckboxGridCell {
    id: ElementId,
    label: SharedString,
    checked: bool,
    pending_sync: bool,
    unsupported_reason: Option<SharedString>,
    icon: Option<IconName>,
    icon_path: Option<SharedString>,
    trailing_meta: Option<SharedString>,
    load_mode: Option<SharedString>,
    on_toggle: Option<ClickHandler>,
}

impl CheckboxGridCell {
    /// 创建勾选框网格单元。
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, checked: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            pending_sync: false,
            unsupported_reason: None,
            icon: None,
            icon_path: None,
            trailing_meta: None,
            load_mode: None,
            on_toggle: None,
        }
    }

    /// 标记为待写入（右上角出现绝对定位 `4×4px` `warn` 方点，零布局偏移）。
    pub fn pending_sync(mut self, pending: bool) -> Self {
        self.pending_sync = pending;
        self
    }

    /// 标记不支持原因（绝不静默禁用；以 AA 对比度 `ink-3` 呈现）。
    pub fn unsupported_reason(mut self, reason: impl Into<SharedString>) -> Self {
        self.unsupported_reason = Some(reason.into());
        self
    }

    /// 设置内置工具图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 设置无框单色 SVG 工具图标路径（优先于 `icon`）。
    pub fn icon_path(mut self, path: impl Into<SharedString>) -> Self {
        self.icon_path = Some(path.into());
        self
    }

    /// 设置行尾安静元信息（如基线延迟 `"14ms"` 或 `"100.0s"`，最小 `46px` 右对齐槽位）。
    pub fn trailing_meta(mut self, meta: impl Into<SharedString>) -> Self {
        self.trailing_meta = Some(meta.into());
        self
    }

    /// 设置悬停显现的加载方式提示（如 `"常驻"` / `"按需"`），在固定占位槽内通过透明度显隐，不挤动布局。
    pub fn load_mode(mut self, mode: impl Into<SharedString>) -> Self {
        self.load_mode = Some(mode.into());
        self
    }

    /// 注册切换回调（支持鼠标点击及键盘聚焦后 Space/Enter 触发）。
    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for CheckboxGridCell {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let unsupported = self.unsupported_reason.is_some();
        let bg = if self.checked && !unsupported {
            c.slab
        } else {
            c.bench
        };
        let hover_bg = c.hover_on(bg);
        let pressed_bg = c.pressed_on(bg);
        // AA 对比度：停用/不支持文案提升至 ink-3，不再使用不可读的 ink-4
        let label_color = if unsupported {
            c.ink_3
        } else if self.checked {
            c.ink
        } else {
            c.ink_3
        };
        let icon_color = if unsupported {
            c.ink_3.opacity(0.6)
        } else {
            label_color
        };

        let cell_id = self.id.clone();
        let focus_handle = (!unsupported).then(|| {
            window
                .use_keyed_state((cell_id.clone(), "focus"), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone()
        });
        let pressed_state = window.use_keyed_state((cell_id.clone(), "pressed"), cx, |_, _| false);
        let is_pressed = !unsupported && *pressed_state.read(cx);
        let focus_stroke_width = tokens.layout.focus_stroke_width;

        let press_down = pressed_state.clone();
        let press_up = pressed_state.clone();
        let press_up_out = pressed_state;

        let checkbox = ZpCheckbox::new((cell_id.clone(), "cb"), self.checked)
            .disabled(unsupported)
            .focusable(false)
            .pressed(is_pressed);

        let icon_el: Option<AnyElement> = if let Some(path) = self.icon_path {
            Some(
                svg()
                    .path(path)
                    .size(px_to_rems(14.0))
                    .text_color(icon_color)
                    .flex_shrink_0()
                    .into_any_element(),
            )
        } else {
            self.icon.map(|icon| {
                Icon::new(icon)
                    .size(px_to_rems(14.0))
                    .text_color(icon_color)
                    .into_any_element()
            })
        };

        let mut label_el = OverflowTooltipText::new((cell_id.clone(), "label"), self.label.clone())
            .role(tokens.typography.name)
            .color(label_color)
            .flex_1();
        if !unsupported && !self.checked {
            label_el = label_el.group_hover_color("grid-cell", c.ink_2);
        }

        h_flex()
            .id(self.id)
            .role(Role::CheckBox)
            .aria_toggled(if self.checked && !unsupported {
                Toggled::True
            } else {
                Toggled::False
            })
            .aria_label(self.label)
            .group("grid-cell")
            .relative()
            .w_full()
            .h(tokens.height.grid_cell)
            .px(tokens.spacing.xl)
            .bg(bg)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .when_some(focus_handle, |this, fh| {
                this.track_focus(&fh)
                    .focus_visible(move |s| s.shadow(inset_focus_shadow(c.ink, focus_stroke_width)))
            })
            .when(!unsupported, |this| {
                this.hover(move |s| s.bg(hover_bg))
                    .active(move |s| s.bg(pressed_bg))
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        press_down.update(cx, |v, cx| {
                            if !*v {
                                *v = true;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                        press_up.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
                        press_up_out.update(cx, |v, cx| {
                            if *v {
                                *v = false;
                                cx.notify();
                            }
                        });
                    })
                    .when_some(self.on_toggle, |this, cb| {
                        let cb_key = cb.clone();
                        this.on_click(move |ev, window, cx| {
                            if !matches!(ev, ClickEvent::Keyboard(_)) {
                                cb(ev, window, cx);
                            }
                        })
                        .on_key_down(
                            move |ev: &KeyDownEvent, window, cx| {
                                if !ev.is_held
                                    && !ev.keystroke.modifiers.modified()
                                    && matches!(ev.keystroke.key.as_str(), "enter" | "space" | " ")
                                {
                                    let click = ClickEvent::Keyboard(KeyboardClickEvent::default());
                                    cb_key(&click, window, cx);
                                    cx.stop_propagation();
                                }
                            },
                        )
                    })
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(checkbox)
                    .when_some(icon_el, |this, el| this.child(el))
                    .child(label_el),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .when(!unsupported, |this| {
                        this.when_some(self.load_mode, |this, mode| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .opacity(0.0)
                                    .group_hover("grid-cell", |s| s.opacity(1.0))
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(mode),
                            )
                        })
                        .when_some(self.trailing_meta, |this, meta| {
                            let trailing = div()
                                .min_w(px_to_rems(46.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(meta);
                            #[cfg(test)]
                            let trailing = trailing
                                .id((cell_id.clone(), "trailing-meta"))
                                .test_support();
                            this.child(trailing)
                        })
                    })
                    .when_some(self.unsupported_reason, |this, reason| {
                        this.child(
                            OverflowTooltipText::new((cell_id, "unsupported"), reason)
                                .role(tokens.typography.label)
                                .color(c.ink_3)
                                .max_w(px_to_rems(160.0)),
                        )
                    }),
            )
            // 待写入以右上角绝对定位 4×4px warn 方点表达（对齐 AgentStrip 视觉语言，零布局偏移）
            .when(!unsupported && self.pending_sync, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(tokens.spacing.sm)
                        .right(tokens.spacing.sm)
                        .size(px(4.0))
                        .bg(c.warn),
                )
            })
    }
}

impl fmt::Debug for CheckboxGridCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckboxGridCell")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("checked", &self.checked)
            .field("pending_sync", &self.pending_sync)
            .finish()
    }
}
