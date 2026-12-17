pub use desktop_widgets::ui::agents::*;

mod actions;
#[cfg(test)]
mod drawer_tests;
mod row;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod visual_tests;

use cpui::{Key, Ui};
use cpui_icons::IconName;
use actions::{agent_sync_fingerprint, resolve_agent_has_pending_changes};
use detail::{AgentDetailViewFlags, render_agent_detail_card};
use model_picker::{
    ModelPickerInput, build_model_picker_entries_for_router, resolve_model_entry,
};
use sections::{
    render_agent_rail_item, render_global_context_limit_section, render_global_strategy_strip,
    render_web_search_mode_section,
};
use sheets::{clear_agent_sheet_states, render_agent_model_sheet};
use super::ShellView;
use super::components::{
    c, empty_state_card, floating_page_drawer, hairline_h, hairline_v, label, page_header_bar,
    scroll_column, segmented_control, tonal_section, weight,
};
use super::models::resolve_router_engine_availability;
use super::models::route_catalog::effective_router_settings_value;
use crate::agent_sync::{
    AgentOwnershipMode, available_agent_models_with_keypools,
};
use crate::session::LiveAgentRow;
use crate::tokens::{sidebar_collapsed, size, type_scale};
pub(super) use crate::ui::key_sheet::format_context_tokens;

impl ShellView {
    
    pub(super) fn clear_agent_drawers(&mut self) {
        clear_agent_sheet_states();
        if let Some(live) = &mut self.live {
            live.agent_preview = None;
        }
    }

    
    
    pub(super) fn live_agents(&mut self, ui: &mut Ui<'_>) {
        #[cfg(test)]
        LAST_AGENTS_PROBE.with(|slot| *slot.borrow_mut() = AgentsLayoutProbe::default());

        let p = *self.palette();
        let mcp_enabled = self.is_mcp_enabled();
        let skills_enabled = self.is_skills_enabled();

        
        if let Some(live) = &mut self.live
            && let Some(target_pid) = live.pending_focus_agent.take()
        {
            with_agents_ui(|s| {
                s.selected_agent = Some(target_pid);
            });
        }

        if self.live.is_none() {
            ui.column()
                .fill()
                .bg(c(p.canvas))
                .p(24.0)
                .gap(16.0)
                .children(|ui| {
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            return;
        }

        let (selected_agent_pref, mut search_query, detail_tab) = with_agents_ui(|s| {
            (
                s.selected_agent.clone(),
                s.search_query.clone(),
                s.detail_tab,
            )
        });

        let viewport_w = ui.window_size().0;
        let effective_collapsed = self.sidebar_collapsed || sidebar_collapsed(viewport_w);
        let sidebar_w = if effective_collapsed {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_avail = (viewport_w - sidebar_w).max(320.0);
        let stack_panes = content_avail < 760.0;

        let allow_escape = !self.palette_open && !self.remote_sheet_open;
        let mut actions = Vec::new();
        let mut next_selected_agent: Option<String> = None;

        ui.column()
            .fill()
            .bg(c(p.canvas))
            .overflow_hidden()
            .children(|ui| {
                ui.column()
                    .fill()
                    .bg(c(p.canvas))
                    .overflow_hidden()
                    .children(|ui| {
                        let Some(live) = self.live.as_ref() else {
                            return;
                        };
                        let is_local = live.active_workspace.is_local();
                        let router_active = !resolve_router_engine_availability(
                            live.router_status.as_ref(),
                            live.local_plugins.as_ref(),
                        )
                        .is_blocked();
                        let effective_router_settings = effective_router_settings_value(
                            &live.router_config,
                            &live.router_settings,
                        );
                        let (gateway_default_model, _) = if router_active {
                            available_agent_models_with_keypools(
                                &effective_router_settings,
                                &live.provider_models,
                                Some(live.keypools.as_slice()),
                            )
                        } else {
                            (None, Vec::new())
                        };
                        let (detected_rows, inactive_rows) =
                            partition_installed_agent_rows(&live.agent_rows);

                        
                        
                        let selected_row: Option<&LiveAgentRow> = selected_agent_pref
                            .as_deref()
                            .and_then(|id| live.agent_rows.iter().find(|r| r.plugin_id == id))
                            .or_else(|| detected_rows.first().copied())
                            .or_else(|| inactive_rows.first().copied());

                        let selected_probe = selected_row.and_then(|sel| {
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
                            let has_pending = resolve_agent_has_pending_changes(live, sel);
                            Some(has_pending)
                        });

                        
                        if live.agent_rows.is_empty() {
                            ui.column()
                                .fill()
                                .p(24.0)
                                .gap(16.0)
                                .children(|ui| {
                                    if effective_collapsed {
                                        let (picked, sw_resp) =
                                            ui.row().items_center().children_with_response(|ui| {
                                                segmented_control(
                                                    ui,
                                                    &p,
                                                    &["工具配置", "默认策略"],
                                                    0,
                                                )
                                            });
                                        #[cfg(test)]
                                        LAST_AGENTS_PROBE.with(|slot| {
                                            slot.borrow_mut().collapsed_switcher_rect =
                                                Some(sw_resp.rect());
                                        });
                                        #[cfg(not(test))]
                                        let _ = sw_resp;
                                        if picked == Some(1) {
                                            actions.push(AgentUiAction::GotoDefaults);
                                        }
                                    }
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
                                });
                        } else {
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
                            let filtered_detected: Vec<&LiveAgentRow> =
                                detected_rows.iter().copied().filter(matches_query).collect();
                            let filtered_inactive: Vec<&LiveAgentRow> =
                                inactive_rows.iter().copied().filter(matches_query).collect();

                            
                            let catalog_entries =
                                build_model_picker_entries_for_router(ModelPickerInput {
                                    detailed_models: &live.detailed_models,
                                    provider_models: &live.provider_models,
                                    router_settings: &effective_router_settings,
                                    model_policy: &live.model_policy,
                                    agent_id: "",
                                    keypools: Some(live.keypools.as_slice()),
                                    peers: &live.peers,
                                    router_active,
                                });
                            let rail_subtitle_for = |row: &LiveAgentRow| -> String {
                                if !row.active {
                                    return "已停用".to_string();
                                }
                                if !row.detected {
                                    return "本机未安装".to_string();
                                }
                                if row.policy.mode == AgentOwnershipMode::Private {
                                    return "不接管".to_string();
                                }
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
                                        .map(|e| e.display_model.clone())
                                        .unwrap_or_else(|| mid.to_string()),
                                    None => "未选择模型".to_string(),
                                }
                            };

                            let render_rail_contents =
                                |ui: &mut Ui<'_>,
                                 search_query: &mut String,
                                 next_selected_agent: &mut Option<String>,
                                 actions: &mut Vec<AgentUiAction>| {
                                    
                                    ui.column().w_fill().p(10.0).gap(8.0).children(|ui| {
                                        ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                                            ui.row().w_fill().min_w(0.0).children(|ui| {
                                                ui.text_input(search_query)
                                                    .placeholder("搜索工具名称…")
                                                    .icon(IconName::Search)
                                                    .clearable()
                                                    .w_fill();
                                            });
                                            if is_local
                                                && ui
                                                    .button("重新检测")
                                                    .icon(IconName::Refresh)
                                                    .ghost()
                                                    .icon_only()
                                                    .tooltip("重新检测本机 AI 工具")
                                                    .clicked()
                                            {
                                                actions.push(AgentUiAction::Redetect);
                                            }
                                        });
                                        if effective_collapsed {
                                            let (picked, sw_resp) = ui
                                                .row()
                                                .w_fill()
                                                .items_center()
                                                .children_with_response(|ui| {
                                                    segmented_control(
                                                        ui,
                                                        &p,
                                                        &["工具配置", "默认策略"],
                                                        0,
                                                    )
                                                });
                                            #[cfg(test)]
                                            LAST_AGENTS_PROBE.with(|slot| {
                                                slot.borrow_mut().collapsed_switcher_rect =
                                                    Some(sw_resp.rect());
                                            });
                                            #[cfg(not(test))]
                                            let _ = sw_resp;
                                            if picked == Some(1) {
                                                actions.push(AgentUiAction::GotoDefaults);
                                            }
                                        }
                                    });
                                    hairline_h(ui, &p);

                                    let render_tool_list =
                                        |ui: &mut Ui<'_>,
                                         next_selected_agent: &mut Option<String>| {
                                            if filtered_detected.is_empty()
                                                && filtered_inactive.is_empty()
                                            {
                                                ui.row()
                                                    .w_fill()
                                                    .py(18.0)
                                                    .justify_center()
                                                    .children(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::SUB,
                                                            p.text_tertiary(),
                                                            "没有匹配的 AI 工具",
                                                        );
                                                    });
                                            } else {
                                                ui.column().w_fill().gap(4.0).children(|ui| {
                                                    for row in &filtered_detected {
                                                        let is_sel = selected_row.is_some_and(|s| {
                                                            s.plugin_id == row.plugin_id
                                                        });
                                                        let sub = rail_subtitle_for(row);
                                                        if render_agent_rail_item(
                                                            ui, &p, live, row, &sub, is_sel,
                                                        ) {
                                                            *next_selected_agent =
                                                                Some(row.plugin_id.clone());
                                                        }
                                                    }

                                                    if !filtered_inactive.is_empty() {
                                                        if !filtered_detected.is_empty() {
                                                            ui.row()
                                                                .w_fill()
                                                                .pt(8.0)
                                                                .pb(2.0)
                                                                .px(8.0)
                                                                .children(|ui| {
                                                                    label(
                                                                        ui,
                                                                        type_scale::CAPTION,
                                                                        p.text_tertiary(),
                                                                        format!(
                                                                            "未检测到或已停用（{}）",
                                                                            filtered_inactive.len()
                                                                        ),
                                                                    )
                                                                    .font_weight(weight(600));
                                                                });
                                                        }
                                                        for row in &filtered_inactive {
                                                            let is_sel =
                                                                selected_row.is_some_and(|s| {
                                                                    s.plugin_id == row.plugin_id
                                                                });
                                                            let sub = rail_subtitle_for(row);
                                                            if render_agent_rail_item(
                                                                ui, &p, live, row, &sub, is_sel,
                                                            ) {
                                                                *next_selected_agent =
                                                                    Some(row.plugin_id.clone());
                                                            }
                                                        }
                                                    }
                                                });
                                            }
                                        };

                                    if stack_panes {
                                        ui.column()
                                            .w_fill()
                                            .px(8.0)
                                            .py(8.0)
                                            .gap(4.0)
                                            .children(|ui| {
                                                render_tool_list(ui, next_selected_agent);
                                            });
                                    } else {
                                        scroll_column(ui).px(8.0).py(8.0).gap(4.0).children(|ui| {
                                            render_tool_list(ui, next_selected_agent);
                                        });
                                    }

                                    
                                    hairline_h(ui, &p);
                                    ui.row()
                                        .w_fill()
                                        .p(10.0)
                                        .items_center()
                                        .justify_between()
                                        .flex_wrap()
                                        .gap(6.0)
                                        .children(|ui| {
                                            if ui.button("+ 添加工具").outline().clicked() {
                                                actions.push(AgentUiAction::OpenPluginsMarketplace);
                                            }
                                            if ui.button("插件市场").ghost().clicked() {
                                                actions.push(AgentUiAction::OpenPluginsMarketplace);
                                            }
                                        });
                                };

                            let render_detail =
                                |ui: &mut Ui<'_>, actions: &mut Vec<AgentUiAction>| {
                                    let col = ui.column().w_fill().min_w(0.0).bg(c(p.canvas));
                                    let col = if stack_panes {
                                        col
                                    } else {
                                        col.h_fill().overflow_hidden()
                                    };
                                    col.children(|ui| {
                                        if let Some(sel) = selected_row {
                                            let aid = canonical_agent_id(&sel.plugin_id);
                                            let entries = build_model_picker_entries_for_router(
                                                ModelPickerInput {
                                                    detailed_models: &live.detailed_models,
                                                    provider_models: &live.provider_models,
                                                    router_settings: &effective_router_settings,
                                                    model_policy: &live.model_policy,
                                                    agent_id: &aid,
                                                    keypools: Some(live.keypools.as_slice()),
                                                    peers: &live.peers,
                                                    router_active,
                                                },
                                            );
                                            render_agent_detail_card(
                                                ui,
                                                &p,
                                                live,
                                                sel,
                                                entries,
                                                AgentDetailViewFlags {
                                                    gateway_default_model: gateway_default_model
                                                        .as_deref(),
                                                    mcp_enabled,
                                                    skills_enabled,
                                                    active_tab: detail_tab,
                                                    has_pending_changes: selected_probe
                                                        .unwrap_or(false),
                                                    fill_height: !stack_panes,
                                                },
                                                actions,
                                            );
                                        }
                                    });
                                };

                            if stack_panes {
                                scroll_column(ui).children(|ui| {
                                    let (_, rail_resp) = ui
                                        .column()
                                        .w_fill()
                                        .bg(c(p.surface_container))
                                        .children_with_response(|ui| {
                                            render_rail_contents(
                                                ui,
                                                &mut search_query,
                                                &mut next_selected_agent,
                                                &mut actions,
                                            );
                                        });
                                    #[cfg(test)]
                                    LAST_AGENTS_PROBE.with(|slot| {
                                        slot.borrow_mut().rail_rect = Some(rail_resp.rect());
                                    });
                                    #[cfg(not(test))]
                                    let _ = rail_resp;
                                    hairline_h(ui, &p);
                                    render_detail(ui, &mut actions);
                                });
                            } else {
                                ui.row()
                                    .fill()
                                    .bg(c(p.canvas))
                                    .overflow_hidden()
                                    .children(|ui| {
                                        ui.row().w(AGENT_RAIL_W + 1.0).h_fill().children(|ui| {
                                            let (_, rail_resp) = ui
                                                .column()
                                                .w(AGENT_RAIL_W)
                                                .h_fill()
                                                .bg(c(p.surface_container))
                                                .children_with_response(|ui| {
                                                    render_rail_contents(
                                                        ui,
                                                        &mut search_query,
                                                        &mut next_selected_agent,
                                                        &mut actions,
                                                    );
                                                });
                                            #[cfg(test)]
                                            LAST_AGENTS_PROBE.with(|slot| {
                                                slot.borrow_mut().rail_rect =
                                                    Some(rail_resp.rect());
                                            });
                                            #[cfg(not(test))]
                                            let _ = rail_resp;
                                            hairline_v(ui, &p);
                                        });
                                        render_detail(ui, &mut actions);
                                    });
                            }
                        }
                    });

            with_agents_ui(|s| {
                s.search_query = search_query;
                if let Some(pid) = next_selected_agent {
                    s.selected_agent = Some(pid);
                }
            });

            
            
            for action in actions.drain(..) {
                self.handle_agent_action(action);
            }

            let mut drawer_actions = Vec::new();
            let sheet_shown = render_agent_model_sheet(ui, &p, allow_escape, &mut drawer_actions);
            if !sheet_shown
                && let Some(live) = self.live.as_ref()
                && let Some(preview_state) = &live.agent_preview
            {
                if allow_escape && ui.take_key(Key::Escape) {
                    drawer_actions.push(AgentUiAction::ClosePreview);
                }
                let drawer = floating_page_drawer(ui, &p, 0.0, 1.0, |ui| {
                    drawer::render_agent_preview_drawer(
                        ui,
                        &p,
                        live,
                        preview_state,
                        &mut drawer_actions,
                    );
                });
                if drawer.outside_clicked {
                    drawer_actions.push(AgentUiAction::ClosePreview);
                }
            }
            for action in drawer_actions {
                self.handle_agent_action(action);
            }
        });
    }

    
    
    
    pub(super) fn live_agent_defaults(&mut self, ui: &mut Ui<'_>) {
        #[cfg(test)]
        LAST_AGENTS_PROBE.with(|slot| *slot.borrow_mut() = AgentsLayoutProbe::default());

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
                .children(|ui| {
                    page_header_bar(
                        ui,
                        &p,
                        "默认策略",
                        Some(
                            "统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略",
                        ),
                        |_| {},
                    );
                    tonal_section(ui, &p).p(20.0).children(|ui| {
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
            .children(|ui| {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let (detected_rows, _) = partition_installed_agent_rows(&live.agent_rows);
                let mut switch_to_tools = false;

                page_header_bar(
                    ui,
                    &p,
                    "默认策略",
                    Some("统一配置所有 AI 工具共享的上下文上限、默认联网搜索方式与批量接入策略；单个工具可在「工具配置」中单独覆盖"),
                    |ui| {
                        if effective_collapsed {
                            let (picked, sw_resp) =
                                ui.row().items_center().children_with_response(|ui| {
                                    segmented_control(ui, &p, &["工具配置", "默认策略"], 1)
                                });
                            #[cfg(test)]
                            LAST_AGENTS_PROBE.with(|slot| {
                                slot.borrow_mut().collapsed_switcher_rect = Some(sw_resp.rect());
                            });
                            #[cfg(not(test))]
                            let _ = sw_resp;
                            if picked == Some(0) {
                                switch_to_tools = true;
                            }
                        }
                    },
                );
                if switch_to_tools {
                    actions.push(AgentUiAction::GotoTools);
                }

                scroll_column(ui).pb(size::CONTENT_PAD.0).gap(16.0).children(|ui| {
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
