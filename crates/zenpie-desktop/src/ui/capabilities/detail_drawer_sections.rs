//! 能力页单选详情抽屉分区：Agent 分配、原生写入位置与远程 MCP 可写配置。

use gpui_kit::component::input::Textarea;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div, px, svg,
};
use zenpie_api::McpServerInfo;

use crate::demo::{AssignmentSyncState, DemoAgent};
use crate::icons::agent_icon_path;
use crate::matrix::MatrixRow;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, ZpButton, ZpInput, smart_truncate_path};

use super::helpers::{agent_write_location, smart_truncate_key_path};
use super::{CapabilitiesView, register_test_target};

impl CapabilitiesView {
    // ---- B. Agent 分配（全宽可点击 36px 行，无框单色 SVG + 悬停显现 分配/移除） ----

    pub(super) fn render_single_drawer_assignments(
        &self,
        row: &MatrixRow,
        managed_agents: &[DemoAgent],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let eligible_count = managed_agents
            .iter()
            .filter(|a| {
                model
                    .eligibility()
                    .check(&a.agent_id, capability, &tool_id)
                    .is_eligible()
            })
            .count();
        let assigned_agents_count = managed_agents
            .iter()
            .filter(|a| {
                matches!(
                    model.assignment_state(&a.agent_id, row).0,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                )
            })
            .count();

        let mut assignment_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .items_baseline()
                .justify_between()
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("Agent 分配"),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(format!("{assigned_agents_count} / {eligible_count}")),
                ),
        );

        if managed_agents.is_empty() {
            assignment_section = assignment_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full();
            for agent in managed_agents {
                let (sync_state, unsupported_reason) = model.assignment_state(&agent.agent_id, row);
                let agent_svg = agent_icon_path(&agent.agent_id);
                let is_unsupported = sync_state == AssignmentSyncState::Unsupported;
                let is_active = matches!(
                    sync_state,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                );
                let icon_color = if is_active {
                    c.ink
                } else {
                    c.ink_3.opacity(0.45)
                };
                let name_color = if is_unsupported {
                    c.ink_3
                } else if is_active {
                    c.ink
                } else {
                    c.ink_2
                };

                let agent_id_click = agent.agent_id.clone();
                let tool_id_click = tool_id.clone();
                let store_click = self.store.clone();
                let row_group = SharedString::from(format!("cap-agent-{}", agent.agent_id));

                let right_el = if is_unsupported {
                    let reason_text =
                        unsupported_reason.unwrap_or_else(|| "当前 Agent 不支持该能力".to_string());
                    OverflowTooltipText::new(
                        SharedString::from(format!(
                            "cap-drawer-unsupported-{}-{}",
                            tool_id, agent.agent_id
                        )),
                        reason_text,
                    )
                    .role(tokens.typography.label)
                    .color(c.ink_3)
                    .max_w(px_to_rems(220.0))
                    .into_any_element()
                } else {
                    let (status_label, status_color, has_warn_dot, hover_action) = match sync_state
                    {
                        AssignmentSyncState::Synced => ("已写入", c.ink_3, false, "移除"),
                        AssignmentSyncState::Unassigned => ("未分配", c.ink_3, false, "分配"),
                        AssignmentSyncState::PendingWrite => ("待写入", c.warn_fg, true, "移除"),
                        AssignmentSyncState::PendingRemove => ("待移除", c.warn_fg, true, "恢复"),
                        AssignmentSyncState::Unsupported => ("不支持", c.ink_3, false, ""),
                    };

                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.md)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                // 预留永久 6×6px 透明圆点槽位，切换同步态零条件插入偏移
                                .child(
                                    div()
                                        .size(px(6.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .size(px(4.0))
                                                .bg(c.warn)
                                                .opacity(if has_warn_dot { 1.0 } else { 0.0 }),
                                        ),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(status_color)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(status_label),
                                ),
                        )
                        .child(
                            div()
                                .w(px_to_rems(32.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .whitespace_nowrap()
                                .opacity(0.0)
                                .group_hover(row_group.clone(), |s| s.opacity(1.0))
                                .text_color(c.ink)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(hover_action),
                        )
                        .into_any_element()
                };

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-drawer-agent-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .group(row_group)
                        .w_full()
                        .h(px_to_rems(36.0))
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .when(!is_unsupported, |el| {
                            el.hover(move |s| s.bg(c.hover_on(c.slab)))
                                .active(move |s| s.bg(c.pressed_on(c.slab)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_click.update(cx, |s, cx| {
                                        s.toggle_tool_assignment(
                                            &agent_id_click,
                                            capability,
                                            &tool_id_click,
                                            cx,
                                        );
                                    });
                                })
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    svg()
                                        .path(agent_svg)
                                        .size(px_to_rems(14.0))
                                        .text_color(icon_color)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-drawer-agent-name-{}-{}",
                                            tool_id, agent.agent_id
                                        )),
                                        agent.name.clone(),
                                    )
                                    .role(tokens.typography.control)
                                    .color(name_color)
                                    .flex_1(),
                                ),
                        )
                        .child(right_el),
                );
            }
            assignment_section = assignment_section.child(rows_box);
        }

        assignment_section
    }

    // ---- C. 写入位置（智能保留文件名与末级键名 + 固定 76px 右对齐 已写入/预览变更 槽位） ----

    pub(super) fn render_single_drawer_write_locations(
        &self,
        row: &MatrixRow,
        managed_agents: &[DemoAgent],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let tool_id = &row.assignment.id;

        let write_targets: Vec<(&DemoAgent, AssignmentSyncState)> = managed_agents
            .iter()
            .filter_map(|agent| {
                let (state, _) = model.assignment_state(&agent.agent_id, row);
                match state {
                    AssignmentSyncState::Synced
                    | AssignmentSyncState::PendingWrite
                    | AssignmentSyncState::PendingRemove => Some((agent, state)),
                    AssignmentSyncState::Unassigned | AssignmentSyncState::Unsupported => None,
                }
            })
            .collect();

        let mut write_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("写入位置"),
            );

        if write_targets.is_empty() {
            write_section = write_section.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("尚未分配给任何 Agent"),
            );
        } else {
            let mut locations = v_flex().w_full().gap(tokens.spacing.sm);
            for (agent, state) in write_targets {
                let (file_path, key_path) = agent_write_location(agent, row);
                let display_file = smart_truncate_path(&file_path, 38);
                let display_key = smart_truncate_key_path(&key_path, 36);
                let is_pending = matches!(
                    state,
                    AssignmentSyncState::PendingWrite | AssignmentSyncState::PendingRemove
                );
                let agent_id_diff = agent.agent_id.clone();
                let store_diff = self.store.clone();

                let trailing_status = div()
                    .w(px_to_rems(76.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(if is_pending {
                        div()
                            .id(SharedString::from(format!(
                                "cap-write-diff-{}-{}",
                                tool_id, agent.agent_id
                            )))
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .rounded(tokens.radius.sm)
                            .whitespace_nowrap()
                            .text_color(c.warn_fg)
                            .zp_text(tokens.typography.label, &fonts)
                            .hover(move |s| s.bg(c.warn_soft))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_diff
                                    .update(cx, |s, cx| s.open_agent_diff(&agent_id_diff, cx));
                            })
                            .child("预览变更")
                            .into_any_element()
                    } else {
                        div()
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("已写入")
                            .into_any_element()
                    });

                locations = locations.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-write-loc-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap(tokens.spacing.sm)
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
                                            svg()
                                                .path(agent_icon_path(&agent.agent_id))
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_2)
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-write-file-{}-{}",
                                                    tool_id, agent.agent_id
                                                )),
                                                display_file,
                                            )
                                            .full_text(file_path)
                                            .role(tokens.typography.mono)
                                            .color(c.ink_2)
                                            .flex_1(),
                                        ),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-write-key-{}-{}",
                                            tool_id, agent.agent_id
                                        )),
                                        display_key,
                                    )
                                    .full_text(key_path)
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .pl(px_to_rems(16.0))
                                    .w_full(),
                                ),
                        )
                        .child(trailing_status),
                );
            }
            write_section = write_section.child(locations);
        }

        write_section
    }

    // ---- A2. 远程 MCP 服务可写配置分区（展示名、端点 URL、Header: Value 鉴权头） ----

    pub(super) fn render_single_drawer_mcp_edit(
        &self,
        server: &McpServerInfo,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let server_id = server.id.clone();
        let existing_headers_summary: Vec<String> = server
            .auth_headers
            .iter()
            .map(|h| {
                let mode = if h.bearer { "Bearer" } else { "Header" };
                let mask = h
                    .keys
                    .first()
                    .map(|k| k.masked.as_str())
                    .unwrap_or("未配置密钥");
                format!("{}（{mode} · {mask}）", h.name)
            })
            .collect();

        v_flex()
            .id(SharedString::from(format!("cap-mcp-edit-{server_id}")))
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("服务配置"),
                    )
                    .child(register_test_target(
                        div()
                            .id(SharedString::from(format!("cap-save-mcp-wrap-{server_id}")))
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "cap-save-mcp-{server_id}"
                                )))
                                .small()
                                .label("保存配置")
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        let _ = this.save_mcp_server_edit(&server_id, window, cx);
                                    },
                                )),
                            ),
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("展示名称"),
                    )
                    .child(ZpInput::new("cap-mcp-edit-label", &self.mcp_edit_label)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("端点地址（Streamable HTTP）"),
                    )
                    .child(ZpInput::new("cap-mcp-edit-url", &self.mcp_edit_url)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("鉴权请求头（每行 Header: Value）"),
                    )
                    .when(!existing_headers_summary.is_empty(), |el| {
                        el.child(
                            div()
                                .w_full()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(format!("已存：{}", existing_headers_summary.join("、"))),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(
                                Textarea::new(&self.mcp_edit_headers)
                                    .h(px_to_rems(72.0))
                                    .bordered(true)
                                    .appearance(true),
                            ),
                    ),
            )
            .when_some(self.mcp_edit_error.clone(), |el, err| {
                el.child(
                    div()
                        .w_full()
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            })
    }
}
