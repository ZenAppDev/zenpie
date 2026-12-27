use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

use super::marketplace_model::{
    MarketplaceInstallState, catalog_slot_names, is_entry_deprecated,
    partition_and_sort_marketplace, resolve_marketplace_install_state,
};
use super::modals::InstallPreviewSpec;
use super::search::with_plugins_ui_mut;
use super::{exclusive_slot_of, plugin_icon_tile};
use crate::ui::ShellView;
use crate::ui::components::{
    c, empty_state_card, hairline_h, info_pill, label, mono_chip, pointer_on_hover,
    state_layer_hover, status_pill, subtle_pill, surface_card,
};
use crate::ui::motion::mount_gated_skeleton_cards;
use desktop_model::pages::Status;
use desktop_model::plugins::{
    CatalogPluginRow, LocalPluginsSnapshot, PluginHost, RemoveConfirmModel, resolve_plugin_icon_svg,
};
use desktop_model::session::Command;
use desktop_model::shell::PluginCategory;
use desktop_model::tokens::{grid_columns, sidebar_collapsed, size, type_scale};

pub(super) struct MarketplaceViewFilter<'a> {
    pub(super) category: PluginCategory,
    pub(super) query: &'a str,
    pub(super) source_filter: Option<&'a str>,
    pub(super) hide_installed: bool,
    pub(super) show_deprecated: bool,
}

enum MarketplaceCardAction {
    PreviewInstall {
        id: String,
        display_name: String,
        description: Option<String>,
        version: String,
        source: String,
        host: PluginHost,
    },
    PreviewUpdate {
        id: String,
        host: PluginHost,
    },
    RequestRemove(RemoveConfirmModel),
}

fn compute_marketplace_cols(viewport_w: f32, sidebar_pref_collapsed: bool) -> u32 {
    let mut cols = grid_columns(viewport_w);
    let sidebar_w = if sidebar_pref_collapsed || sidebar_collapsed(viewport_w) {
        size::SIDEBAR_COLLAPSED_W
    } else {
        size::SIDEBAR_W
    };
    let content_avail = (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1 - 24.0)
        .min(size::CONTENT_MAX_W - 2.0 * size::CONTENT_PAD.1)
        .max(320.0);
    let calc_card_w = |n: usize| -> f32 {
        ((content_avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor()
    };
    while cols > 1 && calc_card_w(cols) < size::MIN_CARD_W {
        cols -= 1;
    }
    cols.max(1) as u32
}

impl ShellView {
    pub(super) fn render_marketplace_section(
        &mut self,
        ui: &mut Ui<'_>,
        filter: MarketplaceViewFilter<'_>,
    ) {
        let MarketplaceViewFilter {
            category,
            query,
            source_filter,
            hide_installed,
            show_deprecated,
        } = filter;
        let p = *self.palette();
        let remote_opt = self.live.as_ref().and_then(|l| l.remote_catalog.as_ref());
        let local_opt = self.live.as_ref().and_then(|l| l.local_plugins.as_ref());
        let catalog_syncing = self.live.as_ref().is_some_and(|l| l.catalog_syncing);

        let Some(remote) = remote_opt else {
            if catalog_syncing {
                ui.column().w_fill().gap(14.0).show(|ui| {
                    mount_gated_skeleton_cards(ui, &p, 6, 320.0, true, true);
                    empty_state_card(
                        ui,
                        &p,
                        IconName::Globe,
                        "正在加载插件市场目录…",
                        "正在同步官方与已添加插件来源的最新目录，已安装的插件可继续正常使用。",
                        |_| {},
                    );
                });
                return;
            }

            let mut refresh_now = false;
            empty_state_card(
                ui,
                &p,
                IconName::Globe,
                "尚未拉取插件市场目录",
                "点击下方按钮立即获取官方与社区扩展插件目录，或通过「管理插件源」从 GitHub 仓库直接安装。",
                |ui| {
                    if ui
                        .button("立即刷新市场")
                        .icon(IconName::Refresh)
                        .primary()
                        .clicked()
                    {
                        refresh_now = true;
                    }
                },
            );
            if refresh_now && let Some(live) = &mut self.live {
                let _ = live.tx.send(Command::SyncPlugins {
                    force: true,
                    mark_seen: true,
                });
                live.message = Some("正在刷新插件市场目录…".into());
            }
            return;
        };

        if remote.catalog.is_empty() {
            let mut refresh_now = false;
            empty_state_card(
                ui,
                &p,
                IconName::Globe,
                "当前插件市场暂无可展示插件",
                "点击下方「立即刷新市场」重试，或通过「管理插件源」添加新的插件来源。",
                |ui| {
                    if ui
                        .button("立即刷新市场")
                        .icon(IconName::Refresh)
                        .primary()
                        .clicked()
                    {
                        refresh_now = true;
                    }
                },
            );
            if refresh_now && let Some(live) = &self.live {
                let _ = live.tx.send(Command::SyncPlugins {
                    force: true,
                    mark_seen: true,
                });
            }
            return;
        }

        let (active_items, deprecated_items) = partition_and_sort_marketplace(
            remote,
            local_opt,
            category,
            source_filter,
            hide_installed,
            query,
        );

        if active_items.is_empty() && deprecated_items.is_empty() {
            if category == PluginCategory::Tools
                && query.trim().is_empty()
                && source_filter.is_none()
                && !hide_installed
            {
                empty_state_card(
                    ui,
                    &p,
                    IconName::Wrench,
                    "市场暂无已上架的实用工具",
                    "实用工具用于清理、迁移与维护扩展，与 MCPs 无关。后续版本上架后将在此展示，你也可通过「管理插件源」直接安装社区插件。",
                    |_| {},
                );
                return;
            }

            let mut reset_filters = false;
            empty_state_card(
                ui,
                &p,
                IconName::Search,
                "未找到符合筛选条件的市场插件",
                "可重置当前搜索词、来源筛选或「隐藏已安装」开关后重新查看。",
                |ui| {
                    if ui.button("重置筛选条件").outline().clicked() {
                        reset_filters = true;
                    }
                },
            );
            if reset_filters {
                with_plugins_ui_mut(self, |st| {
                    st.marketplace_query.clear();
                    st.marketplace_source_filter = None;
                    st.marketplace_source_menu_open = false;
                    st.marketplace_hide_installed = false;
                });
                self.set_plugin_category(PluginCategory::All);
            }
            return;
        }

        let (viewport_w, viewport_h) = ui.window_size();
        let cols = compute_marketplace_cols(viewport_w, self.sidebar_collapsed);
        let default_cap =
            ((viewport_h / 180.0).ceil().max(4.0) as usize * cols as usize * 2).max(24);
        let visible_limit =
            with_plugins_ui_mut(self, |st| st.marketplace_visible_limit).max(default_cap);
        let shown_active_count = active_items.len().min(visible_limit);
        let hidden_active_count = active_items.len().saturating_sub(shown_active_count);
        let mut card_action: Option<MarketplaceCardAction> = None;
        let mut toggle_deprecated = false;
        let mut expand_more = false;

        ui.column().w_fill().gap(18.0).show(|ui| {
            if !active_items.is_empty() {
                ui.grid_cols(cols)
                    .w_fill()
                    .gap(size::GRID_GAP)
                    .items_stretch()
                    .show(|ui| {
                        for item in &active_items[..shown_active_count] {
                            if let Some(act) =
                                self.render_marketplace_card(ui, local_opt, item, false)
                            {
                                card_action = Some(act);
                            }
                        }
                    });
                if hidden_active_count > 0 {
                    ui.row().w_fill().justify_center().show(|ui| {
                        if ui
                            .button(format!("显示更多插件（剩余 {hidden_active_count} 个）"))
                            .outline()
                            .clicked()
                        {
                            expand_more = true;
                        }
                    });
                }
            }

            if !deprecated_items.is_empty() {
                let dep_count = deprecated_items.len();
                let hover_bg = state_layer_hover(&p, false);
                ui.column().w_fill().gap(12.0).show(|ui| {
                    let (_, dep_resp) = ui
                        .row()
                        .w_fill()
                        .px(14.0)
                        .py(10.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.surface_container))
                        .border(1.0, c(p.hairline))
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .show_with_response(|ui| {
                            ui.row().items_center().gap(8.0).show(|ui| {
                                ui.icon(if show_deprecated {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("已弃用的旧版插件（{dep_count}）"),
                                );
                            });
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                if show_deprecated {
                                    "点击收起"
                                } else {
                                    "默认折叠，点击展开查看"
                                },
                            );
                        });
                    pointer_on_hover(ui, &dep_resp);
                    if dep_resp.clicked() {
                        toggle_deprecated = true;
                    }

                    if show_deprecated {
                        ui.grid_cols(cols)
                            .w_fill()
                            .gap(size::GRID_GAP)
                            .items_stretch()
                            .show(|ui| {
                                for item in &deprecated_items {
                                    if let Some(act) =
                                        self.render_marketplace_card(ui, local_opt, item, true)
                                    {
                                        card_action = Some(act);
                                    }
                                }
                            });
                    }
                });
            }
        });

        if toggle_deprecated {
            with_plugins_ui_mut(self, |st| {
                st.marketplace_show_deprecated = !st.marketplace_show_deprecated;
            });
        }
        if expand_more {
            with_plugins_ui_mut(self, |st| {
                st.marketplace_visible_limit = visible_limit.saturating_add(48);
            });
        }
        if let Some(act) = card_action {
            self.apply_marketplace_card_action(act);
        }
    }

    fn render_marketplace_card(
        &self,
        ui: &mut Ui<'_>,
        local: Option<&LocalPluginsSnapshot>,
        item: &CatalogPluginRow,
        dimmed: bool,
    ) -> Option<MarketplaceCardAction> {
        let p = *self.palette();
        let id = &item.entry.id;
        let src = &item.source_id;
        let host = item.host;
        let slots = catalog_slot_names(item);
        let is_core = exclusive_slot_of(&slots).is_some();
        let slot_label = PluginCategory::slot_label(&slots);

        let display_name = if item.entry.name.trim().is_empty() {
            item.entry.id.as_str()
        } else {
            item.entry.name.as_str()
        };
        let description = if item.entry.description.trim().is_empty() {
            "暂无插件功能简介。"
        } else {
            item.entry.description.trim()
        };
        let is_official = src == "official";
        let is_new = item.new_in_registry;
        let is_deprecated = is_entry_deprecated(&item.entry.deprecated);

        let install_state = resolve_marketplace_install_state(item, local);
        let installed_row = local.and_then(|l| l.installed.iter().find(|r| r.id == *id));
        let is_installed_active = installed_row.is_some_and(|r| r.active);
        let remove_model = match installed_row {
            Some(r) => RemoveConfirmModel {
                id: r.id.clone(),
                name: r.name.clone(),
                version: r.version.clone(),
                host: r.host,
                slots: r.slots.clone(),
                active: r.active,
            },
            None => RemoveConfirmModel {
                id: item.entry.id.clone(),
                name: display_name.to_string(),
                version: item.entry.version.clone(),
                host,
                slots: slots.clone(),
                active: false,
            },
        };

        let is_updating = self.live.as_ref().is_some_and(|l| l.is_plugin_updating(id));
        let hover_bg = state_layer_hover(&p, false);
        let mut action = None;

        ui.key(format!("market-card-{id}"), |ui| {
            surface_card(ui, &p)
                .h_fill()
                .min_w(0.0)
                .p(16.0)
                .gap(12.0)
                .hover(|s| s.bg(hover_bg))
                .when(dimmed, |c| c.opacity(0.68))
                .justify_between()
                .show(|ui| {
                    ui.column().w_fill().gap(10.0).show(|ui| {
                        ui.row()
                            .w_fill()
                            .items_start()
                            .justify_between()
                            .gap(10.0)
                            .show(|ui| {
                                ui.row()
                                    .w_fill()
                                    .min_w(0.0)
                                    .items_center()
                                    .gap(10.0)
                                    .show(|ui| {
                                        let remote_ref = self
                                            .live
                                            .as_ref()
                                            .and_then(|l| l.remote_catalog.as_ref());
                                        let icon_svg =
                                            resolve_plugin_icon_svg(id, local, remote_ref);
                                        plugin_icon_tile(
                                            ui,
                                            &p,
                                            icon_svg,
                                            &slots,
                                            is_installed_active,
                                        );
                                        ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                            label(
                                                ui,
                                                type_scale::GROUP,
                                                p.text_primary,
                                                display_name,
                                            )
                                            .w_fill()
                                            .truncate();
                                            label(ui, type_scale::CAPTION, p.text_tertiary, id)
                                                .w_fill()
                                                .truncate();
                                        });
                                    });

                                ui.row()
                                    .flex_wrap()
                                    .justify_end()
                                    .items_center()
                                    .gap(5.0)
                                    .show(|ui| {
                                        if is_deprecated {
                                            status_pill(ui, &p, Status::Warn, "已弃用");
                                        } else if is_new {
                                            status_pill(ui, &p, Status::Ok, "新上架");
                                        }
                                        if is_official {
                                            info_pill(ui, &p, "官方源");
                                        } else {
                                            subtle_pill(ui, &p, src);
                                        }
                                    });
                            });

                        ui.column().w_fill().min_h(38.0).show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, description)
                                .w_fill()
                                .line_clamp(2);
                        });
                    });

                    ui.column().w_fill().gap(10.0).show(|ui| {
                        hairline_h(ui, &p);
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .show(|ui| {
                                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                                    subtle_pill(ui, &p, slot_label);
                                    if is_core {
                                        info_pill(ui, &p, "核心组件");
                                    }
                                    mono_chip(ui, &p, format!("v{}", item.entry.version));
                                });

                                ui.row()
                                    .items_center()
                                    .gap(6.0)
                                    .show(|ui| match &install_state {
                                        MarketplaceInstallState::NotInstalled => {
                                            if ui.button("查看并安装").primary().clicked() {
                                                let desc = item.entry.description.trim();
                                                action =
                                                    Some(MarketplaceCardAction::PreviewInstall {
                                                        id: id.clone(),
                                                        display_name: display_name.to_string(),
                                                        description: (!desc.is_empty())
                                                            .then(|| desc.to_string()),
                                                        version: item.entry.version.clone(),
                                                        source: src.clone(),
                                                        host,
                                                    });
                                            }
                                        }
                                        MarketplaceInstallState::UpdateAvailable {
                                            latest_version,
                                            ..
                                        } => {
                                            let btn_label = if is_updating {
                                                "更新中…".to_string()
                                            } else {
                                                format!("更新 v{latest_version}")
                                            };
                                            if ui
                                                .button(btn_label)
                                                .primary()
                                                .loading(is_updating)
                                                .clicked()
                                            {
                                                action =
                                                    Some(MarketplaceCardAction::PreviewUpdate {
                                                        id: id.clone(),
                                                        host,
                                                    });
                                            }
                                            if ui
                                                .button("卸载")
                                                .danger()
                                                .ghost()
                                                .disabled(is_updating)
                                                .clicked()
                                            {
                                                action =
                                                    Some(MarketplaceCardAction::RequestRemove(
                                                        remove_model.clone(),
                                                    ));
                                            }
                                        }
                                        MarketplaceInstallState::InstalledUpToDate { .. } => {
                                            if ui.button("卸载").danger().ghost().clicked() {
                                                action =
                                                    Some(MarketplaceCardAction::RequestRemove(
                                                        remove_model.clone(),
                                                    ));
                                            }
                                        }
                                        MarketplaceInstallState::Incompatible(reason) => {
                                            status_pill(ui, &p, Status::Warn, reason);
                                        }
                                    });
                            });
                    });
                });
        });
        action
    }

    fn apply_marketplace_card_action(&mut self, action: MarketplaceCardAction) {
        match action {
            MarketplaceCardAction::PreviewInstall {
                id,
                display_name,
                description,
                version,
                source,
                host,
            } => {
                self.start_install_preview(InstallPreviewSpec {
                    id,
                    display_name,
                    description,
                    target_version: Some(version),
                    source: Some(source),
                    host,
                    loading_message: None,
                });
            }
            MarketplaceCardAction::PreviewUpdate { id, host } => {
                self.start_plugin_update(id, host);
            }
            MarketplaceCardAction::RequestRemove(model) => {
                if let Some(live) = &mut self.live {
                    live.pending_remove = Some(model);
                }
            }
        }
    }
}
