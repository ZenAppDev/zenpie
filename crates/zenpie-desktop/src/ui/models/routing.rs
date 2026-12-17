//! Flattened `路由与转发` (`PageId::Routing`) workspace:
//! - Optional route-group & alias enhancement workspace powered by an active `Slot::Router` plugin
//! - Full-height Master-Detail 2-pane workspace without a top title bar (aligned with `模型供应商`).

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::RouterStatus;

use super::catalog::effective_provider_capabilities;
use super::route_catalog::effective_router_config;
use super::route_editor::RouteEditorState;
use crate::plugins::{LocalPluginsSnapshot, PluginHost};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::ui::ShellView;
use crate::ui::components::{c, empty_state_card, padded_page, scroll_column};

/// 可选路由组插件（`Slot::Router`，如 `router-core`）的当前可用状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum RouterEngineAvailability {
    /// 已安装且正在运行。
    Active(String),
    /// 首次连接网关中，尚未拿到路由状态与插件清单。
    Loading,
    /// 已安装但未启用或待确认权限。
    Disabled {
        id: String,
        host: PluginHost,
        needs_confirm: bool,
    },
    /// 尚未安装任何 `Slot::Router` 路由组插件。
    Uninstalled,
}

impl RouterEngineAvailability {
    /// 已明确检测到路由组插件未安装或未运行，仅锁定「路由与转发」页的路由组编辑器（不影响基础模型开关与 AI 工具直连同步）。
    pub(in crate::ui) fn is_blocked(&self) -> bool {
        matches!(self, Self::Disabled { .. } | Self::Uninstalled)
    }
}

/// 根据实时 `RouterStatus` 与本地插件快照解析可选路由组插件状态。
pub(in crate::ui) fn resolve_router_engine_availability(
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum RouterBannerAction {
    EnablePlugin { id: String, host: PluginHost },
    OpenMarketplace,
    OpenCorePlugins,
}

fn padded_scroll_section(ui: &mut Ui<'_>, body: impl FnOnce(&mut Ui<'_>)) {
    padded_page(ui).gap(14.0).children(|ui| {
        scroll_column(ui).children(|ui| {
            ui.column().w_fill().pb(24.0).gap(16.0).children(body);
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
            .children(|ui| {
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
            ui.row().items_center().gap(8.0).children(|ui| {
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

#[cfg(test)]
mod tests {
    use cpui::{Context, Offscreen, Theme};
    use zenpie_api::RouterStatus;

    use super::{RouterEngineAvailability, resolve_router_engine_availability};
    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
    use crate::shell::PageId;
    use crate::tokens::ThemeMode;
    use crate::ui::ShellView;

    fn router_row(id: &str, enabled: bool, active: bool) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: "智能路由".into(),
            version: "0.2.0".into(),
            kind: "wasm".into(),
            host: PluginHost::Gateway,
            slots: vec!["router".into()],
            source: "official".into(),
            enabled,
            active,
            state_label: if active { "已激活" } else { "已停用" }.into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: serde_json::Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn router_availability_reflects_active_disabled_and_uninstalled_states() {
        assert_eq!(
            resolve_router_engine_availability(None, None),
            RouterEngineAvailability::Loading
        );
        assert!(!resolve_router_engine_availability(None, None).is_blocked());
        assert!(
            resolve_router_engine_availability(
                Some(&RouterStatus::default()),
                Some(&LocalPluginsSnapshot::default()),
            )
            .is_blocked()
        );
        assert!(
            resolve_router_engine_availability(
                Some(&RouterStatus::default()),
                Some(&LocalPluginsSnapshot {
                    installed: vec![router_row("router-core", false, false)],
                    ..LocalPluginsSnapshot::default()
                }),
            )
            .is_blocked()
        );
        assert!(
            !resolve_router_engine_availability(
                Some(&RouterStatus {
                    plugin_id: Some("router-core".into()),
                    ..RouterStatus::default()
                }),
                None,
            )
            .is_blocked()
        );
    }

    #[core::prelude::v1::test]
    fn routing_page_omits_top_header_bar_to_match_providers_page() {
        let mut shell =
            ShellView::new(PageId::Routing, ThemeMode::Light, false).with_preview_live();
        shell.reduce_motion = true;
        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);

        let texts: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect();
        assert!(
            !texts.iter().any(|t| t == "路由引擎正常"),
            "PageId::Routing must not render the top header status bar"
        );
        assert!(
            texts.iter().any(|t| t == "+ 新建"),
            "PageId::Routing must render the 2-pane left rail directly"
        );
    }
}
