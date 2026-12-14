//! Secondary tabs (`MCPs`, `技能库`, `AGENTS.md`, `变更记录`) for the right-pane AI Tool detail card.

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;

use super::detail::DetailTabCtx;
use super::{AgentUiAction, canonical_agent_id, with_agents_ui};
use crate::agent_sync::AgentOwnershipMode;
use crate::matrix::{
    Capability, MatrixRow, is_agent_enabled_on_assignment, set_agent_on_assignment,
};
use crate::tokens::type_scale;
use crate::ui::components::{c, hairline_h, label, mono_chip, mono_text, weight};
use crate::ui::state::{LiveMatrix, row_key};

/// Single ZenPie-managed MCP or Skill item evaluated for a specific AI tool.
#[derive(Debug, Clone)]
pub(super) struct AgentMatrixItem {
    pub(super) row: MatrixRow,
    pub(super) display_name: String,
    pub(super) enabled_for_agent: bool,
    pub(super) globally_enabled: bool,
}

/// Collect all ZenPie-managed MCPs or Skills from `LiveMatrix::rows` (honoring pending `drafts`),
/// annotated with whether each item is currently enabled for `agent_id`.
pub(super) fn all_matrix_items_for_agent(
    live: &LiveMatrix,
    cap: Capability,
    agent_id: &str,
) -> Vec<AgentMatrixItem> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for base in live.rows.iter().filter(|r| r.capability == cap) {
        let eff = live.drafts.get(&row_key(base)).unwrap_or(base);
        let id = eff.assignment.id.clone();
        if !seen.insert(id.clone()) {
            continue;
        }
        let display_name = if !eff.assignment.label.trim().is_empty() {
            eff.assignment.label.trim().to_string()
        } else if cap == Capability::Mcp {
            live.mcp_servers
                .iter()
                .find(|s| s.id == id && !s.label.trim().is_empty())
                .map(|s| s.label.trim().to_string())
                .unwrap_or_else(|| id.clone())
        } else {
            id.clone()
        };
        out.push(AgentMatrixItem {
            row: eff.clone(),
            display_name,
            enabled_for_agent: is_agent_enabled_on_assignment(&eff.assignment, agent_id),
            globally_enabled: eff.assignment.enabled,
        });
    }
    out
}

/// Resolve the list of enabled ZenPie MCPs or Skills assigned to `agent_id` from authoritative
/// `LiveMatrix::rows` (honoring pending `drafts` overrides and per-tool `Targets` filters).
#[cfg(test)]
pub(super) fn assigned_matrix_items_for_agent(
    live: &LiveMatrix,
    cap: Capability,
    agent_id: &str,
) -> Vec<(String, String)> {
    all_matrix_items_for_agent(live, cap, agent_id)
        .into_iter()
        .filter(|item| item.enabled_for_agent)
        .map(|item| (item.row.assignment.id, item.display_name))
        .collect()
}

pub(super) fn collect_known_agent_columns(live: &LiveMatrix) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut cols = Vec::new();
    for ar in live.agent_rows.iter().filter(|r| r.active && r.detected) {
        let norm = canonical_agent_id(&ar.plugin_id);
        if !norm.is_empty() && seen.insert(norm.clone()) {
            cols.push(norm);
        }
    }
    for a in &live.agents {
        let norm = canonical_agent_id(a);
        if !norm.is_empty() && seen.insert(norm.clone()) {
            cols.push(norm);
        }
    }
    cols
}

pub(super) fn is_following_default_matrix(
    explicit_custom: Option<bool>,
    policy_sync_enabled: bool,
    items: &[AgentMatrixItem],
) -> bool {
    if let Some(is_custom) = explicit_custom {
        return !is_custom;
    }
    if !policy_sync_enabled {
        return false;
    }
    !items
        .iter()
        .any(|item| item.globally_enabled && !item.enabled_for_agent)
}

pub(super) fn render_mcp_tab(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    render_capability_matrix_tab(ui, ctx, Capability::Mcp, actions);
}

pub(super) fn render_skills_tab(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    render_capability_matrix_tab(ui, ctx, Capability::Skills, actions);
}

fn render_capability_matrix_tab(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    cap: Capability,
    actions: &mut Vec<AgentUiAction>,
) {
    let p = ctx.p;
    let live = ctx.live;
    let row = ctx.row;
    let agent_id = ctx.agent_id;
    let pid = row.plugin_id.clone();
    let policy = row.policy.clone();
    let is_private = policy.mode == AgentOwnershipMode::Private;
    let items = all_matrix_items_for_agent(live, cap, agent_id);
    let col_agents = collect_known_agent_columns(live);

    let policy_sync_enabled = match cap {
        Capability::Mcp => policy.sync_mcp,
        Capability::Skills => policy.sync_skills,
    };
    let explicit_custom = with_agents_ui(|s| match cap {
        Capability::Mcp => s.custom_mcp_agents.get(&pid).copied(),
        Capability::Skills => s.custom_skills_agents.get(&pid).copied(),
    });
    let mut follow_default =
        is_following_default_matrix(explicit_custom, policy_sync_enabled, &items);

    let (cap_noun, cap_page, private_names, private_heading) = match cap {
        Capability::Mcp => (
            "ZenPie MCPs",
            "MCPs",
            &row.private_state.private_mcp_names,
            "本机已有私有 MCPs",
        ),
        Capability::Skills => (
            "ZenPie 技能",
            "技能库",
            &row.private_state.private_skill_names,
            "本机自有技能",
        ),
    };

    ui.column()
        .w_fill()
        .h_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(12.0)
        .rounded(10.0)
        .bg(ctx.sub_card_bg)
        .border(1.0, ctx.sub_card_border)
        .children(|ui| {
            // Top bar: 跟随默认 checkbox + right helper/bulk actions
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    if ui
                        .checkbox(&mut follow_default, "跟随默认")
                        .disabled(is_private)
                        .changed()
                        && !is_private
                    {
                        let next_custom = !follow_default;
                        with_agents_ui(|s| match cap {
                            Capability::Mcp => {
                                s.custom_mcp_agents.insert(pid.clone(), next_custom);
                            }
                            Capability::Skills => {
                                s.custom_skills_agents.insert(pid.clone(), next_custom);
                            }
                        });
                        if follow_default {
                            // Re-enabling follow-default: restore sync toggle + enable all globally active items
                            if !policy_sync_enabled {
                                let mut next = policy.clone();
                                match cap {
                                    Capability::Mcp => next.sync_mcp = true,
                                    Capability::Skills => next.sync_skills = true,
                                }
                                actions.push(AgentUiAction::ApplyPolicy {
                                    plugin_id: pid.clone(),
                                    policy: next,
                                });
                            }
                            let batch: Vec<MatrixRow> = items
                                .iter()
                                .filter(|it| it.globally_enabled && !it.enabled_for_agent)
                                .map(|it| {
                                    let mut updated = it.row.clone();
                                    updated.assignment = set_agent_on_assignment(
                                        &updated.assignment,
                                        agent_id,
                                        &col_agents,
                                        true,
                                    );
                                    updated
                                })
                                .collect();
                            if !batch.is_empty() {
                                actions.push(AgentUiAction::SaveMatrixRows(batch));
                            }
                        }
                    }

                    if follow_default {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary(),
                            "取消勾选可为当前工具单独选择",
                        );
                    } else if !items.is_empty() && !is_private {
                        ui.row().items_center().gap(6.0).children(|ui| {
                            let all_checked = items.iter().all(|it| it.enabled_for_agent);
                            let none_checked = items.iter().all(|it| !it.enabled_for_agent);
                            if ui.button("全选").ghost().disabled(all_checked).clicked() {
                                if !policy_sync_enabled {
                                    let mut next = policy.clone();
                                    match cap {
                                        Capability::Mcp => next.sync_mcp = true,
                                        Capability::Skills => next.sync_skills = true,
                                    }
                                    actions.push(AgentUiAction::ApplyPolicy {
                                        plugin_id: pid.clone(),
                                        policy: next,
                                    });
                                }
                                let batch: Vec<MatrixRow> = items
                                    .iter()
                                    .filter(|it| !it.enabled_for_agent)
                                    .map(|it| {
                                        let mut updated = it.row.clone();
                                        updated.assignment = set_agent_on_assignment(
                                            &updated.assignment,
                                            agent_id,
                                            &col_agents,
                                            true,
                                        );
                                        updated
                                    })
                                    .collect();
                                if !batch.is_empty() {
                                    actions.push(AgentUiAction::SaveMatrixRows(batch));
                                }
                            }
                            if ui.button("全不选").ghost().disabled(none_checked).clicked() {
                                let batch: Vec<MatrixRow> = items
                                    .iter()
                                    .filter(|it| it.enabled_for_agent)
                                    .map(|it| {
                                        let mut updated = it.row.clone();
                                        updated.assignment = set_agent_on_assignment(
                                            &updated.assignment,
                                            agent_id,
                                            &col_agents,
                                            false,
                                        );
                                        updated
                                    })
                                    .collect();
                                if !batch.is_empty() {
                                    actions.push(AgentUiAction::SaveMatrixRows(batch));
                                }
                            }
                        });
                    }
                });

            hairline_h(ui, p);

            if follow_default {
                let assigned: Vec<&AgentMatrixItem> =
                    items.iter().filter(|it| it.enabled_for_agent).collect();
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("已接入的 {cap_noun}（{}）", assigned.len()),
                );
                if assigned.is_empty() {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_tertiary(),
                        format!(
                            "当前未为该工具启用任何 {cap_noun}，可在「{cap_page}」页勾选分配或取消上方「跟随默认」单独配置。"
                        ),
                    );
                } else {
                    ui.flow().w_fill().gap(6.0).children(|ui| {
                        for it in &assigned {
                            mono_chip(ui, p, &it.display_name);
                        }
                    });
                }
            } else {
                let enabled_count = items.iter().filter(|it| it.enabled_for_agent).count();
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!(
                        "单独配置 {cap_noun}（已选 {enabled_count} / {}）",
                        items.len()
                    ),
                );
                if items.is_empty() {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_tertiary(),
                        format!("尚未在「{cap_page}」中添加任何条目。"),
                    );
                } else {
                    ui.flow().w_fill().gap(10.0).children(|ui| {
                        for it in &items {
                            let mut checked = it.enabled_for_agent;
                            ui.key(
                                ("agent-cap-item", pid.as_str(), it.row.assignment.id.as_str()),
                                |ui| {
                                    ui.row()
                                        .px(10.0)
                                        .py(6.0)
                                        .rounded(8.0)
                                        .bg(c(if checked {
                                            p.primary_container()
                                        } else {
                                            p.surface_container_high()
                                        }))
                                        .items_center()
                                        .children(|ui| {
                                            if ui
                                                .checkbox(&mut checked, &it.display_name)
                                                .disabled(is_private)
                                                .changed()
                                                && !is_private
                                            {
                                                if checked && !policy_sync_enabled {
                                                    let mut next = policy.clone();
                                                    match cap {
                                                        Capability::Mcp => next.sync_mcp = true,
                                                        Capability::Skills => {
                                                            next.sync_skills = true
                                                        }
                                                    }
                                                    actions.push(AgentUiAction::ApplyPolicy {
                                                        plugin_id: pid.clone(),
                                                        policy: next,
                                                    });
                                                }
                                                let mut updated = it.row.clone();
                                                updated.assignment = set_agent_on_assignment(
                                                    &updated.assignment,
                                                    agent_id,
                                                    &col_agents,
                                                    checked,
                                                );
                                                actions.push(AgentUiAction::SaveMatrixRows(vec![
                                                    updated,
                                                ]));
                                            }
                                        });
                                },
                            );
                        }
                    });
                }
            }

            if !private_names.is_empty() {
                hairline_h(ui, p);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!("{private_heading}（{}）", private_names.len()),
                );
                ui.flow().w_fill().gap(6.0).children(|ui| {
                    for name in private_names {
                        mono_chip(ui, p, name);
                    }
                });
            }
        });
}

pub(super) fn render_rules_tab(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let p = ctx.p;
    let row = ctx.row;
    let pid = row.plugin_id.clone();
    let policy = row.policy.clone();
    let has_global = row.rules_support.global_path.is_some();
    let mut sync_rules = has_global && policy.sync_rules;
    let is_private = policy.mode == AgentOwnershipMode::Private;

    ui.column()
        .w_fill()
        .h_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(12.0)
        .rounded(10.0)
        .bg(ctx.sub_card_bg)
        .border(1.0, ctx.sub_card_border)
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    let rules_lbl = if has_global {
                        "跟随默认"
                    } else {
                        "此工具仅支持项目级规则文件"
                    };
                    if ui
                        .checkbox(&mut sync_rules, rules_lbl)
                        .disabled(is_private || !has_global)
                        .changed()
                        && !is_private
                        && has_global
                    {
                        let mut next = policy.clone();
                        next.sync_rules = sync_rules;
                        actions.push(AgentUiAction::ApplyPolicy {
                            plugin_id: pid.clone(),
                            policy: next,
                        });
                    }
                });

            hairline_h(ui, p);

            if let Some(gp) = &row.rules_support.global_path {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_start()
                    .gap(8.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "全局规则目标路径");
                        ui.column().w_fill().min_w(180.0).children(|ui| {
                            mono_text(ui, p.text_primary, gp).w_fill().selectable();
                        });
                    });
            }
            if let Some(wp) = &row.rules_support.workspace_path {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_start()
                    .gap(8.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "项目级规则路径");
                        ui.column().w_fill().min_w(180.0).children(|ui| {
                            mono_text(ui, p.text_primary, wp).w_fill().selectable();
                        });
                    });
            }

            let state_desc = match (
                row.private_state.has_private_rules,
                row.private_state.has_managed_rules,
            ) {
                (true, true) => {
                    "当前规则文件包含本机手写内容与 ZenPie 同步区，合并模式下互不覆盖。"
                }
                (true, false) => "当前规则文件包含本机手写内容，尚未写入 ZenPie 同步区。",
                (false, true) => "当前规则文件已包含 ZenPie 托管规则区。",
                (false, false) => "本机暂未检测到该工具的规则文件，首次同步时自动创建。",
            };
            label(ui, type_scale::SUB, p.text_tertiary(), state_desc);
        });
}

pub(super) fn render_history_tab(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let p = ctx.p;
    let row = ctx.row;
    let pid = row.plugin_id.clone();

    ui.column()
        .w_fill()
        .h_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(12.0)
        .rounded(10.0)
        .bg(ctx.sub_card_bg)
        .border(1.0, ctx.sub_card_border)
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "最近同步备份")
                            .font_weight(weight(600));
                        if let Some(snap) = &row.last_snapshot {
                            mono_text(ui, p.text_secondary, snap).w_fill().selectable();
                        } else {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_tertiary(),
                                "尚无备份快照；每次写入同步前都会自动创建可还原备份。",
                            )
                            .w_fill();
                        }
                    });

                    if let Some(snap) = &row.last_snapshot
                        && ui
                            .button("还原变更")
                            .icon(IconName::Undo)
                            .outline()
                            .disabled(!ctx.is_local)
                            .clicked()
                    {
                        actions.push(AgentUiAction::RollbackSync {
                            plugin_id: pid.clone(),
                            snapshot: snap.clone(),
                            close_preview: false,
                        });
                    }
                });

            hairline_h(ui, p);

            ui.column().w_fill().gap(6.0).children(|ui| {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(10.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "插件标识");
                        mono_text(
                            ui,
                            p.text_primary,
                            format!("{} · v{}", row.plugin_id, row.version),
                        );
                    });
                if let Some(bin) = &row.binary_path {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_start()
                        .gap(10.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "检测路径");
                            ui.column().w_fill().min_w(180.0).children(|ui| {
                                mono_text(ui, p.text_primary, bin).w_fill().selectable();
                            });
                        });
                }
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(10.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "同步状态");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_primary,
                            if ctx.synced {
                                "已同步到本机配置"
                            } else {
                                "尚未执行同步"
                            },
                        );
                    });
                if let Some(delivery) = crate::agent_labels::auth_delivery_for(&row.plugin_id)
                    && !delivery.notice.trim().is_empty()
                {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_tertiary(),
                        delivery.notice.trim(),
                    )
                    .w_fill();
                }
            });
        });
}
