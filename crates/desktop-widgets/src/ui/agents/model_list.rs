use std::collections::BTreeSet;

use super::canonical_agent_id;
use super::model_picker::{ModelPickerEntry, resolve_model_entry};
use super::sheets::{model_option_meta_line, render_drawer_header};
use super::{AgentUiAction, with_agents_ui};
use crate::agent_sync::AgentSyncPolicy;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, floating_page_drawer, hairline_h, label, pointer_on_hover,
    scroll_column, state_layer_hover, weight,
};
use crate::ui::motion::slide_over_progress;
use cpui::{Key, Ui};
use cpui_icons::IconName;

#[derive(Clone)]
pub struct AgentModelListSheetState {
    pub plugin_id: String,
    pub agent_name: String,
    pub policy: AgentSyncPolicy,
    pub gateway_default: Option<String>,
    pub entries: Vec<ModelPickerEntry>,
    pub filter: String,
    pub shown: BTreeSet<String>,
    pub picked_only: bool,
    pub tier_rows_hidden: bool,
    pub yolo_mode: bool,
    pub is_claude: bool,
}

pub fn model_list_default_id(
    policy: &AgentSyncPolicy,
    gateway_default: Option<&str>,
    entries: &[ModelPickerEntry],
) -> Option<String> {
    let raw = policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| gateway_default.map(str::trim).filter(|s| !s.is_empty()))?;
    Some(
        resolve_model_entry(raw, entries)
            .map(|entry| entry.id.clone())
            .unwrap_or_else(|| raw.to_string()),
    )
}

pub fn model_list_summary(policy: &AgentSyncPolicy, entries: &[ModelPickerEntry]) -> String {
    let total = entries.len();
    let shown = entries
        .iter()
        .filter(|entry| policy.shows_model(&entry.id))
        .count();
    if policy.picked_models.is_none() && shown == total {
        format!("全部 {total} 个模型")
    } else if shown == 0 {
        "未显示任何模型".to_string()
    } else {
        format!("显示 {shown} / {total} 个模型")
    }
}

pub fn open_agent_model_list_sheet_state(
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
    gateway_default: Option<String>,
    entries: Vec<ModelPickerEntry>,
) {
    let shown = entries
        .iter()
        .filter(|entry| policy.shows_model(&entry.id))
        .map(|entry| entry.id.clone())
        .collect();
    let picked_only = policy.picked_models.is_some();
    let tier_rows_hidden = policy.tier_rows_hidden;
    let yolo_mode = policy.yolo_mode;
    let is_claude = canonical_agent_id(&plugin_id) == "claude";
    with_agents_ui(|s| {
        s.model_list_sheet = Some(AgentModelListSheetState {
            plugin_id,
            agent_name,
            policy,
            gateway_default,
            entries,
            filter: String::new(),
            shown,
            picked_only,
            tier_rows_hidden,
            yolo_mode,
            is_claude,
        });
    });
}

fn filtered_entries(state: &AgentModelListSheetState) -> Vec<usize> {
    let query_terms: Vec<String> = state
        .filter
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    state
        .entries
        .iter()
        .enumerate()
        .filter_map(|(idx, entry)| {
            if query_terms.is_empty() {
                return Some(idx);
            }
            let hay = format!(
                "{} {} {} {}",
                entry.id.to_lowercase(),
                entry.display_model.to_lowercase(),
                entry.provider_id.to_lowercase(),
                entry.provider_label.to_lowercase(),
            );
            query_terms.iter().all(|t| hay.contains(t)).then_some(idx)
        })
        .collect()
}

pub(crate) fn render_checkbox(ui: &mut Ui<'_>, p: &Palette, checked: bool) {
    if checked {
        ui.row()
            .size(16.0, 16.0)
            .rounded(4.0)
            .bg(c(p.accent))
            .border(1.0, c(p.accent))
            .center()
            .children(|ui| {
                ui.icon(IconName::Check)
                    .size(11.0)
                    .text_color(c(p.on_primary));
            });
    } else {
        ui.row()
            .size(16.0, 16.0)
            .rounded(4.0)
            .bg(c(p.canvas))
            .border(1.0, c(p.border_strong));
    }
}

pub fn render_agent_model_list_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    allow_escape: bool,
    reduce_motion: bool,
    actions: &mut Vec<AgentUiAction>,
) -> bool {
    let is_open = with_agents_ui(|s| s.model_list_sheet.is_some());
    let progress = slide_over_progress(ui, "agent-model-list-sheet", is_open, reduce_motion);
    if !is_open || progress <= 0.0 {
        return false;
    }
    let Some(mut state) = with_agents_ui(|s| s.model_list_sheet.clone()) else {
        return false;
    };

    let mut close_sheet = allow_escape && ui.take_key(Key::Escape);
    let mut save_policy: Option<AgentSyncPolicy> = None;
    let title = format!("{} 的模型列表", state.agent_name);
    let subtitle = format!(
        "关掉的模型不会出现在 {} 的模型列表里，其他 AI 工具照常能用。",
        state.agent_name
    );
    let in_use = model_list_default_id(
        &state.policy,
        state.gateway_default.as_deref(),
        &state.entries,
    );
    let indices = filtered_entries(&state);

    let drawer = floating_page_drawer(ui, p, progress, |ui| {
        if render_drawer_header(ui, p, &title, &subtitle) {
            close_sheet = true;
        }

        scroll_column(ui)
            .px(20.0)
            .pt(16.0)
            .pb(20.0)
            .gap(12.0)
            .children(|ui| {
                ui.column().w_fill().gap(8.0).children(|ui| {
                    ui.switch(&mut state.picked_only, "只显示我勾选的模型");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        "关闭时新加入的模型默认显示；打开后只显示这里勾选的模型。",
                    );
                    if state.is_claude {
                        ui.switch(&mut state.tier_rows_hidden, "隐藏 /model 里的档位项");
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "关闭时在 /model 附带 Opus / Sonnet / Haiku 档位行；打开后只列模型行。",
                        );
                        ui.switch(&mut state.yolo_mode, "YOLO 免确认模式");
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "打开后自动绕过权限确认，不再弹出授权提示。",
                        );
                    }
                });

                ui.text_input(&mut state.filter)
                    .placeholder("搜索模型名称、ID 或供应商…");

                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            format!(
                                "已选 {} / {} 个模型",
                                state.shown.len(),
                                state.entries.len()
                            ),
                        );
                        ui.row().items_center().gap(6.0).children(|ui| {
                            if ui.button("全选").ghost().clicked() {
                                for entry in &state.entries {
                                    state.shown.insert(entry.id.clone());
                                }
                            }
                            if ui.button("全不选").ghost().clicked() {
                                state.shown = in_use.iter().cloned().collect();
                            }
                        });
                    });

                ui.column()
                    .w_fill()
                    .max_h(360.0)
                    .rounded(12.0)
                    .bg(c(p.surface_container))
                    .overflow_hidden()
                    .children(|ui| {
                        bounded_scroll_box(ui, 360.0).children(|ui| {
                            if indices.is_empty() {
                                ui.row().w_fill().px(14.0).py(16.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        "没有找到匹配的模型。",
                                    );
                                });
                            }
                            for &idx in &indices {
                                let entry = &state.entries[idx];
                                let is_in_use = in_use.as_deref() == Some(entry.id.as_str());
                                let checked = state.shown.contains(&entry.id) || is_in_use;
                                let meta_line = model_option_meta_line(entry);
                                hairline_h(ui, p);
                                let row_hover = state_layer_hover(p, false);
                                let (_, resp) = ui.key(("model-list-opt", idx), |ui| {
                                    ui.row()
                                        .w_fill()
                                        .px(14.0)
                                        .py(9.0)
                                        .when(!is_in_use, |r| r.hover(|s| s.bg(row_hover)))
                                        .when(is_in_use, |r| r.opacity(0.72))
                                        .items_center()
                                        .gap(10.0)
                                        .children_with_response(|ui| {
                                            render_checkbox(ui, p, checked);
                                            ui.column().w_fill().min_w(0.0).gap(2.0).children(
                                                |ui| {
                                                    ui.row()
                                                        .w_fill()
                                                        .items_center()
                                                        .gap(6.0)
                                                        .children(|ui| {
                                                            label(
                                                                ui,
                                                                type_scale::BODY,
                                                                if checked {
                                                                    p.text_primary
                                                                } else {
                                                                    p.text_secondary
                                                                },
                                                                &entry.display_model,
                                                            )
                                                            .font_weight(weight(if checked {
                                                                500
                                                            } else {
                                                                400
                                                            }))
                                                            .truncate();
                                                            if is_in_use {
                                                                label(
                                                                    ui,
                                                                    type_scale::CAPTION,
                                                                    p.accent_text(),
                                                                    "当前默认",
                                                                );
                                                            }
                                                        });
                                                    if !meta_line.is_empty() {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_secondary,
                                                            &meta_line,
                                                        )
                                                        .truncate();
                                                    }
                                                },
                                            );
                                        })
                                });
                                if !is_in_use {
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() {
                                        if checked {
                                            state.shown.remove(&entry.id);
                                        } else {
                                            state.shown.insert(entry.id.clone());
                                        }
                                    }
                                }
                            }
                        });
                    });

                hairline_h(ui, p);
                ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                    if ui.button("取消").ghost().clicked() {
                        close_sheet = true;
                    }
                    if ui.button("保存").primary().clicked() {
                        let mut next = state.policy.clone();
                        let mut hidden: Vec<String> = state
                            .entries
                            .iter()
                            .filter(|entry| !state.shown.contains(&entry.id))
                            .map(|entry| entry.id.clone())
                            .collect();
                        for old in &state.policy.hidden_models {
                            if !state.entries.iter().any(|entry| entry.id == *old)
                                && !hidden.contains(old)
                            {
                                hidden.push(old.clone());
                            }
                        }
                        for entry in &state.entries {
                            if in_use.as_deref() == Some(entry.id.as_str()) {
                                hidden.retain(|id| id != &entry.id);
                            }
                        }
                        next.hidden_models = hidden;
                        next.picked_models = state.picked_only.then(|| {
                            state
                                .entries
                                .iter()
                                .filter(|entry| {
                                    state.shown.contains(&entry.id)
                                        || in_use.as_deref() == Some(entry.id.as_str())
                                })
                                .map(|entry| entry.id.clone())
                                .collect()
                        });
                        if state.is_claude {
                            next.tier_rows_hidden = state.tier_rows_hidden;
                            next.yolo_mode = state.yolo_mode;
                        }
                        save_policy = Some(next);
                        close_sheet = true;
                    }
                });
            });
    });
    if drawer.outside_clicked {
        close_sheet = true;
    }

    if let Some(policy) = save_policy {
        actions.push(AgentUiAction::ApplyModelList {
            plugin_id: state.plugin_id.clone(),
            policy,
        });
    }

    if close_sheet {
        with_agents_ui(|s| s.model_list_sheet = None);
    } else {
        with_agents_ui(|s| s.model_list_sheet = Some(state));
    }
    true
}
