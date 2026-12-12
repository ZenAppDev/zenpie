//! 工作台虚拟化工具单元（双列网格格 / 单列详情列表行 / 紧凑平铺格）的数据准备与无状态构建。

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Entity, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, WeakEntity, div,
    px, svg,
};

use super::WorkbenchView;
use super::helpers::{is_search_row, tool_load_mode_label, tool_trailing_meta};
use crate::demo::AssignmentSyncState;
use crate::icons::tool_icon_path;
use crate::matrix::{Capability, MatrixRow, split_tool_id};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentChipState, CheckboxGridCell, ZpCheckbox, smart_truncate_path, zp_tooltip_delay,
    zp_tooltip_mark_left, zp_tooltip_mark_shown,
};
use crate::ui::state::{DesktopModel, DesktopStore};
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

pub(super) struct ToolCellViewData {
    slot_id: SharedString,
    cell_id: SharedString,
    inspect_id: SharedString,
    agent_id: String,
    capability: Option<Capability>,
    tool_id: String,
    label: String,
    detail_summary: String,
    checked: bool,
    pending_sync: bool,
    icon_path: &'static str,
    load_mode: &'static str,
    trailing_meta: Option<String>,
    unsupported_reason: Option<String>,
}

pub(super) fn build_tool_cell_data(
    model: &DesktopModel,
    agent_id: &str,
    row: &MatrixRow,
) -> ToolCellViewData {
    let (sync_state, mut unsupported_reason) = model.assignment_state(agent_id, row);
    let checked = matches!(
        sync_state,
        AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
    );
    let pending_sync = matches!(
        sync_state,
        AssignmentSyncState::PendingWrite | AssignmentSyncState::PendingRemove
    );
    let raw_label = if row.assignment.label.trim().is_empty() {
        row.assignment.id.as_str()
    } else {
        row.assignment.label.trim()
    };
    let (clean_label, plugin_disabled) =
        crate::matrix::strip_disabled_plugin_suffix(&row.assignment.id, raw_label);
    let label = clean_label.trim().to_string();
    if plugin_disabled && unsupported_reason.is_none() {
        unsupported_reason = Some("所属插件未启用，请前往插件页启用".to_string());
    }
    let slot_id = SharedString::from(format!(
        "wb-tool-cell:{}:{}:{}",
        agent_id,
        row.capability.slot(),
        row.assignment.id
    ));
    let cell_id = SharedString::from(format!(
        "wb-tool:{}:{}:{}",
        agent_id,
        row.capability.slot(),
        row.assignment.id
    ));
    let inspect_id = SharedString::from(format!("wb-tool-inspect:{}", row.assignment.id));
    let is_skill = row.capability == Capability::Skills;
    let is_search = is_search_row(row);
    let icon_path = tool_icon_path(&row.assignment.id, is_skill, is_search);
    let detail_summary = if row.capability == Capability::Mcp {
        if let Some((plugin_id, tool_name)) = split_tool_id(&row.assignment.id) {
            if plugin_disabled {
                format!("插件 {plugin_id} 未启用")
            } else {
                format!("插件 {plugin_id}（{tool_name}）")
            }
        } else {
            model
                .mcp_servers()
                .iter()
                .find(|srv| srv.id == row.assignment.id)
                .map(|srv| {
                    if !srv.url.trim().is_empty() {
                        srv.url.clone()
                    } else {
                        row.assignment.id.clone()
                    }
                })
                .unwrap_or_else(|| row.assignment.id.clone())
        }
    } else {
        model
            .skills()
            .iter()
            .find(|sk| sk.id == row.assignment.id)
            .and_then(|sk| {
                (!sk.summary.trim().is_empty())
                    .then(|| sk.summary.clone())
                    .or_else(|| (!sk.source_path.trim().is_empty()).then(|| sk.source_path.clone()))
            })
            .unwrap_or_else(|| row.assignment.id.clone())
    };

    ToolCellViewData {
        slot_id,
        cell_id,
        inspect_id,
        agent_id: agent_id.to_string(),
        capability: Some(row.capability),
        tool_id: row.assignment.id.clone(),
        label,
        detail_summary,
        checked,
        pending_sync,
        icon_path,
        load_mode: tool_load_mode_label(row.assignment.load_mode),
        trailing_meta: tool_trailing_meta(model, row),
        unsupported_reason,
    }
}

pub(super) fn build_global_rules_cell_data(
    model: &DesktopModel,
    agent_id: &str,
) -> ToolCellViewData {
    let chips = model.global_rules_agent_chips();
    let chip_state = chips
        .iter()
        .find(|c| c.id.as_ref() == agent_id)
        .map(|c| c.state.clone());
    let checked = model
        .find_agent(agent_id)
        .is_some_and(|a| a.policy.sync_rules);
    let pending_sync = matches!(
        chip_state,
        Some(AgentChipState::PendingWrite | AgentChipState::PendingRemove)
    );
    let rules = model.global_rules();
    let detail_summary = if rules.exists {
        format!(
            "{}（{} 字节）",
            smart_truncate_path(&rules.path.display().to_string(), 40),
            rules.bytes
        )
    } else {
        "~/.zenpie/config/AGENTS.md（尚未创建）".to_string()
    };

    ToolCellViewData {
        slot_id: SharedString::from(format!(
            "wb-tool-cell:{agent_id}:rules:{GLOBAL_RULES_CAPABILITY_ID}"
        )),
        cell_id: SharedString::from(format!(
            "wb-tool:{agent_id}:rules:{GLOBAL_RULES_CAPABILITY_ID}"
        )),
        inspect_id: SharedString::from(format!("wb-tool-inspect:{GLOBAL_RULES_CAPABILITY_ID}")),
        agent_id: agent_id.to_string(),
        capability: None,
        tool_id: GLOBAL_RULES_CAPABILITY_ID.to_string(),
        label: "全局指令（AGENTS.md）".to_string(),
        detail_summary,
        checked,
        pending_sync,
        icon_path: "icons/book-open.svg",
        load_mode: "常驻",
        trailing_meta: Some("规则".to_string()),
        unsupported_reason: None,
    }
}

fn dispatch_tool_toggle(
    store: &Entity<DesktopStore>,
    weak_view: &WeakEntity<WorkbenchView>,
    agent_id: &str,
    capability: Option<Capability>,
    tool_id: &str,
    is_demo: bool,
    cx: &mut App,
) {
    match capability {
        Some(cap) => {
            store.update(cx, |s, cx| {
                s.toggle_tool_assignment(agent_id, cap, tool_id, cx);
            });
        }
        None => {
            store.update(cx, |s, cx| {
                let _ = s.toggle_agent_global_rules_sync(agent_id, cx);
            });
        }
    }
    let _ = weak_view.update(cx, |view, cx| {
        view.emit_tool_toggled(agent_id, tool_id, is_demo, cx);
    });
}

pub(super) fn build_tool_slot(
    data: ToolCellViewData,
    store: &Entity<DesktopStore>,
    weak_view: &WeakEntity<WorkbenchView>,
    is_demo: bool,
    right_border: Option<Hsla>,
) -> impl IntoElement {
    let mut cell = CheckboxGridCell::new(data.cell_id, data.label, data.checked)
        .icon_path(data.icon_path)
        .load_mode(data.load_mode)
        .pending_sync(data.pending_sync);

    if let Some(meta) = data.trailing_meta {
        cell = cell.trailing_meta(meta);
    }

    if let Some(reason) = data.unsupported_reason {
        cell = cell.unsupported_reason(reason);
    } else {
        let store = store.clone();
        let weak_view = weak_view.clone();
        let agent_id = data.agent_id;
        let capability = data.capability;
        let tool_id = data.tool_id;
        cell = cell.on_toggle(move |_, _, cx| {
            dispatch_tool_toggle(
                &store, &weak_view, &agent_id, capability, &tool_id, is_demo, cx,
            );
        });
    }

    div()
        .id(data.slot_id)
        .test_support()
        .flex_1()
        .min_w_0()
        .when_some(right_border, |this, color| {
            this.border_r_1().border_color(color)
        })
        .child(cell)
}

pub(super) fn build_tool_list_row(
    data: ToolCellViewData,
    store: &Entity<DesktopStore>,
    weak_view: &WeakEntity<WorkbenchView>,
    is_demo: bool,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let disabled_reason = data.unsupported_reason;
    let disabled = disabled_reason.is_some();
    let store_toggle = store.clone();
    let weak_toggle = weak_view.clone();
    let store_inspect = store.clone();
    let agent_id = data.agent_id.clone();
    let capability = data.capability;
    let tool_id_toggle = data.tool_id.clone();
    let tool_id_inspect = data.tool_id.clone();
    let inspect_id = data.inspect_id.clone();
    let row_group = SharedString::from(format!("wb-list-row-grp:{}", data.tool_id));
    let row_bg = if data.checked { c.slab } else { c.bench };
    let tip_delay = zp_tooltip_delay(cx);

    h_flex()
        .id(data.slot_id)
        .group(row_group.clone())
        .test_support()
        .w_full()
        .h(px_to_rems(52.0))
        .flex_shrink_0()
        .px(tokens.spacing.xl)
        .gap(tokens.spacing.md)
        .bg(row_bg)
        .border_b_1()
        .border_color(c.line)
        .items_center()
        .when(disabled, |this| this.opacity(0.5))
        .when_some(disabled_reason, |this, reason| {
            this.on_hover(|hovered, _, cx| {
                if !*hovered {
                    zp_tooltip_mark_left(cx);
                }
            })
            .tooltip_show_delay(tip_delay)
            .tooltip(move |window, cx| {
                zp_tooltip_mark_shown(cx);
                Tooltip::new(reason.clone()).build(window, cx)
            })
        })
        .when(!disabled, |this| {
            this.hover(move |s| s.bg(c.hover_on(row_bg)))
                .on_click(move |_, _, cx| {
                    dispatch_tool_toggle(
                        &store_toggle,
                        &weak_toggle,
                        &agent_id,
                        capability,
                        &tool_id_toggle,
                        is_demo,
                        cx,
                    );
                })
        })
        .child(
            ZpCheckbox::new(data.cell_id, data.checked)
                .focusable(false)
                .disabled(disabled),
        )
        .child(
            svg()
                .path(data.icon_path)
                .size(px_to_rems(15.0))
                .text_color(if data.checked { c.ink } else { c.ink_3 })
                .flex_shrink_0(),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(tokens.spacing.xxs)
                .child(
                    h_flex()
                        .min_w_0()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(if data.checked { c.ink } else { c.ink_2 })
                                .zp_text(tokens.typography.name, &fonts)
                                .child(data.label),
                        )
                        .child(
                            div()
                                .size(px(4.0))
                                .bg(c.warn)
                                .opacity(if data.pending_sync { 1.0 } else { 0.0 })
                                .flex_shrink_0(),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .truncate()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(data.detail_summary),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(data.load_mode),
                )
                .when_some(data.trailing_meta, |this, meta| {
                    this.child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(meta),
                    )
                })
                .child(
                    div()
                        .id(inspect_id)
                        .test_support()
                        .size(tokens.height.control)
                        .rounded(tokens.radius.sm)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(c.ink_3)
                        .hover(move |s| s.bg(c.hover).text_color(c.ink))
                        .on_hover(|hovered, _, cx| {
                            if !*hovered {
                                zp_tooltip_mark_left(cx);
                            }
                        })
                        .tooltip_show_delay(tip_delay)
                        .tooltip(move |window, cx| {
                            zp_tooltip_mark_shown(cx);
                            Tooltip::new("查看能力详情").build(window, cx)
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_inspect.update(cx, |s, cx| {
                                s.open_capability_in_capabilities(&tool_id_inspect, cx);
                            });
                        })
                        .child(Icon::new(LucideIcon::ArrowUpRight).size(px_to_rems(13.0))),
                ),
        )
}

pub(super) fn build_tool_tile_slot(
    data: ToolCellViewData,
    store: &Entity<DesktopStore>,
    weak_view: &WeakEntity<WorkbenchView>,
    is_demo: bool,
    right_border: Option<Hsla>,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let disabled_reason = data.unsupported_reason;
    let disabled = disabled_reason.is_some();
    let store_toggle = store.clone();
    let weak_toggle = weak_view.clone();
    let agent_id = data.agent_id;
    let capability = data.capability;
    let tool_id = data.tool_id;
    let tile_bg = if data.checked { c.slab } else { c.bench };
    let tip_delay = zp_tooltip_delay(cx);

    h_flex()
        .id(data.slot_id)
        .test_support()
        .flex_1()
        .min_w_0()
        .h(px_to_rems(40.0))
        .px(tokens.spacing.md)
        .gap(tokens.spacing.sm)
        .bg(tile_bg)
        .border_b_1()
        .border_color(c.line)
        .when_some(right_border, |this, color| {
            this.border_r_1().border_color(color)
        })
        .items_center()
        .when(disabled, |this| this.opacity(0.5))
        .when_some(disabled_reason, |this, reason| {
            this.on_hover(|hovered, _, cx| {
                if !*hovered {
                    zp_tooltip_mark_left(cx);
                }
            })
            .tooltip_show_delay(tip_delay)
            .tooltip(move |window, cx| {
                zp_tooltip_mark_shown(cx);
                Tooltip::new(reason.clone()).build(window, cx)
            })
        })
        .when(!disabled, |this| {
            this.hover(move |s| s.bg(c.hover_on(tile_bg)))
                .on_click(move |_, _, cx| {
                    dispatch_tool_toggle(
                        &store_toggle,
                        &weak_toggle,
                        &agent_id,
                        capability,
                        &tool_id,
                        is_demo,
                        cx,
                    );
                })
        })
        .child(
            ZpCheckbox::new(data.cell_id, data.checked)
                .focusable(false)
                .disabled(disabled),
        )
        .child(
            svg()
                .path(data.icon_path)
                .size(px_to_rems(13.0))
                .text_color(if data.checked { c.ink } else { c.ink_3 })
                .flex_shrink_0(),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if data.checked { c.ink } else { c.ink_2 })
                .zp_text(tokens.typography.control, &fonts)
                .child(data.label),
        )
        .child(
            div()
                .size(px(4.0))
                .bg(c.warn)
                .opacity(if data.pending_sync { 1.0 } else { 0.0 })
                .flex_shrink_0(),
        )
}
