use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use super::ShellView;
use super::components::{
    banner_card, label, padded_page, page_header_bar, scroll_column, surface_card,
};
use crate::pages::Status;
use crate::shell::{PageId, SettingsSection, title_for};
use crate::tokens::{size, type_scale};

impl ShellView {
    fn resolve_capability_plugin_id(&self, slot: &str) -> String {
        self.capabilities
            .iter()
            .find(|c| c.slot == slot)
            .map(|c| c.plugin_id.clone())
            .unwrap_or_default()
    }

    pub(in crate::ui) fn content(&mut self, ui: &mut Ui<'_>) {
        if self.live.is_some() {
            let page = self.page.clone();
            match page {
                PageId::Overview => self.live_overview(ui),
                PageId::Agents | PageId::AgentDefaults => {
                    let is_defaults = matches!(page, PageId::AgentDefaults);
                    let is_remote = self
                        .live
                        .as_ref()
                        .is_some_and(|l| !l.active_workspace.is_local());
                    if is_remote {
                        let p = *self.palette();
                        ui.column().fill().show(|ui| {
                            ui.row()
                                .w_fill()
                                .px(size::CONTENT_PAD.1)
                                .pt(12.0)
                                .show(|ui| {
                                    banner_card(
                                        ui,
                                        &p,
                                        Status::Warn,
                                        IconName::Warning,
                                        "当前正在管理远程服务器的同步策略；为保护本机 AI 工具配置不被误改，本机一键写入已锁定，如需写入本机 AI 工具请先切回本机。",
                                        |_| {},
                                    );
                                });
                            ui.column().fill().show(|ui| {
                                if is_defaults {
                                    self.live_agent_defaults(ui);
                                } else {
                                    self.live_agents(ui);
                                }
                            });
                        });
                    } else if is_defaults {
                        self.live_agent_defaults(ui);
                    } else {
                        self.live_agents(ui);
                    }
                }
                PageId::Mcp => {
                    let pid = self.resolve_capability_plugin_id("mcp");
                    self.live_matrix(ui, &pid);
                }
                PageId::Skills => {
                    let pid = self.resolve_capability_plugin_id("skills");
                    self.live_matrix(ui, &pid);
                }
                PageId::GlobalRules => self.live_global_rules(ui),
                PageId::Capability(plugin) => self.live_matrix(ui, &plugin),
                PageId::Providers | PageId::Routing => self.live_models(ui),
                PageId::Gateway => self.live_gateway_bridge(ui),
                PageId::Usage | PageId::Requests => self.live_usage(ui),
                PageId::Logs => {
                    ui.column().fill().overflow_hidden().show(|ui| {
                        self.render_settings_tab_bar(ui);
                        ui.column().fill().overflow_hidden().show(|ui| {
                            self.live_usage(ui);
                        });
                    });
                }
                PageId::Plugins => self.live_plugins(ui),
                PageId::Settings(SettingsSection::Appearance) => {
                    ui.column().fill().overflow_hidden().show(|ui| {
                        self.render_settings_tab_bar(ui);
                        ui.column().fill().overflow_hidden().show(|ui| {
                            self.live_appearance_settings(ui);
                        });
                    });
                }
                PageId::Settings(section) => {
                    ui.column().fill().overflow_hidden().show(|ui| {
                        self.render_settings_tab_bar(ui);
                        ui.column().fill().overflow_hidden().show(|ui| {
                            self.live_settings_section(ui, section);
                        });
                    });
                }
            }
            return;
        }

        if matches!(
            self.page,
            PageId::Settings(SettingsSection::Appearance | SettingsSection::About)
        ) {
            ui.column().fill().overflow_hidden().show(|ui| {
                self.render_settings_tab_bar(ui);
                ui.column().fill().overflow_hidden().show(|ui| {
                    if self.page == PageId::Settings(SettingsSection::Appearance) {
                        self.live_appearance_settings(ui);
                    } else {
                        self.live_settings_section(ui, SettingsSection::About);
                    }
                });
            });
            return;
        }

        let p = *self.palette();
        let title = title_for(&self.page, &self.nav);
        padded_page(ui).gap(16.0).show(|ui| {
            page_header_bar(ui, &p, &title, None, |_| {});
            scroll_column(ui).gap(16.0).show(|ui| {
                surface_card(ui, &p).p(20.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
        });
    }
}
