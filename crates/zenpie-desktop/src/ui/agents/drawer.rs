//! Expandable inline sync details panel and 520px right-hand diff & rollback preview drawer.

use cpui::Ui;
use cpui_icons::IconName;

use super::{AgentUiAction, friendly_tool_name};
use crate::agent_sync::AgentOwnershipMode;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, diff_line_row, hairline_h, hairline_v, label, mono_text, scroll_column,
    segmented_control, tonal_section,
};
use crate::ui::state::{LiveMatrix, unified_diff_lines};

/// Expandable inline sync mode (`仅保留本地` / `合并同步` / `完全接管`) and dimension checkboxes.
pub(super) fn render_agent_expanded_details(
    ui: &mut Ui<'_>,
    p: &Palette,
    row: &LiveAgentRow,
    actions: &mut Vec<AgentUiAction>,
) {
    let pid = row.plugin_id.clone();
    let policy = row.policy.clone();
    let mode = policy.mode;
    let mode_idx = match mode {
        AgentOwnershipMode::Private => 0,
        AgentOwnershipMode::Merge => 1,
        AgentOwnershipMode::FullTakeover => 2,
    };
    let has_global_rules_target = row.rules_support.global_path.is_some();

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

    hairline_h(ui, p);
    ui.column()
        .w_fill()
        .px(18.0)
        .py(14.0)
        .gap(12.0)
        .children(|ui| {
            // Sync ownership mode selector + explanation
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row().items_center().gap(10.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "同步方式");
                        if let Some(idx) = segmented_control(
                            ui,
                            p,
                            &["仅保留本地", "合并同步", "完全接管"],
                            mode_idx,
                        ) {
                            let next_mode = match idx {
                                0 => AgentOwnershipMode::Private,
                                2 => AgentOwnershipMode::FullTakeover,
                                _ => AgentOwnershipMode::Merge,
                            };
                            let mut next = policy.clone();
                            next.mode = next_mode;
                            actions.push(AgentUiAction::ApplyPolicy {
                                plugin_id: pid.clone(),
                                policy: next,
                            });
                        }
                    });

                    label(
                        ui,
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
                    );
                });

            // Takeover warning when private configs exist
            if mode == AgentOwnershipMode::FullTakeover && ps.has_any_private() {
                ui.row()
                    .w_fill()
                    .px(12.0)
                    .py(8.0)
                    .rounded(8.0)
                    .bg(c_alpha(p.warn, if p.is_dark() { 0.14 } else { 0.08 }))
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        ui.icon(IconName::Warning)
                            .size(14.0)
                            .text_color(c(p.warn));
                        label(
                            ui,
                            type_scale::SUB,
                            p.warn,
                            "检测到本地原有配置，使用完全接管后将先在预览中标出变更并自动备份，随时可还原。",
                        )
                        .w_fill();
                    });
            }

            // Sync dimension checkboxes
            if mode != AgentOwnershipMode::Private {
                let mut sync_models = policy.sync_models;
                let mut sync_mcp = policy.sync_mcp;
                let mut sync_skills = policy.sync_skills;
                let mut sync_rules = has_global_rules_target && policy.sync_rules;
                let mut changed = false;

                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(16.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "同步内容");
                        if ui.checkbox(&mut sync_models, "模型配置").changed() {
                            changed = true;
                        }
                        if ui.checkbox(&mut sync_mcp, "MCP 工具").changed() {
                            changed = true;
                        }
                        if ui.checkbox(&mut sync_skills, "技能库").changed() {
                            changed = true;
                        }
                        let rules_label = if has_global_rules_target {
                            "全局规则"
                        } else {
                            "全局规则（仅支持项目级）"
                        };
                        if ui
                            .checkbox(&mut sync_rules, rules_label)
                            .disabled(!has_global_rules_target)
                            .changed()
                            && has_global_rules_target
                        {
                            changed = true;
                        }
                    });

                if changed {
                    let mut next = policy.clone();
                    next.sync_models = sync_models;
                    next.sync_mcp = sync_mcp;
                    next.sync_skills = sync_skills;
                    if has_global_rules_target {
                        next.sync_rules = sync_rules;
                    }
                    actions.push(AgentUiAction::ApplyPolicy {
                        plugin_id: pid.clone(),
                        policy: next,
                    });
                }
            }

            let notes_text = if local_notes.is_empty() {
                "尚未检测到本地配置文件，首次同步时会自动创建。".to_string()
            } else {
                local_notes.join(" · ")
            };

            // Bottom notes + routing policy jump + rollback button
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_tertiary(), &notes_text);
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("全局上下文策略").ghost().small().clicked() {
                            actions.push(AgentUiAction::GotoRoutingPolicy);
                        }
                        if let Some(snap_id) = &row.last_snapshot
                            && ui
                                .button("还原上次备份")
                                .icon(IconName::Undo)
                                .outline()
                                .small()
                                .clicked()
                        {
                            actions.push(AgentUiAction::RollbackSync {
                                plugin_id: pid.clone(),
                                snapshot: snap_id.clone(),
                                close_preview: false,
                            });
                        }
                    });
                });
        });
}

/// 520px right-hand diff & rollback preview drawer.
pub(super) fn render_agent_preview_drawer(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    pid: &str,
    preview: &zenpie_agent::Preview,
    actions: &mut Vec<AgentUiAction>,
) {
    let has_changes = !preview.changes.is_empty();
    let row_opt = live.agent_rows.iter().find(|r| r.plugin_id == pid);
    let display_name = row_opt
        .map(|r| friendly_tool_name(&r.plugin_id, &r.name))
        .unwrap_or_else(|| friendly_tool_name(pid, pid));
    let last_snapshot = row_opt.and_then(|r| r.last_snapshot.clone());

    hairline_v(ui, p);
    ui.column()
        .w(size::DRAWER_W)
        .h_fill()
        .bg(c_alpha(p.elevated, p.elevated_alpha))
        .children(|ui| {
            // Drawer header
            ui.row()
                .w_fill()
                .px(20.0)
                .py(16.0)
                .items_center()
                .justify_between()
                .children(|ui| {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{display_name} · 预览变更"),
                    );
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .icon_only()
                        .tooltip("关闭预览")
                        .ghost()
                        .small()
                        .clicked()
                    {
                        actions.push(AgentUiAction::ClosePreview);
                    }
                });
            hairline_h(ui, p);

            // Scrollable diff list
            scroll_column(ui)
                .px(20.0)
                .pt(16.0)
                .gap(12.0)
                .children(|ui| {
                    if !has_changes {
                        tonal_section(ui, p).p(16.0).gap(6.0).children(|ui| {
                            label(
                                ui,
                                type_scale::GROUP,
                                p.text_primary,
                                "配置已是最新，无需改动",
                            );
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "该工具的模型、工具集、技能与全局规则已和当前设置一致。",
                            );
                        });
                    } else {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!(
                                "即将修改 {} 个文件，写入前会自动备份原文件，随时可一键还原。",
                                preview.changes.len()
                            ),
                        );
                        for ch in &preview.changes {
                            let (kind_label, kind_color) = match (&ch.before, &ch.after) {
                                (None, Some(_)) => ("新建", p.ok),
                                (Some(_), None) => ("删除", p.error),
                                _ => ("修改", p.text_secondary),
                            };
                            tonal_section(ui, p).p(12.0).gap(3.0).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .pb(4.0)
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .children(|ui| {
                                        mono_text(ui, p.text_primary, &ch.path)
                                            .w_fill()
                                            .truncate();
                                        label(ui, type_scale::SUB, kind_color, kind_label);
                                    });
                                let diff_lines =
                                    unified_diff_lines(ch.before.as_deref(), ch.after.as_deref());
                                if diff_lines.is_empty() {
                                    mono_text(ui, p.text_secondary, "  （内容无变动）");
                                } else {
                                    for dl in diff_lines.iter().take(80) {
                                        diff_line_row(ui, p, dl.kind, &dl.text);
                                    }
                                    if diff_lines.len() > 80 {
                                        mono_text(
                                            ui,
                                            p.text_secondary,
                                            format!("… 其余 {} 行已省略", diff_lines.len() - 80),
                                        );
                                    }
                                }
                            });
                        }
                    }
                });

            hairline_h(ui, p);

            // Drawer footer
            ui.row()
                .w_fill()
                .px(20.0)
                .py(14.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().items_center().children(|ui| {
                        if let Some(snap_id) = &last_snapshot
                            && ui
                                .button("还原上次备份")
                                .icon(IconName::Undo)
                                .ghost()
                                .small()
                                .clicked()
                        {
                            actions.push(AgentUiAction::RollbackSync {
                                plugin_id: pid.to_string(),
                                snapshot: snap_id.clone(),
                                close_preview: true,
                            });
                        }
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("关闭").ghost().clicked() {
                            actions.push(AgentUiAction::ClosePreview);
                        }
                        if has_changes && ui.button("保存并写入配置").primary().clicked() {
                            actions.push(AgentUiAction::ApplySync {
                                plugin_id: pid.to_string(),
                                preview: preview.clone(),
                            });
                        }
                    });
                });
        });
}
