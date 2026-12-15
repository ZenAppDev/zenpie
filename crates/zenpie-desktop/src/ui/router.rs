//! 页面路由分发（`ShellView::content`）。

use cpui::Ui;
use cpui_icons::IconName;

use super::ShellView;
use super::components::{
    c, c_alpha, label, padded_page, page_header_bar, scroll_column, tonal_section,
};
use crate::session::{Command, WorkspaceTarget};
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
                        let mut switch_local = false;
                        ui.column().fill().children(|ui| {
                            ui.row()
                                .w_fill()
                                .mx(size::CONTENT_PAD.1)
                                .mt(12.0)
                                .px(12.0)
                                .py(8.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(c(p.warn_soft))
                                .border(1.0, c_alpha(p.warn, 0.28))
                                .items_center()
                                .justify_between()
                                .gap(10.0)
                                .children(|ui| {
                                    ui.row().w_fill().items_center().gap(7.0).children(|ui| {
                                        ui.icon(IconName::Warning)
                                            .size(14.0)
                                            .text_color(c(p.warn));
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            "当前正在管理远程服务器的同步策略；为保护本机 AI 工具配置不被误改，本机一键写入/预览已锁定，如需写入本机工具请先切回本机。",
                                        );
                                    });
                                    if ui.button("切回本机").outline().clicked() {
                                        switch_local = true;
                                    }
                                });
                            ui.column().fill().children(|ui| {
                                if is_defaults {
                                    self.live_agent_defaults(ui);
                                } else {
                                    self.live_agents(ui);
                                }
                            });
                        });
                        if switch_local && let Some(live) = &self.live {
                            let _ = live
                                .tx
                                .send(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                        }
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
                PageId::Usage | PageId::Requests | PageId::Logs => self.live_usage(ui),
                PageId::Plugins => self.live_plugins(ui),
                PageId::Settings(SettingsSection::Appearance) => self.live_appearance_settings(ui),
                PageId::Settings(section) => self.live_settings_section(ui, section),
            }
            return;
        }

        if matches!(
            self.page,
            PageId::Settings(SettingsSection::Appearance | SettingsSection::About)
        ) {
            if self.page == PageId::Settings(SettingsSection::Appearance) {
                self.live_appearance_settings(ui);
            } else {
                self.live_settings_section(ui, SettingsSection::About);
            }
            return;
        }

        let p = *self.palette();
        let title = title_for(&self.page, &self.nav);
        padded_page(ui).gap(16.0).children(|ui| {
            page_header_bar(ui, &p, &title, None, |_| {});
            scroll_column(ui).gap(16.0).children(|ui| {
                tonal_section(ui, &p).p(20.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                });
            });
        });
    }
}
