//! `520px` `Presence` 滑出式插件详情抽屉遮罩层与 `ShellView` 挂载同步包装。

use std::rc::Rc;

use gpui_kit::*;

use super::inspector::{InspectorSyncInput, PluginInspectorView};
use super::with_plugins_ui_mut;
use crate::plugins::{InstalledPluginRow, resolve_installed_description};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, shadow_overlay, text};
use crate::ui::motion::sample_presence;
use crate::ui::state::LiveMatrix;

type BackdropCloseHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
struct PresenceInspectorOverlay {
    shell: Entity<ShellView>,
    palette: Palette,
    is_open: bool,
    panel_child: Option<AnyElement>,
    on_backdrop_close: BackdropCloseHandler,
}

impl RenderOnce for PresenceInspectorOverlay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let sample = sample_presence("plugin-inspector-slide-over", self.is_open, window, cx);
        if !sample.should_render() {
            if !self.is_open {
                with_plugins_ui_mut(&self.shell, cx, |st| {
                    st.last_closing_row = None;
                });
            }
            return div().into_any_element();
        }
        let Some(inner) = self.panel_child else {
            return div().into_any_element();
        };
        let p = self.palette;
        let scrim_base = if p.is_dark() { 0.44 } else { 0.24 };
        let slide_offset = -24.0 * (1.0 - sample.progress);
        let on_close = self.on_backdrop_close;

        let panel = div()
            .debug_selector(|| "inspector-panel".to_string())
            .occlude()
            .w(px(size::DRAWER_W))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .relative()
            .right(px(slide_offset))
            .opacity(sample.progress)
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.hairline))
            .shadow(shadow_overlay(&p))
            .flex()
            .flex_col()
            .child(inner);

        let scrim_dismiss = div()
            .id("plugin-inspector-backdrop")
            .debug_selector(|| "plugin-inspector-backdrop".to_string())
            .flex_1()
            .h_full()
            .on_click(move |ev, window, cx| on_close(ev, window, cx));

        div()
            .occlude()
            .absolute()
            .inset_0()
            .bg(Hsla::black().opacity(scrim_base * sample.progress))
            .flex()
            .child(scrim_dismiss)
            .child(panel)
            .into_any_element()
    }
}

impl ShellView {
    #[inline(never)]
    pub(super) fn plugin_inspector_slide_over(
        &self,
        live: &LiveMatrix,
        row: Option<InstalledPluginRow>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *self.palette();
        let shell_entity = cx.entity();
        let is_open = row.is_some();

        let panel_child: Option<AnyElement> = if let Some(row) = row {
            with_plugins_ui_mut(&shell_entity, cx, |st| {
                st.last_closing_row = Some(row.clone());
            });
            let hide_accounts = self.hide_accounts();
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
            let shell_weak = shell_entity.downgrade();

            let inspector = {
                let mut slot = self.plugin_inspector.borrow_mut();
                if let Some(existing) = slot.as_ref() {
                    existing.clone()
                } else {
                    let created = cx.new(|_| {
                        PluginInspectorView::new(
                            p,
                            hide_accounts,
                            live.tx.clone(),
                            shell_weak.clone(),
                            row.clone(),
                            description.clone(),
                        )
                    });
                    *slot = Some(created.clone());
                    created
                }
            };

            inspector.update(cx, |v, cx| {
                let changed = v.sync(InspectorSyncInput {
                    palette: p,
                    hide_accounts,
                    tx: live.tx.clone(),
                    shell: shell_weak,
                    row,
                    description,
                    describe,
                    status_view,
                    ui_loading,
                    ui_error,
                    keypools,
                    diagnostic,
                    test_redact_result,
                });
                if changed {
                    cx.notify();
                }
            });
            Some(inspector.into_any_element())
        } else {
            let closing_title = with_plugins_ui_mut(&shell_entity, cx, |st| {
                st.last_closing_row.as_ref().map(|r| {
                    if r.name.trim().is_empty() {
                        r.id.clone()
                    } else {
                        r.name.clone()
                    }
                })
            });
            closing_title.map(|title| {
                div()
                    .px(px(20.))
                    .py(px(16.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(text(type_scale::GROUP, p.text_primary, title))
                    .into_any_element()
            })
        };

        let on_close: BackdropCloseHandler = Rc::new(cx.listener(|this, _, _, cx| {
            this.clear_plugin_inspector();
            cx.notify();
        }));

        PresenceInspectorOverlay {
            shell: shell_entity,
            palette: p,
            is_open,
            panel_child,
            on_backdrop_close: on_close,
        }
        .into_any_element()
    }
}
