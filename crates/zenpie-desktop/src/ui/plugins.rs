//! 双轴插件管理与插件市场界面（`插件管理`，CPUI 即时模式）：
//! - 第一行：主切换分段控件（`已安装 (N)` | `插件市场 (M)`，附可更新/新上架提示）
//!   + 独立搜索框 + 按视图切换的右侧操作区。
//! - 第二行：双视图共用的 7 分类胶囊栏（`全部 | 核心组件 | 模型供应商 | AI 工具 | 实用工具 | 请求处理 | 用量统计`），
//!   实时精确统计（0 已安装即显示 `0`，消除旧版 `+2` 幽灵计数与孤儿槽位）。
//! - 右侧 `520px` 滑出式插件详情与配置抽屉 + 原生权限确认与卸载弹窗。

pub(in crate::ui) mod decl_action_form;
mod decl_actions;
mod decl_form;
pub(in crate::ui) mod decl_merge;
mod decl_nodes;
mod inspector;
mod inspector_overlay;
mod inspector_render;
mod installed;
mod marketplace;
mod marketplace_model;
mod modals;
mod search;
mod sources_sheet;
mod test_driver;

use cpui::Ui;
use cpui_icons::IconName;

use search::{clear_debug_bounds, pump_test_tap, record_debug_bounds, with_plugins_ui_mut};

use super::ShellView;
use super::components::{
    c, label, padded_page, page_header_bar, pointer_on_hover, scroll_column, segmented_control,
    state_layer_hover, tonal_section, weight,
};
use super::state::format_synced_ago;
use super::svg_icon::render_plugin_icon;
use crate::pages::Status;
use crate::plugins::{
    EXCLUSIVE_SLOTS, InstalledPluginRow, LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
    resolve_installed_description,
};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};

// ------------------------------------------------------------------ Shared Helpers

pub(super) fn plugin_scroll_id(section: PluginSection, category: PluginCategory) -> String {
    format!("live-plugins-scroll-{}-{}", section.key(), category.key())
}

pub(super) fn plugin_inspector_scroll_id(plugin_id: &str) -> String {
    format!("plugin-inspector-scroll-{plugin_id}")
}

pub(super) fn exclusive_slot_of(slots: &[String]) -> Option<&str> {
    slots
        .iter()
        .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()) || s.as_str() == "catalog")
        .map(String::as_str)
}

pub(super) fn slot_icon_for(slots: &[String]) -> IconName {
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

pub(super) fn plugin_icon_tile(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon_svg: Option<&str>,
    slots: &[String],
    active: bool,
) {
    let icon = slot_icon_for(slots);
    let fg = if active {
        p.text_primary
    } else {
        p.text_secondary
    };
    ui.row()
        .size(36.0, 36.0)
        .rounded(9.0)
        .bg(c(p.surface_container_high))
        .border(1.0, c(p.hairline))
        .center()
        .children(|ui| {
            render_plugin_icon(ui, icon_svg, icon, 18.0, fg);
        });
}

/// 判断插件是否处于拒绝或异常停用（兼容旧版 `"隔离"` 与新版 `"异常停用"` 状态字面量）。
pub(super) fn is_plugin_quarantined_or_rejected(state_label: &str) -> bool {
    state_label.contains("拒绝") || state_label.contains("异常停用") || state_label.contains("隔离")
}

/// 平实中文插件状态标签（零架构黑话，色觉无障碍状态映射）。
pub(super) fn friendly_plugin_status(row: &InstalledPluginRow) -> (Status, &'static str) {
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

pub(super) fn installed_matches_search(
    row: &InstalledPluginRow,
    description: &str,
    query: &str,
) -> bool {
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

pub(super) fn installed_category_count(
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

fn pill_tab_bar<S: AsRef<str>>(
    ui: &mut Ui<'_>,
    p: &Palette,
    options: &[S],
    selected: usize,
) -> Option<usize> {
    let mut picked = None;
    let hover_bg = state_layer_hover(p, false);
    ui.flow().w_fill().gap(6.0).children(|ui| {
        for (idx, opt) in options.iter().enumerate() {
            let active = idx == selected;
            let (_, resp) = ui
                .row()
                .h(32.0)
                .px(12.0)
                .rounded_full()
                .bg(c(if active {
                    p.primary_container
                } else {
                    p.surface_container
                }))
                .border(
                    1.0,
                    c(if active {
                        p.primary_container
                    } else {
                        p.hairline
                    }),
                )
                .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                .items_center()
                .children_with_response(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        if active {
                            p.on_primary_container
                        } else {
                            p.text_secondary
                        },
                        opt.as_ref(),
                    )
                    .font_weight(weight(if active { 600 } else { 500 }));
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() && idx != selected {
                picked = Some(idx);
            }
        }
    });
    picked
}

// ------------------------------------------------------------------ ShellView 2-Axis Plugins Page

enum Row1Action {
    ToggleAutoUpdate(bool),
    ToggleSourceMenu,
    ToggleHideInstalled(bool),
    OpenSourcesDrawer,
    SyncMarketplace,
}

impl ShellView {
    /// 发起单个插件更新（防重入 + 立即将对应插件按钮置为 loading 状态）。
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

    /// 打开指定已安装插件的 `520px` 右侧滑出详情抽屉，并统一触发声明式界面与密钥池刷新；
    /// 若该插件为活跃的 `provider` 或 `tools` 槽位插件，同时触发节流的模型目录 SWR 保鲜检查。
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

    /// 关闭插件详情抽屉并立即释放抽屉内部状态（由导航切换、工作区切换和托盘隐藏统一调用）。
    pub fn clear_plugin_inspector(&mut self) {
        self.inspected_plugin_id = None;
        with_plugins_ui_mut(self, |st| {
            st.inspector = None;
            st.inspector_instance_id = None;
        });
    }

    /// 双轴「插件管理」主页面：主分段切换 + 独立搜索 + 7 分类胶囊栏 + 已安装列表 / 插件市场卡片网格 + 520px 抽屉。
    pub(super) fn live_plugins(&mut self, ui: &mut Ui<'_>) {
        clear_debug_bounds(self);
        let p = *self.palette();

        if self.live.is_none() {
            padded_page(ui).gap(12.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "插件管理",
                    Some("管理已安装的核心组件与扩展插件，或从插件市场发现新功能"),
                    |ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接…");
                    },
                );
                tonal_section(ui, &p).p(16.0).children(|ui| {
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

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(12.0).children(|ui| {
                // 主标题栏：标题旁提供刷新图标按钮，右侧展示目录同步状态
                ui.row()
                    .w_fill()
                    .pb(6.0)
                    .items_center()
                    .justify_between()
                    .gap(16.0)
                    .children(|ui| {
                        ui.column().w_fill().gap(3.0).children(|ui| {
                            ui.row().items_center().gap(6.0).children(|ui| {
                                let (_, title_resp) =
                                    ui.row().items_center().children_with_response(|ui| {
                                        label(ui, type_scale::H1, p.text_primary, "插件管理");
                                    });
                                record_debug_bounds(self, "plugins-page-title", title_resp.rect());

                                let refresh_resp = ui
                                    .button("刷新插件目录")
                                    .icon(IconName::Refresh)
                                    .ghost()
                                    .icon_only()
                                    .tooltip("刷新插件目录与更新状态")
                                    .disabled(catalog_syncing)
                                    .response();
                                record_debug_bounds(
                                    self,
                                    "plugins-header-refresh",
                                    refresh_resp.rect(),
                                );
                                if refresh_resp.clicked() {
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
                        ui.row().items_center().gap(8.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, &sync_status);
                        });
                    });

                // Row 1: Primary switch + 「管理插件源」文字入口 + search + contextual controls
                let (_, row1_resp) = ui
                    .row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children_with_response(|ui| {
                        ui.row().items_center().gap(12.0).children(|ui| {
                            let (_, tabs_resp) =
                                ui.row().items_center().children_with_response(|ui| {
                                    if let Some(picked) = segmented_control(
                                        ui,
                                        &p,
                                        &[
                                            installed_tab_label.as_str(),
                                            marketplace_tab_label.as_str(),
                                        ],
                                        section_idx,
                                    ) {
                                        next_section_idx = Some(picked);
                                    }
                                });
                            record_debug_bounds(self, "plugins-section-tabs", tabs_resp.rect());

                            let hover_bg = state_layer_hover(&p, false);
                            let (_, manage_resp) = ui
                                .row()
                                .items_center()
                                .px(8.0)
                                .py(4.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .hover(|s| s.bg(hover_bg))
                                .children_with_response(|ui| {
                                    label(ui, type_scale::SUB, p.accent_text(), "管理插件源");
                                });
                            pointer_on_hover(ui, &manage_resp);
                            record_debug_bounds(
                                self,
                                "plugins-manage-sources-link",
                                manage_resp.rect(),
                            );
                            if manage_resp.clicked() {
                                row1_action = Some(Row1Action::OpenSourcesDrawer);
                            }
                        });

                        ui.row()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap(10.0)
                            .children(|ui| {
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
                record_debug_bounds(self, "plugins-header-row1", row1_resp.rect());

                if section == PluginSection::Marketplace
                    && source_menu_open
                    && let Some(live) = self.live.as_ref()
                {
                    self.render_source_filter_strip(ui, live, source_filter.as_deref());
                }

                // Row 2: Shared 7-category pill bar + right-aligned section toggle
                let (_, row2_resp) = ui
                    .row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children_with_response(|ui| {
                        if let Some(picked) =
                            pill_tab_bar(ui, &p, &category_labels, selected_cat_idx)
                        {
                            next_cat_idx = Some(picked);
                        }
                        match section {
                            PluginSection::Installed => {
                                let mut auto_upd = auto_update_plugins;
                                let (_, auto_resp) = ui
                                    .row()
                                    .items_center()
                                    .gap(6.0)
                                    .children_with_response(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "自动更新插件",
                                        );
                                        if ui.switch(&mut auto_upd, "").changed() {
                                            row1_action =
                                                Some(Row1Action::ToggleAutoUpdate(auto_upd));
                                        }
                                    });
                                record_debug_bounds(
                                    self,
                                    "plugins-auto-update-toggle",
                                    auto_resp.rect(),
                                );
                            }
                            PluginSection::Marketplace => {
                                let mut hide_inst = hide_installed;
                                let (_, hide_resp) = ui
                                    .row()
                                    .items_center()
                                    .gap(6.0)
                                    .children_with_response(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, "隐藏已安装");
                                        if ui.switch(&mut hide_inst, "").changed() {
                                            row1_action =
                                                Some(Row1Action::ToggleHideInstalled(hide_inst));
                                        }
                                    });
                                record_debug_bounds(
                                    self,
                                    "plugins-hide-installed-toggle",
                                    hide_resp.rect(),
                                );
                            }
                        }
                    });
                record_debug_bounds(self, "plugins-header-row2", row2_resp.rect());

                if section == PluginSection::Installed {
                    self.render_installed_update_banner(ui);
                }

                // Scrollable content area (isolated scroll state per section x category)
                let inspected_id_copy = self.inspected_plugin_id.clone();
                ui.key(plugin_scroll_id(section, active_category), |ui| {
                    scroll_column(ui).children(|ui| match section {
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

            // Apply deferred header interactions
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

            // In-page floating 520px plugin drawers (overlap page without squeezing)
            let current_inspected_row = self.inspected_plugin_id().and_then(|id| {
                self.live
                    .as_ref()
                    .and_then(|l| l.local_plugins.as_ref())
                    .and_then(|snap| snap.installed.iter().find(|r| r.id == id))
                    .cloned()
            });
            self.render_plugin_inspector_slide_over(ui, current_inspected_row);
            self.render_plugin_sources_drawer(ui, &tx_clone);
        });

        // Native modals
        let approval_opt = self.live.as_ref().and_then(|l| l.approval.clone());
        let pending_remove_opt = self.live.as_ref().and_then(|l| l.pending_remove.clone());
        if let Some(modal) = approval_opt.as_ref() {
            self.render_approval_modal(ui, modal);
        }
        if let Some(rm) = pending_remove_opt.as_ref() {
            self.render_remove_confirm_modal(ui, rm);
        }

        // Synchronously drain test tap events if running under headless integration tests
        pump_test_tap(self);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;
    use zenpie_api::PluginUpdateStatus;

    use super::*;
    use crate::plugins::{PluginHost, PluginUpdateDiagnostic};
    use installed::{resolve_installed_update_presentation, should_report_source_unavailable};

    const CANONICAL_NINE_SLOTS: [&str; 9] = [
        "provider",
        "router",
        "protocol",
        "mcp",
        "skills",
        "agent",
        "tools",
        "middleware",
        "observer",
    ];

    fn sample_row(id: &str, slots: &[&str], state_label: &str) -> InstalledPluginRow {
        let slot_vec: Vec<String> = slots.iter().map(|s| (*s).to_string()).collect();
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            host: PluginHost::for_slots(&slot_vec),
            slots: slot_vec,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: state_label.into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn exhaustive_nine_slots_partition_into_seven_categories_with_zero_ghost_count() {
        assert_eq!(
            CANONICAL_NINE_SLOTS.len(),
            9,
            "must cover all 9 canonical host slots"
        );
        assert_eq!(PluginCategory::ALL.len(), 7);

        for &cat in PluginCategory::ALL {
            assert_eq!(installed_category_count(&[], None, None, cat, ""), 0);
        }

        let non_all: Vec<PluginCategory> = PluginCategory::ALL
            .iter()
            .copied()
            .filter(|&c| c != PluginCategory::All)
            .collect();

        for slot in CANONICAL_NINE_SLOTS {
            let s = vec![slot.to_string()];
            assert!(PluginCategory::All.matches_slots(&s));
            let matched: Vec<PluginCategory> = non_all
                .iter()
                .copied()
                .filter(|c| c.matches_slots(&s))
                .collect();
            assert_eq!(
                matched.len(),
                1,
                "slot `{slot}` must belong to exactly one non-All PluginCategory, got {matched:?}"
            );
        }

        assert_eq!(PluginCategory::from_slot("mcp"), PluginCategory::Core);
        assert_eq!(PluginCategory::from_slot("skills"), PluginCategory::Core);
        assert_eq!(PluginCategory::from_slot("router"), PluginCategory::Core);
        assert_eq!(PluginCategory::from_slot("protocol"), PluginCategory::Core);
        assert_eq!(PluginCategory::from_slot("catalog"), PluginCategory::Core);
        assert_eq!(
            PluginCategory::from_slot("provider"),
            PluginCategory::Provider
        );
        assert_eq!(PluginCategory::from_slot("agent"), PluginCategory::Agent);
        assert_eq!(PluginCategory::from_slot("tools"), PluginCategory::Tools);
        assert_eq!(
            PluginCategory::from_slot("middleware"),
            PluginCategory::Middleware
        );
        assert_eq!(
            PluginCategory::from_slot("observer"),
            PluginCategory::Observer
        );

        // `tools-model-catalog` counts exclusively under `Core` (`模型目录`), never under `Tools`.
        let rows = vec![
            sample_row("tools-model-catalog", &["tools"], "运行中"),
            sample_row("tools-git-sync", &["tools"], "运行中"),
            sample_row("router-core", &["router"], "运行中"),
        ];
        assert_eq!(
            installed_category_count(&rows, None, None, PluginCategory::All, ""),
            3
        );
        assert_eq!(
            installed_category_count(&rows, None, None, PluginCategory::Core, ""),
            2
        );
        assert_eq!(
            installed_category_count(&rows, None, None, PluginCategory::Tools, ""),
            1
        );
        assert!(installed_matches_search(
            &rows[0],
            "模型能力与推理档位元数据",
            "模型目录"
        ));
    }

    #[core::prelude::v1::test]
    fn quarantined_status_accepts_both_legacy_and_plain_chinese_labels() {
        let plain_q = sample_row("p1", &["provider"], "异常停用");
        let legacy_q = sample_row("p2", &["provider"], "已隔离");
        let rejected = sample_row("p3", &["provider"], "已拒绝");

        assert_eq!(
            friendly_plugin_status(&plain_q),
            (Status::Error, "异常停用")
        );
        assert_eq!(
            friendly_plugin_status(&legacy_q),
            (Status::Error, "异常停用")
        );
        assert_eq!(
            friendly_plugin_status(&rejected),
            (Status::Error, "异常停用")
        );
    }

    #[core::prelude::v1::test]
    fn installed_search_matches_id_name_description_slot_label_and_source() {
        let row = sample_row("middleware-redact", &["middleware"], "已激活");
        let desc = "发送请求前自动替换密钥、邮箱与手机号占位符";
        assert!(installed_matches_search(&row, desc, "redact"));
        assert!(installed_matches_search(&row, desc, "手机号"));
        assert!(installed_matches_search(&row, desc, "请求处理"));
        assert!(installed_matches_search(&row, desc, "official"));
        assert!(!installed_matches_search(&row, desc, "grafana"));
    }

    #[core::prelude::v1::test]
    fn scroll_ids_isolate_all_two_by_seven_axis_combinations() {
        let mut ids = BTreeSet::new();
        for &sec in PluginSection::ALL {
            for &cat in PluginCategory::ALL {
                ids.insert(plugin_scroll_id(sec, cat));
            }
        }
        assert_eq!(
            ids.len(),
            PluginSection::ALL.len() * PluginCategory::ALL.len()
        );
        assert_ne!(
            plugin_inspector_scroll_id("provider-glm"),
            plugin_inspector_scroll_id("provider-zenmux")
        );
    }

    #[core::prelude::v1::test]
    fn cold_cache_before_sync_suppresses_false_source_unavailable_warning() {
        let mut row = sample_row("provider-openai", &["provider"], "已激活");
        row.update = Some(PluginUpdateStatus::SourceUnavailable {
            id: "provider-openai".into(),
            reason: "来源订阅源不可用".into(),
        });

        // Cold cache before sync: remote_catalog == None
        assert!(!should_report_source_unavailable(None, false));
        let (badge_cold, hint_cold) =
            resolve_installed_update_presentation(&row, None, None, false);
        assert!(badge_cold.is_none());
        assert!(hint_cold.is_none());

        // Actively syncing: remote_catalog == Some, catalog_syncing == true
        let remote = RemoteCatalogSnapshot::default();
        assert!(!should_report_source_unavailable(Some(&remote), true));
        let (badge_sync, hint_sync) =
            resolve_installed_update_presentation(&row, None, Some(&remote), true);
        assert!(badge_sync.is_none());
        assert!(hint_sync.is_none());

        // After sync finishes: genuine SourceUnavailable surfaces clearly
        assert!(should_report_source_unavailable(Some(&remote), false));
        let (badge_post, hint_post) =
            resolve_installed_update_presentation(&row, None, Some(&remote), false);
        assert_eq!(badge_post, Some((Status::Warn, "来源不可用".to_string())));
        assert_eq!(
            hint_post,
            Some((Status::Warn, "来源订阅源不可用".to_string()))
        );

        // Replacement diagnostic still displays even before catalog sync
        let diag = PluginUpdateDiagnostic {
            replacement_id: Some("protocol-bridge".into()),
            replacement_name: Some("协议转换引擎".into()),
            ..PluginUpdateDiagnostic::default()
        };
        let (badge_rep, _) = resolve_installed_update_presentation(&row, Some(&diag), None, false);
        assert_eq!(
            badge_rep,
            Some((Status::Warn, "已更名为 protocol-bridge".to_string()))
        );
    }
}
