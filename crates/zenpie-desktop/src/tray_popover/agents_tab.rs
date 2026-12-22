use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use crate::shell::PageId;
use crate::tokens::Palette;
use crate::tray::{
    TRAY_CONTEXT_PRESETS, TrayAgentItem, TrayEvent, TraySnapshot, format_tray_context_cap,
};
use crate::ui::components::{c, c_alpha, pointer_on_hover, state_layer_hover, weight};
use crate::ui::svg_icon::plugin_icon_badge;

use super::chrome::PagerAction;
use super::{AGENTS_PER_PAGE, TrayPopoverView, paginate_slice};

enum AgentAction {
    OpenAgent(String),
    ToggleCtxPicker(String),
    SetContextCap { agent_id: String, cap: Option<u64> },
    OpenAgentsPage,
}

impl TrayPopoverView {
    pub(super) fn render_agents_tab(&mut self, ui: &mut Ui<'_>, p: &Palette, snap: &TraySnapshot) {
        let primary_hover = state_layer_hover(p, true);

        if snap.agents.is_empty() {
            let mut open_clicked = false;
            Self::tonal_panel(ui, p)
                .px(16.0)
                .py(20.0)
                .items_center()
                .justify_center()
                .gap(8.0)
                .show(|ui| {
                    ui.row()
                        .size(36.0, 36.0)
                        .rounded_full()
                        .bg(c_alpha(
                            p.surface_container_high,
                            if p.is_dark() { 0.72 } else { 0.90 },
                        ))
                        .center()
                        .show(|ui| {
                            ui.icon(IconName::Terminal)
                                .size(18.0)
                                .text_color(c(p.text_secondary));
                        });
                    ui.text("暂未检测到已接入的 AI 工具")
                        .text_size(13.5)
                        .font_weight(weight(600))
                        .line_height(18.0)
                        .text_color(c(p.text_primary));
                    ui.text("打开主窗口可扫描本机 Claude、Codex、OpenCode 等工具")
                        .text_size(12.0)
                        .line_height(16.0)
                        .text_color(c(p.text_secondary));
                    let (_, resp) = ui
                        .row()
                        .mt(4.0)
                        .h(30.0)
                        .px(14.0)
                        .rounded_full()
                        .bg(c(p.primary_container))
                        .hover(|s| s.bg(primary_hover))
                        .center()
                        .show_with_response(|ui| {
                            ui.text("前往配置 AI 工具")
                                .text_size(12.5)
                                .font_weight(weight(500))
                                .text_color(c(p.on_primary_container))
                                .truncate();
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        open_clicked = true;
                    }
                });
            if open_clicked {
                self.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                self.dismiss(ui);
            }
            return;
        }

        let (page_agents, page, total_pages) =
            paginate_slice(&snap.agents, self.agents_page, AGENTS_PER_PAGE);
        self.agents_page = page;
        let picker_agent = self.context_picker_agent.clone();
        let mut action: Option<AgentAction> = None;
        let mut pager_action = PagerAction::None;

        ui.column().w_fill().gap(8.0).show(|ui| {
            Self::tonal_panel(ui, p).show(|ui| {
                for (offset, agent) in page_agents.iter().enumerate() {
                    if offset > 0 {
                        ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, 0.65));
                    }
                    let supports_models = crate::agent_labels::capabilities_for(&agent.id)
                        .supports_model_sync()
                        && !agent.active_model.trim().is_empty();
                    let ctx_open =
                        supports_models && picker_agent.as_deref() == Some(agent.id.as_str());
                    if let Some(ev) =
                        Self::render_agent_row(ui, p, agent, supports_models, ctx_open)
                    {
                        action = Some(ev);
                    }
                    if ctx_open && let Some(ev) = Self::render_agent_context_bar(ui, p, agent) {
                        action = Some(ev);
                    }
                }
            });

            ui.row()
                .w_fill()
                .h(22.0)
                .px(2.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .show(|ui| {
                    ui.text(format_args!("已发现 {} 个 AI 工具", snap.agents.len()))
                        .text_size(12.0)
                        .line_height(16.0)
                        .tabular_nums(true)
                        .text_color(c(p.text_tertiary))
                        .truncate();

                    ui.row().items_center().gap(8.0).show(|ui| {
                        pager_action = Self::render_pager(ui, p, page, total_pages);
                        let (_, link_resp) = ui.row().items_center().show_with_response(|ui| {
                            ui.text("在主窗口管理 →")
                                .text_size(12.0)
                                .font_weight(weight(500))
                                .line_height(16.0)
                                .text_color(c(p.accent_text))
                                .truncate();
                        });
                        pointer_on_hover(ui, &link_resp);
                        if link_resp.clicked() {
                            action = Some(AgentAction::OpenAgentsPage);
                        }
                    });
                });
        });

        match pager_action {
            PagerAction::Prev if self.agents_page > 0 => {
                self.agents_page -= 1;
                self.context_picker_agent = None;
            }
            PagerAction::Next if self.agents_page + 1 < total_pages => {
                self.agents_page += 1;
                self.context_picker_agent = None;
            }
            _ => {}
        }

        if let Some(ev) = action {
            match ev {
                AgentAction::OpenAgent(pid) => {
                    self.emit(TrayEvent::OpenAgentInMainWindow(pid));
                    self.dismiss(ui);
                }
                AgentAction::ToggleCtxPicker(pid) => {
                    if self.context_picker_agent.as_deref() == Some(pid.as_str()) {
                        self.context_picker_agent = None;
                    } else {
                        self.context_picker_agent = Some(pid);
                    }
                }
                AgentAction::SetContextCap { agent_id, cap } => {
                    self.apply_agent_context_cap(agent_id, cap);
                }
                AgentAction::OpenAgentsPage => {
                    self.emit(TrayEvent::OpenMainWindow(Some(PageId::Agents)));
                    self.dismiss(ui);
                }
            }
        }
    }

    fn render_agent_row(
        ui: &mut Ui<'_>,
        p: &Palette,
        agent: &TrayAgentItem,
        supports_models: bool,
        ctx_open: bool,
    ) -> Option<AgentAction> {
        let hover_bg = state_layer_hover(p, false);
        let mut action = None;

        ui.row()
            .w_fill()
            .h(44.0)
            .px(14.0)
            .hover(|s| s.bg(hover_bg))
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                let (_, open_resp) = ui
                    .row()
                    .w_fill()
                    .h_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show_with_response(|ui| {
                        ui.row().w_fill().items_center().gap(10.0).show(|ui| {
                            plugin_icon_badge(
                                ui,
                                p,
                                &agent.id,
                                agent.icon_svg.as_deref(),
                                IconName::Terminal,
                                26.0,
                                14.0,
                            );
                            ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                ui.text(&agent.name)
                                    .w_fill()
                                    .text_size(13.0)
                                    .font_weight(weight(500))
                                    .line_height(18.0)
                                    .text_color(c(p.text_primary))
                                    .truncate();
                                ui.text(if agent.synced {
                                    agent.mode_label.as_str()
                                } else {
                                    "尚未接入"
                                })
                                .w_fill()
                                .text_size(11.5)
                                .line_height(15.0)
                                .text_color(c(p.text_tertiary))
                                .truncate();
                            });
                        });

                        if !agent.active_model.trim().is_empty() {
                            ui.row().max_w(164.0).min_w(0.0).items_center().show(|ui| {
                                ui.text(&agent.active_model)
                                    .text_size(12.0)
                                    .font_weight(weight(500))
                                    .line_height(16.0)
                                    .text_color(c(p.text_secondary))
                                    .truncate();
                            });
                        }
                    });
                pointer_on_hover(ui, &open_resp);
                if open_resp.clicked() {
                    action = Some(AgentAction::OpenAgent(agent.id.clone()));
                }

                if supports_models {
                    let badge_bg = c_alpha(
                        p.surface_container_high,
                        if p.is_dark() { 0.82 } else { 0.92 },
                    );
                    let ctx_active = ctx_open || agent.context_cap.is_some();
                    let ctx_hover = state_layer_hover(p, ctx_active);
                    let ctx_label = match (agent.context_cap, agent.global_context_cap) {
                        (Some(cap), _) => format_tray_context_cap(cap),
                        (None, Some(gcap)) => format_tray_context_cap(gcap),
                        (None, None) => "默认".to_string(),
                    };
                    let (_, pill_resp) = ui
                        .row()
                        .h(22.0)
                        .px(8.0)
                        .rounded_full()
                        .bg(if ctx_active {
                            c(p.primary_container)
                        } else {
                            badge_bg
                        })
                        .hover(|s| s.bg(ctx_hover))
                        .items_center()
                        .gap(3.0)
                        .show_with_response(|ui| {
                            ui.text(&ctx_label)
                                .text_size(11.0)
                                .font_weight(weight(if ctx_active { 600 } else { 500 }))
                                .tabular_nums(true)
                                .text_color(c(if ctx_active {
                                    p.on_primary_container
                                } else {
                                    p.text_secondary
                                }))
                                .truncate();
                            ui.icon(if ctx_open {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .size(10.0)
                            .text_color(c(if ctx_active {
                                p.on_primary_container
                            } else {
                                p.text_tertiary
                            }));
                        });
                    pointer_on_hover(ui, &pill_resp);
                    if pill_resp.clicked() {
                        action = Some(AgentAction::ToggleCtxPicker(agent.id.clone()));
                    }
                }
            });

        action
    }

    fn render_agent_context_bar(
        ui: &mut Ui<'_>,
        p: &Palette,
        agent: &TrayAgentItem,
    ) -> Option<AgentAction> {
        let bar_bg = c_alpha(
            p.surface_container_high,
            if p.is_dark() { 0.62 } else { 0.78 },
        );
        let chip_idle_bg = c_alpha(p.canvas, if p.is_dark() { 0.76 } else { 0.92 });
        let is_default = agent.context_cap.is_none();
        let mut picked = None;

        ui.column().w_fill().show(|ui| {
            ui.row().w_fill().h(1.0).bg(c_alpha(p.hairline, 0.65));
            ui.row()
                .w_fill()
                .h(33.0)
                .px(14.0)
                .bg(bar_bg)
                .items_center()
                .justify_between()
                .gap(8.0)
                .show(|ui| {
                    ui.text("上下文")
                        .text_size(11.0)
                        .text_color(c(p.text_tertiary))
                        .truncate();

                    ui.row().w_fill().items_center().gap(4.0).show(|ui| {
                        let def_hover = state_layer_hover(p, is_default);
                        let (_, def_resp) = ui
                            .row()
                            .h(22.0)
                            .px(8.0)
                            .rounded_full()
                            .bg(if is_default {
                                c(p.primary_container)
                            } else {
                                chip_idle_bg
                            })
                            .hover(|s| s.bg(def_hover))
                            .items_center()
                            .show_with_response(|ui| {
                                ui.text("默认")
                                    .text_size(11.0)
                                    .font_weight(weight(if is_default { 600 } else { 500 }))
                                    .text_color(c(if is_default {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    }))
                                    .truncate();
                            });
                        pointer_on_hover(ui, &def_resp);
                        if def_resp.clicked() {
                            picked = Some(AgentAction::SetContextCap {
                                agent_id: agent.agent_id.clone(),
                                cap: None,
                            });
                        }

                        for &(chip_label, tokens) in TRAY_CONTEXT_PRESETS {
                            let selected = crate::tray::matches_context_cap_preset(
                                agent.context_cap,
                                Some(tokens),
                            );
                            let chip_hover = state_layer_hover(p, selected);
                            let (_, chip_resp) = ui
                                .row()
                                .h(22.0)
                                .px(8.0)
                                .rounded_full()
                                .bg(if selected {
                                    c(p.primary_container)
                                } else {
                                    chip_idle_bg
                                })
                                .hover(|s| s.bg(chip_hover))
                                .items_center()
                                .show_with_response(|ui| {
                                    ui.text(chip_label)
                                        .text_size(11.0)
                                        .font_weight(weight(if selected { 600 } else { 500 }))
                                        .tabular_nums(true)
                                        .text_color(c(if selected {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        }))
                                        .truncate();
                                });
                            pointer_on_hover(ui, &chip_resp);
                            if chip_resp.clicked() {
                                picked = Some(AgentAction::SetContextCap {
                                    agent_id: agent.agent_id.clone(),
                                    cap: Some(tokens),
                                });
                            }
                        }
                    });
                });
        });

        picked
    }

    fn apply_agent_context_cap(&mut self, agent_id: String, cap: Option<u64>) {
        self.popup.store.update(|s| {
            for agent in &mut s.agents {
                if agent.agent_id == agent_id {
                    agent.context_cap = cap;
                }
            }
        });
        self.context_picker_agent = None;
        self.emit(TrayEvent::SetAgentContextCap { agent_id, cap });
    }
}
