use desktop_model::plugins::{LocalPluginsSnapshot, PluginHost};
use zenpie_api::RouterStatus;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterEngineAvailability {
    Active(String),

    Loading,

    Disabled {
        id: String,
        host: PluginHost,
        needs_confirm: bool,
    },

    Uninstalled,
}

impl RouterEngineAvailability {
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Disabled { .. } | Self::Uninstalled)
    }
}

pub fn resolve_router_engine_availability(
    router_status: Option<&RouterStatus>,
    local_plugins: Option<&LocalPluginsSnapshot>,
) -> RouterEngineAvailability {
    if let Some(rs) = router_status
        && let Some(active_id) = rs
            .plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return RouterEngineAvailability::Active(active_id.to_string());
    }
    if router_status.is_none() && local_plugins.is_none() {
        return RouterEngineAvailability::Loading;
    }
    let installed_router = local_plugins.and_then(|snap| {
        snap.installed
            .iter()
            .find(|r| r.slots.iter().any(|s| s == "router"))
    });
    if let Some(row) = installed_router {
        if router_status.is_none() && row.active {
            return RouterEngineAvailability::Active(row.id.clone());
        }
        return RouterEngineAvailability::Disabled {
            id: row.id.clone(),
            host: row.host,
            needs_confirm: !row.pending_reasons.is_empty(),
        };
    }
    RouterEngineAvailability::Uninstalled
}

use crate::ui::components::ContainerDynExt;

use cpui::Ui;
use cpui_icons::IconName;

use super::catalog::effective_provider_capabilities;
use super::route_catalog::effective_router_config;
use super::route_editor::RouteEditorState;
use crate::ui::ShellView;
use crate::ui::components::{c, empty_state_card, padded_page, scroll_column};
use desktop_model::session::Command;
use desktop_model::shell::{PluginCategory, PluginSection};

#[derive(Debug, Clone, PartialEq, Eq)]
enum RouterBannerAction {
    EnablePlugin { id: String, host: PluginHost },
    OpenMarketplace,
    OpenCorePlugins,
}

fn padded_scroll_section(ui: &mut Ui<'_>, body: impl FnOnce(&mut Ui<'_>)) {
    padded_page(ui).gap(14.0).show(|ui| {
        scroll_column(ui).show(|ui| {
            ui.column().w_fill().pb(24.0).gap(16.0).show(body);
        });
    });
}

impl ShellView {
    pub(super) fn live_routing_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        if self.live.is_none() {
            return;
        }

        ui.column()
            .fill()
            .bg(c(p.canvas))
            .overflow_hidden()
            .show(|ui| {
                let availability = self
                    .live
                    .as_ref()
                    .map(|live| {
                        resolve_router_engine_availability(
                            live.router_status.as_ref(),
                            live.local_plugins.as_ref(),
                        )
                    })
                    .unwrap_or(RouterEngineAvailability::Loading);

                if availability.is_blocked() {
                    padded_scroll_section(ui, |ui| {
                        self.render_router_missing_gate(ui, &availability);
                    });
                } else {
                    if let RouterEngineAvailability::Active(ref plugin_id) = availability
                        && let Some(live) = self.live.as_mut()
                    {
                        live.ensure_plugin_ui_loaded(plugin_id);
                    }
                    let copied_route = self.live.as_ref().and_then(|live| {
                        let caps = effective_provider_capabilities(live);
                        let router_cfg =
                            effective_router_config(&live.router_config, &live.router_settings);
                        let snap = RouteEditorState::build_snapshot(live, &caps, &router_cfg);
                        let tx = live.tx.clone();
                        self.models_ui
                            .route_editor
                            .render(ui, &p, &tx, &snap, false)
                    });
                    if let Some(copied) = copied_route {
                        self.push_toast(format!("已复制「{copied}」"), false);
                    }
                }
            });
    }

    fn apply_router_banner_action(&mut self, act: RouterBannerAction) {
        match act {
            RouterBannerAction::EnablePlugin { id, host } => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::SwitchExclusive {
                        id,
                        slot: "router".to_string(),
                        host,
                    });
                }
            }
            RouterBannerAction::OpenMarketplace => {
                self.open_plugins(PluginSection::Marketplace, PluginCategory::Core);
            }
            RouterBannerAction::OpenCorePlugins => {
                self.open_plugins(PluginSection::Installed, PluginCategory::Core);
            }
        }
    }

    fn render_router_missing_gate(
        &mut self,
        ui: &mut Ui<'_>,
        availability: &RouterEngineAvailability,
    ) {
        let p = self.palette;
        let (title, desc, primary, secondary) = match availability {
            RouterEngineAvailability::Disabled {
                id,
                host,
                needs_confirm,
            } => {
                let primary = if *needs_confirm {
                    ("前往插件管理确认权限", RouterBannerAction::OpenCorePlugins)
                } else {
                    (
                        "立即启用路由插件",
                        RouterBannerAction::EnablePlugin {
                            id: id.clone(),
                            host: *host,
                        },
                    )
                };
                let secondary = (!*needs_confirm)
                    .then_some(("前往插件管理", RouterBannerAction::OpenCorePlugins));
                (
                    format!("路由组插件（{id}）当前未启用（可选）"),
                    "未启用时不影响「模型供应商」开关模型、「AI 工具」选择直连模型及「供应商/模型」直连调用；启用插件后即可恢复多节点路由、故障转移与模型别名。".to_string(),
                    primary,
                    secondary,
                )
            }
            _ => (
                "未安装路由组插件（可选增强功能）".to_string(),
                "「路由与转发」用于配置多节点路由、故障转移与模型别名，属于可选增强插件。不安装也可正常在「模型供应商」管理模型并在「AI 工具」直连使用；如需高级路由组，可在插件市场安装并启用。".to_string(),
                ("前往插件市场安装", RouterBannerAction::OpenMarketplace),
                None,
            ),
        };
        let mut triggered: Option<RouterBannerAction> = None;
        empty_state_card(ui, &p, IconName::Replace, title, desc, |ui| {
            ui.row().items_center().gap(8.0).show(|ui| {
                if ui.button(primary.0).primary().clicked() {
                    triggered = Some(primary.1.clone());
                }
                if let Some((sec_lbl, sec_act)) = &secondary
                    && ui.button(*sec_lbl).outline().clicked()
                {
                    triggered = Some(sec_act.clone());
                }
            });
        });
        if let Some(act) = triggered {
            self.apply_router_banner_action(act);
        }
    }
}
