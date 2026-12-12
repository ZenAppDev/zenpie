//! Left rail tool row and global policy sections rendered on the `AI 工具` page.

use cpui::Ui;

use super::model_picker::{build_model_picker_entries_for_router, resolve_model_entry};
use super::{
    AGENT_WEB_SEARCH_MODES, AgentUiAction, GLOBAL_CONTEXT_LIMIT_PRESETS, canonical_agent_id,
    friendly_tool_name, with_agents_ui,
};
use crate::agent_sync::AgentOwnershipMode;
use crate::pages::Status;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, label, mono_text, pointer_on_hover, segmented_control, state_layer_hover, status_pill,
    tonal_section, weight,
};
use crate::ui::key_sheet::sheet_error_box;
use crate::ui::models::route_catalog::{
    format_context_input_value, matches_context_preset, parse_context_tokens_input,
};
use crate::ui::models::{RouterEngineAvailability, resolve_router_engine_availability};
use crate::ui::state::{LiveMatrix, format_bytes};

/// Derive a representative global default policy summary from the active detected agents.
fn derive_global_policy_defaults(
    detected_rows: &[&LiveAgentRow],
) -> (AgentOwnershipMode, bool, bool, bool, bool) {
    if detected_rows.is_empty() {
        return (AgentOwnershipMode::Merge, true, true, true, true);
    }
    let first = &detected_rows[0].policy;
    let mode = if detected_rows.iter().all(|r| r.policy.mode == first.mode) {
        first.mode
    } else {
        AgentOwnershipMode::Merge
    };
    let sync_models = detected_rows.iter().any(|r| r.policy.sync_models);
    let sync_mcp = detected_rows.iter().any(|r| r.policy.sync_mcp);
    let sync_skills = detected_rows.iter().any(|r| r.policy.sync_skills);
    let sync_rules = detected_rows
        .iter()
        .filter(|r| r.rules_support.global_path.is_some())
        .any(|r| r.policy.sync_rules);
    (mode, sync_models, sync_mcp, sync_skills, sync_rules)
}

/// Warning banner shown when the core `router` plugin is missing or disabled.
pub(super) fn render_agent_router_missing_banner(
    ui: &mut Ui<'_>,
    p: &Palette,
    availability: &RouterEngineAvailability,
    actions: &mut Vec<AgentUiAction>,
) {
    let (pill, title, detail, primary_lbl, primary_act, secondary) = match availability {
        RouterEngineAvailability::Disabled {
            id,
            host,
            needs_confirm,
        } => (
            if *needs_confirm {
                "待确认权限"
            } else {
                "已停用"
            },
            format!("路由核心组件（{id}）当前未启用，已锁定工具模型配置"),
            "未启用核心路由组件时无法为 AI 工具选择默认模型；启用智能路由核心组件后即可配置并同步模型。",
            if *needs_confirm {
                "前往插件管理"
            } else {
                "立即启用"
            },
            if *needs_confirm {
                AgentUiAction::OpenCorePlugins
            } else {
                AgentUiAction::EnableRouterPlugin {
                    id: id.clone(),
                    host: *host,
                }
            },
            (!*needs_confirm).then_some(("插件管理", AgentUiAction::OpenCorePlugins)),
        ),
        _ => (
            "未安装",
            "未安装智能路由核心组件（router-core），已锁定工具模型配置".to_string(),
            "请先在「插件管理 · 插件市场」安装并启用官方智能路由核心组件，之后即可为各款 AI 工具选择与同步默认模型。",
            "前往插件市场安装",
            AgentUiAction::OpenRouterMarketplace,
            None,
        ),
    };
    tonal_section(ui, p)
        .p(14.0)
        .flex_row()
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    dot(ui, p, Status::Warn);
                    label(ui, type_scale::BODY, p.text_primary, &title).font_weight(weight(600));
                    status_pill(ui, p, Status::Warn, pill);
                });
                label(ui, type_scale::SUB, p.text_secondary, detail).w_fill();
            });
            ui.row().items_center().gap(6.0).children(|ui| {
                if let Some((sec_lbl, sec_act)) = secondary
                    && ui.button(sec_lbl).outline().clicked()
                {
                    actions.push(sec_act);
                }
                if ui.button(primary_lbl).primary().clicked() {
                    actions.push(primary_act);
                }
            });
        });
}

/// Web search mode card (`默认联网搜索方式`) positioned directly above `默认接入策略`.
pub(super) fn render_web_search_mode_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    actions: &mut Vec<AgentUiAction>,
) {
    let ws_idx = AGENT_WEB_SEARCH_MODES
        .iter()
        .position(|(m, _)| *m == live.web_search_policy.mode)
        .unwrap_or(0);
    let ws_labels: [&str; 4] = AGENT_WEB_SEARCH_MODES.map(|(_, l)| l);

    tonal_section(ui, p)
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "默认联网搜索方式");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "自动模式优先使用模型自带联网搜索，不支持时自动切换到已启用的搜索工具。",
                        );
                    });
                    if let Some(idx) = segmented_control(ui, p, &ws_labels, ws_idx)
                        && let Some((mode, _)) = AGENT_WEB_SEARCH_MODES.get(idx).copied()
                    {
                        actions.push(AgentUiAction::SetWebSearchMode(mode));
                    }
                });
        });
}

/// Bottom default integration policy card (`默认接入策略`).
pub(super) fn render_global_strategy_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    detected_rows: &[&LiveAgentRow],
    mcp_enabled: bool,
    skills_enabled: bool,
    actions: &mut Vec<AgentUiAction>,
) {
    let (mode, mut sync_models, mut sync_mcp, mut sync_skills, mut sync_rules) =
        derive_global_policy_defaults(detected_rows);
    let mut next_mode = match mode {
        AgentOwnershipMode::FullTakeover => AgentOwnershipMode::FullTakeover,
        _ => AgentOwnershipMode::Merge,
    };
    let mode_idx = usize::from(next_mode == AgentOwnershipMode::FullTakeover);
    let mut changed = false;

    tonal_section(ui, p)
        .px(18.0)
        .py(14.0)
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_baseline()
                .gap(10.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "默认接入策略");
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "修改后将一键应用到已启用的 AI 工具，也可在上方各工具详情中单独覆盖",
                    );
                });

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(14.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "接入范围");
                            if ui.checkbox(&mut sync_models, "模型配置").changed() {
                                changed = true;
                            }
                            if mcp_enabled && ui.checkbox(&mut sync_mcp, "MCPs").changed() {
                                changed = true;
                            }
                            if skills_enabled && ui.checkbox(&mut sync_skills, "技能库").changed()
                            {
                                changed = true;
                            }
                            if ui.checkbox(&mut sync_rules, "AGENTS.md").changed() {
                                changed = true;
                            }
                        });

                    ui.row().items_center().gap(10.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "接入方式");
                        if let Some(idx) =
                            segmented_control(ui, p, &["合并本地", "覆盖本地"], mode_idx)
                        {
                            next_mode = if idx == 1 {
                                AgentOwnershipMode::FullTakeover
                            } else {
                                AgentOwnershipMode::Merge
                            };
                            changed = true;
                        }
                    });
                });
        });

    if changed {
        actions.push(AgentUiAction::ApplyGlobalDefaults {
            mode: next_mode,
            sync_models,
            sync_mcp,
            sync_skills,
            sync_rules,
        });
    }
}

/// Compact selectable item in the left AI tools rail.
pub(super) fn render_agent_rail_item(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    selected: bool,
) -> bool {
    let display = friendly_tool_name(&row.plugin_id, &row.name);
    let agent_id = canonical_agent_id(&row.plugin_id);
    let is_active_detected = row.active && row.detected;
    let mode = row.policy.mode;

    let status_dot = if !is_active_detected || mode == AgentOwnershipMode::Private {
        Status::Idle
    } else if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
        Status::Warn
    } else {
        Status::Ok
    };

    // Show explicitly chosen default model name; leave empty when no default model is selected.
    let model_badge: Option<String> = row
        .policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|pinned| {
            let router_active = !resolve_router_engine_availability(
                live.router_status.as_ref(),
                live.local_plugins.as_ref(),
            )
            .is_blocked();
            let entries = build_model_picker_entries_for_router(
                &live.detailed_models,
                &live.provider_models,
                &live.router_settings,
                &live.model_policy,
                &agent_id,
                Some(live.keypools.as_slice()),
                router_active,
            );
            resolve_model_entry(pinned, &entries)
                .map(|e| e.display_model.clone())
                .unwrap_or_else(|| pinned.to_string())
        });

    let hover_bg = state_layer_hover(p, selected);
    let mut clicked = false;

    ui.key(("agent-rail-item", row.plugin_id.as_str()), |ui| {
        let (_, resp) = ui
            .row()
            .w_fill()
            .h(44.0)
            .px(12.0)
            .rounded(8.0)
            .when(selected, |r| r.bg(c(p.primary_container())))
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .justify_between()
            .gap(8.0)
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(9.0)
                    .children(|ui| {
                        dot(ui, p, status_dot);
                        label(
                            ui,
                            type_scale::BODY,
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            &display,
                        )
                        .w_fill()
                        .font_weight(weight(if selected { 600 } else { 500 }))
                        .truncate();
                    });

                if let Some(model_name) = &model_badge {
                    ui.row()
                        .max_w(130.0)
                        .px(8.0)
                        .py(2.0)
                        .rounded_full()
                        .bg(c(if selected {
                            p.canvas
                        } else {
                            p.surface_container_high()
                        }))
                        .items_center()
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::CAPTION,
                                if selected {
                                    p.accent_text()
                                } else {
                                    p.text_secondary
                                },
                                model_name,
                            )
                            .truncate();
                        });
                }
            });
        pointer_on_hover(ui, &resp);
        if resp.clicked() {
            clicked = true;
        }
    });

    clicked
}

/// Global context limit card (`全局上下文限制`) positioned directly above `全局AGENTS.md`.
pub(super) fn render_global_context_limit_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    actions: &mut Vec<AgentUiAction>,
) {
    let server_cap = live
        .model_policy
        .global_max_context_tokens
        .filter(|&v| v > 0);
    let (mut input_text, mut err_msg) = with_agents_ui(|s| {
        if !s.global_ctx_initialized || s.global_ctx_server_cap != server_cap {
            s.global_ctx_initialized = true;
            s.global_ctx_server_cap = server_cap;
            s.global_ctx_text = format_context_input_value(server_cap);
            s.global_ctx_error = None;
        }
        (s.global_ctx_text.clone(), s.global_ctx_error.clone())
    });

    let hover_bg = state_layer_hover(p, false);
    let mut apply_custom = false;

    tonal_section(ui, p)
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .children(|ui| {
            ui.column().w_fill().gap(2.0).children(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "全局上下文限制");
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "自动将超过上限的超大上下文模型限制到该值，避免长对话占满费用或触发截断错误；不会放大原本更小的模型。",
                );
            });

            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(10.0)
                .children(|ui| {
                    ui.row()
                        .p(3.0)
                        .gap(2.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .bg(c(p.surface_container_high))
                        .items_center()
                        .flex_wrap()
                        .children(|ui| {
                            for &(lbl, val) in GLOBAL_CONTEXT_LIMIT_PRESETS {
                                let active = matches_context_preset(server_cap, val);
                                let (_, resp) = ui
                                    .row()
                                    .h(28.0)
                                    .px(12.0)
                                    .rounded(size::COMPACT_CONTROL_RADIUS)
                                    .items_center()
                                    .when(active, |d| d.bg(c(p.primary_container)))
                                    .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                    .children_with_response(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            if active {
                                                p.on_primary_container
                                            } else {
                                                p.text_secondary
                                            },
                                            lbl,
                                        )
                                        .font_weight(weight(if active { 600 } else { 500 }));
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() && !active {
                                    input_text = format_context_input_value(val);
                                    err_msg = None;
                                    actions.push(AgentUiAction::SaveGlobalContextCap {
                                        current_model_policy: live.model_policy.clone(),
                                        cap: val,
                                    });
                                }
                            }
                        });

                    let parsed_dirty = parse_context_tokens_input(&input_text)
                        .map(|p_val| p_val != server_cap)
                        .unwrap_or(true);
                    let g_resp = ui
                        .text_input(&mut input_text)
                        .placeholder("自定义，如 200K / 524288")
                        .w(196.0)
                        .response();
                    if g_resp.changed() {
                        err_msg = None;
                    }
                    if g_resp.submitted() {
                        apply_custom = true;
                    }
                    if parsed_dirty && ui.button("应用").outline().clicked() {
                        apply_custom = true;
                    }
                });

            if let Some(err) = &err_msg {
                sheet_error_box(ui, p, err);
            }
        });

    if apply_custom {
        match parse_context_tokens_input(&input_text) {
            Ok(parsed) => {
                err_msg = None;
                input_text = format_context_input_value(parsed);
                actions.push(AgentUiAction::SaveGlobalContextCap {
                    current_model_policy: live.model_policy.clone(),
                    cap: parsed,
                });
            }
            Err(msg) => {
                err_msg = Some(msg);
            }
        }
    }

    with_agents_ui(|s| {
        s.global_ctx_text = input_text;
        s.global_ctx_error = err_msg;
    });
}

/// Clean `全局AGENTS.md` tonal section positioned directly above the default governance policy strip.
pub(super) fn render_global_rules_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    actions: &mut Vec<AgentUiAction>,
) {
    let rules = &live.global_rules;
    let has_content = rules.exists && !rules.content.trim().is_empty();
    let path_display = if rules.path.as_os_str().is_empty() {
        "~/.zenpie/config/AGENTS.md".to_string()
    } else {
        rules.path.display().to_string()
    };
    let sync_enabled = live
        .sync
        .as_ref()
        .is_some_and(|s| s.enabled && s.config.sync_agents_md);

    let status_summary = if has_content {
        format!(
            "已配置 · {} · {}",
            format_bytes(rules.bytes as u64),
            if sync_enabled {
                "已开启多设备同步"
            } else if live.active_workspace.is_local() {
                "仅保存在本机"
            } else {
                "保存在当前远程服务器"
            }
        )
    } else if rules.exists {
        "文件为空 · 点击右侧开始编写".to_string()
    } else {
        "尚未创建 · 编写后可同步给所有已选 AI 工具".to_string()
    };

    let preview_lines: Vec<&str> = rules
        .content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(4)
        .collect();
    let total_non_empty = rules
        .content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();

    tonal_section(ui, p)
        .px(20.0)
        .py(16.0)
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "全局AGENTS.md");
                        label(ui, type_scale::SUB, p.text_secondary, &status_summary);
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui
                            .button(if has_content {
                                "编辑规则"
                            } else {
                                "创建规则"
                            })
                            .outline()
                            .clicked()
                        {
                            actions.push(AgentUiAction::OpenAgentsMd {
                                path_display: path_display.clone(),
                                content: rules.content.clone(),
                            });
                        }
                    });
                });

            mono_text(ui, p.text_tertiary(), &path_display).truncate();

            if preview_lines.is_empty() {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "在这里写下所有 AI 工具通用的协作习惯与约束，同步时会自动写入各工具的规则文件。",
                );
            } else {
                ui.column()
                    .w_fill()
                    .p(12.0)
                    .rounded(8.0)
                    .bg(c(p.surface_container_high()))
                    .gap(2.0)
                    .children(|ui| {
                        for line in &preview_lines {
                            mono_text(ui, p.text_primary, line).truncate();
                        }
                        if total_non_empty > 4 {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!("共 {total_non_empty} 行规则，点击「编辑规则」查看完整内容"),
                            );
                        }
                    });
            }
        });
}
