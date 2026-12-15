//! 520px right-hand diff & rollback preview drawer for `AI 工具`.

use cpui::Ui;
use cpui_icons::IconName;

use super::{AgentUiAction, friendly_tool_name};
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    diff_line_row, hairline_h, label, mono_text, scroll_column, tonal_section,
};
use crate::ui::state::{LiveMatrix, unified_diff_lines};

/// 520px right-hand diff & rollback preview drawer.
pub(super) fn render_agent_preview_drawer(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    pid: &str,
    preview: &zenpie_agent::Preview,
    actions: &mut Vec<AgentUiAction>,
) {
    let has_changes = !preview.is_empty();
    let row_opt = live.agent_rows.iter().find(|r| r.plugin_id == pid);
    let display_name = row_opt
        .map(|r| friendly_tool_name(&r.plugin_id, &r.name))
        .unwrap_or_else(|| friendly_tool_name(pid, pid));
    let last_snapshot = row_opt.and_then(|r| r.last_snapshot.clone());

    ui.column()
        .fill()
        .min_w(0.0)
        .overflow_hidden()
        .children(|ui| {
            // Drawer header
            ui.row()
                .w_fill()
                .min_w(0.0)
                .px(20.0)
                .py(14.0)
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).children(|ui| {
                        label(
                            ui,
                            type_scale::GROUP,
                            p.text_primary,
                            format!("{display_name} · 预览变更"),
                        )
                        .w_fill();
                    });
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .icon_only()
                        .tooltip("关闭预览")
                        .ghost()
                        .clicked()
                    {
                        actions.push(AgentUiAction::ClosePreview);
                    }
                });
            hairline_h(ui, p);

            // Scrollable diff list (strictly constrained to drawer width so long lines wrap cleanly)
            scroll_column(ui)
                .min_w(0.0)
                .px(20.0)
                .pt(16.0)
                .pb(16.0)
                .gap(12.0)
                .children(|ui| {
                    if !has_changes {
                        tonal_section(ui, p)
                            .min_w(0.0)
                            .p(16.0)
                            .gap(6.0)
                            .children(|ui| {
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
                                    "该工具的模型、MCPs、技能与全局规则已和当前设置一致。",
                                );
                            });
                    } else {
                        if !preview.changes.is_empty() {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "即将修改 {} 个文件，写入前会自动备份原文件，随时可一键还原。",
                                    preview.changes.len()
                                ),
                            )
                            .w_fill();
                        }
                        for kc in &preview.keychain {
                            let (kind_label, kind_color, detail) = if kc.value.is_some() {
                                (
                                    "写入钥匙串",
                                    p.ok,
                                    format!(
                                        "API Key 写入系统钥匙串（账号 {}），工具直接读取，无需手动粘贴；一键还原不会撤回这一项。",
                                        kc.account
                                    ),
                                )
                            } else {
                                (
                                    "删除钥匙串条目",
                                    p.error,
                                    format!("删除 ZenPie 写入的系统钥匙串条目（账号 {}）。", kc.account),
                                )
                            };
                            tonal_section(ui, p)
                                .min_w(0.0)
                                .p(12.0)
                                .gap(3.0)
                                .children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .min_w(0.0)
                                        .items_start()
                                        .justify_between()
                                        .gap(8.0)
                                        .children(|ui| {
                                            ui.column().w_fill().min_w(0.0).children(|ui| {
                                                mono_text(ui, p.text_primary, &kc.service)
                                                    .w_fill()
                                                    .selectable();
                                            });
                                            label(ui, type_scale::SUB, kind_color, kind_label);
                                        });
                                    label(ui, type_scale::SUB, p.text_secondary, detail).w_fill();
                                });
                        }
                        for ch in &preview.changes {
                            let (kind_label, kind_color) = match (&ch.before, &ch.after) {
                                (None, Some(_)) => ("新建", p.ok),
                                (Some(_), None) => ("删除", p.error),
                                _ => ("修改", p.text_secondary),
                            };
                            tonal_section(ui, p)
                                .min_w(0.0)
                                .p(12.0)
                                .gap(3.0)
                                .children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .min_w(0.0)
                                        .pb(4.0)
                                        .items_start()
                                        .justify_between()
                                        .gap(8.0)
                                        .children(|ui| {
                                            ui.column().w_fill().min_w(0.0).children(|ui| {
                                                mono_text(ui, p.text_primary, &ch.path)
                                                    .w_fill()
                                                    .selectable();
                                            });
                                            label(ui, type_scale::SUB, kind_color, kind_label);
                                        });
                                    let diff_lines = unified_diff_lines(
                                        ch.before.as_deref(),
                                        ch.after.as_deref(),
                                    );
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
                                                format!(
                                                    "… 其余 {} 行已省略",
                                                    diff_lines.len() - 80
                                                ),
                                            );
                                        }
                                    }
                                });
                        }
                    }
                });

            hairline_h(ui, p);

            // Drawer footer (pinned inside 520px drawer width regardless of diff line lengths)
            ui.row()
                .w_fill()
                .min_w(0.0)
                .px(20.0)
                .py(14.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().items_center().children(|ui| {
                        if let Some(snap_id) = &last_snapshot
                            && ui.button("还原变更").icon(IconName::Undo).ghost().clicked()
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
