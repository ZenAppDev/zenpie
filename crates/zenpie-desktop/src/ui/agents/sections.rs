//! Left rail tool row and global policy cards rendered on `AI 工具` (`工具配置` & `默认策略`).

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::WebSearchMode;

#[cfg(test)]
use super::LAST_AGENTS_PROBE;
use super::{
    AGENT_WEB_SEARCH_MODES, AgentUiAction, GLOBAL_CONTEXT_LIMIT_PRESETS, canonical_agent_id,
    format_context_tokens, friendly_tool_name, with_agents_ui,
};
use crate::agent_sync::AgentOwnershipMode;
use crate::pages::Status;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, dot, hairline_h, label, pointer_on_hover, state_layer_hover, subtle_pill,
    tonal_section, weight,
};
use crate::ui::key_sheet::sheet_error_box;
use crate::ui::models::RouterEngineAvailability;
use crate::ui::models::route_catalog::{
    format_context_input_value, matches_context_preset, parse_context_tokens_input,
};
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::render_plugin_icon;

/// Derive a representative global default policy summary and whether tools currently diverge.
fn derive_global_policy_defaults(
    detected_rows: &[&LiveAgentRow],
) -> (AgentOwnershipMode, bool, bool, bool, bool, bool) {
    if detected_rows.is_empty() {
        return (AgentOwnershipMode::Merge, true, true, true, true, false);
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
    let has_divergence = detected_rows.len() > 1
        && detected_rows.iter().any(|r| {
            r.policy.mode != first.mode
                || r.policy.sync_models != first.sync_models
                || r.policy.sync_mcp != first.sync_mcp
                || r.policy.sync_skills != first.sync_skills
                || (r.rules_support.global_path.is_some()
                    && first.sync_rules != r.policy.sync_rules)
        });
    (
        mode,
        sync_models,
        sync_mcp,
        sync_skills,
        sync_rules,
        has_divergence,
    )
}

/// Concise human-readable label for a [`WebSearchMode`] (used in the rail footer summary).
pub(super) fn web_search_short_label(mode: WebSearchMode) -> &'static str {
    match mode {
        WebSearchMode::Auto => "自动",
        WebSearchMode::NativeOnly => "仅模型自带",
        WebSearchMode::Emulate => "搜索工具",
        WebSearchMode::Off => "关闭",
        _ => "自动",
    }
}

/// Summarize which detected active tools currently override the global context limit.
pub(super) fn format_context_override_summary(
    live: &LiveMatrix,
    detected_rows: &[&LiveAgentRow],
) -> String {
    if detected_rows.is_empty() {
        return "安装并启用 AI 工具后，未单独覆盖的工具将自动继承该全局上限。".to_string();
    }
    let mut overrides = Vec::new();
    for row in detected_rows {
        let aid = canonical_agent_id(&row.plugin_id);
        if let Some(&cap) = live.model_policy.per_agent_max_context_tokens.get(&aid)
            && cap > 0
        {
            overrides.push(format!(
                "{} ({})",
                friendly_tool_name(&row.plugin_id, &row.name),
                format_context_tokens(cap)
            ));
        }
    }
    if overrides.is_empty() {
        format!(
            "当前全部 {} 个已启用工具均跟随此全局上限。",
            detected_rows.len()
        )
    } else {
        let following = detected_rows.len().saturating_sub(overrides.len());
        if following == 0 {
            format!(
                "已单独覆盖：{}（可在「工具配置」切回跟随全局）。",
                overrides.join("、")
            )
        } else {
            format!(
                "已单独覆盖：{}；其余 {} 个工具跟随全局。",
                overrides.join("、"),
                following
            )
        }
    }
}

/// Warning alert shown when the core `router` plugin is missing or disabled.
pub(super) fn render_agent_router_missing_banner(
    ui: &mut Ui<'_>,
    p: &Palette,
    availability: &RouterEngineAvailability,
    actions: &mut Vec<AgentUiAction>,
) {
    ui.row()
        .w_fill()
        .px(14.0)
        .py(12.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.warn_soft))
        .border(1.0, c_alpha(p.warn, 0.28))
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| match availability {
            RouterEngineAvailability::Disabled {
                id,
                host,
                needs_confirm,
            } => {
                ui.row()
                    .w_fill()
                    .min_w(220.0)
                    .items_start()
                    .gap(10.0)
                    .children(|ui| {
                        ui.row().pt(2.0).children(|ui| {
                            ui.icon(IconName::Warning).size(16.0).text_color(c(p.warn));
                        });
                        ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                p.text_primary,
                                format!("路由核心组件（{id}）当前未启用"),
                            )
                            .font_weight(weight(600));
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "未启用核心路由组件时无法为 AI 工具选择默认模型；启用智能路由核心组件后即可配置并同步模型。",
                            )
                            .w_fill();
                        });
                    });

                let primary_lbl = if *needs_confirm {
                    "前往插件管理"
                } else {
                    "立即启用"
                };
                let primary_act = if *needs_confirm {
                    AgentUiAction::OpenCorePlugins
                } else {
                    AgentUiAction::EnableRouterPlugin {
                        id: id.clone(),
                        host: *host,
                    }
                };
                let secondary =
                    (!*needs_confirm).then_some(("插件管理", AgentUiAction::OpenCorePlugins));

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
            }
            _ => {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_start()
                    .gap(10.0)
                    .children(|ui| {
                        ui.row().pt(2.0).children(|ui| {
                            ui.icon(IconName::Warning).size(16.0).text_color(c(p.warn));
                        });
                        ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                p.text_primary,
                                "未安装智能路由组件",
                            )
                            .font_weight(weight(600));
                            let clicked = ui
                                .rich_text(|t| {
                                    t.text("请先在「");
                                    t.link("插件市场", ())
                                        .text_color(c(p.accent_text()))
                                        .font_weight(weight(600))
                                        .underline();
                                    t.text(
                                        "」安装并启用官方智能路由核心组件，之后即可为各款 AI 工具选择与同步默认模型。",
                                    );
                                })
                                .text_size(type_scale::SUB.0)
                                .line_height(type_scale::SUB.2)
                                .text_color(c(p.text_secondary))
                                .w_fill()
                                .clicked_key();
                            if clicked.is_some() {
                                actions.push(AgentUiAction::OpenRouterMarketplace);
                            }
                        });
                    });
            }
        });
}

/// Shared header for bottom policy cards: rounded accent icon badge + title + subtitle.
fn render_policy_section_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    subtitle: &str,
) {
    ui.row().w_fill().items_center().gap(14.0).children(|ui| {
        ui.row()
            .size(40.0, 40.0)
            .rounded(12.0)
            .bg(c_alpha(
                p.primary_container(),
                if p.is_dark() { 0.52 } else { 0.72 },
            ))
            .center()
            .children(|ui| {
                ui.icon(icon).size(20.0).text_color(c(p.accent_text()));
            });
        ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, title).font_weight(weight(600));
            label(ui, type_scale::SUB, p.text_secondary, subtitle).w_fill();
        });
    });
}

/// Web search mode card (`默认联网搜索方式`) on `AI 工具 → 默认策略` (single source of truth).
pub(super) fn render_web_search_mode_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    content_avail: f32,
    actions: &mut Vec<AgentUiAction>,
) {
    let active_mode = live.web_search_policy.mode;
    let needs_mcp_hint =
        !live.mcp_enabled && matches!(active_mode, WebSearchMode::Auto | WebSearchMode::Emulate);
    let sub_card_bg = c_alpha(p.canvas, if p.is_dark() { 0.48 } else { 0.86 });
    let sub_card_border = c_alpha(p.hairline, if p.is_dark() { 0.85 } else { 0.9 });
    let hover_bg = state_layer_hover(p, false);
    let cols = if content_avail >= 1020.0 {
        4usize
    } else if content_avail >= 520.0 {
        2usize
    } else {
        1usize
    };

    let render_mode_card = |ui: &mut Ui<'_>,
                            mode: WebSearchMode,
                            title: &str,
                            desc: &str,
                            actions: &mut Vec<AgentUiAction>| {
        let selected = mode == active_mode;
        let icon = match mode {
            WebSearchMode::Auto => IconName::Sparkle,
            WebSearchMode::NativeOnly => IconName::Link,
            WebSearchMode::Emulate => IconName::Search,
            WebSearchMode::Off => IconName::Ban,
            _ => IconName::Globe,
        };
        let card_bg = if selected {
            c_alpha(p.primary_container(), if p.is_dark() { 0.42 } else { 0.52 })
        } else {
            sub_card_bg
        };
        let card_border = if selected {
            c(p.accent)
        } else {
            sub_card_border
        };
        let border_w = if selected { 1.5 } else { 1.0 };

        let (_, resp) = ui
            .row()
            .w_fill()
            .min_w(0.0)
            .px(14.0)
            .py(12.0)
            .rounded(12.0)
            .bg(card_bg)
            .border(border_w, card_border)
            .when(!selected, |r| r.hover(|s| s.bg(hover_bg)))
            .items_center()
            .justify_between()
            .gap(10.0)
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(10.0)
                    .children(|ui| {
                        ui.icon(icon).size(18.0).text_color(c(if selected {
                            p.accent_text()
                        } else {
                            p.text_secondary
                        }));
                        ui.column().w_fill().min_w(0.0).gap(2.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, title)
                                .font_weight(weight(600))
                                .w_fill();
                            label(ui, type_scale::CAPTION, p.text_secondary, desc).w_fill();
                        });
                    });

                if selected {
                    ui.row()
                        .size(20.0, 20.0)
                        .rounded_full()
                        .bg(c(p.accent))
                        .center()
                        .children(|ui| {
                            ui.icon(IconName::Check)
                                .size(12.0)
                                .text_color(c(p.on_primary));
                        });
                } else {
                    ui.row()
                        .size(20.0, 20.0)
                        .rounded_full()
                        .border(1.5, c_alpha(p.text_secondary, 0.35));
                }
            });
        pointer_on_hover(ui, &resp);
        if resp.clicked() && !selected {
            actions.push(AgentUiAction::SetWebSearchMode(mode));
        }
    };

    let (_, card_resp) = tonal_section(ui, p)
        .p(20.0)
        .gap(16.0)
        .children_with_response(|ui| {
            render_policy_section_header(
                ui,
                p,
                IconName::Globe,
                "默认联网搜索方式",
                "自动模式优先使用模型自带联网搜索，不支持时自动切换到已启用的 MCPs 搜索工具。",
            );

            // Balanced 4×1 (wide) / 2×2 (medium) / 1×4 (compact) grid — never an awkward 3+1 orphan.
            ui.column().w_fill().gap(12.0).children(|ui| {
                for chunk in AGENT_WEB_SEARCH_MODES.chunks(cols) {
                    ui.row().w_fill().items_stretch().gap(12.0).children(|ui| {
                        for &(mode, title, desc) in chunk {
                            render_mode_card(ui, mode, title, desc, actions);
                        }
                    });
                }
            });

            if needs_mcp_hint {
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(200.0)
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                dot(ui, p, Status::Idle);
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "尚未启用 MCPs 组件；如需在不支持自带搜索的模型上调用联网搜索，请先前往「插件管理」启用 MCPs 并配置「联网搜索」插件。",
                                )
                                .w_fill();
                            });
                        if ui.button("前往插件管理").ghost().clicked() {
                            actions.push(AgentUiAction::OpenRouterMarketplace);
                        }
                    });
            }
        });
    #[cfg(test)]
    LAST_AGENTS_PROBE.with(|slot| {
        slot.borrow_mut().defaults_web_card_rect = Some(card_resp.rect());
    });
    #[cfg(not(test))]
    let _ = card_resp;
}

/// Batch default integration policy card (`默认接入策略`) on `AI 工具 → 默认策略`.
pub(super) fn render_global_strategy_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    detected_rows: &[&LiveAgentRow],
    mcp_enabled: bool,
    skills_enabled: bool,
    actions: &mut Vec<AgentUiAction>,
) {
    let (mode, mut sync_models, mut sync_mcp, mut sync_skills, mut sync_rules, has_divergence) =
        derive_global_policy_defaults(detected_rows);
    let mut next_mode = match mode {
        AgentOwnershipMode::FullTakeover => AgentOwnershipMode::FullTakeover,
        _ => AgentOwnershipMode::Merge,
    };
    let mode_idx = usize::from(next_mode == AgentOwnershipMode::FullTakeover);
    let mut changed = false;
    let hover_bg = state_layer_hover(p, false);
    let sub_card_bg = c_alpha(p.canvas, if p.is_dark() { 0.48 } else { 0.86 });
    let sub_card_border = c_alpha(p.hairline, if p.is_dark() { 0.85 } else { 0.9 });

    let (_, card_resp) = tonal_section(ui, p)
        .p(20.0)
        .gap(16.0)
        .children_with_response(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(220.0).children(|ui| {
                        render_policy_section_header(
                            ui,
                            p,
                            IconName::Modules,
                            "默认接入策略",
                            "一键批量调整所有已启用 AI 工具的同步范围与写入方式；单个工具可在「工具配置」中单独覆盖。",
                        );
                    });
                    if !detected_rows.is_empty() {
                        subtle_pill(
                            ui,
                            p,
                            if has_divergence {
                                format!("{} 个工具存在差异", detected_rows.len())
                            } else {
                                format!("作用于 {} 个已启用工具", detected_rows.len())
                            },
                        );
                    }
                });

            if detected_rows.is_empty() {
                ui.row()
                    .w_fill()
                    .px(16.0)
                    .py(14.0)
                    .rounded(10.0)
                    .bg(sub_card_bg)
                    .border(1.0, sub_card_border)
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_tertiary(),
                            "暂未检测到已启用的本机 AI 工具；安装并启用后可在此一键批量配置接入策略。",
                        )
                        .w_fill();
                    });
            } else {
                ui.column()
                    .w_fill()
                    .px(16.0)
                    .py(14.0)
                    .gap(10.0)
                    .rounded(10.0)
                    .bg(sub_card_bg)
                    .border(1.0, sub_card_border)
                    .children(|ui| {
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
                                    .gap(18.0)
                                    .children(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, "接入范围");
                                        if ui.checkbox(&mut sync_models, "模型配置").changed() {
                                            changed = true;
                                        }
                                        if mcp_enabled && ui.checkbox(&mut sync_mcp, "MCPs").changed()
                                        {
                                            changed = true;
                                        }
                                        if skills_enabled
                                            && ui.checkbox(&mut sync_skills, "技能库").changed()
                                        {
                                            changed = true;
                                        }
                                        if ui.checkbox(&mut sync_rules, "AGENTS.md").changed() {
                                            changed = true;
                                        }
                                    });

                                ui.row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(14.0)
                                    .children(|ui| {
                                        ui.column().w(1.0).h(22.0).bg(c(p.hairline));
                                        label(ui, type_scale::SUB, p.text_secondary, "接入方式");
                                        ui.row()
                                            .p(3.0)
                                            .gap(2.0)
                                            .rounded(10.0)
                                            .bg(c(p.surface_container_high))
                                            .items_center()
                                            .children(|ui| {
                                                for (idx, opt_label) in
                                                    ["合并本地", "覆盖本地"].iter().enumerate()
                                                {
                                                    let active = idx == mode_idx;
                                                    let (_, resp) = ui
                                                        .row()
                                                        .min_h(30.0)
                                                        .px(14.0)
                                                        .py(4.0)
                                                        .rounded(8.0)
                                                        .items_center()
                                                        .when(active, |d| {
                                                            d.bg(c(p.primary_container()))
                                                                .border(1.0, c(p.accent))
                                                        })
                                                        .when(!active, |d| {
                                                            d.hover(|h| h.bg(hover_bg))
                                                        })
                                                        .children_with_response(|ui| {
                                                            label(
                                                                ui,
                                                                type_scale::SUB,
                                                                if active {
                                                                    p.accent_text()
                                                                } else {
                                                                    p.text_secondary
                                                                },
                                                                *opt_label,
                                                            )
                                                            .font_weight(weight(if active {
                                                                600
                                                            } else {
                                                                500
                                                            }));
                                                        });
                                                    pointer_on_hover(ui, &resp);
                                                    if resp.clicked() && !active {
                                                        next_mode = if idx == 1 {
                                                            AgentOwnershipMode::FullTakeover
                                                        } else {
                                                            AgentOwnershipMode::Merge
                                                        };
                                                        changed = true;
                                                    }
                                                }
                                            });
                                    });
                            });

                        if has_divergence {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary(),
                                "各工具当前配置不完全一致，点击以上任意开关或方式后将统一应用到全部已启用工具。",
                            )
                            .w_fill();
                        }
                    });
            }
        });
    #[cfg(test)]
    LAST_AGENTS_PROBE.with(|slot| {
        slot.borrow_mut().defaults_policy_card_rect = Some(card_resp.rect());
    });
    #[cfg(not(test))]
    let _ = card_resp;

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

/// Compact 2-line selectable item in the left AI tools rail (title + status dot, active model/state caption).
pub(super) fn render_agent_rail_item(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    subtitle: &str,
    selected: bool,
) -> bool {
    let display = friendly_tool_name(&row.plugin_id, &row.name);
    let is_active_detected = row.active && row.detected;
    let mode = row.policy.mode;

    let status_dot = if !is_active_detected || mode == AgentOwnershipMode::Private {
        Status::Idle
    } else if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
        Status::Warn
    } else {
        Status::Ok
    };

    let hover_bg = state_layer_hover(p, selected);
    let mut clicked = false;

    ui.key(("agent-rail-item", row.plugin_id.as_str()), |ui| {
        let (_, resp) = ui
            .column()
            .w_fill()
            .min_h(52.0)
            .px(11.0)
            .py(7.0)
            .gap(2.0)
            .rounded(10.0)
            .overflow_hidden()
            .when(selected, |r| r.bg(c(p.primary_container())))
            .hover(|s| s.bg(hover_bg))
            .children_with_response(|ui| {
                let item_fg = if selected {
                    p.on_primary_container()
                } else {
                    p.text_primary
                };
                let sub_fg = if selected {
                    p.on_primary_container()
                } else {
                    p.text_secondary
                };
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                render_plugin_icon(
                                    ui,
                                    live.plugin_icon_svg(&row.plugin_id),
                                    IconName::Terminal,
                                    16.0,
                                    item_fg,
                                );
                                label(ui, type_scale::BODY, item_fg, &display)
                                    .w_fill()
                                    .font_weight(weight(if selected { 600 } else { 500 }))
                                    .truncate();
                            });
                        dot(ui, p, status_dot);
                    });
                ui.row().w_fill().pl(24.0).children(|ui| {
                    label(ui, type_scale::CAPTION, sub_fg, subtitle)
                        .w_fill()
                        .truncate();
                });
            });
        pointer_on_hover(ui, &resp);
        if resp.clicked() {
            clicked = true;
        }
    });

    clicked
}

/// Global context limit card (`全局上下文限制`) on `AI 工具 → 默认策略`.
pub(super) fn render_global_context_limit_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    detected_rows: &[&LiveAgentRow],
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
    let sub_card_bg = c_alpha(p.canvas, if p.is_dark() { 0.48 } else { 0.86 });
    let sub_card_border = c_alpha(p.hairline, if p.is_dark() { 0.85 } else { 0.9 });
    let mut apply_custom = false;
    let override_summary = format_context_override_summary(live, detected_rows);

    let (_, card_resp) = tonal_section(ui, p)
        .p(20.0)
        .gap(16.0)
        .children_with_response(|ui| {
            render_policy_section_header(
                ui,
                p,
                IconName::Layers,
                "全局上下文限制",
                "自动将超过上限的超大上下文模型限制到该值，避免长对话占满费用或触发截断错误；不会放大原本更小的模型。",
            );

            ui.column()
                .w_fill()
                .px(16.0)
                .py(14.0)
                .gap(10.0)
                .rounded(10.0)
                .bg(sub_card_bg)
                .border(1.0, sub_card_border)
                .children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "上下文上限 (tokens)")
                        .font_weight(weight(500));

                    ui.row()
                        .w_fill()
                        .items_center()
                        .flex_wrap()
                        .gap(14.0)
                        .children(|ui| {
                            ui.row()
                                .p(4.0)
                                .gap(2.0)
                                .rounded(10.0)
                                .bg(c(p.surface_container_high))
                                .items_center()
                                .flex_wrap()
                                .children(|ui| {
                                    for &(lbl, val) in GLOBAL_CONTEXT_LIMIT_PRESETS {
                                        let active = matches_context_preset(server_cap, val);
                                        let (_, resp) = ui
                                            .row()
                                            .min_h(30.0)
                                            .px(14.0)
                                            .py(4.0)
                                            .rounded(8.0)
                                            .items_center()
                                            .when(active, |d| d.bg(c(p.primary_container)))
                                            .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                            .children_with_response(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    if active {
                                                        p.accent_text()
                                                    } else {
                                                        p.text_secondary
                                                    },
                                                    lbl,
                                                )
                                                .font_weight(weight(if active {
                                                    600
                                                } else {
                                                    500
                                                }));
                                            });
                                        pointer_on_hover(ui, &resp);
                                        // Allow clicking an active preset when a legacy binary value (e.g. 524288)
                                        // is stored so the user can upgrade it cleanly to canonical decimal (512000).
                                        if resp.clicked() && server_cap != val {
                                            input_text = format_context_input_value(val);
                                            err_msg = None;
                                            actions.push(AgentUiAction::SaveGlobalContextCap {
                                                current_model_policy: live.model_policy.clone(),
                                                cap: val,
                                            });
                                        }
                                    }
                                });

                            ui.column().w(1.0).h(24.0).bg(c(p.hairline));

                            let parsed_dirty = parse_context_tokens_input(&input_text)
                                .map(|p_val| p_val != server_cap)
                                .unwrap_or(true);
                            let g_resp = ui
                                .text_input(&mut input_text)
                                .placeholder("自定义，如 200K / 512000")
                                .w(212.0)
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

                    label(ui, type_scale::CAPTION, p.text_tertiary(), &override_summary).w_fill();

                    if let Some(err) = &err_msg {
                        sheet_error_box(ui, p, err);
                    }
                });
        });
    #[cfg(test)]
    LAST_AGENTS_PROBE.with(|slot| {
        slot.borrow_mut().defaults_ctx_card_rect = Some(card_resp.rect());
    });
    #[cfg(not(test))]
    let _ = card_resp;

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
