use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use super::attribution::commit_attribution_summary;
pub use super::detail_tabs::{
    all_matrix_items_for_agent, assigned_matrix_items_for_agent, is_following_default_matrix,
};
use super::detail_tabs::{
    render_history_tab, render_manual_model_config_card, render_mcp_tab, render_rules_tab,
    render_skills_tab,
};
use super::model_picker::{ModelPickerEntry, resolve_model_entry};
use super::tier_models::tier_models_summary;
use super::{
    AGENT_CONTEXT_PRESETS, AgentUiAction, canonical_agent_id, effort_display_label,
    format_context_tokens, friendly_tool_name, keep_existing_model_label, with_agents_ui,
};
use crate::agent_labels::{AgentCapabilities, AgentModelSupport};
use crate::agent_sync::{AgentOwnershipMode, AgentRulesSupport, resolve_effective_agent_effort};
use crate::model_names::display_model_name;
use crate::pages::Status;
use crate::session::LiveAgentRow;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    banner_card, c, c_alpha, dot, filter_chip, hairline_h, label, mono_chip, pointer_on_hover,
    scroll_column, state_layer_hover, status_pill, surface_card, weight,
};
use crate::ui::models::route_catalog::matches_context_preset;
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::{plugin_icon_badge, render_plugin_icon};

pub const MCP_TAB_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M15.688 2.343a2.588 2.588 0 00-3.61 0l-9.626 9.44a.863.863 0 01-1.203 0 .823.823 0 010-1.18l9.626-9.44a4.313 4.313 0 016.016 0 4.116 4.116 0 011.204 3.54 4.3 4.3 0 013.609 1.18l.05.05a4.115 4.115 0 010 5.9l-8.706 8.537a.274.274 0 000 .393l1.788 1.754a.823.823 0 010 1.18.863.863 0 01-1.203 0l-1.788-1.753a1.92 1.92 0 010-2.754l8.706-8.538a2.47 2.47 0 000-3.54l-.05-.049a2.588 2.588 0 00-3.607-.003l-7.172 7.034-.002.002-.098.097a.863.863 0 01-1.204 0 .823.823 0 010-1.18l7.273-7.133a2.47 2.47 0 00-.003-3.537z"/><path d="M14.485 4.703a.823.823 0 000-1.18.863.863 0 00-1.204 0l-7.119 6.982a4.115 4.115 0 000 5.9 4.314 4.314 0 006.016 0l7.12-6.982a.823.823 0 000-1.18.863.863 0 00-1.204 0l-7.119 6.982a2.588 2.588 0 01-3.61 0 2.47 2.47 0 010-3.54l7.12-6.982z"/></svg>"#;

pub const SKILLS_TAB_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v16"/><path d="M20.001 19A2 2 0 0022 17V5a2 2 0 00-1.999-2L16 3.002A5 5 0 0012 5a5 5 0 00-4-2H4a2 2 0 00-2 2v12a2 2 0 001.999 2H8a5 5 0 014 2 5 5 0 014-2z"/></svg>"#;

pub struct DetailTabCtx<'a> {
    pub p: &'a Palette,
    pub live: &'a LiveMatrix,
    pub row: &'a LiveAgentRow,
    pub agent_id: &'a str,
    pub display_name: &'a str,
    pub synced: bool,
    pub is_local: bool,
}

fn rules_tab_label(caps: &AgentCapabilities, rules_support: &AgentRulesSupport) -> String {
    caps.primary_rules_filename()
        .or_else(|| {
            rules_support
                .global_path
                .as_deref()
                .or(rules_support.workspace_path.as_deref())
                .and_then(|p| p.rsplit('/').next())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("规则")
        .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentDetailTab {
    #[default]
    Config,
    Mcp,
    Skills,
    Rules,
    History,
}

impl AgentDetailTab {
    pub fn icon(self) -> IconName {
        match self {
            Self::Config => IconName::Cpu,
            Self::Mcp => IconName::Layers,
            Self::Skills => IconName::Bookmark,
            Self::Rules => IconName::FileText,
            Self::History => IconName::History,
        }
    }

    pub fn icon_svg(self) -> Option<&'static str> {
        match self {
            Self::Mcp => Some(MCP_TAB_ICON_SVG),
            Self::Skills => Some(SKILLS_TAB_ICON_SVG),
            Self::Config | Self::Rules | Self::History => None,
        }
    }

    pub fn visible_tabs(
        caps: &AgentCapabilities,
        rules_support: &AgentRulesSupport,
        mcp_enabled: bool,
        skills_enabled: bool,
    ) -> Vec<(Self, String)> {
        let mut tabs = Vec::new();
        if caps.supports_model_config() {
            tabs.push((Self::Config, "模型配置".to_string()));
        }
        if mcp_enabled && caps.supports_mcp {
            tabs.push((Self::Mcp, "MCPs".to_string()));
        }
        if skills_enabled {
            tabs.push((Self::Skills, "技能库".to_string()));
        }
        tabs.push((Self::Rules, rules_tab_label(caps, rules_support)));
        tabs.push((Self::History, "变更记录".to_string()));
        tabs
    }
}

pub struct AgentDetailViewFlags<'a> {
    pub gateway_default_model: Option<&'a str>,
    pub mcp_enabled: bool,
    pub skills_enabled: bool,
    pub active_tab: AgentDetailTab,
    pub has_pending_changes: bool,
    pub fill_height: bool,
}

pub fn format_agent_sync_summary(
    row: &LiveAgentRow,
    mcp_enabled: bool,
    skills_enabled: bool,
) -> String {
    if !row.active {
        return "插件已停用，打开后才会检测并同步".to_string();
    }
    if !row.detected {
        return "这台电脑上没找到它".to_string();
    }
    let mut parts = Vec::new();
    if row.capabilities.supports_model_sync() && row.policy.sync_models {
        parts.push("模型");
    }
    if mcp_enabled && row.capabilities.supports_mcp && row.policy.sync_mcp {
        parts.push("MCPs");
    }
    if skills_enabled && row.policy.sync_skills {
        parts.push("技能");
    }
    if row.rules_support.global_path.is_some() && row.policy.sync_rules {
        parts.push("规则");
    }
    if parts.is_empty() {
        "还没勾选要同步的内容".to_string()
    } else {
        format!("同步 {}", parts.join("、"))
    }
}

const TAKEOVER_MODES: [(AgentOwnershipMode, &str); 2] = [
    (AgentOwnershipMode::Merge, "合并本地"),
    (AgentOwnershipMode::FullTakeover, "覆盖本地"),
];

pub fn render_agent_detail_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    row: &LiveAgentRow,
    entries: Vec<ModelPickerEntry>,
    flags: AgentDetailViewFlags<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let pid = row.plugin_id.as_str();
    let agent_id = canonical_agent_id(pid);
    let display_name = friendly_tool_name(pid, &row.name);
    let policy = &row.policy;
    let mode = policy.mode;
    let is_local = live.active_workspace.is_local();
    let is_detected_active = row.active && row.detected;

    let synced = row.last_snapshot.is_some()
        || row.private_state.has_managed_rules
        || !row.private_state.managed_skill_names.is_empty();

    let (pill_status, status_text) = if !row.active {
        (Status::Idle, "已停用")
    } else if !row.detected {
        (Status::Idle, "本机未安装")
    } else if mode == AgentOwnershipMode::FullTakeover && row.private_state.has_any_private() {
        (Status::Warn, "覆盖本地")
    } else if mode == AgentOwnershipMode::Private {
        (Status::Idle, "未接管")
    } else {
        (Status::Ok, "已接管")
    };

    let sync_summary = format_agent_sync_summary(row, flags.mcp_enabled, flags.skills_enabled);
    let taken_over = mode != AgentOwnershipMode::Private;
    let takeover_mode = if taken_over {
        mode
    } else {
        with_agents_ui(|s| {
            s.draft_takeover_modes
                .get(pid)
                .copied()
                .unwrap_or(AgentOwnershipMode::DEFAULT_TAKEOVER)
        })
    };

    let tabs = AgentDetailTab::visible_tabs(
        &row.capabilities,
        &row.rules_support,
        flags.mcp_enabled,
        flags.skills_enabled,
    );
    let active_tab = if tabs.iter().any(|(t, _)| *t == flags.active_tab) {
        flags.active_tab
    } else {
        tabs.first().map_or(AgentDetailTab::History, |(t, _)| *t)
    };

    let card = ui
        .column()
        .w_fill()
        .min_w(0.0)
        .bg(c(p.canvas))
        .when(flags.fill_height, |c| c.h_fill().overflow_hidden());
    let (_, card_resp) = card.show_with_response(|ui| {

        ui.column()
            .w_fill()
            .px(24.0)
            .pt(18.0)
            .gap(12.0)
            .show(|ui| {

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.row().min_w(0.0).items_center().gap(14.0).show(|ui| {
                        plugin_icon_badge(
                            ui,
                            p,
                            &row.plugin_id,
                            live.plugin_icon_svg(&row.plugin_id),
                            IconName::Terminal,
                            34.0,
                            18.0,
                        );

                        ui.column().min_w(0.0).gap(3.0).show(|ui| {
                            ui.row()
                                .flex_wrap()
                                .items_center()
                                .gap(8.0)
                                .show(|ui| {
                                    ui.text(&display_name)
                                        .text_size(18.0)
                                        .font_weight(weight(600))
                                        .line_height(24.0)
                                        .text_color(c(p.text_primary));
                                    status_pill(ui, p, pill_status, status_text);
                                });

                            if is_detected_active {
                                ui.row().min_w(0.0).items_center().gap(4.0).show(|ui| {
                                    for (candidate, candidate_label) in TAKEOVER_MODES {
                                        let selected = takeover_mode == candidate;
                                        if filter_chip(ui, p, candidate_label, selected).clicked()
                                            && !selected
                                            && is_local
                                        {
                                            let mut next = policy.clone();
                                            if taken_over {
                                                next.mode = candidate;
                                                actions.push(AgentUiAction::ApplyPolicy {
                                                    plugin_id: pid.to_owned(),
                                                    policy: next,
                                                });
                                            } else {
                                                with_agents_ui(|s| {
                                                    s.draft_takeover_modes
                                                        .insert(pid.to_owned(), candidate);
                                                });
                                            }
                                        }
                                    }
                                    let caption = if taken_over {
                                        format!("· {sync_summary}")
                                    } else {
                                        "· 尚未接管".to_string()
                                    };
                                    label(ui, type_scale::CAPTION, p.text_secondary, caption)
                                        .truncate();
                                });
                            } else {
                                label(ui, type_scale::CAPTION, p.text_secondary, &sync_summary)
                                    .truncate();
                            }
                        });
                    });

                    ui.row().items_center().gap(8.0).show(|ui| {
                        if !row.active {
                            if ui.button("启用插件").primary().clicked() {
                                actions.push(AgentUiAction::EnablePlugin(pid.to_owned()));
                            }
                        } else if is_detected_active {
                            if taken_over && is_local && flags.has_pending_changes {
                                ui.row().items_center().gap(5.0).show(|ui| {
                                    dot(ui, p, Status::Warn);
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        p.text_secondary,
                                        "有改动还没写进去",
                                    );
                                });
                                if ui.button("立即写入").outline().clicked() {
                                    actions.push(AgentUiAction::ApplyPolicy {
                                        plugin_id: pid.to_owned(),
                                        policy: policy.clone(),
                                    });
                                }
                            }

                            let mut switch_on = taken_over;
                            if ui
                                .switch(&mut switch_on, "接管")
                                .disabled(!is_local)
                                .tooltip(if !is_local {
                                    "远程模式下不能改这台电脑的 AI 工具配置"
                                } else if taken_over {
                                    "关闭后立即恢复接管前的本机配置"
                                } else {
                                    "打开后立即接管，并持续自动同步"
                                })
                                .changed()
                            {
                                let mut next = policy.clone();
                                next.mode = if switch_on {
                                    takeover_mode
                                } else {
                                    AgentOwnershipMode::Private
                                };
                                actions.push(AgentUiAction::ApplyPolicy {
                                    plugin_id: pid.to_owned(),
                                    policy: next,
                                });
                            }
                        }
                        if ui
                            .button("关闭")
                            .icon(IconName::Close)
                            .icon_only()
                            .ghost()
                            .tooltip("关闭")
                            .clicked()
                        {
                            actions.push(AgentUiAction::CloseDetail);
                        }
                    });
                });


        ui.column().w_fill().show(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_end()
                .gap(24.0)
                .show(|ui| {
                for (tab, tab_label) in &tabs {
                    let selected = *tab == active_tab;
                    let fg = if selected {
                        p.accent_text()
                    } else {
                        p.text_secondary
                    };
                    let (_, resp) = ui
                        .column()
                        .gap(9.0)
                        .items_center()
                        .show_with_response(|ui| {
                            ui.row()
                                .px(4.0)
                                .items_center()
                                .gap(6.0)
                                .show(|ui| {
                                    render_plugin_icon(ui, tab.icon_svg(), tab.icon(), 15.0, fg);
                                    label(ui, type_scale::BODY, fg, tab_label.as_str())
                                        .font_weight(weight(if selected { 600 } else { 500 }));
                                });
                            ui.row()
                                .w_fill()
                                .h(2.5)
                                .rounded_full()
                                .when(selected, |r| r.bg(c(p.accent)));
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        let next_tab = *tab;
                        with_agents_ui(|s| {
                            s.detail_tab = next_tab;
                        });
                    }
                }
            });
            });
        });
        hairline_h(ui, p);


        let ctx = DetailTabCtx {
            p,
            live,
            row,
            agent_id: &agent_id,
            display_name: &display_name,
            synced,
            is_local,
        };
        let auth_notice = row
            .capabilities
            .auth_delivery
            .as_ref()
            .map(|d| d.notice.trim())
            .filter(|n| !n.is_empty());
        let render_body = |ui: &mut Ui<'_>, actions: &mut Vec<AgentUiAction>| {
            if !is_detected_active {
                banner_card(
                    ui,
                    p,
                    Status::Idle,
                    IconName::Info,
                    if !row.active {
                        "该 AI 工具接入插件当前处于停用状态，启用后即可参与本机检测与一键同步。"
                    } else {
                        "尚未在本机检测到该 AI 工具的安装路径；安装对应客户端后，点击左侧刷新图标重新检测。"
                    },
                    |_| {},
                );
            }
            if let Some(notice) = auth_notice {
                banner_card(ui, p, Status::Idle, IconName::Info, notice, |_| {});
            }
            match active_tab {
                AgentDetailTab::Config => {
                    render_config_tab(ui, &ctx, &entries, &flags, actions);
                }
                AgentDetailTab::Mcp => {
                    render_mcp_tab(ui, &ctx, actions);
                }
                AgentDetailTab::Skills => {
                    render_skills_tab(ui, &ctx, actions);
                }
                AgentDetailTab::Rules => {
                    render_rules_tab(ui, &ctx, actions);
                }
                AgentDetailTab::History => {
                    render_history_tab(ui, &ctx, actions);
                }
            }
        };
        if flags.fill_height {
            scroll_column(ui)
                .min_w(0.0)
                .px(24.0)
                .py(16.0)
                .gap(12.0)
                .show(|ui| {
                    render_body(ui, actions);
                });
        } else {
            ui.column()
                .w_fill()
                .min_w(0.0)
                .px(24.0)
                .py(16.0)
                .gap(12.0)
                .show(|ui| {
                    render_body(ui, actions);
                });
        }
    });
    let _ = card_resp;
}

pub fn render_setting_label_col(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    description: &str,
) {
    ui.row()
        .w(232.0)
        .min_w(196.0)
        .items_center()
        .gap(12.0)
        .show(|ui| {
            ui.row()
                .size(36.0, 36.0)
                .rounded(10.0)
                .bg(c_alpha(
                    p.primary_container(),
                    if p.is_dark() { 0.52 } else { 0.72 },
                ))
                .center()
                .show(|ui| {
                    ui.icon(icon).size(18.0).text_color(c(p.accent_text()));
                });
            ui.column().min_w(0.0).gap(2.0).show(|ui| {
                label(ui, type_scale::BODY, p.text_primary, title).font_weight(weight(600));
                label(ui, type_scale::CAPTION, p.text_secondary, description);
            });
        });
}

pub fn render_config_tab(
    ui: &mut Ui<'_>,
    ctx: &DetailTabCtx<'_>,
    entries: &[ModelPickerEntry],
    flags: &AgentDetailViewFlags<'_>,
    actions: &mut Vec<AgentUiAction>,
) {
    let p = ctx.p;
    let live = ctx.live;
    let row = ctx.row;
    if row.capabilities.model_support == AgentModelSupport::None {
        return;
    }
    if row.capabilities.model_support == AgentModelSupport::Manual {
        render_manual_model_config_card(ui, ctx, entries);
        super::launch_card::render_launch_card(ui, ctx, actions);
        return;
    }
    let agent_id = ctx.agent_id;
    let display_name = ctx.display_name;
    let pid = row.plugin_id.as_str();
    let policy = &row.policy;
    let sync_models = policy.sync_models;
    let model_controls_disabled = !sync_models;
    let hover_bg = state_layer_hover(p, false);

    let pinned_model = policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_model_id = pinned_model.or(flags.gateway_default_model);
    let resolved_model = effective_model_id.and_then(|mid| resolve_model_entry(mid, entries));

    let model_pill_text = if !sync_models {
        keep_existing_model_label(display_name)
    } else {
        match (pinned_model, resolved_model, effective_model_id) {
            (Some(_), Some(entry), _) => display_model_name(&entry.display_model),
            (None, Some(entry), _) => {
                format!("默认 · {}", display_model_name(&entry.display_model))
            }
            (Some(raw), None, _) => display_model_name(raw),
            (None, None, Some(raw)) => format!("默认 · {}", display_model_name(raw)),
            (None, None, None) => "选择模型".to_string(),
        }
    };

    let reasoning_efforts: &[String] = resolved_model
        .map(|e| e.reasoning_efforts.as_slice())
        .unwrap_or(&[]);
    let has_both_off_none = reasoning_efforts
        .iter()
        .any(|e| e.eq_ignore_ascii_case("off"))
        && reasoning_efforts
            .iter()
            .any(|e| e.eq_ignore_ascii_case("none"));
    let gateway_effort = live.model_policy.reasoning_effort_for_agent(Some(agent_id));
    let explicit_effort: Option<String> = [policy.reasoning_effort.as_deref(), gateway_effort]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .find_map(|cur| {
            reasoning_efforts
                .iter()
                .find(|e| e.trim().eq_ignore_ascii_case(cur))
                .map(|m| m.trim().to_string())
        });
    let effective_effort = resolve_effective_agent_effort(
        policy.reasoning_effort.as_deref(),
        gateway_effort,
        reasoning_efforts,
    );

    let explicit_context_cap = live
        .model_policy
        .per_agent_max_context_tokens
        .get(agent_id)
        .copied();
    let global_context_cap = live.model_policy.global_max_context_tokens;

    let (_, subcard_resp) = surface_card(ui, p)
        .min_w(0.0)
        .px(22.0)
        .py(6.0)
        .show_with_response(|ui| {
            ui.row()
                .w_fill()
                .py(18.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .show(|ui| {
                    render_setting_label_col(
                        ui,
                        p,
                        AgentDetailTab::Config.icon(),
                        "默认模型",
                        "选择默认模型，或保持 AI 工具原有模型配置",
                    );

                    let (_, model_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(220.0)
                        .min_h(40.0)
                        .px(14.0)
                        .py(6.0)
                        .rounded(10.0)
                        .bg(c(p.surface_container_high()))
                        .border(1.0, c_alpha(p.hairline, 0.95))
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .show_with_response(|ui| {
                            ui.column().w_fill().min_w(0.0).show(|ui| {
                                label(
                                    ui,
                                    type_scale::BODY,
                                    p.text_primary,
                                    model_pill_text.as_str(),
                                )
                                .w_fill()
                                .font_weight(weight(500));
                            });
                            ui.icon(IconName::ChevronDown)
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                        });
                    pointer_on_hover(ui, &model_resp);
                    if model_resp.clicked() {
                        actions.push(AgentUiAction::OpenModelSheet {
                            plugin_id: pid.to_owned(),
                            agent_name: display_name.to_string(),
                            policy: policy.clone(),
                            model_policy: live.model_policy.clone(),
                            gateway_default: flags.gateway_default_model.map(ToString::to_string),
                            entries: entries.to_vec(),
                        });
                    }
                });

            if agent_id == "claude" {
                hairline_h(ui, p);
                let tier_summary = tier_models_summary(policy);
                ui.row()
                    .w_fill()
                    .py(18.0)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .when(model_controls_disabled, |r| r.opacity(0.48))
                    .show(|ui| {
                        render_setting_label_col(
                            ui,
                            p,
                            IconName::Layers,
                            "档位模型",
                            "分别为 Opus / Sonnet / Haiku 与子代理选择模型",
                        );
                        let (_, tier_resp) = ui
                            .row()
                            .w_fill()
                            .min_w(220.0)
                            .min_h(40.0)
                            .px(14.0)
                            .py(6.0)
                            .rounded(10.0)
                            .bg(c(p.surface_container_high()))
                            .border(1.0, c_alpha(p.hairline, 0.95))
                            .when(!model_controls_disabled, |r| r.hover(|s| s.bg(hover_bg)))
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .show_with_response(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, tier_summary.as_str())
                                    .w_fill()
                                    .font_weight(weight(500));
                                ui.icon(IconName::ChevronRight)
                                    .size(14.0)
                                    .text_color(c(p.text_secondary));
                            });
                        if !model_controls_disabled {
                            pointer_on_hover(ui, &tier_resp);
                            if tier_resp.clicked() {
                                actions.push(AgentUiAction::OpenTierSheet {
                                    plugin_id: pid.to_owned(),
                                    agent_name: display_name.to_string(),
                                    policy: policy.clone(),
                                    entries: entries.to_vec(),
                                });
                            }
                        }
                    });

                hairline_h(ui, p);
                let attribution_summary = commit_attribution_summary(policy);
                ui.row()
                    .w_fill()
                    .py(18.0)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .when(model_controls_disabled, |r| r.opacity(0.48))
                    .show(|ui| {
                        render_setting_label_col(
                            ui,
                            p,
                            IconName::GitBranch,
                            "Git 提交署名",
                            "关闭或自定义 Co-Authored-By 等提交与 PR 署名",
                        );
                        let (_, attr_resp) = ui
                            .row()
                            .w_fill()
                            .min_w(220.0)
                            .min_h(40.0)
                            .px(14.0)
                            .py(6.0)
                            .rounded(10.0)
                            .bg(c(p.surface_container_high()))
                            .border(1.0, c_alpha(p.hairline, 0.95))
                            .when(!model_controls_disabled, |r| r.hover(|s| s.bg(hover_bg)))
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .show_with_response(|ui| {
                                label(
                                    ui,
                                    type_scale::BODY,
                                    p.text_primary,
                                    attribution_summary.as_str(),
                                )
                                .w_fill()
                                .font_weight(weight(500));
                                ui.icon(IconName::ChevronRight)
                                    .size(14.0)
                                    .text_color(c(p.text_secondary));
                            });
                        if !model_controls_disabled {
                            pointer_on_hover(ui, &attr_resp);
                            if attr_resp.clicked() {
                                actions.push(AgentUiAction::OpenAttributionSheet {
                                    plugin_id: pid.to_owned(),
                                    agent_name: display_name.to_string(),
                                    policy: policy.clone(),
                                });
                            }
                        }
                    });
            }

            hairline_h(ui, p);

            let model_list_summary_text = super::model_list::model_list_summary(policy, entries);
            ui.row()
                .w_fill()
                .py(18.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .when(model_controls_disabled, |r| r.opacity(0.48))
                .show(|ui| {
                    render_setting_label_col(
                        ui,
                        p,
                        IconName::Modules,
                        "模型列表",
                        "选择出现在该 AI 工具模型列表里的模型",
                    );

                    let (_, pill_resp) = ui
                        .row()
                        .w_fill()
                        .min_w(220.0)
                        .min_h(40.0)
                        .px(14.0)
                        .py(6.0)
                        .rounded(10.0)
                        .bg(c(p.surface_container_high()))
                        .border(1.0, c_alpha(p.hairline, 0.95))
                        .when(!model_controls_disabled, |r| r.hover(|s| s.bg(hover_bg)))
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .show_with_response(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                p.text_primary,
                                model_list_summary_text.as_str(),
                            )
                            .w_fill()
                            .font_weight(weight(500));
                            ui.icon(IconName::ChevronRight)
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                        });
                    if !model_controls_disabled {
                        pointer_on_hover(ui, &pill_resp);
                        if pill_resp.clicked() {
                            actions.push(AgentUiAction::OpenModelListSheet {
                                plugin_id: pid.to_owned(),
                                agent_name: display_name.to_string(),
                                policy: policy.clone(),
                                gateway_default: flags
                                    .gateway_default_model
                                    .map(ToString::to_string),
                                entries: entries.to_vec(),
                            });
                        }
                    }
                });

            if row.capabilities.supports_effort() {
                hairline_h(ui, p);

                ui.row()
                    .w_fill()
                    .py(18.0)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .when(model_controls_disabled, |r| r.opacity(0.48))
                    .show(|ui| {
                        render_setting_label_col(
                            ui,
                            p,
                            IconName::Sparkle,
                            "思考强度",
                            "控制模型的思考深度与推理能力",
                        );

                        ui.row()
                            .w_fill()
                            .min_w(220.0)
                            .items_center()
                            .gap(16.0)
                            .disabled(model_controls_disabled)
                            .show(|ui| {
                                if model_controls_disabled {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_tertiary(),
                                        "保持原有模型配置时不可用，选择模型后可调节",
                                    )
                                    .w_fill();
                                } else if reasoning_efforts.is_empty() {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_tertiary(),
                                        "当前模型不支持思考强度调节",
                                    )
                                    .w_fill();
                                } else if reasoning_efforts.len() == 1 {
                                    let single = effort_display_label(
                                        &reasoning_efforts[0],
                                        has_both_off_none,
                                    );
                                    mono_chip(ui, p, &single);
                                } else {
                                    let max_idx = (reasoning_efforts.len() - 1) as u32;
                                    let current_idx = effective_effort
                                        .as_deref()
                                        .and_then(|cur| {
                                            reasoning_efforts
                                                .iter()
                                                .position(|e| e.eq_ignore_ascii_case(cur))
                                        })
                                        .map_or(max_idx, |i| i as u32);
                                    let mut slider_idx = current_idx;
                                    let mut picked_idx: Option<usize> = None;

                                    ui.column().w_fill().min_w(140.0).gap(6.0).show(|ui| {
                                        ui.key(("agent-effort-slider", pid), |ui| {
                                            if ui
                                                .slider(&mut slider_idx, 0..=max_idx)
                                                .step(1)
                                                .w_fill()
                                                .changed()
                                            {
                                                picked_idx = Some(slider_idx as usize);
                                            }
                                        });
                                        ui.row().w_fill().items_center().justify_between().show(
                                            |ui| {
                                                for (idx, level) in
                                                    reasoning_efforts.iter().enumerate()
                                                {
                                                    let is_cur = idx as u32 == current_idx;
                                                    let tick_text = effort_display_label(
                                                        level,
                                                        has_both_off_none,
                                                    );
                                                    let (_, tick_resp) =
                                                        ui.row().px(2.0).show_with_response(|ui| {
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                if is_cur {
                                                                    p.accent_text()
                                                                } else {
                                                                    p.text_secondary
                                                                },
                                                                &tick_text,
                                                            )
                                                            .font_weight(weight(if is_cur {
                                                                600
                                                            } else {
                                                                400
                                                            }));
                                                        });
                                                    pointer_on_hover(ui, &tick_resp);
                                                    if tick_resp.clicked() && !is_cur {
                                                        picked_idx = Some(idx);
                                                    }
                                                }
                                            },
                                        );
                                    });

                                    ui.column().w(1.0).h(24.0).bg(c(p.hairline));

                                    if ui
                                        .button("恢复默认")
                                        .icon(IconName::RotateCcw)
                                        .outline()
                                        .disabled(explicit_effort.is_none())
                                        .tooltip(if explicit_effort.is_some() {
                                            "恢复为模型默认思考强度"
                                        } else {
                                            "当前已使用默认思考强度"
                                        })
                                        .clicked()
                                    {
                                        actions.push(AgentUiAction::SaveEffort {
                                            plugin_id: pid.to_owned(),
                                            agent_id: agent_id.to_string(),
                                            current_policy: policy.clone(),
                                            current_model_policy: live.model_policy.clone(),
                                            effort: None,
                                        });
                                    }

                                    if let Some(next_i) = picked_idx
                                        && let Some(next_level) = reasoning_efforts.get(next_i)
                                    {
                                        actions.push(AgentUiAction::SaveEffort {
                                            plugin_id: pid.to_owned(),
                                            agent_id: agent_id.to_string(),
                                            current_policy: policy.clone(),
                                            current_model_policy: live.model_policy.clone(),
                                            effort: Some(next_level.clone()),
                                        });
                                    }
                                }
                            });
                    });
            }

            hairline_h(ui, p);

            let (_, row3_resp) = ui
                .row()
                .w_fill()
                .py(18.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .when(model_controls_disabled, |r| r.opacity(0.48))
                .show_with_response(|ui| {
                    render_setting_label_col(
                        ui,
                        p,
                        IconName::Layers,
                        "上下文上限",
                        "限制单次对话的最大上下文长度",
                    );

                    ui.flow()
                        .w_fill()
                        .min_w(220.0)
                        .items_center()
                        .gap(6.0)
                        .disabled(model_controls_disabled)
                        .show(|ui| {
                            let is_follow_global = explicit_context_cap.is_none();
                            let follow_label = match global_context_cap {
                                Some(g) => format!("跟随全局 ({})", format_context_tokens(g)),
                                None => "跟随全局 (不限)".to_string(),
                            };
                            if filter_chip(ui, p, &follow_label, is_follow_global).clicked()
                                && !model_controls_disabled
                            {
                                actions.push(AgentUiAction::SaveContextCap {
                                    plugin_id: pid.to_owned(),
                                    display_name: display_name.to_string(),
                                    current_model_policy: live.model_policy.clone(),
                                    cap: None,
                                });
                            }
                            for &(preset_label, tokens) in AGENT_CONTEXT_PRESETS {
                                let selected =
                                    matches_context_preset(explicit_context_cap, Some(tokens));
                                if filter_chip(ui, p, preset_label, selected).clicked()
                                    && !model_controls_disabled
                                {
                                    actions.push(AgentUiAction::SaveContextCap {
                                        plugin_id: pid.to_owned(),
                                        display_name: display_name.to_string(),
                                        current_model_policy: live.model_policy.clone(),
                                        cap: Some(tokens),
                                    });
                                }
                            }
                            let (_, jump_resp) = ui
                                .row()
                                .min_h(28.0)
                                .px(8.0)
                                .py(3.0)
                                .rounded(6.0)
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .gap(4.0)
                                .show_with_response(|ui| {
                                    label(ui, type_scale::CAPTION, p.accent_text(), "调整全局")
                                        .font_weight(weight(500));
                                    ui.icon(IconName::ArrowRight)
                                        .size(12.0)
                                        .text_color(c(p.accent_text()));
                                });
                            if !model_controls_disabled {
                                ui.tooltip(
                                    &jump_resp,
                                    "前往「AI 工具 → 默认策略」设置全局上下文上限",
                                );
                                pointer_on_hover(ui, &jump_resp);
                                if jump_resp.clicked() {
                                    actions.push(AgentUiAction::GotoDefaults);
                                }
                            }
                        });
                });
            let _ = row3_resp;
        });

    let _ = subcard_resp;

    super::launch_card::render_launch_card(ui, ctx, actions);
}
