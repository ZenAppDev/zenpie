//! 能力页全局规则（AGENTS.md）抽屉与多选批量分配抽屉（468px）。

use gpui_kit::component::input::Textarea;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div, svg,
};

use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{DetailDrawer, OverflowTooltipText, ZpButton, smart_truncate_path};

use super::helpers::{format_batch_subtitle, primary_pending_agent_id};
use super::{BATCH_SKIPPED_PREVIEW_CAP, CapabilitiesView, register_test_target};

impl CapabilitiesView {
    pub(super) fn render_global_rules_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let rules = model.global_rules().clone();
        let path_display = rules.path.display().to_string();
        let managed = model.managed_agents();
        let synced_count = managed.iter().filter(|a| a.policy.sync_rules).count();
        let current_draft = self.global_rules_editor.read(cx).value().to_string();
        let has_unsaved = current_draft != rules.content;

        let mut agent_rows = v_flex().w_full();
        for agent in &managed {
            let aid = agent.agent_id.clone();
            let aname = agent.name.clone();
            let enabled = agent.policy.sync_rules;
            let store_sw = self.store.clone();
            let icon = agent_icon_path(&aid);
            agent_rows = agent_rows.child(
                h_flex()
                    .id(SharedString::from(format!("cap-rules-agent-{aid}")))
                    .w_full()
                    .h(px_to_rems(36.0))
                    .px(tokens.spacing.sm)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                svg()
                                    .path(icon)
                                    .size(px_to_rems(14.0))
                                    .text_color(if enabled { c.ink } else { c.ink_3 })
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(if enabled { c.ink } else { c.ink_2 })
                                    .zp_text(tokens.typography.body, &fonts)
                                    .child(aname),
                            ),
                    )
                    .child(
                        Switch::new(SharedString::from(format!("cap-rules-switch-{aid}")))
                            .small()
                            .checked(enabled)
                            .accessibility_label("切换同步全局指令")
                            .on_change(move |_, _, cx| {
                                store_sw.update(cx, |s, cx| {
                                    let _ = s.toggle_agent_global_rules_sync(&aid, cx);
                                });
                            }),
                    ),
            );
        }

        let store_save = self.store.clone();
        let editor_for_save = self.global_rules_editor.clone();
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(if has_unsaved { c.warn_fg } else { c.ink_3 })
                    .zp_text(tokens.typography.label, &fonts)
                    .child(if has_unsaved {
                        "有未保存修改；保存后可在底部暂存条预览 Diff"
                    } else {
                        "已与本机 AGENTS.md 一致"
                    }),
            )
            .child(register_test_target(
                div().id("cap-save-global-rules-wrap").child(
                    ZpButton::new("cap-save-global-rules")
                        .primary()
                        .label("保存规则")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let next_content = editor_for_save.read(cx).value().to_string();
                            store_save.update(cx, |s, cx| {
                                s.save_global_rules(next_content, cx);
                            });
                        }),
                ),
            ));

        let body = v_flex()
            .id("cap-global-rules-body")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .gap(tokens.spacing.lg)
            .child(
                h_flex()
                    .w_full()
                    .py(tokens.spacing.sm)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!(
                                "{} 字节 · 已同步 {synced_count} / {} 个 Agent",
                                rules.bytes,
                                managed.len()
                            )),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("同步至 Agent"),
                    )
                    .child(
                        div()
                            .w_full()
                            .rounded(tokens.radius.md)
                            .border_1()
                            .border_color(c.line)
                            .overflow_hidden()
                            .child(agent_rows),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("Markdown 正文"),
                    )
                    .child(
                        div()
                            .id("cap-global-rules-editor-wrap")
                            .w_full()
                            .p(tokens.spacing.sm)
                            .rounded(tokens.radius.md)
                            .bg(c.slab)
                            .border_1()
                            .border_color(c.line_strong)
                            .child(Textarea::new(&self.global_rules_editor)),
                    ),
            );

        DetailDrawer::new("cap-detail-drawer", "全局指令（AGENTS.md）")
            .icon_path("icons/book-open.svg")
            .subtitle(smart_truncate_path(&path_display, 54))
            .content_key("global-rules")
            .instant_swap(self.keyboard_nav_active)
            .instant_open(self.keyboard_nav_active)
            .presence_progress(presence_progress)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(body)
            .footer(footer)
    }

    // ---------------------------------------------------------------- 5. Batch DetailDrawer (468px)

    pub(super) fn render_batch_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let selected_ids = &model.capabilities_selected_ids;
        let selected_count = selected_ids.len();
        let subtitle = format_batch_subtitle(selected_ids);

        let summaries = model.capabilities_batch_summary();
        let mut all_skipped: Vec<(String, String, String, String)> = Vec::new();
        for summary in &summaries {
            for skip in &summary.eligibility.skipped {
                all_skipped.push((
                    summary.agent_id.clone(),
                    summary.agent_name.clone(),
                    skip.label.clone(),
                    skip.reason.clone(),
                ));
            }
        }

        // 批量分配 Agent 列表（严格遵循 Interaction Convention #2：不预选，点击整行单次执行，无常驻按钮）
        let mut agent_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            div()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .text_color(c.ink)
                .zp_text(tokens.typography.headline, &fonts)
                .child("批量分配到 Agent"),
        );

        if summaries.is_empty() {
            agent_section = agent_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full();
            for summary in summaries {
                let agent_id = summary.agent_id.clone();
                let agent_svg = agent_icon_path(&agent_id);
                let eligible = summary.eligibility.eligible_count;
                let assigned = summary.eligibility.assigned_count;
                let interactive = eligible > 0;
                let assign_next = assigned < eligible;
                let hover_action = if assign_next {
                    "全部分配"
                } else {
                    "全部移除"
                };

                let store_click = self.store.clone();
                let agent_id_click = agent_id.clone();
                let row_group = SharedString::from(format!("cap-batch-row-{agent_id}"));
                let icon_color = if assigned > 0 {
                    c.ink
                } else {
                    c.ink_3.opacity(0.45)
                };
                let name_color = if interactive { c.ink } else { c.ink_3 };

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!("cap-batch-agent-{agent_id}")))
                        .group(row_group.clone())
                        .w_full()
                        .h(px_to_rems(36.0))
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .when(interactive, |el| {
                            el.hover(move |s| s.bg(c.hover_on(c.slab)))
                                .active(move |s| s.bg(c.pressed_on(c.slab)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_click.update(cx, |s, cx| {
                                        s.batch_assign_selected_to_agent(
                                            &agent_id_click,
                                            assign_next,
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
                                            "cap-batch-agent-name-{agent_id}"
                                        )),
                                        summary.agent_name,
                                    )
                                    .role(tokens.typography.control)
                                    .color(name_color)
                                    .flex_1(),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_baseline()
                                .gap(tokens.spacing.md)
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(if assigned > 0 { c.ink_2 } else { c.ink_3 })
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("{assigned} / {eligible}")),
                                )
                                .child(
                                    div()
                                        .w(px_to_rems(52.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .whitespace_nowrap()
                                        .map(|el| {
                                            if interactive {
                                                el.opacity(0.0)
                                                    .group_hover(row_group, |s| s.opacity(1.0))
                                                    .text_color(c.ink)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child(hover_action)
                                            } else {
                                                el.text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child("不支持")
                                            }
                                        }),
                                ),
                        ),
                );
            }
            agent_section = agent_section.child(rows_box);
        }

        // 明确列出全部不支持的跳过组合与原因（绝不静默跳过；超过 50 项时先展示 50 项并提供展开全部开关）
        let skipped_section = if all_skipped.is_empty() {
            None
        } else {
            let total_skipped = all_skipped.len();
            let expanded = self.batch_skipped_expanded;
            let visible_skipped = if expanded {
                total_skipped
            } else {
                total_skipped.min(BATCH_SKIPPED_PREVIEW_CAP)
            };
            let toggle_label = if expanded {
                format!("收起至前 {BATCH_SKIPPED_PREVIEW_CAP} 项")
            } else {
                format!("展开全部（共 {total_skipped} 项）")
            };

            let mut section = v_flex()
                .id("cap-batch-skipped-section")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .size(tokens.layout.status_dot_size)
                                        .flex_shrink_0()
                                        .rounded(tokens.radius.full)
                                        .bg(c.warn),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(c.ink)
                                        .zp_text(tokens.typography.headline, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("已跳过（{total_skipped} 项不支持）")),
                                ),
                        )
                        .when(total_skipped > BATCH_SKIPPED_PREVIEW_CAP, |el| {
                            el.child(register_test_target(
                                div()
                                    .id("cap-batch-skipped-toggle-wrap")
                                    .flex_shrink_0()
                                    .child(
                                        ZpButton::new("cap-batch-skipped-toggle")
                                            .ghost()
                                            .small()
                                            .label(toggle_label.clone())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.batch_skipped_expanded =
                                                    !this.batch_skipped_expanded;
                                                cx.notify();
                                            })),
                                    ),
                            ))
                        }),
                );
            let mut list = v_flex().w_full().gap(tokens.spacing.sm);
            for (ix, (agent_id, agent_name, tool_label, reason)) in
                all_skipped.into_iter().take(visible_skipped).enumerate()
            {
                list = list.child(register_test_target(
                    v_flex()
                        .id(SharedString::from(format!("cap-batch-skip-row-{ix}")))
                        .w_full()
                        .gap(tokens.spacing.xxs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_baseline()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            svg()
                                                .path(agent_icon_path(&agent_id))
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_3)
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-batch-skip-agent-{ix}-{agent_id}"
                                                )),
                                                agent_name,
                                            )
                                            .role(tokens.typography.control)
                                            .color(c.ink_2)
                                            .flex_1(),
                                        ),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-batch-skip-tool-{ix}-{agent_id}"
                                        )),
                                        tool_label,
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .max_w(px_to_rems(180.0)),
                                ),
                        )
                        .child(
                            div()
                                .pl(px_to_rems(16.0))
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(reason),
                        ),
                ));
            }
            if total_skipped > BATCH_SKIPPED_PREVIEW_CAP {
                list = list.child(
                    h_flex()
                        .w_full()
                        .pt(tokens.spacing.xs)
                        .justify_center()
                        .child(
                            ZpButton::new("cap-batch-skipped-bottom-toggle")
                                .ghost()
                                .small()
                                .label(toggle_label)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.batch_skipped_expanded = !this.batch_skipped_expanded;
                                    cx.notify();
                                })),
                        ),
                );
            }
            section = section.child(list);
            Some(section)
        };

        let store_clear = self.store.clone();
        let pending_agent = primary_pending_agent_id(model);
        let has_pending = pending_agent.is_some();
        let store_diff = self.store.clone();

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("cap-batch-clear-selection")
                    .ghost()
                    .label("取消多选")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store_clear.update(cx, |s, cx| s.clear_capabilities_selection(cx));
                    }),
            )
            // 遵循 The Fixed Position Rule：预留固定占位宽度，用透明度显隐
            .child(
                div()
                    .w(px_to_rems(88.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .when(!has_pending, |el| el.opacity(0.0))
                    .child(
                        ZpButton::new("cap-batch-preview-diff")
                            .primary()
                            .label("预览变更")
                            .disabled(!has_pending)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if let Some(ref agent_id) = pending_agent {
                                    store_diff.update(cx, |s, cx| s.open_agent_diff(agent_id, cx));
                                }
                            }),
                    ),
            );

        let content_key = SharedString::from("batch");
        let mut drawer =
            DetailDrawer::new("cap-detail-drawer", format!("已选 {selected_count} 项能力"))
                .subtitle(subtitle)
                .content_key(content_key)
                .instant_swap(self.keyboard_nav_active)
                .instant_open(self.keyboard_nav_active)
                .presence_progress(presence_progress)
                .closing(closing)
                .on_close(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
                .child(agent_section)
                .footer(footer);

        if let Some(skipped) = skipped_section {
            drawer = drawer.child(skipped);
        }
        drawer
    }
}
