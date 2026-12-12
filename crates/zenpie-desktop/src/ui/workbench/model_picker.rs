//! 悬浮 408px 二维主/备模型选择器 Popover 内容渲染。

use std::ops::Range;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled,
    UniformListScrollHandle, WeakEntity, Window, div, point, px, svg, uniform_list,
};

use super::WorkbenchView;
use super::helpers::{maybe_test_target, strip_remote_node_prefix};
use super::snapshot::{ModelPickerData, ModelPickerTarget, PickerEntry};
use crate::icons::{ZENPIE_MARK_ICON, provider_icon_path};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    OverflowTooltipText, POPOVER_SLIDE_OFFSET_PX, SegmentItem, SegmentedUnderline, ZpButton,
    compact_latency_ms, scale_shadows, strip_model_display_noise, use_smooth_hover,
    zp_tooltip_delay, zp_tooltip_mark_left, zp_tooltip_mark_shown,
};
use crate::ui::shell::NavTab;
use crate::ui::state::DesktopStore;

/// 组装悬浮 408px 模型选择器内容所需的参数包（搜索栏 + 42px 供应商轨 + 224px 虚拟化列表 + 底部快捷接入栏）。
pub(super) struct ModelPickerPopoverParams<'a> {
    pub(super) data: Option<&'a ModelPickerData>,
    pub(super) search_input: &'a Entity<InputState>,
    pub(super) scroll_handle: &'a UniformListScrollHandle,
    pub(super) active_provider: Option<&'a str>,
    pub(super) highlighted_ix: usize,
    pub(super) progress: f32,
    pub(super) opacity: f32,
    pub(super) flipped_above: bool,
    pub(super) closing: bool,
    pub(super) store: &'a Entity<DesktopStore>,
    pub(super) weak_view: &'a WeakEntity<WorkbenchView>,
}

pub(super) fn render_model_picker_popover_content(
    params: ModelPickerPopoverParams<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let ModelPickerPopoverParams {
        data,
        search_input,
        scroll_handle,
        active_provider,
        highlighted_ix,
        progress,
        opacity,
        flipped_above,
        closing,
        store,
        weak_view,
    } = params;

    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let opacity = opacity.clamp(0.0, 1.0);
    let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), opacity.powi(3));
    let slide_px = if flipped_above {
        POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    } else {
        -POPOVER_SLIDE_OFFSET_PX * (1.0 - progress)
    };

    let Some(data) = data else {
        return div().into_any_element();
    };

    let target = data.target;
    let is_backup = target == ModelPickerTarget::Backup;
    let panel_id = if closing {
        "wb-model-picker-panel-exiting"
    } else {
        "wb-model-picker-panel"
    };
    let rail_id = if closing {
        "wb-model-picker-rail-exiting"
    } else {
        "wb-model-picker-rail"
    };
    let search_bar_id = if closing {
        "wb-model-picker-search-bar-exiting"
    } else {
        "wb-model-picker-search-bar"
    };
    let opt_prefix = match (is_backup, closing) {
        (true, true) => "wb-backup-option-exiting",
        (true, false) => "wb-backup-option",
        (false, true) => "wb-model-option-exiting",
        (false, false) => "wb-model-option",
    };
    let prov_prefix = if closing {
        "wb-picker-provider-exiting"
    } else {
        "wb-picker-provider"
    };
    let add_key_slot_id = if closing {
        "wb-model-picker-add-key-slot-exiting"
    } else {
        "wb-model-picker-add-key-slot"
    };
    let add_key_btn_id = "wb-model-picker-add-key";

    let weak_for_keys = weak_view.clone();
    let weak_for_dim = weak_view.clone();
    let all_active = active_provider.is_none();
    let weak_for_all = weak_view.clone();
    let rail_tip_delay = zp_tooltip_delay(cx);

    let dim_items = vec![
        SegmentItem::new("primary", "主模型"),
        SegmentItem::new("backup", "备用模型"),
    ];
    let active_dim_id = if is_backup { "backup" } else { "primary" };
    let active_dim_summary = if is_backup {
        data.active_backup_display.clone()
    } else {
        data.active_primary_display.clone()
    };

    // 左侧 42px 供应商 / 远程节点图标快筛轨（固定短列表，启用 120ms ease-out 平滑悬停）
    let all_item_id = SharedString::from(format!("{prov_prefix}:all"));
    let all_hover = use_smooth_hover(all_item_id.clone(), !all_active && !closing, window, cx);
    let all_fg = if all_active {
        c.ink
    } else {
        all_hover.lerp_color(c.ink_3, c.ink_2)
    };
    let provider_rail = maybe_test_target(
        v_flex()
            .id(rail_id)
            .w(px_to_rems(42.0))
            .h_full()
            .flex_shrink_0()
            .bg(c.bench)
            .border_r_1()
            .border_color(c.line)
            .py(tokens.spacing.xs)
            .items_center()
            .gap(tokens.spacing.xs)
            .overflow_y_scroll()
            .child(maybe_test_target(
                div()
                    .id(all_item_id)
                    .size(tokens.height.control)
                    .flex_shrink_0()
                    .rounded(tokens.radius.sm)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(all_fg)
                    .when(all_active, |this| {
                        this.bg(c.slab).border_1().border_color(c.line_strong)
                    })
                    .when(!all_active, |this| this.bg(all_hover.overlay_bg(c.hover)))
                    .when(!closing, |this| {
                        let all_hover_cb = all_hover.on_hover();
                        this.on_hover(move |hovered, window, cx| {
                            all_hover_cb(hovered, window, cx);
                            if !*hovered {
                                zp_tooltip_mark_left(cx);
                            }
                        })
                        .tooltip_show_delay(rail_tip_delay)
                        .tooltip(|window, cx| {
                            zp_tooltip_mark_shown(cx);
                            Tooltip::new("全部供应商与远程节点").build(window, cx)
                        })
                        .on_click(move |_, _, cx| {
                            let _ = weak_for_all.update(cx, |view, cx| {
                                view.model_picker_provider = None;
                                view.model_picker_highlighted_ix = 0;
                                view.model_picker_scroll_handle
                                    .0
                                    .borrow()
                                    .base_handle
                                    .set_offset(point(px(0.0), px(0.0)));
                                cx.notify();
                            });
                        })
                    })
                    .child(
                        svg()
                            .path(ZENPIE_MARK_ICON)
                            .size(px_to_rems(14.0))
                            .text_color(all_fg)
                            .flex_shrink_0(),
                    ),
                !closing,
            ))
            .children(data.providers.iter().map(|provider| {
                let is_on = active_provider == Some(provider.id.as_str());
                let pid = provider.id.clone();
                let tip = if provider.is_remote {
                    SharedString::from(format!("远程节点 {}", provider.label))
                } else {
                    SharedString::from(provider.label.clone())
                };
                let weak_for_prov = weak_view.clone();
                let item_id = SharedString::from(format!("{prov_prefix}:{}", provider.id));
                let item_hover = use_smooth_hover(item_id.clone(), !is_on && !closing, window, cx);
                let item_fg = if is_on {
                    c.ink
                } else {
                    item_hover.lerp_color(c.ink_3, c.ink_2)
                };

                maybe_test_target(
                    div()
                        .id(item_id)
                        .size(tokens.height.control)
                        .flex_shrink_0()
                        .rounded(tokens.radius.sm)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(item_fg)
                        .when(is_on, |this| {
                            this.bg(c.slab).border_1().border_color(c.line_strong)
                        })
                        .when(!is_on, |this| this.bg(item_hover.overlay_bg(c.hover)))
                        .when(!closing, |this| {
                            let item_hover_cb = item_hover.on_hover();
                            this.on_hover(move |hovered, window, cx| {
                                item_hover_cb(hovered, window, cx);
                                if !*hovered {
                                    zp_tooltip_mark_left(cx);
                                }
                            })
                            .tooltip_show_delay(rail_tip_delay)
                            .tooltip(move |window, cx| {
                                zp_tooltip_mark_shown(cx);
                                Tooltip::new(tip.clone()).build(window, cx)
                            })
                            .on_click(move |_, _, cx| {
                                let target_pid = pid.clone();
                                let _ = weak_for_prov.update(cx, |view, cx| {
                                    view.model_picker_provider = Some(target_pid);
                                    view.model_picker_highlighted_ix = 0;
                                    view.model_picker_scroll_handle
                                        .0
                                        .borrow()
                                        .base_handle
                                        .set_offset(point(px(0.0), px(0.0)));
                                    cx.notify();
                                });
                            })
                        })
                        .child(if provider.is_remote {
                            Icon::new(IconName::HardDrive)
                                .size(px_to_rems(14.0))
                                .text_color(item_fg)
                                .into_any_element()
                        } else {
                            svg()
                                .path(provider_icon_path(&provider.id))
                                .size(px_to_rems(14.0))
                                .text_color(item_fg)
                                .flex_shrink_0()
                                .into_any_element()
                        }),
                    !closing,
                )
            })),
        !closing,
    );

    // 右侧 224px 虚拟化模型列表（uniform_list 按需渲染 36px 固定槽，杜绝 220-1000+ 行全量构建）
    let entry_count = data.entries.len();
    let clamped_hi = if entry_count == 0 {
        0
    } else {
        highlighted_ix.min(entry_count - 1)
    };
    let options_list_id = if closing {
        "wb-model-picker-options-exiting"
    } else {
        "wb-model-picker-options"
    };

    let options_list = if entry_count == 0 {
        v_flex()
            .id(options_list_id)
            .size_full()
            .p(tokens.spacing.xs)
            .items_center()
            .justify_center()
            .child(
                div()
                    .py(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("没有匹配的模型"),
            )
            .into_any_element()
    } else {
        let entries_rc = data.entries.clone();
        let current_override = data.current_override.clone();
        let provider_filtered = data.provider_filter_active;
        let plugin_id_shared = data.plugin_id.clone();
        let weak_for_rows = weak_view.clone();

        uniform_list(
            options_list_id,
            entry_count,
            move |range: Range<usize>, _window, cx| {
                let tokens = zp_tokens(cx);
                let c = tokens.colors;
                let fonts = zp_fonts(cx);

                range
                    .filter_map(|ix| {
                        let entry = entries_rc.get(ix)?;
                        let is_highlighted = ix == clamped_hi;
                        let weak_for_opt = weak_for_rows.clone();
                        let plugin_id = plugin_id_shared.clone();

                        let inner = match entry {
                            PickerEntry::InheritDefault { label } => {
                                let is_selected = current_override.is_none();
                                let row_bg = if is_selected {
                                    c.pressed
                                } else if is_highlighted {
                                    c.hover
                                } else {
                                    c.slab.opacity(0.0)
                                };
                                let fg = if is_selected || is_highlighted {
                                    c.ink
                                } else {
                                    c.ink_2
                                };

                                maybe_test_target(
                                    h_flex()
                                        .id(SharedString::from(format!("{opt_prefix}:inherit")))
                                        .w_full()
                                        .h(tokens.height.command_item)
                                        .flex_shrink_0()
                                        .px(px_to_rems(10.0))
                                        .rounded(tokens.radius.sm)
                                        .bg(row_bg)
                                        .items_center()
                                        .justify_between()
                                        .gap(tokens.spacing.sm)
                                        .when(!closing, |this| {
                                            this.hover(move |s| s.bg(c.hover).text_color(c.ink))
                                                .on_click(move |_, window, cx| {
                                                    let _ = weak_for_opt.update(cx, |view, cx| {
                                                        view.apply_selected_model(
                                                            &plugin_id, None, window, cx,
                                                        );
                                                    });
                                                })
                                        })
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "{opt_prefix}-label:inherit"
                                                )),
                                                label.clone(),
                                            )
                                            .role(tokens.typography.control)
                                            .color(fg)
                                            .tooltip_enabled(!closing)
                                            .flex_1(),
                                        )
                                        .child(
                                            h_flex()
                                                .w(px_to_rems(14.0))
                                                .flex_shrink_0()
                                                .justify_end()
                                                .when(is_selected, |this| {
                                                    this.child(
                                                        Icon::new(IconName::Check)
                                                            .size(px_to_rems(13.0))
                                                            .text_color(c.ink),
                                                    )
                                                }),
                                        ),
                                    !closing,
                                )
                            }
                            PickerEntry::AutoBackup { label } => {
                                let is_selected = current_override.is_none();
                                let row_bg = if is_selected {
                                    c.pressed
                                } else if is_highlighted {
                                    c.hover
                                } else {
                                    c.slab.opacity(0.0)
                                };
                                let fg = if is_selected || is_highlighted {
                                    c.ink
                                } else {
                                    c.ink_2
                                };

                                maybe_test_target(
                                    h_flex()
                                        .id(SharedString::from(format!("{opt_prefix}:auto")))
                                        .w_full()
                                        .h(tokens.height.command_item)
                                        .flex_shrink_0()
                                        .px(px_to_rems(10.0))
                                        .rounded(tokens.radius.sm)
                                        .bg(row_bg)
                                        .items_center()
                                        .justify_between()
                                        .gap(tokens.spacing.sm)
                                        .when(!closing, |this| {
                                            this.hover(move |s| s.bg(c.hover).text_color(c.ink))
                                                .on_click(move |_, window, cx| {
                                                    let _ = weak_for_opt.update(cx, |view, cx| {
                                                        view.apply_selected_backup_model(
                                                            &plugin_id, None, window, cx,
                                                        );
                                                    });
                                                })
                                        })
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "{opt_prefix}-label:auto"
                                                )),
                                                label.clone(),
                                            )
                                            .role(tokens.typography.control)
                                            .color(fg)
                                            .tooltip_enabled(!closing)
                                            .flex_1(),
                                        )
                                        .child(
                                            h_flex()
                                                .w(px_to_rems(14.0))
                                                .flex_shrink_0()
                                                .justify_end()
                                                .when(is_selected, |this| {
                                                    this.child(
                                                        Icon::new(IconName::Check)
                                                            .size(px_to_rems(13.0))
                                                            .text_color(c.ink),
                                                    )
                                                }),
                                        ),
                                    !closing,
                                )
                            }
                            PickerEntry::Model(opt) => {
                                let is_selected =
                                    current_override.as_deref() == Some(opt.slug.as_str());
                                let target_slug = opt.slug.clone();
                                let display_slug = if opt.remote_node.is_some() {
                                    strip_remote_node_prefix(&opt.slug, opt.remote_node.as_deref())
                                } else {
                                    strip_model_display_noise(
                                        &opt.slug,
                                        provider_filtered.then_some(opt.provider_id.as_str()),
                                    )
                                };
                                let row_bg = if is_selected {
                                    c.pressed
                                } else if is_highlighted {
                                    c.hover
                                } else {
                                    c.slab.opacity(0.0)
                                };
                                let fg = if is_selected || is_highlighted {
                                    c.ink
                                } else {
                                    c.ink_2
                                };
                                let icon_fg = if is_selected || is_highlighted {
                                    c.ink
                                } else {
                                    c.ink_3
                                };
                                let latency_text = opt.latency_ms.map(compact_latency_ms);
                                let remote_node = opt.remote_node.clone();

                                maybe_test_target(
                                    h_flex()
                                        .id(SharedString::from(format!(
                                            "{opt_prefix}:{}",
                                            opt.slug
                                        )))
                                        .w_full()
                                        .h(tokens.height.command_item)
                                        .flex_shrink_0()
                                        .px(px_to_rems(10.0))
                                        .rounded(tokens.radius.sm)
                                        .bg(row_bg)
                                        .items_center()
                                        .justify_between()
                                        .gap(tokens.spacing.sm)
                                        .when(!closing, |this| {
                                            this.hover(move |s| s.bg(c.hover).text_color(c.ink))
                                                .on_click(move |_, window, cx| {
                                                    let slug = target_slug.clone();
                                                    let _ = weak_for_opt.update(cx, |view, cx| {
                                                        if is_backup {
                                                            view.apply_selected_backup_model(
                                                                &plugin_id,
                                                                Some(slug),
                                                                window,
                                                                cx,
                                                            );
                                                        } else {
                                                            view.apply_selected_model(
                                                                &plugin_id,
                                                                Some(slug),
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    });
                                                })
                                        })
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .items_center()
                                                .gap(tokens.spacing.xs)
                                                .child(if remote_node.is_some() {
                                                    Icon::new(IconName::HardDrive)
                                                        .size(px_to_rems(14.0))
                                                        .text_color(icon_fg)
                                                        .into_any_element()
                                                } else {
                                                    svg()
                                                        .path(provider_icon_path(&opt.provider_id))
                                                        .size(px_to_rems(14.0))
                                                        .text_color(icon_fg)
                                                        .flex_shrink_0()
                                                        .into_any_element()
                                                })
                                                .when_some(remote_node, |row, peer_id| {
                                                    row.child(
                                                        div()
                                                            .min_w_0()
                                                            .max_w(px_to_rems(84.0))
                                                            .flex_shrink_0()
                                                            .child(
                                                                OverflowTooltipText::new(
                                                                    SharedString::from(format!(
                                                                        "{opt_prefix}-peer:{}",
                                                                        opt.slug
                                                                    )),
                                                                    peer_id,
                                                                )
                                                                .role(tokens.typography.mono)
                                                                .color(c.ink_3)
                                                                .tooltip_enabled(!closing),
                                                            ),
                                                    )
                                                })
                                                .child(
                                                    OverflowTooltipText::new(
                                                        SharedString::from(format!(
                                                            "{opt_prefix}-label:{}",
                                                            opt.slug
                                                        )),
                                                        display_slug,
                                                    )
                                                    .full_text(opt.slug.clone())
                                                    .role(tokens.typography.mono)
                                                    .color(fg)
                                                    .tooltip_enabled(!closing)
                                                    .flex_1(),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .flex_shrink_0()
                                                .items_center()
                                                .gap(tokens.spacing.sm)
                                                .when_some(latency_text, |this, lat| {
                                                    this.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .whitespace_nowrap()
                                                            .text_color(c.ink_3)
                                                            .zp_text(tokens.typography.mono, &fonts)
                                                            .zp_tabular_nums()
                                                            .child(lat),
                                                    )
                                                })
                                                .child(
                                                    h_flex()
                                                        .w(px_to_rems(14.0))
                                                        .flex_shrink_0()
                                                        .justify_end()
                                                        .when(is_selected, |this| {
                                                            this.child(
                                                                Icon::new(IconName::Check)
                                                                    .size(px_to_rems(13.0))
                                                                    .text_color(c.ink),
                                                            )
                                                        }),
                                                ),
                                        ),
                                    !closing,
                                )
                            }
                        };

                        Some(
                            div()
                                .w_full()
                                .h(px_to_rems(36.0))
                                .px(tokens.spacing.xs)
                                .py(px(1.0))
                                .child(inner),
                        )
                    })
                    .collect()
            },
        )
        .size_full()
        .py(tokens.spacing.xs)
        .track_scroll(scroll_handle)
        .into_any_element()
    };

    let store_for_add_key = store.clone();
    let weak_for_add_key = weak_view.clone();
    let agent_id_for_add_key = data.agent_id.clone();

    maybe_test_target(
        v_flex()
            .id(panel_id)
            .relative()
            .top(px(slide_px))
            .opacity(opacity)
            .w(px_to_rems(408.0))
            .bg(c.slab)
            .rounded(tokens.radius.lg)
            .overflow_hidden()
            .shadow(shadows)
            .when(!closing, |this| {
                this.capture_key_down(move |ev: &KeyDownEvent, window, cx| {
                    let mods = ev.keystroke.modifiers;
                    if mods.platform || mods.control || mods.alt {
                        return;
                    }
                    match ev.keystroke.key.as_str() {
                        "up" => {
                            cx.stop_propagation();
                            let _ = weak_for_keys.update(cx, |view, cx| {
                                view.move_model_picker_selection(-1, cx);
                            });
                        }
                        "down" => {
                            cx.stop_propagation();
                            let _ = weak_for_keys.update(cx, |view, cx| {
                                view.move_model_picker_selection(1, cx);
                            });
                        }
                        "enter" => {
                            cx.stop_propagation();
                            let _ = weak_for_keys.update(cx, |view, cx| {
                                view.confirm_model_picker_selection(window, cx);
                            });
                        }
                        "escape" => {
                            cx.stop_propagation();
                            let _ = weak_for_keys.update(cx, |view, cx| {
                                view.close_model_picker(window, cx);
                            });
                        }
                        _ => {}
                    }
                })
            })
            // 顶部 36px 横向维度切换条（主模型 | 备用模型，与左侧竖向供应商轨组成正交二维选择器）
            .child(maybe_test_target(
                h_flex()
                    .id(if closing {
                        "wb-model-picker-dim-bar-exiting"
                    } else {
                        "wb-model-picker-dim-bar"
                    })
                    .w_full()
                    .h(px_to_rems(36.0))
                    .flex_shrink_0()
                    .px(tokens.spacing.md)
                    .bg(c.bench)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        SegmentedUnderline::new(
                            if closing {
                                "wb-model-picker-dim-exiting"
                            } else {
                                "wb-model-picker-dim"
                            },
                            dim_items,
                            active_dim_id,
                        )
                        .when(!closing, |seg| {
                            seg.on_select(move |seg_id: &SharedString, _, cx| {
                                let next_target = if seg_id.as_ref() == "backup" {
                                    ModelPickerTarget::Backup
                                } else {
                                    ModelPickerTarget::Primary
                                };
                                let _ = weak_for_dim.update(cx, |view, cx| {
                                    view.set_model_picker_target(next_target, cx);
                                });
                            })
                        }),
                    )
                    .child(
                        OverflowTooltipText::new(
                            if closing {
                                "wb-model-picker-dim-summary-exiting"
                            } else {
                                "wb-model-picker-dim-summary"
                            },
                            active_dim_summary,
                        )
                        .role(tokens.typography.mono)
                        .color(c.ink_3)
                        .tooltip_enabled(!closing)
                        .max_w(px_to_rems(168.0)),
                    ),
                !closing,
            ))
            // 顶部 36px 自动聚焦搜索输入框
            .child(maybe_test_target(
                h_flex()
                    .id(search_bar_id)
                    .w_full()
                    .h(tokens.height.command_item)
                    .flex_shrink_0()
                    .px(tokens.spacing.md)
                    .gap(tokens.spacing.sm)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .child(
                        Icon::new(IconName::Search)
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(if closing { c.ink_3 } else { c.ink })
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(if closing {
                                let text = search_input.read(cx).value();
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(if text.is_empty() {
                                        SharedString::from("搜索模型、供应商或远程节点")
                                    } else {
                                        text
                                    })
                                    .into_any_element()
                            } else {
                                Input::new(search_input)
                                    .xsmall()
                                    .appearance(false)
                                    .cleanable(true)
                                    .into_any_element()
                            }),
                    ),
                !closing,
            ))
            // 主体左右分栏：左 42px 供应商快筛轨 + 右 224px 虚拟化模型列表
            .child(
                h_flex()
                    .w_full()
                    .h(px_to_rems(224.0))
                    .items_stretch()
                    .child(provider_rail)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .child(options_list)
                            .child(Scrollbar::vertical(scroll_handle).viewport_from_layout()),
                    ),
            )
            // 底部安静「+ 接入新密钥」原位补货入口（双入口闭环 A：携带当前 Agent 跳至模型页并聚焦输入条）
            .child(
                h_flex()
                    .w_full()
                    .h(px_to_rems(36.0))
                    .flex_shrink_0()
                    .px(tokens.spacing.sm)
                    .bg(c.bench)
                    .border_t_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .child(maybe_test_target(
                        div().id(add_key_slot_id).flex_shrink_0().child(
                            ZpButton::new(add_key_btn_id)
                                .ghost()
                                .small()
                                .radius(tokens.radius.sm)
                                .icon(IconName::Plus)
                                .label("接入新密钥")
                                .disabled(closing)
                                .on_click(move |_, _, cx| {
                                    let _ = weak_for_add_key.update(cx, |view, cx| {
                                        view.model_picker_open = false;
                                        cx.notify();
                                    });
                                    store_for_add_key.update(cx, |s, cx| {
                                        s.jump_to_intake_for_agent(
                                            &agent_id_for_add_key,
                                            NavTab::Models,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                        !closing,
                    )),
            ),
        !closing,
    )
}
