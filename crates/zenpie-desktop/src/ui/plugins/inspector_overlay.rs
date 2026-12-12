//! `520px` 滑出式插件详情抽屉遮罩层与 `ShellView` 挂载同步包装（CPUI 即时模式）。

use cpui::{Color, Key, Place, Ui};

use super::inspector::{InspectorSyncInput, PluginInspectorState};
use super::inspector_render::InspectorHostAction;
use super::installed::should_report_source_unavailable;
use super::modals::InstallPreviewSpec;
use super::search::{record_debug_bounds, with_plugins_ui_mut};
use crate::plugins::{InstalledPluginRow, resolve_installed_description};
use crate::shell::{PageId, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c_alpha, hairline_h, hairline_v, label};
use crate::ui::motion::{motion_for, overlay_shadow};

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
            let test_redact_result = live
                .plugin_action_results
                .get(&(plugin_id.clone(), "test_redact".to_string()))
                .cloned();
            let running_action_id = live.plugin_action_running.get(&plugin_id).cloned();
            let latest_action_result = live.plugin_action_latest.get(&plugin_id).cloned();
            let can_report_source_unavailable = should_report_source_unavailable(
                live.remote_catalog.as_ref(),
                live.catalog_syncing,
            );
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
                    test_redact_result,
                    running_action_id,
                    latest_action_result,
                    can_report_source_unavailable,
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
        let scrim_base = if p.is_dark() { 0.44 } else { 0.24 };
        let slide_offset = 24.0 * (1.0 - progress);
        let (blur, oy, shadow_col) = overlay_shadow(&p);

        let mut backdrop_clicked = false;
        let mut host_action: Option<InspectorHostAction> = None;

        ui.overlay(Place::Fill)
            .flex_row()
            .bg(Color::hex(0x000000).alpha(scrim_base * progress))
            .children(|ui| {
                let (_, scrim_resp) = ui.column().fill().children_with_response(|_| {});
                record_debug_bounds(self, "plugin-inspector-backdrop", scrim_resp.rect());
                if scrim_resp.clicked() {
                    backdrop_clicked = true;
                }

                let (_, panel_resp) = ui
                    .row()
                    .w(size::DRAWER_W)
                    .h_fill()
                    .overflow_hidden()
                    .offset(slide_offset, 0.0)
                    .opacity(progress)
                    .bg(c_alpha(p.elevated, p.elevated_alpha))
                    .shadow(blur, oy, shadow_col)
                    .children_with_response(|ui| {
                        hairline_v(ui, &p);
                        ui.column().fill().overflow_hidden().children(|ui| {
                            if let Some(insp) = inspector_slot.as_mut() {
                                host_action = insp.render_panel(self, ui, clock_offset);
                            } else if let Some(title) = &closing_title {
                                ui.column().w_fill().px(20.0).py(16.0).children(|ui| {
                                    label(ui, type_scale::GROUP, p.text_primary, title);
                                });
                                hairline_h(ui, &p);
                            }
                        });
                    });
                record_debug_bounds(self, "inspector-panel", panel_resp.rect());
            });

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

        if is_open && ui.take_key(Key::Escape) {
            backdrop_clicked = true;
        }

        if backdrop_clicked {
            self.clear_plugin_inspector();
            return;
        }

        match host_action {
            Some(InspectorHostAction::Close) => {
                self.clear_plugin_inspector();
            }
            Some(InspectorHostAction::NavigateNative {
                page,
                routing_section,
                plugin_id,
            }) => {
                if let Some(sec) = routing_section {
                    self.models_ui.routing_section = sec;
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
                self.navigate_to(PageId::Settings(SettingsSection::Storage));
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
            Some(InspectorHostAction::RequestRemove(model)) => {
                if let Some(live) = &mut self.live {
                    live.pending_remove = Some(model);
                }
            }
            None => {}
        }
    }
}
