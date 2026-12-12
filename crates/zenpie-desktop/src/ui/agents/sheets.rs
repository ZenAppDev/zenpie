//! In-page floating drawers for editing global `AGENTS.md` rules and picking an AI tool's
//! default model (matching the 520px plugin inspector & request trace drawer style).

use std::collections::BTreeMap;

use cpui::{Key, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::ModelPolicyDto;

use super::model_picker::{ModelPickerEntry, apply_agent_model_choice, resolve_model_entry};
use super::{AGENTS_MD_TEMPLATE, format_context_tokens, with_agents_ui};
use crate::agent_sync::AgentSyncPolicy;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, floating_page_drawer, hairline_h, label, mono_text, pointer_on_hover,
    scroll_column, state_layer_hover, weight,
};

#[derive(Clone)]
pub(super) struct AgentsMdSheetState {
    pub(super) path_display: String,
    pub(super) content: String,
}

#[derive(Clone)]
pub(super) struct AgentDefaultModelSheetState {
    pub(super) plugin_id: String,
    pub(super) agent_name: String,
    pub(super) policy: AgentSyncPolicy,
    pub(super) model_policy: ModelPolicyDto,
    pub(super) gateway_default: Option<String>,
    pub(super) entries: Vec<ModelPickerEntry>,
    pub(super) selected_provider: Option<String>,
    pub(super) filter: String,
    pub(super) custom_model: String,
}

impl AgentDefaultModelSheetState {
    pub(super) fn provider_filters(&self) -> Vec<(String, String)> {
        let mut map = BTreeMap::new();
        for entry in &self.entries {
            if !entry.provider_id.is_empty() {
                let lbl = if entry.provider_label.is_empty() {
                    entry.provider_id.clone()
                } else {
                    entry.provider_label.clone()
                };
                map.entry(entry.provider_id.clone()).or_insert(lbl);
            }
        }
        map.into_iter().collect()
    }
}

pub(super) fn clear_agent_sheet_states() {
    with_agents_ui(|s| {
        s.agents_md_sheet = None;
        s.model_sheet = None;
    });
}

pub(super) fn open_agents_md_sheet_state(path_display: String, initial_content: String) {
    with_agents_ui(|s| {
        s.model_sheet = None;
        s.agents_md_sheet = Some(AgentsMdSheetState {
            path_display,
            content: initial_content,
        });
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
    let custom_model = policy.default_model.clone().unwrap_or_default();
    with_agents_ui(|s| {
        s.agents_md_sheet = None;
        s.model_sheet = Some(AgentDefaultModelSheetState {
            plugin_id,
            agent_name,
            policy,
            model_policy,
            gateway_default,
            entries,
            selected_provider: None,
            filter: String::new(),
            custom_model,
        });
    });
}

fn render_drawer_header(ui: &mut Ui<'_>, p: &Palette, title: &str, subtitle: &str) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let mut close_clicked = false;
    ui.row()
        .w_fill()
        .px(20.0)
        .py(16.0)
        .items_start()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            ui.column().w_fill().gap(4.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, title)
                    .font_weight(weight(600))
                    .truncate();
                label(ui, type_scale::SUB, p.text_secondary, subtitle).line_clamp(2);
            });
            let (_, close_resp) = ui
                .row()
                .size(28.0, 28.0)
                .rounded_full()
                .hover(|s| s.bg(hover_bg))
                .center()
                .children_with_response(|ui| {
                    ui.icon(IconName::Close)
                        .size(15.0)
                        .text_color(c(p.text_secondary));
                });
            pointer_on_hover(ui, &close_resp);
            if close_resp.clicked() {
                close_clicked = true;
            }
        });
    hairline_h(ui, p);
    close_clicked
}

/// Render the `AGENTS.md` global rules editor as an in-page 520px floating drawer.
pub(super) fn render_agents_md_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    tx: &UnboundedSender<Command>,
    allow_escape: bool,
) -> bool {
    let Some(mut state) = with_agents_ui(|s| s.agents_md_sheet.clone()) else {
        return false;
    };

    let mut close_sheet = allow_escape && ui.take_key(Key::Escape);
    let mut save_content: Option<String> = None;
    let subtitle = format!(
        "保存路径：{}（保存后可在工具列表中一键同步，或随多设备同步到其他电脑）",
        state.path_display
    );

    let _ = floating_page_drawer(ui, p, 0.0, 1.0, |ui| {
        if render_drawer_header(ui, p, "编辑全局AGENTS.md", &subtitle) {
            close_sheet = true;
        }

        scroll_column(ui)
            .px(20.0)
            .pt(16.0)
            .pb(20.0)
            .gap(12.0)
            .children(|ui| {
                ui.textarea(&mut state.content)
                    .h(380.0)
                    .mono()
                    .w_fill()
                    .placeholder(
                        "# Global Agent Instructions\n\n在这里输入所有 AI 工具通用的协作习惯与规则…",
                    );
            });

        hairline_h(ui, p);
        let is_empty = state.content.trim().is_empty();
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.row().items_center().children(|ui| {
                    if is_empty && ui.button("填入常用模板").outline().clicked() {
                        state.content = AGENTS_MD_TEMPLATE.to_string();
                    }
                });
                ui.row().items_center().gap(8.0).children(|ui| {
                    if ui.button("取消").ghost().clicked() {
                        close_sheet = true;
                    }
                    if ui.button("保存规则").primary().clicked() {
                        save_content = Some(state.content.clone());
                        close_sheet = true;
                    }
                });
            });
    });

    if let Some(content) = save_content {
        let _ = tx.send(Command::SaveGlobalRules { content });
    }
    if close_sheet {
        with_agents_ui(|s| s.agents_md_sheet = None);
    } else {
        with_agents_ui(|s| s.agents_md_sheet = Some(state));
    }
    true
}

/// Render the per-agent default model picker as an in-page 520px floating drawer.
pub(super) fn render_agent_model_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    tx: &UnboundedSender<Command>,
    allow_escape: bool,
) -> bool {
    let Some(mut state) = with_agents_ui(|s| s.model_sheet.clone()) else {
        return false;
    };

    let mut close_sheet = allow_escape && ui.take_key(Key::Escape);
    let mut picked_choice: Option<Option<String>> = None;
    let title = format!("选择 {} 默认模型", state.agent_name);
    let subtitle = format!(
        "仅调整 {} 的默认模型，不影响其他工具或全局默认模型。",
        state.agent_name
    );

    let _ = floating_page_drawer(ui, p, 0.0, 1.0, |ui| {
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

    if let Some(choice) = picked_choice {
        let (next_policy, next_mp) = apply_agent_model_choice(
            &state.plugin_id,
            &state.policy,
            &state.model_policy,
            state.gateway_default.as_deref(),
            &state.entries,
            choice,
        );
        let _ = tx.send(Command::SaveAgentSyncPolicy {
            plugin_id: state.plugin_id.clone(),
            policy: next_policy,
        });
        if next_mp != state.model_policy {
            let _ = tx.send(Command::SaveModelPolicy(next_mp));
        }
    }

    if close_sheet {
        with_agents_ui(|s| s.model_sheet = None);
    } else {
        with_agents_ui(|s| s.model_sheet = Some(state));
    }
    true
}

pub(super) struct ModelPickerBodyOutcome {
    pub(super) picked: Option<Option<String>>,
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
    let mut picked: Option<Option<String>> = None;
    let mut cancelled = false;
    #[cfg(test)]
    let mut first_option_height = 0.0_f32;

    let query_terms: Vec<String> = state
        .filter
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    let current = state
        .policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let provider_filters = state.provider_filters();
    let filtered: Vec<&ModelPickerEntry> = state
        .entries
        .iter()
        .filter(|entry| {
            if let Some(pid) = state.selected_provider.as_deref()
                && entry.provider_id != pid
            {
                return false;
            }
            if query_terms.is_empty() {
                return true;
            }
            let hay = format!(
                "{} {} {} {}",
                entry.id.to_lowercase(),
                entry.display_model.to_lowercase(),
                entry.provider_id.to_lowercase(),
                entry.provider_label.to_lowercase(),
            );
            query_terms.iter().all(|t| hay.contains(t))
        })
        .collect();

    let follow_label = match &state.gateway_default {
        Some(gw) => {
            if let Some(found) = resolve_model_entry(gw, &state.entries) {
                format!("跟随默认模型（{}）", found.inline_label())
            } else {
                format!("跟随默认模型（{gw}）")
            }
        }
        None => "跟随默认模型".to_string(),
    };
    let follow_selected = current.is_none();

    ui.column().w_fill().gap(12.0).children(|ui| {
        ui.text_input(&mut state.filter)
            .placeholder("搜索模型名称或供应商（如 claude / ZenMux）…");

        // Provider filter pills
        if !provider_filters.is_empty() {
            let mut next_provider = state.selected_provider.clone();
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .children(|ui| {
                    let all_active = state.selected_provider.is_none();
                    if provider_filter_pill(ui, p, "全部来源", all_active) {
                        next_provider = None;
                    }
                    for (pid, lbl) in &provider_filters {
                        let active = state.selected_provider.as_deref() == Some(pid.as_str());
                        if provider_filter_pill(ui, p, lbl, active) {
                            next_provider = Some(pid.clone());
                        }
                    }
                });
            state.selected_provider = next_provider;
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
                    // Follow gateway default row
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
                            label(
                                ui,
                                type_scale::SUB,
                                if follow_selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                &follow_label,
                            )
                            .w_fill()
                            .font_weight(weight(if follow_selected { 600 } else { 500 }))
                            .truncate();
                            if follow_selected {
                                ui.icon(IconName::Check)
                                    .size(14.0)
                                    .text_color(c(p.on_primary_container()));
                            }
                        });
                    pointer_on_hover(ui, &follow_resp);
                    if follow_resp.clicked() {
                        picked = Some(None);
                    }

                    if filtered.is_empty() {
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
                        for (idx, entry) in filtered.iter().enumerate() {
                            hairline_h(ui, p);
                            let is_selected =
                                current.is_some_and(|cur| entry.matches_model_id(cur));
                            let is_gw = state
                                .gateway_default
                                .as_deref()
                                .is_some_and(|gw| entry.matches_model_id(gw));

                            let mut meta_parts = Vec::new();
                            if !entry.provider_label.is_empty() {
                                meta_parts.push(entry.provider_label.clone());
                            }
                            if let Some(ctx) = entry.effective_context {
                                if entry.context_capped {
                                    meta_parts.push(format!(
                                        "{} 上下文（已限额）",
                                        format_context_tokens(ctx)
                                    ));
                                } else {
                                    meta_parts
                                        .push(format!("{} 上下文", format_context_tokens(ctx)));
                                }
                            }
                            if !entry.reasoning_efforts.is_empty() {
                                meta_parts
                                    .push(format!("{} 档思考强度", entry.reasoning_efforts.len()));
                            }
                            if is_gw {
                                meta_parts.push("当前默认".to_string());
                            }
                            let meta_line = meta_parts.join(" · ");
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
                                        ui.column().w_fill().gap(2.0).children(|ui| {
                                            mono_text(
                                                ui,
                                                if is_selected {
                                                    p.on_primary_container()
                                                } else {
                                                    p.text_primary
                                                },
                                                &entry.id,
                                            )
                                            .font_weight(weight(if is_selected {
                                                600
                                            } else {
                                                500
                                            }))
                                            .truncate();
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
                                                .truncate();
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
                                picked = Some(Some(entry.id.clone()));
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
            if submitted {
                picked = Some(Some(state.custom_model.clone()));
            }
            ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                if ui.button("取消").ghost().clicked() {
                    cancelled = true;
                }
                if ui.button("使用此模型").primary().clicked() {
                    picked = Some(Some(state.custom_model.clone()));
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
        .h(28.0)
        .px(12.0)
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
