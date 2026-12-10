//! Expandable inline sync details panel and 520px right-hand diff & rollback preview drawer.

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::friendly_tool_name;
use crate::agent_sync::AgentOwnershipMode;
use crate::session::{Command, LiveAgentRow};
use crate::shell::PageId;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, diff_line_row, mono, scroll_column, text, tonal_section};
use crate::ui::motion::animate_sheet_enter;
use crate::ui::state::{LiveMatrix, unified_diff_lines};

impl ShellView {
    /// Expandable inline sync mode (`仅保留本地` / `合并同步` / `完全接管`) and dimension checkboxes.
    pub(super) fn agent_expanded_details(&self, row: &LiveAgentRow, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let pid = row.plugin_id.clone();
        let policy = row.policy.clone();
        let mode = policy.mode;
        let mode_idx = match mode {
            AgentOwnershipMode::Private => 0,
            AgentOwnershipMode::Merge => 1,
            AgentOwnershipMode::FullTakeover => 2,
        };
        let has_global_rules_target = row.rules_support.global_path.is_some();
        let pid_mode = pid.clone();
        let pol_mode = policy.clone();
        let mode_selector = self.segmented(
            &format!("agent-mode-{pid}"),
            &[
                "仅保留本地".to_string(),
                "合并同步".to_string(),
                "完全接管".to_string(),
            ],
            mode_idx,
            move |this, idx, _, cx| {
                let next_mode = match idx {
                    0 => AgentOwnershipMode::Private,
                    2 => AgentOwnershipMode::FullTakeover,
                    _ => AgentOwnershipMode::Merge,
                };
                let mut next = pol_mode.clone();
                next.mode = next_mode;
                this.apply_agent_policy(&pid_mode, next, cx);
            },
            cx,
        );

        let ps = &row.private_state;
        let mut local_notes = Vec::new();
        if has_global_rules_target {
            if ps.has_private_rules && ps.has_managed_rules {
                local_notes.push("规则：本地内容与 ZenPie 同步区共存".to_string());
            } else if ps.has_private_rules {
                local_notes.push("规则：含本地手写内容".to_string());
            } else if ps.has_managed_rules {
                local_notes.push("规则：已写入 ZenPie 同步区".to_string());
            }
        }
        if !ps.private_mcp_names.is_empty() {
            local_notes.push(format!("本地 MCP：{} 个", ps.private_mcp_names.len()));
        }
        if !ps.private_skill_names.is_empty() || !ps.managed_skill_names.is_empty() {
            local_notes.push(format!(
                "技能：已同步 {} · 本地 {}",
                ps.managed_skill_names.len(),
                ps.private_skill_names.len()
            ));
        }
        if let Some(s) = &row.last_snapshot {
            local_notes.push(format!("最近备份：{s}"));
        }
        if row.plugin_id == "agent-zed" {
            local_notes.push("同步时自动写入系统钥匙串，重启 Zed 生效".to_string());
        }
        if !row.version.trim().is_empty() {
            local_notes.push(format!("插件版本 v{}", row.version));
        }

        let pid_rb = pid.clone();
        let snap = row.last_snapshot.clone();

        let mut detail_block = div()
            .px(px(18.))
            .py(px(14.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::SUB, p.text_secondary, "同步方式"))
                            .child(mode_selector),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        match mode {
                            AgentOwnershipMode::Private => {
                                "仅保留本地配置，ZenPie 不做修改；若此前同步过，可点击「解除同步」清理已写入项"
                            }
                            AgentOwnershipMode::Merge => {
                                "保留你原有的手写规则、本地 MCP 和技能，仅在 ZenPie 同步区内增量合并"
                            }
                            AgentOwnershipMode::FullTakeover => {
                                "由 ZenPie 统一管理所选配置，应用前会先预览全部变更并自动备份"
                            }
                        },
                    )),
            );

        if mode == AgentOwnershipMode::FullTakeover && ps.has_any_private() {
            detail_block = detail_block.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(14.))
                            .text_color(c(p.warn)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "检测到本地原有配置，使用完全接管后将先在预览中标出变更并自动备份，随时可还原。",
                    )),
            );
        }

        if mode != AgentOwnershipMode::Private {
            let pid_m = pid.clone();
            let pol_m = policy.clone();
            let pid_mcp = pid.clone();
            let pol_mcp = policy.clone();
            let pid_sk = pid.clone();
            let pol_sk = policy.clone();
            let pid_ru = pid.clone();
            let pol_ru = policy.clone();

            detail_block = detail_block.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "同步内容"))
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-models-{pid}")))
                            .label("模型配置")
                            .checked(policy.sync_models)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = pol_m.clone();
                                next.sync_models = *checked;
                                this.apply_agent_policy(&pid_m, next, cx);
                            })),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-mcp-{pid}")))
                            .label("MCP 工具")
                            .checked(policy.sync_mcp)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = pol_mcp.clone();
                                next.sync_mcp = *checked;
                                this.apply_agent_policy(&pid_mcp, next, cx);
                            })),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-skills-{pid}")))
                            .label("技能库")
                            .checked(policy.sync_skills)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = pol_sk.clone();
                                next.sync_skills = *checked;
                                this.apply_agent_policy(&pid_sk, next, cx);
                            })),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-rules-{pid}")))
                            .label(if has_global_rules_target {
                                "全局规则"
                            } else {
                                "全局规则（仅支持项目级）"
                            })
                            .checked(has_global_rules_target && policy.sync_rules)
                            .disabled(!has_global_rules_target)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if !has_global_rules_target {
                                    return;
                                }
                                let mut next = pol_ru.clone();
                                next.sync_rules = *checked;
                                this.apply_agent_policy(&pid_ru, next, cx);
                            })),
                    ),
            );
        }

        let notes_text = if local_notes.is_empty() {
            "尚未检测到本地配置文件，首次同步时会自动创建。".to_string()
        } else {
            local_notes.join(" · ")
        };

        detail_block.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(text(type_scale::SUB, p.text_tertiary(), notes_text))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new(SharedString::from(format!("agent-routing-link-{pid}")))
                                .label("全局上下文策略")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    crate::ui::models::select_routing_section(
                                        crate::ui::models::RoutingSection::ModelPolicy,
                                        cx,
                                    );
                                    this.goto(PageId::Routing);
                                    cx.notify();
                                })),
                        )
                        .when_some(snap, |d, snap_id| {
                            d.child(
                                Button::new(SharedString::from(format!(
                                    "agent-rb-{}",
                                    row.plugin_id
                                )))
                                .label("还原上次备份")
                                .icon(IconName::Undo2)
                                .outline()
                                .compact()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RollbackAgentSync {
                                                plugin_id: pid_rb.clone(),
                                                snapshot: snap_id.clone(),
                                            });
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                ),
        )
    }

    /// Smooth `animate_sheet_enter` 520px right-hand diff & rollback drawer.
    pub(super) fn agent_preview_drawer(
        &self,
        live: &LiveMatrix,
        pid: &str,
        preview: &zenpie_agent::Preview,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let pid_apply = pid.to_string();
        let pid_rb = pid.to_string();
        let preview_apply = preview.clone();
        let has_changes = !preview.changes.is_empty();
        let row_opt = live.agent_rows.iter().find(|r| r.plugin_id == pid);
        let display_name = row_opt
            .map(|r| friendly_tool_name(&r.plugin_id, &r.name))
            .unwrap_or_else(|| friendly_tool_name(pid, pid));
        let last_snapshot = row_opt.and_then(|r| r.last_snapshot.clone());

        let mut diff_box = scroll_column("live-agent-diff")
            .px(px(20.))
            .pt(px(16.))
            .gap(px(12.));

        if !has_changes {
            diff_box = diff_box.child(
                tonal_section(p)
                    .p(px(16.))
                    .gap(px(6.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "配置已是最新，无需改动",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "该工具的模型、工具集、技能与全局规则已和当前设置一致。",
                    )),
            );
        } else {
            diff_box = diff_box.child(text(
                type_scale::SUB,
                p.text_secondary,
                format!(
                    "即将修改 {} 个文件，写入前会自动备份原文件，随时可一键还原。",
                    preview.changes.len()
                ),
            ));
            for ch in &preview.changes {
                let change_kind = match (&ch.before, &ch.after) {
                    (None, Some(_)) => Some(("新建", p.ok)),
                    (Some(_), None) => Some(("删除", p.error)),
                    _ => Some(("修改", p.text_secondary)),
                };
                let mut file_section = tonal_section(p).p(px(12.)).gap(px(3.)).child(
                    div()
                        .pb(px(4.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            mono(p.text_primary, ch.path.clone(), cx)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                        .when_some(change_kind, |d, (lbl, col)| {
                            d.child(text(type_scale::SUB, col, lbl).flex_none())
                        }),
                );
                let diff_lines = unified_diff_lines(ch.before.as_deref(), ch.after.as_deref());
                if diff_lines.is_empty() {
                    file_section =
                        file_section.child(mono(p.text_secondary, "  （内容无变动）", cx));
                } else {
                    for dl in diff_lines.iter().take(80) {
                        file_section = file_section.child(diff_line_row(p, dl.kind, &dl.text, cx));
                    }
                    if diff_lines.len() > 80 {
                        file_section = file_section.child(mono(
                            p.text_secondary,
                            format!("… 其余 {} 行已省略", diff_lines.len() - 80),
                            cx,
                        ));
                    }
                }
                diff_box = diff_box.child(file_section);
            }
        }

        let panel = div()
            .w(px(size::DRAWER_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.outline_variant()))
            .child(
                div()
                    .px(px(20.))
                    .py(px(16.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(c(p.outline_variant()))
                    .child(div().flex().flex_col().gap(px(2.)).child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{display_name} · 预览变更"),
                    )))
                    .child(
                        Button::new("close-agent-preview")
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.agent_preview = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(diff_box)
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .child(div().when_some(last_snapshot, |d, snap_id| {
                        d.child(
                            Button::new("agent-drawer-rollback")
                                .label("还原上次备份")
                                .icon(IconName::Undo2)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::RollbackAgentSync {
                                            plugin_id: pid_rb.clone(),
                                            snapshot: snap_id.clone(),
                                        });
                                        live.agent_preview = None;
                                    }
                                    cx.notify();
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Button::new("agent-cancel").label("关闭").ghost().on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        live.agent_preview = None;
                                    }
                                    cx.notify();
                                }),
                            ))
                            .when(has_changes, |d| {
                                d.child(
                                    Button::new("agent-apply")
                                        .label("保存并写入配置")
                                        .primary()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let _ = live.tx.send(Command::ApplyAgentSync {
                                                    plugin_id: pid_apply.clone(),
                                                    preview: preview_apply.clone(),
                                                });
                                            }
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            );

        animate_sheet_enter(
            panel,
            SharedString::from(format!("agent-preview-sheet-{pid}")),
            self.reduce_motion(),
        )
    }
}
