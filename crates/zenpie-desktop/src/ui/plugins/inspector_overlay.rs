//! `520px` 页内浮动插件详情抽屉与 `ShellView` 挂载同步包装（CPUI 即时模式）。

use cpui::{Key, Ui};

use super::inspector::{InspectorSyncInput, PluginInspectorState};
use super::inspector_render::InspectorHostAction;
use super::installed::should_report_source_unavailable;
use super::modals::InstallPreviewSpec;
use super::search::{record_debug_bounds, with_plugins_ui_mut};
use crate::plugins::{InstalledPluginRow, resolve_installed_description};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{floating_page_drawer, hairline_h, label};
use crate::ui::motion::motion_for;

impl ShellView {
    pub(super) fn render_plugin_inspector_slide_over(
        &mut self,
        ui: &mut Ui<'_>,
        row: Option<InstalledPluginRow>,
    ) {
        let p = *self.palette();
        let is_open = row.is_some();
        let progress = ui.animate_with(
            "plugin-inspector-slide-over",
            if is_open { 1.0 } else { 0.0 },
            motion_for(self.reduce_motion(), 0.18),
        );

        if progress <= 0.0 {
            if !is_open {
                with_plugins_ui_mut(self, |st| {
                    st.last_closing_row = None;
                });
            }
            return;
        }

        let mut inspector_slot = if let Some(row) = row {
            let hide_accounts = self.hide_accounts();
            let Some(live) = self.live.as_ref() else {
                return;
            };
            let plugin_id = row.id.clone();
            let description = resolve_installed_description(
                &plugin_id,
                live.local_plugins.as_ref(),
                live.remote_catalog.as_ref(),
            )
            .to_string();
            let describe = live.plugin_ui_cache.get(&plugin_id).cloned();
            let status_view = live
                .plugin_status_views
                .get(&plugin_id)
                .cloned()
                .or_else(|| describe.as_ref().and_then(|d| d.status.clone()));
            let ui_loading = live.plugin_ui_loading.contains(&plugin_id);
            let ui_error = live.plugin_ui_errors.get(&plugin_id).cloned();
            let keypools = live.keypools.clone();
            let diagnostic = live
                .local_plugins
                .as_ref()
                .and_then(|snap| snap.diagnostic(&plugin_id))
                .cloned();
            let running_action_id = live.plugin_action_running.get(&plugin_id).cloned();
            let latest_action_result = live.plugin_action_latest.get(&plugin_id).cloned();
            let can_report_source_unavailable = should_report_source_unavailable(
                live.remote_catalog.as_ref(),
                live.catalog_syncing,
            );
            let updating = live.is_plugin_updating(&plugin_id);
            let tx = live.tx.clone();

            with_plugins_ui_mut(self, |st| {
                st.last_closing_row = Some(row.clone());
                let mut insp = st.inspector.take().unwrap_or_else(|| {
                    st.inspector_seq = st.inspector_seq.wrapping_add(1);
                    st.inspector_instance_id = Some(st.inspector_seq);
                    PluginInspectorState::new(
                        p,
                        hide_accounts,
                        tx.clone(),
                        row.clone(),
                        description.clone(),
                    )
                });
                insp.sync(InspectorSyncInput {
                    palette: p,
                    hide_accounts,
                    tx,
                    row,
                    description,
                    describe,
                    status_view,
                    ui_loading,
                    ui_error,
                    keypools,
                    diagnostic,
                    running_action_id,
                    latest_action_result,
                    can_report_source_unavailable,
                    updating,
                });
                Some(insp)
            })
        } else {
            None
        };

        let closing_title = if inspector_slot.is_none() {
            with_plugins_ui_mut(self, |st| {
                st.last_closing_row.as_ref().map(|r| {
                    if r.name.trim().is_empty() {
                        r.id.clone()
                    } else {
                        r.name.clone()
                    }
                })
            })
        } else {
            None
        };

        if inspector_slot.is_none() && closing_title.is_none() {
            return;
        }

        let clock_offset = with_plugins_ui_mut(self, |st| st.virtual_clock_offset);
        let slide_offset = 24.0 * (1.0 - progress);

        let mut close_requested = false;
        let mut host_action: Option<InspectorHostAction> = None;

        let drawer = floating_page_drawer(ui, &p, slide_offset, progress, |ui| {
            if let Some(insp) = inspector_slot.as_mut() {
                host_action = insp.render_panel(self, ui, clock_offset);
            } else if let Some(title) = &closing_title {
                ui.column().w_fill().px(20.0).py(16.0).children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, title);
                });
                hairline_h(ui, &p);
            }
        });
        record_debug_bounds(self, "inspector-panel", drawer.panel.rect());
        if is_open && drawer.outside_clicked {
            close_requested = true;
        }

        // Put inspector state back before handling close/navigation actions,
        // and surface any save/validation toast globally.
        let mut pending_toast = None;
        if let Some(mut insp) = inspector_slot {
            pending_toast = insp.pending_toast.take();
            with_plugins_ui_mut(self, |st| {
                st.inspector = Some(insp);
            });
        }
        if let Some((msg, is_error)) = pending_toast {
            self.push_toast(msg, is_error);
        }

        if is_open
            && !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet()
            && ui.take_key(Key::Escape)
        {
            close_requested = true;
        }

        if close_requested {
            self.clear_plugin_inspector();
            return;
        }

        match host_action {
            Some(InspectorHostAction::Close) => {
                self.clear_plugin_inspector();
            }
            Some(InspectorHostAction::NavigateNative {
                page,
                gateway_tab,
                plugin_id,
            }) => {
                if let Some(tab) = gateway_tab {
                    self.gateway_tab = tab;
                }
                if page == PageId::Providers {
                    self.models_ui.selected_group = Some(plugin_id.clone());
                }
                if page == PageId::Agents
                    && let Some(live) = &mut self.live
                {
                    live.pending_focus_agent = Some(plugin_id);
                }
                self.navigate_to(page);
            }
            Some(InspectorHostAction::UpgradeApp) => {
                self.navigate_to(PageId::Settings(SettingsSection::About));
            }
            Some(InspectorHostAction::PreviewInstall {
                id,
                display_name,
                source,
                host,
            }) => {
                let loading_msg = format!("正在加载替代插件 {id}…");
                self.start_install_preview(InstallPreviewSpec {
                    id,
                    display_name,
                    description: None,
                    target_version: None,
                    source,
                    host,
                    loading_message: Some(loading_msg),
                });
            }
            Some(InspectorHostAction::PreviewUpdate { id, host }) => {
                self.start_plugin_update(id, host);
            }
            Some(InspectorHostAction::RequestRemove(model)) => {
                if let Some(live) = &mut self.live {
                    live.pending_remove = Some(model);
                }
            }
            None => {}
        }
    }
}
