//! In-page floating drawer for picking an AI tool's default model (matching the 520px
//! plugin inspector & request trace drawer style).

use cpui::{Key, Ui};
use cpui_icons::IconName;
use zenpie_api::ModelPolicyDto;

use super::model_picker::{
    AgentModelChoice, ModelPickerEntry, apply_agent_model_choice, resolve_model_entry,
};
use super::{AgentUiAction, keep_existing_model_label, with_agents_ui};
use crate::agent_sync::AgentSyncPolicy;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, floating_page_drawer, hairline_h, label, pointer_on_hover,
    scroll_column, state_layer_hover, weight,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ModelPickerFilter {
    #[default]
    All,
    CustomRoutes,
    DirectModels,
}

impl ModelPickerFilter {
    pub(super) const ALL_TABS: [(Self, &'static str); 3] = [
        (Self::All, "全部"),
        (Self::CustomRoutes, "自定义路由"),
        (Self::DirectModels, "直连模型"),
    ];

    pub(super) fn matches(self, entry: &ModelPickerEntry) -> bool {
        match self {
            Self::All => true,
            Self::CustomRoutes => entry.is_custom_route(),
            Self::DirectModels => !entry.is_custom_route(),
        }
    }
}

#[derive(Clone)]
pub(super) struct AgentDefaultModelSheetState {
    pub(super) plugin_id: String,
    pub(super) agent_name: String,
    pub(super) policy: AgentSyncPolicy,
    pub(super) model_policy: ModelPolicyDto,
    pub(super) gateway_default: Option<String>,
    pub(super) entries: Vec<ModelPickerEntry>,
    pub(super) source_filter: ModelPickerFilter,
    pub(super) filter: String,
    pub(super) custom_model: String,
}

impl AgentDefaultModelSheetState {
    pub(super) fn filtered_indices(&self) -> Vec<usize> {
        let query_terms: Vec<String> = self
            .filter
            .split_whitespace()
            .map(str::to_lowercase)
            .filter(|s| !s.is_empty())
            .collect();
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                if !self.source_filter.matches(entry) {
                    return None;
                }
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

    #[cfg(test)]
    pub(super) fn filtered_entries(&self) -> Vec<&ModelPickerEntry> {
        self.filtered_indices()
            .into_iter()
            .map(|idx| &self.entries[idx])
            .collect()
    }
}

pub(super) fn clear_agent_sheet_states() {
    with_agents_ui(|s| {
        s.model_sheet = None;
    });
}

pub(super) fn open_agent_model_sheet_state(
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
    model_policy: ModelPolicyDto,
    gateway_default: Option<String>,
    entries: Vec<ModelPickerEntry>,
) {
    let custom_model = if policy.sync_models {
        policy.default_model.clone().unwrap_or_default()
    } else {
        String::new()
    };
    with_agents_ui(|s| {
        s.model_sheet = Some(AgentDefaultModelSheetState {
            plugin_id,
            agent_name,
            policy,
            model_policy,
            gateway_default,
            entries,
            source_filter: ModelPickerFilter::All,
            filter: String::new(),
            custom_model,
        });
    });
}

fn render_drawer_header(ui: &mut Ui<'_>, p: &Palette, title: &str, subtitle: &str) -> bool {
    let mut close_clicked = false;
    ui.row()
        .w_fill()
        .px(20.0)
        .py(16.0)
        .items_start()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, title)
                    .font_weight(weight(600))
                    .w_fill();
                label(ui, type_scale::SUB, p.text_secondary, subtitle).w_fill();
            });
            if ui
                .button("关闭")
                .icon(IconName::Close)
                .ghost()
                .icon_only()
                .tooltip("关闭")
                .clicked()
            {
                close_clicked = true;
            }
        });
    hairline_h(ui, p);
    close_clicked
}

/// Concise secondary metadata line for a model picker option: only `id` (when distinct from display
/// name) and provider/remote-server label.
pub(super) fn model_option_meta_line(entry: &ModelPickerEntry) -> String {
    let mut parts = Vec::new();
    if !entry.id.is_empty() && entry.id != entry.display_model {
        parts.push(entry.id.as_str());
    }
    if !entry.provider_label.is_empty() {
        parts.push(entry.provider_label.as_str());
    }
    parts.join(" · ")
}

/// Render the per-agent default model picker as an in-page 520px floating drawer.
pub(super) fn render_agent_model_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    allow_escape: bool,
    actions: &mut Vec<AgentUiAction>,
) -> bool {
    let Some(mut state) = with_agents_ui(|s| s.model_sheet.clone()) else {
        return false;
    };

    let mut close_sheet = allow_escape && ui.take_key(Key::Escape);
    let mut picked_choice: Option<AgentModelChoice> = None;
    let title = format!("选择 {} 默认模型", state.agent_name);
    let subtitle = format!(
        "仅调整 {} 的默认模型，不影响其他工具或全局默认模型。",
        state.agent_name
    );

    let drawer = floating_page_drawer(ui, p, 0.0, 1.0, |ui| {
        if render_drawer_header(ui, p, &title, &subtitle) {
            close_sheet = true;
        }

        scroll_column(ui)
            .px(20.0)
            .pt(16.0)
            .pb(20.0)
            .gap(12.0)
            .children(|ui| {
                let outcome = render_agent_model_picker_body(ui, p, &mut state);
                if let Some(choice) = outcome.picked {
                    picked_choice = Some(choice);
                    close_sheet = true;
                }
                if outcome.cancelled {
                    close_sheet = true;
                }
            });
    });
    if drawer.outside_clicked {
        close_sheet = true;
    }

    if let Some(choice) = picked_choice {
        let (next_policy, next_mp) = apply_agent_model_choice(
            &state.plugin_id,
            &state.policy,
            &state.model_policy,
            state.gateway_default.as_deref(),
            &state.entries,
            choice,
        );
        actions.push(AgentUiAction::ApplyModelChoice {
            plugin_id: state.plugin_id.clone(),
            policy: next_policy,
            model_policy: (next_mp != state.model_policy).then_some(next_mp),
        });
    }

    if close_sheet {
        with_agents_ui(|s| s.model_sheet = None);
    } else {
        with_agents_ui(|s| s.model_sheet = Some(state));
    }
    true
}

pub(super) struct ModelPickerBodyOutcome {
    pub(super) picked: Option<AgentModelChoice>,
    pub(super) cancelled: bool,
    #[cfg(test)]
    pub(super) first_option_height: f32,
}

/// Inner body of the default model picker sheet (also exercised directly by offscreen tests).
pub(super) fn render_agent_model_picker_body(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut AgentDefaultModelSheetState,
) -> ModelPickerBodyOutcome {
    let mut picked: Option<AgentModelChoice> = None;
    let mut cancelled = false;
    #[cfg(test)]
    let mut first_option_height = 0.0_f32;

    let sync_models = state.policy.sync_models;
    let current = state
        .policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let filtered_indices = state.filtered_indices();

    let keep_existing_label = keep_existing_model_label(&state.agent_name);
    let keep_existing_selected = !sync_models;

    let follow_label = state
        .gateway_default
        .as_deref()
        .map(str::trim)
        .filter(|gw| !gw.is_empty())
        .and_then(|gw| resolve_model_entry(gw, &state.entries))
        .map(|found| format!("跟随路由默认模型（{}）", found.inline_label()));
    let follow_selected = sync_models && current.is_none() && follow_label.is_some();

    ui.column().w_fill().gap(12.0).children(|ui| {
        ui.text_input(&mut state.filter)
            .placeholder("搜索模型名称、ID 或供应商/服务器…");

        // Source filter pills: 全部 / 自定义路由 / 直连模型
        if !state.entries.is_empty() {
            let mut next_filter = state.source_filter;
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .children(|ui| {
                    for (tab, lbl) in ModelPickerFilter::ALL_TABS {
                        let active = state.source_filter == tab;
                        if provider_filter_pill(ui, p, lbl, active) {
                            next_filter = tab;
                        }
                    }
                });
            state.source_filter = next_filter;
        }

        // Scrollable 330px bounded model list
        ui.column()
            .w_fill()
            .max_h(330.0)
            .rounded(12.0)
            .bg(c(p.surface_container))
            .overflow_hidden()
            .children(|ui| {
                bounded_scroll_box(ui, 330.0).children(|ui| {
                    // Keep tool's existing model configuration (do not sync models)
                    let keep_hover = state_layer_hover(p, keep_existing_selected);
                    let (_, keep_resp) = ui
                        .row()
                        .w_fill()
                        .px(14.0)
                        .py(11.0)
                        .when(keep_existing_selected, |r| r.bg(c(p.primary_container())))
                        .hover(|s| s.bg(keep_hover))
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .children_with_response(|ui| {
                            ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    if keep_existing_selected {
                                        p.on_primary_container()
                                    } else {
                                        p.text_primary
                                    },
                                    &keep_existing_label,
                                )
                                .w_fill()
                                .font_weight(weight(
                                    if keep_existing_selected { 600 } else { 500 },
                                ));
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    if keep_existing_selected {
                                        p.on_primary_container()
                                    } else {
                                        p.text_secondary
                                    },
                                    "不同步模型配置，保留工具本地模型设置",
                                )
                                .w_fill();
                            });
                            if keep_existing_selected {
                                ui.icon(IconName::Check)
                                    .size(14.0)
                                    .text_color(c(p.on_primary_container()));
                            }
                        });
                    pointer_on_hover(ui, &keep_resp);
                    if keep_resp.clicked() {
                        picked = Some(AgentModelChoice::KeepExisting);
                    }

                    // Follow gateway default row (only shown when a valid enabled default route exists)
                    if let Some(follow_text) = &follow_label {
                        hairline_h(ui, p);
                        let follow_hover = state_layer_hover(p, follow_selected);
                        let (_, follow_resp) = ui
                            .row()
                            .w_fill()
                            .px(14.0)
                            .py(11.0)
                            .when(follow_selected, |r| r.bg(c(p.primary_container())))
                            .hover(|s| s.bg(follow_hover))
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .children_with_response(|ui| {
                                ui.column().w_fill().min_w(0.0).children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if follow_selected {
                                            p.on_primary_container()
                                        } else {
                                            p.text_primary
                                        },
                                        follow_text,
                                    )
                                    .w_fill()
                                    .font_weight(weight(if follow_selected { 600 } else { 500 }));
                                });
                                if follow_selected {
                                    ui.icon(IconName::Check)
                                        .size(14.0)
                                        .text_color(c(p.on_primary_container()));
                                }
                            });
                        pointer_on_hover(ui, &follow_resp);
                        if follow_resp.clicked() {
                            picked = Some(AgentModelChoice::FollowGatewayDefault);
                        }
                    }

                    if filtered_indices.is_empty() {
                        hairline_h(ui, p);
                        ui.row().w_fill().px(14.0).py(16.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "没有找到匹配的模型，可更换关键词或在下方手动填写模型 ID。",
                            );
                        });
                    } else {
                        for (idx, &entry_idx) in filtered_indices.iter().enumerate() {
                            let entry = &state.entries[entry_idx];
                            hairline_h(ui, p);
                            let is_selected = sync_models
                                && current.is_some_and(|cur| entry.matches_model_id(cur));
                            let meta_line = model_option_meta_line(entry);
                            let row_hover = state_layer_hover(p, is_selected);

                            let (_, resp) = ui.key(("model-opt", idx), |ui| {
                                ui.row()
                                    .w_fill()
                                    .px(14.0)
                                    .py(10.0)
                                    .when(is_selected, |r| r.bg(c(p.primary_container())))
                                    .hover(|s| s.bg(row_hover))
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children_with_response(|ui| {
                                        ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                if is_selected {
                                                    p.on_primary_container()
                                                } else {
                                                    p.text_primary
                                                },
                                                &entry.display_model,
                                            )
                                            .font_weight(weight(if is_selected {
                                                600
                                            } else {
                                                500
                                            }))
                                            .w_fill();
                                            if !meta_line.is_empty() {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    if is_selected {
                                                        p.on_primary_container()
                                                    } else {
                                                        p.text_secondary
                                                    },
                                                    &meta_line,
                                                )
                                                .w_fill();
                                            }
                                        });
                                        if is_selected {
                                            ui.icon(IconName::Check)
                                                .size(14.0)
                                                .text_color(c(p.on_primary_container()));
                                        }
                                    })
                            });
                            #[cfg(test)]
                            if idx == 0 {
                                first_option_height = resp.rect().h;
                            }
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() {
                                picked = Some(AgentModelChoice::Model(entry.id.clone()));
                            }
                        }
                    }
                });
            });

        // Manual custom model ID section
        hairline_h(ui, p);
        ui.column().w_fill().gap(8.0).children(|ui| {
            label(ui, type_scale::SUB, p.text_primary, "或手动指定模型 ID");
            let submitted = ui
                .text_input(&mut state.custom_model)
                .placeholder("手动填写模型 ID，或用 供应商/模型 指定来源")
                .submitted();
            let custom_trimmed = state.custom_model.trim();
            if submitted && !custom_trimmed.is_empty() {
                picked = Some(AgentModelChoice::Model(custom_trimmed.to_string()));
            }
            ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                if ui.button("取消").ghost().clicked() {
                    cancelled = true;
                }
                if ui
                    .button("使用此模型")
                    .primary()
                    .disabled(custom_trimmed.is_empty())
                    .clicked()
                {
                    picked = Some(AgentModelChoice::Model(custom_trimmed.to_string()));
                }
            });
        });
    });

    ModelPickerBodyOutcome {
        picked,
        cancelled,
        #[cfg(test)]
        first_option_height,
    }
}

fn provider_filter_pill(ui: &mut Ui<'_>, p: &Palette, text: &str, active: bool) -> bool {
    let hover = state_layer_hover(p, active);
    let (_, resp) = ui
        .row()
        .min_h(32.0)
        .px(14.0)
        .py(4.0)
        .rounded_full()
        .bg(c(if active {
            p.primary_container()
        } else {
            p.surface_container_high()
        }))
        .hover(|s| s.bg(hover))
        .items_center()
        .children_with_response(|ui| {
            label(
                ui,
                type_scale::SUB,
                if active {
                    p.on_primary_container()
                } else {
                    p.text_primary
                },
                text,
            )
            .font_weight(weight(if active { 600 } else { 500 }));
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}
