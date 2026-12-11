//! Phase 0 CPUI compile stub for Plugins (`插件管理` / `插件市场`).
//!
//! Keeps pure [`decl_merge`], [`marketplace_model`], and [`redact_diff`] parsers intact.
//! Phase 1 (`cpui-plugins`) will restore the full 1:1 installed/marketplace/inspector UI from
//! `git show main:crates/zenpie-desktop/src/ui/plugins.rs`.

mod core_strip;
mod decl_form;
mod decl_merge;
mod decl_nodes;
mod inspector;
mod inspector_overlay;
mod inspector_render;
mod installed;
mod marketplace;
mod marketplace_model;
mod modals;
mod redact_diff;
mod search;
mod sources_sheet;
#[cfg(test)]
mod test_driver;

use std::collections::{BTreeMap, BTreeSet};

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::{Map, Value};
use zenpie_decl::StatusTone;

use crate::session::Command;
use crate::shell::PluginSection;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, padded_page, page_header_bar, segmented_control, tonal_section};
use decl_merge::{
    is_field_visible, merge_schema_values, parse_hosts_text, parse_string_list,
    status_tone_to_status,
};
use marketplace_model::{
    catalog_item_passes_base_filters, catalog_matches_search, catalog_slot_names,
    is_entry_deprecated, marketplace_category_count, partition_and_sort_marketplace,
    resolve_marketplace_install_state,
};
use redact_diff::{parse_redact_diff_model, render_redact_diff_section};

impl ShellView {
    /// Construct a [`crate::plugins::PluginSessionTap`] for Phase 1 plugin integration tests.
    pub fn wrap_plugin_session_tap(
        rx: tokio::sync::mpsc::UnboundedReceiver<crate::plugins::PluginDispatchedEvent>,
    ) -> crate::plugins::PluginSessionTap {
        crate::plugins::PluginSessionTap::new(rx)
    }

    /// Close the active plugin inspector drawer (invoked on workspace switch or navigation).
    pub(super) fn clear_plugin_inspector(&mut self) {
        self.inspected_plugin_id = None;
        let _ = crate::ui::key_sheet::secret_modal::build_hub_request_anchor(Default::default());
        let _ =
            crate::ui::key_sheet::secret_modal::build_session_command_anchor(Default::default());
        let _ = crate::ui::key_sheet::secret_modal::describe_hub_response(
            &crate::hub::Response::Added(String::new()),
        );
    }

    /// Render the Plugins page (Installed & Marketplace tabs plus active inspector summary).
    pub(super) fn live_plugins(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let current_section = self
            .live
            .as_ref()
            .map_or(PluginSection::Installed, |l| l.plugin_section);
        let current_tab = usize::from(current_section == PluginSection::Marketplace);
        let mut next_tab = current_tab;
        let mut refresh = false;

        padded_page(ui).children(|ui| {
            page_header_bar(
                ui,
                &p,
                "插件",
                Some("管理已安装插件、声明式配置与在线插件市场"),
                |ui| {
                    if let Some(picked) =
                        segmented_control(ui, &p, &["已安装", "插件市场"], current_tab)
                    {
                        next_tab = picked;
                    }
                    if ui.button("同步市场").icon(IconName::Refresh).clicked() {
                        refresh = true;
                    }
                },
            );

            let Some(live) = self.live.as_ref() else {
                tonal_section(ui, &p).children(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "正在连接本地网关…");
                });
                return;
            };

            let installed_rows = live
                .local_plugins
                .as_ref()
                .map(|s| s.installed.as_slice())
                .unwrap_or(&[]);
            let catalog_rows = live
                .remote_catalog
                .as_ref()
                .map(|s| s.catalog.as_slice())
                .unwrap_or(&[]);
            let (active_catalog, deprecated_catalog) = live
                .remote_catalog
                .as_ref()
                .map(|rc| {
                    partition_and_sort_marketplace(
                        rc,
                        live.local_plugins.as_ref(),
                        live.marketplace_plugin_category,
                        None,
                        false,
                        "",
                    )
                })
                .unwrap_or_default();
            let _ = (
                live.catalog_syncing,
                live.installed_plugin_category,
                &live.plugin_status_views,
                &live.plugin_ui_loading,
                &live.plugin_ui_errors,
                &live.approval,
                &live.pending_remove,
                &self.inspected_plugin_id,
                parse_hosts_text("api.openai.com"),
                parse_string_list("a\nb"),
                status_tone_to_status(StatusTone::Ok),
                live.plugin_ui_cache.values().next().and_then(|d| {
                    d.config_schema.as_ref().map(|schema| {
                        let empty_map = Map::new();
                        let vis = schema
                            .fields
                            .first()
                            .map(|f| is_field_visible(f, &empty_map));
                        let merged = merge_schema_values(
                            &Value::Object(Map::new()),
                            schema,
                            &BTreeMap::new(),
                            &BTreeMap::new(),
                            &BTreeMap::<String, BTreeSet<String>>::new(),
                            &BTreeMap::new(),
                        );
                        (vis, merged.is_ok())
                    })
                }),
                marketplace_category_count(
                    live.remote_catalog.as_ref(),
                    live.local_plugins.as_ref(),
                    live.marketplace_plugin_category,
                    None,
                    false,
                    "",
                ),
                catalog_rows.first().map(|item| {
                    let st = resolve_marketplace_install_state(item, live.local_plugins.as_ref());
                    (
                        st.is_installed(),
                        is_entry_deprecated(&item.entry.deprecated),
                        catalog_slot_names(item),
                        catalog_matches_search(item, ""),
                        catalog_item_passes_base_filters(
                            item,
                            live.local_plugins.as_ref(),
                            None,
                            false,
                            "",
                        ),
                    )
                }),
            );

            tonal_section(ui, &p).children(|ui| {
                if current_tab == 0 {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        format!("已安装插件（{} 个）", installed_rows.len()),
                    );
                    for row in installed_rows.iter().take(12) {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!("{} ({}) · {}", row.name, row.id, row.version),
                        );
                    }
                } else {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        format!(
                            "插件市场（{} 项推荐，{} 项已弃用）",
                            active_catalog.len(),
                            deprecated_catalog.len()
                        ),
                    );
                    for row in active_catalog.iter().take(12) {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!(
                                "{} ({}) · {}",
                                row.entry.name, row.entry.id, row.entry.version
                            ),
                        );
                    }
                }
            });

            for val in live.plugin_action_results.values() {
                if let Some(model) = parse_redact_diff_model(val) {
                    render_redact_diff_section(ui, &p, &model);
                }
            }
        });

        if next_tab != current_tab {
            let section = if next_tab == 1 {
                PluginSection::Marketplace
            } else {
                PluginSection::Installed
            };
            self.set_plugin_section(section);
        }
        if refresh && let Some(live) = &self.live {
            let _ = live.tx.send(Command::SyncPlugins {
                force: true,
                mark_seen: true,
            });
        }
    }
}
