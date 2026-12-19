use super::model_picker::ModelPickerEntry;
use super::sheets::{model_option_meta_line, render_drawer_header};
use super::{AgentUiAction, with_agents_ui};
use crate::agent_sync::AgentSyncPolicy;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, floating_page_drawer, hairline_h, label, pointer_on_hover,
    scroll_column, segmented_control, state_layer_hover, weight,
};
use crate::ui::motion::slide_over_progress;
use cpui::{Key, Ui};
use cpui_icons::IconName;
use std::collections::BTreeMap;

pub const TIER_MODELS: [(&str, &str); 4] = [
    ("opus", "Opus"),
    ("sonnet", "Sonnet"),
    ("haiku", "Haiku"),
    ("subagent", "子代理"),
];

#[derive(Clone)]
pub struct AgentTierSheetState {
    pub plugin_id: String,
    pub agent_name: String,
    pub policy: AgentSyncPolicy,
    pub entries: Vec<ModelPickerEntry>,
    pub active_tier: usize,
    pub filter: String,
    pub selected: BTreeMap<String, String>,
}

pub fn tier_models_summary(policy: &AgentSyncPolicy) -> String {
    let count = policy
        .tier_models
        .values()
        .filter(|v| !v.trim().is_empty())
        .count();
    if count == 0 {
        "自动跟随主模型".to_string()
    } else {
        format!("已单独指定 {count} 个档位")
    }
}

pub fn open_agent_tier_sheet_state(
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
    entries: Vec<ModelPickerEntry>,
) {
    let selected = policy
        .tier_models
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    with_agents_ui(|s| {
        s.tier_sheet = Some(AgentTierSheetState {
            plugin_id,
            agent_name,
            policy,
            entries,
            active_tier: 0,
            filter: String::new(),
            selected,
        });
    });
}

fn filtered_entries(state: &AgentTierSheetState) -> Vec<usize> {
    let terms: Vec<String> = state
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
            if terms.is_empty() {
                return Some(idx);
            }
            let hay = format!(
                "{} {} {} {}",
                entry.id.to_lowercase(),
                entry.display_model.to_lowercase(),
                entry.provider_id.to_lowercase(),
                entry.provider_label.to_lowercase(),
            );
            terms.iter().all(|t| hay.contains(t)).then_some(idx)
        })
        .collect()
}

pub fn render_agent_tier_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    allow_escape: bool,
    reduce_motion: bool,
    actions: &mut Vec<AgentUiAction>,
) -> bool {
    let is_open = with_agents_ui(|s| s.tier_sheet.is_some());
    let progress = slide_over_progress(ui, "agent-tier-sheet", is_open, reduce_motion);
    if !is_open || progress <= 0.0 {
        return false;
    }
    let Some(mut state) = with_agents_ui(|s| s.tier_sheet.clone()) else {
        return false;
    };

    let mut close_sheet = allow_escape && ui.take_key(Key::Escape);
    let mut save_policy: Option<AgentSyncPolicy> = None;
    let title = format!("选择 {} 档位模型", state.agent_name);
    let subtitle = "分别指定 Opus / Sonnet / Haiku 与子代理模型；未指定时跟随主模型。";

    let drawer = floating_page_drawer(ui, p, progress, |ui| {
        if render_drawer_header(ui, p, &title, subtitle) {
            close_sheet = true;
        }

        scroll_column(ui)
            .px(20.0)
            .pt(16.0)
            .pb(20.0)
            .gap(12.0)
            .children(|ui| {
                let labels: Vec<&str> = TIER_MODELS.iter().map(|(_, t)| *t).collect();
                if let Some(picked) = segmented_control(ui, p, &labels, state.active_tier) {
                    state.active_tier = picked;
                }
                let tier_key = TIER_MODELS
                    .get(state.active_tier)
                    .map(|(key, _)| *key)
                    .unwrap_or(TIER_MODELS[0].0);
                let current = state.selected.get(tier_key).cloned();

                ui.text_input(&mut state.filter)
                    .placeholder("搜索模型名称、ID 或供应商…");

                let indices = filtered_entries(&state);
                ui.column()
                    .w_fill()
                    .max_h(360.0)
                    .rounded(12.0)
                    .bg(c(p.surface_container))
                    .overflow_hidden()
                    .children(|ui| {
                        bounded_scroll_box(ui, 360.0).children(|ui| {
                            let auto_selected = current.is_none();
                            let auto_hover = state_layer_hover(p, auto_selected);
                            let (_, auto_resp) = ui
                                .row()
                                .w_fill()
                                .px(14.0)
                                .py(11.0)
                                .when(auto_selected, |r| r.bg(c(p.primary_container())))
                                .hover(|s| s.bg(auto_hover))
                                .items_center()
                                .justify_between()
                                .gap(10.0)
                                .children_with_response(|ui| {
                                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            if auto_selected {
                                                p.on_primary_container()
                                            } else {
                                                p.text_primary
                                            },
                                            "自动（跟随主模型）".to_string(),
                                        )
                                        .w_fill()
                                        .font_weight(weight(if auto_selected { 600 } else { 500 }));
                                    });
                                    if auto_selected {
                                        ui.icon(IconName::Check)
                                            .size(14.0)
                                            .text_color(c(p.on_primary_container()));
                                    }
                                });
                            pointer_on_hover(ui, &auto_resp);
                            if auto_resp.clicked() {
                                state.selected.remove(tier_key);
                            }

                            for entry_idx in indices {
                                let entry = &state.entries[entry_idx];
                                let selected = state.selected.get(tier_key).is_some_and(|id| {
                                    entry.matches_model_id(id) || id == &entry.id
                                });
                                hairline_h(ui, p);
                                let hover = state_layer_hover(p, selected);
                                let mut clicked = false;
                                ui.key(("tier-model", tier_key, entry.id.as_str()), |ui| {
                                    let (_, resp) = ui
                                        .row()
                                        .w_fill()
                                        .px(14.0)
                                        .py(11.0)
                                        .when(selected, |r| r.bg(c(p.primary_container())))
                                        .hover(|s| s.bg(hover))
                                        .items_center()
                                        .justify_between()
                                        .gap(10.0)
                                        .children_with_response(|ui| {
                                            ui.column().w_fill().min_w(0.0).gap(2.0).children(
                                                |ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        if selected {
                                                            p.on_primary_container()
                                                        } else {
                                                            p.text_primary
                                                        },
                                                        entry.display_model.as_str(),
                                                    )
                                                    .w_fill()
                                                    .font_weight(weight(if selected {
                                                        600
                                                    } else {
                                                        500
                                                    }));
                                                    let meta = model_option_meta_line(entry);
                                                    label(
                                                        ui,
                                                        type_scale::CAPTION,
                                                        if selected {
                                                            p.on_primary_container()
                                                        } else {
                                                            p.text_secondary
                                                        },
                                                        meta,
                                                    )
                                                    .w_fill();
                                                },
                                            );
                                            if selected {
                                                ui.icon(IconName::Check)
                                                    .size(14.0)
                                                    .text_color(c(p.on_primary_container()));
                                            }
                                        });
                                    pointer_on_hover(ui, &resp);
                                    clicked = resp.clicked();
                                });
                                if clicked {
                                    state
                                        .selected
                                        .insert(tier_key.to_string(), entry.id.clone());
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
                        next.tier_models = state
                            .selected
                            .iter()
                            .filter(|(_, v)| !v.trim().is_empty())
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect();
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
        actions.push(AgentUiAction::ApplyPolicy {
            plugin_id: state.plugin_id.clone(),
            policy,
        });
    }

    if close_sheet {
        with_agents_ui(|s| s.tier_sheet = None);
    } else {
        with_agents_ui(|s| s.tier_sheet = Some(state));
    }
    true
}
