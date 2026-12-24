pub mod decl_action_form;
mod decl_actions;
pub mod decl_form;
pub mod decl_merge;
mod decl_nodes;
mod inspector;
mod inspector_overlay;
mod inspector_render;
mod installed;
mod marketplace;
pub mod marketplace_model;
mod modals;
mod search;
mod sources_sheet;

use super::components::{c, filter_chip};
use super::svg_icon::{plugin_icon_tint, render_plugin_icon};
use crate::pages::Status;
use crate::plugins::{
    EXCLUSIVE_SLOTS, InstalledPluginRow, LocalPluginsSnapshot, RemoteCatalogSnapshot,
    resolve_installed_description,
};
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::Palette;
use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

pub fn plugin_scroll_id(section: PluginSection, category: PluginCategory) -> String {
    format!("live-plugins-scroll-{}-{}", section.key(), category.key())
}

pub fn plugin_inspector_scroll_id(plugin_id: &str) -> String {
    format!("plugin-inspector-scroll-{plugin_id}")
}

pub fn exclusive_slot_of(slots: &[String]) -> Option<&str> {
    slots
        .iter()
        .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()) || s.as_str() == "catalog")
        .map(String::as_str)
}

pub fn slot_icon_for(slots: &[String]) -> IconName {
    for slot in slots {
        match slot.trim() {
            "mcp" => return IconName::Globe,
            "skills" => return IconName::Bookmark,
            "router" => return IconName::GitBranch,
            "protocol" => return IconName::Replace,
            "catalog" => return IconName::Layers,
            "provider" => return IconName::Cpu,
            "agent" => return IconName::Terminal,
            "tools" | "tool" => return IconName::Wrench,
            "middleware" => return IconName::Settings,
            "observer" => return IconName::Diagram,
            _ => {}
        }
    }
    IconName::Modules
}

pub fn plugin_icon_tile(
    ui: &mut Ui<'_>,
    p: &Palette,
    plugin_id: &str,
    icon_svg: Option<&str>,
    slots: &[String],
    active: bool,
) {
    let icon = slot_icon_for(slots);
    let fg = if active {
        plugin_icon_tint(plugin_id, p, icon_svg)
    } else {
        p.text_secondary
    };
    ui.row()
        .size(36.0, 36.0)
        .rounded(9.0)
        .bg(c(p.surface_container_high))
        .border(1.0, c(p.hairline))
        .center()
        .show(|ui| {
            render_plugin_icon(ui, icon_svg, icon, 18.0, fg);
        });
}

pub fn is_plugin_quarantined_or_rejected(state_label: &str) -> bool {
    state_label.contains("拒绝") || state_label.contains("异常停用") || state_label.contains("隔离")
}

pub fn friendly_plugin_status(row: &InstalledPluginRow) -> (Status, &'static str) {
    if !row.pending_reasons.is_empty() {
        return (Status::Warn, "待确认权限");
    }
    if is_plugin_quarantined_or_rejected(&row.state_label) {
        return (Status::Error, "异常停用");
    }
    if row.state_label.contains("失败") {
        return (Status::Error, "加载异常");
    }
    if row.active {
        (Status::Ok, "运行中")
    } else if row.enabled {
        (Status::Ok, "已就绪")
    } else {
        (Status::Idle, "已停用")
    }
}

pub fn installed_matches_search(row: &InstalledPluginRow, description: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let slot_lbl = PluginCategory::plugin_slot_label(&row.id, &row.slots).to_lowercase();
    row.id.to_lowercase().contains(&q)
        || row.name.to_lowercase().contains(&q)
        || description.to_lowercase().contains(&q)
        || slot_lbl.contains(&q)
        || row.source.to_lowercase().contains(&q)
}

pub fn installed_category_count(
    installed: &[InstalledPluginRow],
    local: Option<&LocalPluginsSnapshot>,
    remote: Option<&RemoteCatalogSnapshot>,
    category: PluginCategory,
    query: &str,
) -> usize {
    installed
        .iter()
        .filter(|row| {
            let desc = resolve_installed_description(&row.id, local, remote);
            category.matches_plugin(&row.id, &row.slots)
                && installed_matches_search(row, desc, query)
        })
        .count()
}

pub fn pill_tab_bar<S: AsRef<str>>(
    ui: &mut Ui<'_>,
    p: &Palette,
    options: &[S],
    selected: usize,
) -> Option<usize> {
    let mut picked = None;
    ui.flow().w_fill().gap(6.0).show(|ui| {
        for (idx, opt) in options.iter().enumerate() {
            if filter_chip(ui, p, opt.as_ref(), idx == selected).clicked() && idx != selected {
                picked = Some(idx);
            }
        }
    });
    picked
}

pub enum Row1Action {
    ToggleAutoUpdate(bool),
    ToggleSourceMenu,
    ToggleHideInstalled(bool),
    OpenSourcesDrawer,
    SyncMarketplace,
}

use super::ShellView;
use super::components::{
    label, padded_page, page_header_bar, pointer_on_hover, scroll_column, segmented_control,
    state_layer_hover, tonal_section,
};
use super::state::format_synced_ago;
use crate::plugins::PluginHost;
use crate::session::Command;
use crate::tokens::{size, type_scale};
pub(in crate::ui) use decl_actions::merged_actions;
use search::with_plugins_ui_mut;

impl ShellView {
    pub(super) fn start_plugin_update(&mut self, id: String, host: PluginHost) {
        let Some(live) = &mut self.live else {
            return;
        };
        if live.is_plugin_updating(&id) {
            return;
        }
        if live
            .tx
            .send(Command::PreviewUpdate {
                id: id.clone(),
                host,
            })
            .is_ok()
        {
            live.updating_plugins.insert(id.clone());
        }
        live.message = Some(format!("正在准备更新 {id}…"));
    }

    pub fn open_plugin_inspector(&mut self, plugin_id: String) {
        self.clear_plugin_sources_drawer();
        self.inspected_plugin_id = Some(plugin_id.clone());
        if let Some(live) = &self.live {
            if !live.plugin_ui_loading.contains(&plugin_id) {
                let _ = live.tx.send(Command::LoadPluginUi(plugin_id.clone()));
            }
            let is_model_or_tools = live.local_plugins.as_ref().is_some_and(|local| {
                local.installed.iter().any(|row| {
                    row.id == plugin_id
                        && row.active
                        && row.enabled
                        && row
                            .slots
                            .iter()
                            .any(|slot| slot == "provider" || slot == "tools")
                })
            });
            if is_model_or_tools {
                let _ = live.tx.send(Command::EnsureProviderModelsFresh);
            }
        }
    }

    pub fn clear_plugin_inspector(&mut self) {
        self.inspected_plugin_id = None;
        with_plugins_ui_mut(self, |st| {
            st.inspector = None;
            st.inspector_instance_id = None;
        });
    }

    pub(super) fn live_plugins(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();

        if self.live.is_none() {
            padded_page(ui).gap(12.0).show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "插件管理",
                    Some("管理已安装的核心组件与扩展插件，或从插件市场发现新功能"),
                    |ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接…");
                    },
                );
                tonal_section(ui, &p).p(16.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地网关…");
                });
            });
            return;
        }

        let section = self.plugin_section();
        let active_category = match section {
            PluginSection::Installed => self.installed_plugin_category(),
            PluginSection::Marketplace => self.marketplace_plugin_category(),
        };

        let (
            installed_query,
            marketplace_query,
            source_filter,
            source_menu_open,
            hide_installed,
            show_deprecated,
        ) = with_plugins_ui_mut(self, |st| {
            (
                st.installed_query.clone(),
                st.marketplace_query.clone(),
                st.marketplace_source_filter.clone(),
                st.marketplace_source_menu_open,
                st.marketplace_hide_installed,
                st.marketplace_show_deprecated,
            )
        });

        let (
            installed_len,
            update_count,
            catalog_total,
            new_count,
            sync_status,
            category_labels,
            inspected_row,
            sources_len,
            catalog_syncing,
            auto_update_plugins,
            tx_clone,
        ) = {
            let Some(live) = self.live.as_ref() else {
                return;
            };
            let installed = live
                .local_plugins
                .as_ref()
                .map(|s| s.installed.as_slice())
                .unwrap_or(&[]);
            let update_count = live.plugin_update_count();
            let catalog_total = live.remote_catalog.as_ref().map_or(0, |s| s.catalog.len());
            let new_count = live.remote_catalog.as_ref().map_or(0, |s| s.new_count);
            let sync_status = if live.catalog_syncing {
                "正在同步插件目录…".to_string()
            } else if let Some(remote) = &live.remote_catalog {
                let offline = remote.sources.iter().any(|s| s.outcome == "offline");
                if offline {
                    format!("离线缓存 · {}", format_synced_ago(remote.last_synced_at))
                } else {
                    format_synced_ago(remote.last_synced_at)
                }
            } else {
                "本地就绪".to_string()
            };
            let category_labels: Vec<String> = PluginCategory::ALL
                .iter()
                .map(|&cat| {
                    let count = match section {
                        PluginSection::Installed => installed_category_count(
                            installed,
                            live.local_plugins.as_ref(),
                            live.remote_catalog.as_ref(),
                            cat,
                            &installed_query,
                        ),
                        PluginSection::Marketplace => {
                            marketplace_model::marketplace_category_count(
                                live.remote_catalog.as_ref(),
                                live.local_plugins.as_ref(),
                                cat,
                                source_filter.as_deref(),
                                hide_installed,
                                &marketplace_query,
                            )
                        }
                    };
                    format!("{} ({count})", cat.label())
                })
                .collect();
            let inspected_row = if section == PluginSection::Installed {
                self.inspected_plugin_id
                    .as_deref()
                    .and_then(|id| installed.iter().find(|r| r.id == id))
                    .cloned()
            } else {
                None
            };
            let sources_len = live.remote_catalog.as_ref().map_or(0, |r| r.sources.len());
            let auto_update_plugins = live
                .ota
                .as_ref()
                .is_some_and(|o| o.prefs.auto_update_plugins);
            (
                installed.len(),
                update_count,
                catalog_total,
                new_count,
                sync_status,
                category_labels,
                inspected_row,
                sources_len,
                live.catalog_syncing,
                auto_update_plugins,
                live.tx.clone(),
            )
        };

        if inspected_row.is_none() {
            with_plugins_ui_mut(self, |st| {
                st.inspector = None;
                st.inspector_instance_id = None;
            });
        }

        let installed_tab_label = if update_count > 0 {
            format!("已安装 ({installed_len} · {update_count} 可更新)")
        } else {
            format!("已安装 ({installed_len})")
        };
        let marketplace_tab_label = if new_count > 0 {
            format!("插件市场 ({catalog_total} · {new_count} 新)")
        } else {
            format!("插件市场 ({catalog_total})")
        };

        let section_idx = usize::from(section == PluginSection::Marketplace);
        let selected_cat_idx = PluginCategory::ALL
            .iter()
            .position(|&c| c == active_category)
            .unwrap_or(0);

        let mut next_section_idx: Option<usize> = None;
        let mut next_cat_idx: Option<usize> = None;
        let mut row1_action: Option<Row1Action> = None;

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui).gap(12.0).show(|ui| {
                ui.row()
                    .w_fill()
                    .pb(6.0)
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .show(|ui| {
                        ui.column().w_fill().gap(3.0).show(|ui| {
                            ui.row().items_center().gap(6.0).show(|ui| {
                                ui.row().items_center().show(|ui| {
                                    label(ui, type_scale::H1, p.text_primary, "插件管理");
                                });

                                if ui
                                    .button("刷新插件目录")
                                    .icon(IconName::Refresh)
                                    .ghost()
                                    .icon_only()
                                    .tooltip("刷新插件目录与更新状态")
                                    .disabled(catalog_syncing)
                                    .clicked()
                                {
                                    row1_action = Some(Row1Action::SyncMarketplace);
                                }
                            });
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "管理已安装的核心组件与扩展插件，或从插件市场发现新功能",
                            );
                        });
                        ui.row().items_center().gap(8.0).show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, &sync_status);
                        });
                    });

                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .show(|ui| {
                        ui.row().items_center().gap(12.0).show(|ui| {
                            ui.row().items_center().show(|ui| {
                                if let Some(picked) = segmented_control(
                                    ui,
                                    &p,
                                    &[installed_tab_label.as_str(), marketplace_tab_label.as_str()],
                                    section_idx,
                                ) {
                                    next_section_idx = Some(picked);
                                }
                            });

                            let hover_bg = state_layer_hover(&p, false);
                            let (_, manage_resp) = ui
                                .row()
                                .items_center()
                                .px(8.0)
                                .py(4.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .hover(|s| s.bg(hover_bg))
                                .show_with_response(|ui| {
                                    label(ui, type_scale::SUB, p.accent_text(), "管理插件源");
                                });
                            pointer_on_hover(ui, &manage_resp);
                            if manage_resp.clicked() {
                                row1_action = Some(Row1Action::OpenSourcesDrawer);
                            }
                        });

                        ui.row()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap(10.0)
                            .show(|ui| {
                                self.render_plugin_search_bar(ui, section);
                                if section == PluginSection::Marketplace && sources_len > 1 {
                                    let source_btn_label = match source_filter.as_deref() {
                                        Some(src) => format!("插件来源：{src} ▾"),
                                        None => "插件来源 ▾".to_string(),
                                    };
                                    let btn = ui.button(&source_btn_label);
                                    let styled = if source_menu_open || source_filter.is_some() {
                                        btn.primary()
                                    } else {
                                        btn.outline()
                                    };
                                    if styled.clicked() {
                                        row1_action = Some(Row1Action::ToggleSourceMenu);
                                    }
                                }
                            });
                    });

                if section == PluginSection::Marketplace
                    && source_menu_open
                    && let Some(live) = self.live.as_ref()
                {
                    self.render_source_filter_strip(ui, live, source_filter.as_deref());
                }

                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .show(|ui| {
                        if let Some(picked) =
                            pill_tab_bar(ui, &p, &category_labels, selected_cat_idx)
                        {
                            next_cat_idx = Some(picked);
                        }
                        match section {
                            PluginSection::Installed => {
                                let mut auto_upd = auto_update_plugins;
                                ui.row().items_center().gap(6.0).show(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, "自动更新插件");
                                    if ui.switch(&mut auto_upd, "").changed() {
                                        row1_action = Some(Row1Action::ToggleAutoUpdate(auto_upd));
                                    }
                                });
                            }
                            PluginSection::Marketplace => {
                                let mut hide_inst = hide_installed;
                                ui.row().items_center().gap(6.0).show(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, "隐藏已安装");
                                    if ui.switch(&mut hide_inst, "").changed() {
                                        row1_action =
                                            Some(Row1Action::ToggleHideInstalled(hide_inst));
                                    }
                                });
                            }
                        }
                    });

                if section == PluginSection::Installed {
                    self.render_installed_update_banner(ui);
                }

                let inspected_id_copy = self.inspected_plugin_id.clone();
                ui.key(plugin_scroll_id(section, active_category), |ui| {
                    scroll_column(ui).show(|ui| match section {
                        PluginSection::Installed => {
                            self.render_installed_section(
                                ui,
                                active_category,
                                &installed_query,
                                inspected_id_copy.as_deref(),
                            );
                        }
                        PluginSection::Marketplace => {
                            self.render_marketplace_section(
                                ui,
                                marketplace::MarketplaceViewFilter {
                                    category: active_category,
                                    query: &marketplace_query,
                                    source_filter: source_filter.as_deref(),
                                    hide_installed,
                                    show_deprecated,
                                },
                            );
                        }
                    });
                });
            });

            if let Some(idx) = next_section_idx {
                let next = if idx == 1 {
                    PluginSection::Marketplace
                } else {
                    PluginSection::Installed
                };
                if next == PluginSection::Marketplace {
                    self.clear_plugin_inspector();
                    if let Some(live) = &self.live {
                        let _ = live.tx.send(Command::SyncPlugins {
                            force: false,
                            mark_seen: true,
                        });
                    }
                }
                self.set_plugin_section(next);
            }

            if let Some(idx) = next_cat_idx
                && let Some(&cat) = PluginCategory::ALL.get(idx)
            {
                self.set_plugin_category(cat);
            }

            if let Some(act) = row1_action {
                match act {
                    Row1Action::ToggleAutoUpdate(checked) => {
                        if let Some(live) = &self.live {
                            let mut next = live
                                .ota
                                .as_ref()
                                .map(|o| o.prefs.clone())
                                .unwrap_or_default();
                            next.auto_update_plugins = checked;
                            let _ = live.tx.send(Command::SetUpdatePrefs(next));
                        }
                    }
                    Row1Action::ToggleSourceMenu => {
                        with_plugins_ui_mut(self, |st| {
                            st.marketplace_source_menu_open = !st.marketplace_source_menu_open;
                        });
                    }
                    Row1Action::ToggleHideInstalled(checked) => {
                        with_plugins_ui_mut(self, |st| {
                            st.marketplace_hide_installed = checked;
                        });
                    }
                    Row1Action::OpenSourcesDrawer => {
                        self.clear_plugin_inspector();
                        self.open_plugin_sources_drawer(&tx_clone);
                    }
                    Row1Action::SyncMarketplace => {
                        if let Some(live) = &self.live {
                            let _ = live.tx.send(Command::SyncPlugins {
                                force: true,
                                mark_seen: section == PluginSection::Marketplace,
                            });
                        }
                    }
                }
            }

            let current_inspected_row = self.inspected_plugin_id.as_deref().and_then(|id| {
                self.live
                    .as_ref()
                    .and_then(|l| l.local_plugins.as_ref())
                    .and_then(|snap| snap.installed.iter().find(|r| r.id == id))
                    .cloned()
            });
            self.render_plugin_inspector_slide_over(ui, current_inspected_row);
            self.render_plugin_sources_drawer(ui, &tx_clone);
        });

        let approval_opt = self.live.as_ref().and_then(|l| l.approval.clone());
        let pending_remove_opt = self.live.as_ref().and_then(|l| l.pending_remove.clone());
        if let Some(modal) = approval_opt.as_ref() {
            self.render_approval_modal(ui, modal);
        }
        if let Some(rm) = pending_remove_opt.as_ref() {
            self.render_remove_confirm_modal(ui, rm);
        }
    }
}
