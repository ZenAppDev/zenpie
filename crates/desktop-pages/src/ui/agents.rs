use crate::ui::components::ContainerDynExt;
pub use desktop_widgets::ui::agents::*;

mod actions;
mod row;
#[cfg(test)]
mod tests;

use super::ShellView;
use super::components::{
    c, c_alpha, dot, empty_state_card, filter_chip, label, modal_window_sized, padded_page,
    page_header_bar, pointer_on_hover, scroll_column, segmented_control, state_layer_hover,
    status_pill, tonal_section, weight,
};
use super::models::resolve_router_engine_availability;
use super::models::route_catalog::effective_router_settings_value;
use crate::agent_labels::AgentModelSupport;
use crate::agent_sync::{AgentOwnershipMode, available_agent_models_with_keypools};
use crate::pages::Status;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
pub(super) use crate::ui::key_sheet::format_context_tokens;
use crate::ui::motion::modal_progress;
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::plugin_icon_badge;
use actions::{agent_sync_fingerprint, resolve_agent_has_pending_changes};
use attribution::render_agent_attribution_sheet;
use cpui::Ui;
use cpui_icons::IconName;
use detail::{AgentDetailViewFlags, render_agent_detail_card};
use model_list::render_agent_model_list_sheet;
use model_picker::{ModelPickerInput, build_model_picker_entries_for_router, resolve_model_entry};
use sections::{
    render_global_context_limit_section, render_global_strategy_strip,
    render_web_search_mode_section,
};
use sheets::{clear_agent_sheet_states, render_agent_model_sheet};
use tier_models::render_agent_tier_sheet;

fn render_agent_grid_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    subtitle: &str,
) -> bool {
    let display_name = friendly_tool_name(&row.plugin_id, &row.name);
    let hover_bg = state_layer_hover(p, false);
    let (pill_st, pill_lbl) = if !row.active {
        (Status::Idle, "已停用")
    } else if !row.detected {
        (Status::Idle, "本机未安装")
    } else if row.policy.mode == AgentOwnershipMode::FullTakeover
        && row.private_state.has_any_private()
    {
        (Status::Warn, "覆盖本地")
    } else if row.policy.mode == AgentOwnershipMode::Private {
        (Status::Idle, "未接管")
    } else {
        (Status::Ok, "已接管")
    };
    let dot_st = if !row.active || !row.detected || row.policy.mode == AgentOwnershipMode::Private {
        Status::Idle
    } else {
        Status::Ok
    };

    let (_, resp) = ui
        .column()
        .w_fill()
        .min_w(0.0)
        .p(16.0)
        .gap(10.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.elevated))
        .border(1.0, c(p.hairline))
        .hover(|s| s.bg(hover_bg))
        .show_with_response(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(10.0)
                .show(|ui| {
                    ui.row().min_w(0.0).items_center().gap(10.0).show(|ui| {
                        plugin_icon_badge(
                            ui,
                            p,
                            &row.plugin_id,
                            live.plugin_icon_svg(&row.plugin_id),
                            IconName::Terminal,
                            36.0,
                            19.0,
                        );
                        ui.column().min_w(0.0).gap(2.0).show(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, &display_name)
                                .font_weight(weight(600))
                                .truncate();
                            ui.row().items_center().gap(5.0).show(|ui| {
                                dot(ui, p, dot_st);
                                label(ui, type_scale::CAPTION, p.text_secondary, subtitle)
                                    .truncate();
                            });
                        });
                    });
                    status_pill(ui, p, pill_st, pill_lbl);
                });
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

impl ShellView {
    pub(super) fn clear_agent_sheets(&mut self) {
        with_agents_ui(|s| {
            s.modal_agent = None;
        });
        clear_agent_sheet_states();
    }

    pub(super) fn live_agents(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();

        if let Some(live) = &mut self.live
            && let Some(target_pid) = live.pending_focus_agent.take()
        {
            with_agents_ui(|s| {
                s.modal_agent = Some(target_pid);
            });
        }

        if self.live.is_none() {
            padded_page(ui).gap(16.0).show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "AI 工具",
                    Some("点击任意 AI 工具卡片，在对话框中配置模型、MCPs、技能与同步策略"),
                    |_| {},
                );
                tonal_section(ui, &p).p(20.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
            return;
        }

        let (modal_agent_pref, mut filter_idx, mut search_query, detail_tab, sub_sheet_open) =
            with_agents_ui(|s| {
                (
                    s.modal_agent.clone(),
                    s.filter_idx,
                    s.search_query.clone(),
                    s.detail_tab,
                    s.model_sheet.is_some()
                        || s.model_list_sheet.is_some()
                        || s.tier_sheet.is_some()
                        || s.attribution_sheet.is_some(),
                )
            });

        let viewport_w = ui.window_size().0;
        let cols = grid_columns(viewport_w) as u32;
        let allow_escape = !self.palette_open && !self.remote_sheet_open;
        let allow_detail_escape = allow_escape && !sub_sheet_open;
        let reduce_motion = self.reduce_motion();
        let mut actions = Vec::new();
        let mut open_modal_agent: Option<String> = None;
        let mut close_modal = false;

        ui.column()
            .fill()
            .bg(c(p.canvas))
            .overflow_hidden()
            .show(|ui| {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let is_local = live.active_workspace.is_local();
                let router_active = !resolve_router_engine_availability(
                    live.router_status.as_ref(),
                    live.local_plugins.as_ref(),
                )
                .is_blocked();
                let effective_router_settings =
                    effective_router_settings_value(&live.router_config, &live.router_settings);
                let (gateway_default_model, _) = if router_active {
                    available_agent_models_with_keypools(
                        &effective_router_settings,
                        &live.provider_models,
                        Some(live.keypools.as_slice()),
                    )
                } else {
                    (None, Vec::new())
                };
                let (detected_rows, inactive_rows) = partition_installed_agent_rows(&live.agent_rows);

                let modal_row: Option<&LiveAgentRow> = modal_agent_pref
                    .as_deref()
                    .and_then(|id| live.agent_rows.iter().find(|r| r.plugin_id == id));

                let modal_probe = modal_row.and_then(|sel| {
                    if !sel.active || !sel.detected {
                        return None;
                    }
                    if sel.policy.mode == AgentOwnershipMode::Private {
                        return Some(false);
                    }
                    let fp = agent_sync_fingerprint(live, sel);
                    if is_local {
                        let already_checked = live
                            .agent_pending_changes
                            .get(&sel.plugin_id)
                            .is_some_and(|&(checked_fp, _)| checked_fp == fp);
                        let already_probed = with_agents_ui(|s| {
                            s.pending_probed.get(&sel.plugin_id).copied() == Some(fp)
                        });
                        if !already_checked && !already_probed {
                            with_agents_ui(|s| {
                                s.pending_probed.insert(sel.plugin_id.clone(), fp);
                            });
                            actions.push(AgentUiAction::ProbePending {
                                plugin_id: sel.plugin_id.clone(),
                                policy: sel.policy.clone(),
                                fingerprint: fp,
                            });
                        }
                    }
                    Some(resolve_agent_has_pending_changes(live, sel))
                });

                let catalog_entries = build_model_picker_entries_for_router(ModelPickerInput {
                    detailed_models: &live.detailed_models,
                    provider_models: &live.provider_models,
                    router_settings: &effective_router_settings,
                    model_policy: &live.model_policy,
                    agent_id: "",
                    keypools: Some(live.keypools.as_slice()),
                    peers: &live.peers,
                    router_active,
                });
                let subtitle_for = |row: &LiveAgentRow| -> String {
                    if !row.active {
                        return "已停用".to_string();
                    }
                    if !row.detected {
                        return "本机未安装".to_string();
                    }
                    if row.policy.mode == AgentOwnershipMode::Private {
                        return "未接管".to_string();
                    }
                    match row.capabilities.model_support {
                        AgentModelSupport::None => {
                            let mut dims = Vec::new();
                            if mcp_enabled && row.capabilities.supports_mcp && row.policy.sync_mcp {
                                dims.push("MCPs");
                            }
                            if skills_enabled && row.policy.sync_skills {
                                dims.push("技能");
                            }
                            if row.rules_support.global_path.is_some() && row.policy.sync_rules {
                                dims.push("规则");
                            }
                            if dims.is_empty() {
                                "不接入模型".to_string()
                            } else {
                                dims.join(" · ")
                            }
                        }
                        AgentModelSupport::Manual => "手动配置模型".to_string(),
                        AgentModelSupport::Sync => {
                            if !row.policy.sync_models {
                                return "保持原有模型配置".to_string();
                            }
                            let pinned = row
                                .policy
                                .default_model
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let eff = pinned.or(gateway_default_model.as_deref());
                            match eff {
                                Some(mid) => resolve_model_entry(mid, &catalog_entries)
                                    .map(|e| {
                                        desktop_model::model_names::display_model_name(
                                            &e.display_model,
                                        )
                                    })
                                    .unwrap_or_else(|| {
                                        desktop_model::model_names::display_model_name(mid)
                                    }),
                                None => "未选择模型".to_string(),
                            }
                        }
                    }
                };

                padded_page(ui).gap(14.0).show(|ui| {
                    page_header_bar(
                        ui,
                        &p,
                        "AI 工具",
                        Some("点击任意 AI 工具卡片，在对话框中配置模型、MCPs、技能与同步策略"),
                        |ui| {
                            if is_local
                                && ui
                                    .button("重新检测")
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .clicked()
                            {
                                actions.push(AgentUiAction::Redetect);
                            }
                            if ui
                                .button("+ 添加 AI 工具")
                                .primary()
                                .clicked()
                            {
                                actions.push(AgentUiAction::OpenPluginsMarketplace);
                            }
                        },
                    );

                    if live.agent_rows.is_empty() {
                        empty_state_card(
                            ui,
                            &p,
                            IconName::Wrench,
                            "还没有已安装的 AI 工具插件",
                            "前往插件管理安装所需 AI 工具接入插件，即可一键同步模型、MCPs 与全局规则。",
                            |ui| {
                                if ui.button("浏览 AI 工具插件").primary().clicked() {
                                    actions.push(AgentUiAction::OpenPluginsMarketplace);
                                }
                            },
                        );
                        return;
                    }

                    let q_lower = search_query.trim().to_ascii_lowercase();
                    let matches_query = |r: &&LiveAgentRow| -> bool {
                        if q_lower.is_empty() {
                            return true;
                        }
                        let friendly = friendly_tool_name(&r.plugin_id, &r.name);
                        friendly.to_ascii_lowercase().contains(&q_lower)
                            || r.plugin_id.to_ascii_lowercase().contains(&q_lower)
                            || r.name.to_ascii_lowercase().contains(&q_lower)
                    };
                    let filtered_detected: Vec<&LiveAgentRow> = detected_rows
                        .iter()
                        .copied()
                        .filter(matches_query)
                        .filter(|r| match filter_idx {
                            2 => r.policy.mode != AgentOwnershipMode::Private,
                            3 => false,
                            _ => true,
                        })
                        .collect();
                    let filtered_inactive: Vec<&LiveAgentRow> = inactive_rows
                        .iter()
                        .copied()
                        .filter(matches_query)
                        .filter(|_| matches!(filter_idx, 0 | 3))
                        .collect();
                    let taken_over_count = detected_rows
                        .iter()
                        .filter(|r| r.policy.mode != AgentOwnershipMode::Private)
                        .count();

                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .show(|ui| {
                            let chips = [
                                format!("全部 ({})", live.agent_rows.len()),
                                format!("已检测 ({})", detected_rows.len()),
                                format!("已接管 ({taken_over_count})"),
                                format!("未安装/停用 ({})", inactive_rows.len()),
                            ];
                            ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                for (idx, text) in chips.iter().enumerate() {
                                    if filter_chip(ui, &p, text, filter_idx == idx).clicked() {
                                        filter_idx = idx;
                                    }
                                }
                            });

                            ui.row()
                                .w(260.0)
                                .h(34.0)
                                .px(12.0)
                                .gap(6.0)
                                .rounded_full()
                                .bg(c(p.surface_container))
                                .border(1.0, c_alpha(p.hairline, 0.85))
                                .items_center()
                                .show(|ui| {
                                    ui.icon(IconName::Search)
                                        .size(13.0)
                                        .text_color(c(p.text_tertiary));
                                    ui.text_input(&mut search_query)
                                        .placeholder("搜索 AI 工具名称…")
                                        .w_fill()
                                        .unframed();
                                });
                        });

                    scroll_column(ui).gap(16.0).show(|ui| {
                        if filtered_detected.is_empty() && filtered_inactive.is_empty() {
                            empty_state_card(
                                ui,
                                &p,
                                IconName::Search,
                                "没有匹配的 AI 工具",
                                "请尝试更换筛选条件或清空搜索关键词。",
                                |_| {},
                            );
                            return;
                        }

                        if !filtered_detected.is_empty() {
                            ui.grid_cols(cols)
                                .w_fill()
                                .gap(size::GRID_GAP)
                                .items_stretch()
                                .show(|ui| {
                                    for row in &filtered_detected {
                                        let sub = subtitle_for(row);
                                        ui.key(row.plugin_id.as_str(), |ui| {
                                            if render_agent_grid_card(ui, &p, live, row, &sub) {
                                                open_modal_agent = Some(row.plugin_id.clone());
                                            }
                                        });
                                    }
                                });
                        }

                        if !filtered_inactive.is_empty() {
                            ui.column().w_fill().gap(10.0).show(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_tertiary,
                                    format!("未检测到或已停用（{}）", filtered_inactive.len()),
                                )
                                .font_weight(weight(600));
                                ui.grid_cols(cols)
                                    .w_fill()
                                    .gap(size::GRID_GAP)
                                    .items_stretch()
                                    .show(|ui| {
                                        for row in &filtered_inactive {
                                            let sub = subtitle_for(row);
                                            ui.key(row.plugin_id.as_str(), |ui| {
                                                if render_agent_grid_card(ui, &p, live, row, &sub) {
                                                    open_modal_agent = Some(row.plugin_id.clone());
                                                }
                                            });
                                        }
                                    });
                            });
                        }
                    });
                });

                if let Some(sel) = modal_row {
                    let progress =
                        modal_progress(ui, "agent-detail-modal", true, reduce_motion);
                    let aid = canonical_agent_id(&sel.plugin_id);
                    let entries = build_model_picker_entries_for_router(ModelPickerInput {
                        detailed_models: &live.detailed_models,
                        provider_models: &live.provider_models,
                        router_settings: &effective_router_settings,
                        model_policy: &live.model_policy,
                        agent_id: &aid,
                        keypools: Some(live.keypools.as_slice()),
                        peers: &live.peers,
                        router_active,
                    });
                    let modal = modal_window_sized(
                        ui,
                        &p,
                        780.0,
                        700.0,
                        progress,
                        allow_detail_escape,
                        |ui| {
                            render_agent_detail_card(
                                ui,
                                &p,
                                live,
                                sel,
                                entries,
                                AgentDetailViewFlags {
                                    gateway_default_model: gateway_default_model.as_deref(),
                                    mcp_enabled,
                                    skills_enabled,
                                    active_tab: detail_tab,
                                    has_pending_changes: modal_probe.unwrap_or(false),
                                    fill_height: true,
                                },
                                &mut actions,
                            );
                        },
                    );
                    if modal.should_close() && !sub_sheet_open {
                        close_modal = true;
                    }
                }
            });

        with_agents_ui(|s| {
            s.filter_idx = filter_idx;
            s.search_query = search_query;
            if close_modal {
                s.modal_agent = None;
            }
            if let Some(pid) = open_modal_agent {
                s.modal_agent = Some(pid);
            }
        });

        for action in actions.drain(..) {
            self.handle_agent_action(action);
        }

        let mut sheet_actions = Vec::new();
        render_agent_model_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        render_agent_model_list_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        render_agent_tier_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        render_agent_attribution_sheet(ui, &p, allow_escape, reduce_motion, &mut sheet_actions);
        for action in sheet_actions {
            self.handle_agent_action(action);
        }
    }

    pub(super) fn live_agent_defaults(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();
        let viewport_w = ui.window_size().0;
        let effective_collapsed = self.sidebar_collapsed || sidebar_collapsed(viewport_w);
        let sidebar_w = if effective_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_avail = (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1).max(320.0);

        if self.live.is_none() {
            ui.column()
                .w_fill()
                .h_fill()
                .pt(size::CONTENT_PAD.0)
                .px(size::CONTENT_PAD.1)
                .gap(16.0)
                .show(|ui| {
                    page_header_bar(
                        ui,
                        &p,
                        "默认策略",
                        Some(
                            "统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略",
                        ),
                        |_| {},
                    );
                    tonal_section(ui, &p).p(20.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            return;
        }

        let mut actions = Vec::new();
        ui.column()
            .fill()
            .overflow_hidden()
            .pt(size::CONTENT_PAD.0)
            .px(size::CONTENT_PAD.1)
            .gap(16.0)
            .show(|ui| {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let (detected_rows, _) = partition_installed_agent_rows(&live.agent_rows);
                let mut switch_to_tools = false;

                page_header_bar(
                    ui,
                    &p,
                    "默认策略",
                    Some("统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略；单个 AI 工具可在「工具配置」中单独覆盖"),
                    |ui| {
                        if effective_collapsed {
                            let picked = ui.row().items_center().show_ret(|ui| {
                                segmented_control(ui, &p, &["工具配置", "默认策略"], 1)
                            });
                            if picked == Some(0) {
                                switch_to_tools = true;
                            }
                        }
                    },
                );
                if switch_to_tools {
                    actions.push(AgentUiAction::GotoTools);
                }

                scroll_column(ui).pb(size::CONTENT_PAD.0).gap(16.0).show(|ui| {
                    render_global_context_limit_section(
                        ui,
                        &p,
                        live,
                        &detected_rows,
                        &mut actions,
                    );
                    render_web_search_mode_section(ui, &p, live, content_avail, &mut actions);
                    render_global_strategy_strip(
                        ui,
                        &p,
                        &detected_rows,
                        mcp_enabled,
                        skills_enabled,
                        &mut actions,
                    );
                });
            });

        for action in actions {
            self.handle_agent_action(action);
        }
    }
}
pub use desktop_widgets::ui::agents::model_picker;
