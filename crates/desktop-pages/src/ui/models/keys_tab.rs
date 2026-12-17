pub use desktop_widgets::ui::models::keys_tab::*;



use std::collections::BTreeMap;

use zenpie_api::{
    PoolKeyStatus, PoolStatus,
};

use super::catalog::{
    ProviderBrandGroup, pool_health_status,
};
use crate::pages::Status;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

pub fn build_keys_tab_snapshot(
    shell: &ShellView,
    live: &LiveMatrix,
    group: &ProviderBrandGroup,
    active_provider_id: &str,
) -> KeysTabSnapshot {
    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == active_provider_id)
        .or_else(|| group.variants.first());

    let variants: Vec<(String, String, Option<String>, Status, usize)> = group
        .variants
        .iter()
        .map(|v| {
            let keys: &[PoolKeyStatus] = live
                .keypools
                .iter()
                .find(|kp| kp.plugin == v.cap.plugin_id && kp.pool == v.cap.provider_id)
                .map_or(&[], |kp| kp.keys.as_slice());
            let (st, _) = pool_health_status(keys);
            (
                v.cap.provider_id.clone(),
                v.plan_title.clone(),
                v.region_badge.clone(),
                st,
                keys.len(),
            )
        })
        .collect();

    let (
        active_pid,
        active_name,
        active_protocols,
        active_auth,
        active_auth_labels,
        default_base_url,
    ) = if let Some(v) = active_var {
        let auth_labels: BTreeMap<String, String> = v
            .cap
            .auth_methods
            .iter()
            .filter(|m| !m.id.trim().is_empty() && !m.label.trim().is_empty())
            .map(|m| (m.id.trim().to_string(), m.label.trim().to_string()))
            .collect();
        (
            v.cap.provider_id.clone(),
            if v.cap.name.trim().is_empty() {
                v.cap.provider_id.clone()
            } else {
                v.cap.name.clone()
            },
            v.cap.protocols.clone(),
            v.cap.auth.clone(),
            auth_labels,
            v.cap.default_base_url.clone(),
        )
    } else {
        (
            active_provider_id.to_string(),
            group.title.clone(),
            Vec::new(),
            vec!["api_key".into()],
            BTreeMap::new(),
            None,
        )
    };

    let primary_pool = live
        .keypools
        .iter()
        .find(|kp| kp.plugin == group.plugin_id && kp.pool == active_pid)
        .cloned();
    let extra_pools: Vec<PoolStatus> = live
        .keypools
        .iter()
        .filter(|kp| {
            kp.plugin == group.plugin_id
                && group.extra_pools.iter().any(|spec| spec.pool == kp.pool)
        })
        .cloned()
        .collect();
    let models_entry = live
        .provider_models
        .providers
        .iter()
        .find(|e| e.plugin_id == group.plugin_id && e.provider_id == active_pid);

    KeysTabSnapshot {
        group_key: group.key.clone(),
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_pid,
        variants,
        active_name,
        active_protocols,
        active_auth,
        active_auth_labels,
        default_base_url,
        primary_pool,
        extra_specs: group.extra_pools.clone(),
        extra_pools,
        refreshing: live.provider_models_refreshing,
        model_status: models_entry.map(|e| e.status),
        model_count: models_entry.map_or(0, |e| e.models.len()),
        model_error: models_entry.and_then(|e| e.error.clone()),
        hide_accounts: shell.hide_accounts(),
    }
}
