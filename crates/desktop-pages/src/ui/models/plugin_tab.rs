pub use desktop_widgets::ui::models::plugin_tab::*;




use serde_json::Value;

use super::catalog::{ProviderBrandGroup, custom_std_instances, live_installed_plugins};
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

pub fn build_plugin_tab_snapshot(
    shell: &ShellView,
    live: &LiveMatrix,
    group: &ProviderBrandGroup,
    active_provider_id: &str,
) -> PluginTabSnapshot {
    let installed_row = live_installed_plugins(live)
        .iter()
        .find(|pl| pl.id == group.plugin_id);
    let plugin_version = installed_row
        .map(|pl| pl.version.clone())
        .unwrap_or_default();
    let manifest_allow_hosts = installed_row
        .and_then(|pl| pl.capabilities.get("http_allow_hosts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == active_provider_id)
        .or_else(|| group.variants.first());
    let supports_custom_instances = group
        .variants
        .iter()
        .any(|v| v.cap.supports_custom_instances);
    PluginTabSnapshot {
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_provider_id.to_string(),
        active_protocols: active_var
            .map(|v| v.cap.protocols.clone())
            .unwrap_or_default(),
        preferred_protocol: active_var.and_then(|v| v.cap.preferred_protocol.clone()),
        plugin_version,
        manifest_allow_hosts,
        supports_custom_instances,
        custom_instances: if supports_custom_instances {
            custom_std_instances(
                &live.provider_std_settings,
                &live.provider_capabilities,
                live.custom_provider_presets.as_ref(),
            )
        } else {
            Vec::new()
        },
        describe: live.plugin_ui_cache.get(&group.plugin_id).cloned(),
        status_view: live.plugin_status_views.get(&group.plugin_id).cloned(),
        ui_loading: live.plugin_ui_loading.contains(&group.plugin_id),
        ui_error: live.plugin_ui_errors.get(&group.plugin_id).cloned(),
        pending_delete_std: shell.models_ui.pending_delete_std_instance.clone(),
    }
}
