use crate::ui::components::ContainerDynExt;
use cpui::Ui;

use super::inspector::{InspectorSyncInput, PluginInspectorState};
use super::inspector_render::InspectorHostAction;
use super::installed::should_report_source_unavailable;
use super::modals::InstallPreviewSpec;
use super::search::with_plugins_ui_mut;
use crate::ui::ShellView;
use crate::ui::components::{hairline_h, label, modal_window_sized};
use crate::ui::motion::modal_progress;
use desktop_model::plugins::{InstalledPluginRow, resolve_installed_description};
use desktop_model::shell::{PageId, SettingsSection};
use desktop_model::tokens::type_scale;

impl ShellView {
    pub(super) fn render_plugin_inspector_slide_over(
        &mut self,
        ui: &mut Ui<'_>,
        row: Option<InstalledPluginRow>,
    ) {
        let p = *self.palette();
        let is_open = row.is_some();
        let reduce_motion = self.reduce_motion();
        let progress = modal_progress(ui, "plugin-inspector-slide-over", is_open, reduce_motion);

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

        let clock_offset = std::time::Duration::ZERO;

        let mut close_requested = false;
        let mut host_action: Option<InspectorHostAction> = None;

        let had_secret_modal = inspector_slot
            .as_ref()
            .is_some_and(|insp| insp.secret_modal.is_some());
        let allow_escape = is_open
            && !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet()
            && !had_secret_modal;

        let modal = modal_window_sized(ui, &p, 580.0, 660.0, progress, allow_escape, |ui| {
            if let Some(insp) = inspector_slot.as_mut() {
                host_action = insp.render_panel(self, ui, clock_offset);
            } else if let Some(title) = &closing_title {
                ui.column().w_fill().px(20.0).py(16.0).show(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, title);
                });
                hairline_h(ui, &p);
            }
        });
        let has_sub_overlay = had_secret_modal
            || inspector_slot
                .as_ref()
                .is_some_and(|insp| insp.secret_modal.is_some())
            || self.models_ui.key_sheets.has_open_sheet();
        if is_open && !has_sub_overlay && modal.should_close() {
            close_requested = true;
        }
        if let Some(insp) = inspector_slot.as_mut() {
            insp.render_secret_modal(ui, reduce_motion);
        }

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
                    self.models_ui.provider_modal_open = true;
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
