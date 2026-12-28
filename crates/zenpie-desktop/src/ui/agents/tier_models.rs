use super::model_picker::ModelPickerEntry;
use super::sheets::{filter_model_entry_indices, model_option_meta_line, sheet_choice_row};
use super::{AgentUiAction, with_agents_ui};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, modal_footer_bar, modal_header_bar, modal_window_sized,
    scroll_column, segmented_control,
};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use desktop_model::agent_sync::AgentSyncPolicy;
use desktop_model::tokens::Palette;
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

pub fn render_agent_tier_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    allow_escape: bool,
    reduce_motion: bool,
    actions: &mut Vec<AgentUiAction>,
) -> bool {
    let is_open = with_agents_ui(|s| s.tier_sheet.is_some());
    let progress = modal_progress(ui, "agent-tier-sheet", is_open, reduce_motion);
    if !is_open || progress <= 0.0 {
        return false;
    }
    let Some(mut state) = with_agents_ui(|s| s.tier_sheet.take()) else {
        return false;
    };

    let mut close_sheet = false;
    let mut save_policy: Option<AgentSyncPolicy> = None;
    let title = format!("选择 {} 档位模型", state.agent_name);
    let subtitle = "分别指定 Opus / Sonnet / Haiku 与子代理模型；未指定时跟随主模型。";

    let modal = modal_window_sized(ui, p, 540.0, 620.0, progress, allow_escape, |ui| {
        if modal_header_bar(ui, p, &title, Some(subtitle)).clicked() {
            close_sheet = true;
        }

        scroll_column(ui)
            .px(20.0)
            .pt(16.0)
            .pb(16.0)
            .gap(12.0)
            .show(|ui| {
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

                let indices = filter_model_entry_indices(&state.entries, &state.filter, |_| true);
                ui.column()
                    .w_fill()
                    .max_h(360.0)
                    .rounded(12.0)
                    .bg(c(p.surface_container))
                    .overflow_hidden()
                    .show(|ui| {
                        bounded_scroll_box(ui, 360.0).show(|ui| {
                            if sheet_choice_row(
                                ui,
                                p,
                                current.is_none(),
                                false,
                                "自动（跟随主模型）",
                                None,
                                true,
                            ) {
                                state.selected.remove(tier_key);
                            }

                            for entry_idx in indices {
                                let entry = &state.entries[entry_idx];
                                let selected = state.selected.get(tier_key).is_some_and(|id| {
                                    entry.matches_model_id(id) || id == &entry.id
                                });
                                hairline_h(ui, p);
                                let meta = model_option_meta_line(entry);
                                let clicked =
                                    ui.key(("tier-model", tier_key, entry.id.as_str()), |ui| {
                                        sheet_choice_row(
                                            ui,
                                            p,
                                            selected,
                                            false,
                                            &entry.display_model,
                                            Some(&meta),
                                            true,
                                        )
                                    });
                                if clicked {
                                    state
                                        .selected
                                        .insert(tier_key.to_string(), entry.id.clone());
                                }
                            }
                        });
                    });
            });

        modal_footer_bar(ui, p, |ui| {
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
    if modal.should_close() {
        close_sheet = true;
    }

    if let Some(policy) = save_policy {
        actions.push(AgentUiAction::ApplyPolicy {
            plugin_id: state.plugin_id.clone(),
            policy,
        });
    }

    if !close_sheet {
        with_agents_ui(|s| s.tier_sheet = Some(state));
    }
    true
}
