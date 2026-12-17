use std::sync::Arc;

use serde_json::Value;
use zenpie_api::{PluginInfo, PluginState};

use crate::gateway::Shared;

pub(super) async fn auto_install_pending_plugins(s: &Arc<Shared>, pending: &mut Vec<String>) {
    if pending.is_empty() {
        return;
    }
    let source_ids: Vec<String> = s
        .sources()
        .map(|sources| {
            sources
                .sources
                .into_iter()
                .filter(|source| source.enabled)
                .map(|source| source.id)
                .collect()
        })
        .unwrap_or_else(|_| vec!["official".to_string()]);
    let mut remaining = Vec::new();
    for id in pending.drain(..) {
        if is_active(s, &id) {
            continue;
        }
        if let Some(info) = s.plugin_infos().into_iter().find(|p| p.id == id) {
            if matches!(info.state, PluginState::PendingConfirmation { .. })
                && let Some(sha) = info.sha256.as_deref()
                && let Err(err) = s.confirm_plugin(&id, sha).await
            {
                tracing::warn!(plugin = %id, error = %err, "sync auto-install confirm failed");
            }
            if !is_active(s, &id)
                && let Some(slot) = exclusive_slot(&info)
                && let Err(err) = s.activate_exclusive(&id).await
            {
                tracing::warn!(plugin = %id, slot = %slot, error = %err, "sync auto-install exclusive switch failed");
            }
            if is_active(s, &id) {
                continue;
            }
            if matches!(
                info.state,
                PluginState::PendingConfirmation { .. } | PluginState::Rejected { .. }
            ) {
                remaining.push(id);
                continue;
            }
        }
        let mut installed = false;
        for source_id in &source_ids {
            let diff = match s.preview(&id, Some(source_id)).await {
                Ok(diff) => diff,
                Err(err) => {
                    let msg = err.to_string();
                    tracing::debug!(plugin = %id, source = %source_id, error = %msg, "sync auto-install preview unavailable");
                    if msg.contains("本地插件") {
                        break;
                    }
                    continue;
                }
            };
            let sha = diff.new_combined_sha256.clone();
            match s.apply_staged_with_options(&id, &sha, Some(true)).await {
                Ok(value) => {
                    if value.get("applied").and_then(Value::as_bool) == Some(false) {
                        tracing::warn!(plugin = %id, "sync auto-install rolled back");
                        continue;
                    }
                    if let Some(info) = s.plugin_infos().into_iter().find(|p| p.id == id)
                        && !is_active(s, &id)
                        && let Some(slot) = exclusive_slot(&info)
                        && let Err(err) = s.activate_exclusive(&id).await
                    {
                        tracing::warn!(plugin = %id, slot = %slot, error = %err, "sync auto-install exclusive switch failed");
                    }
                    if is_active(s, &id) {
                        installed = true;
                        break;
                    }
                }
                Err(err) => {
                    tracing::warn!(plugin = %id, source = %source_id, error = %err, "sync auto-install apply failed");
                }
            }
        }
        if !installed {
            remaining.push(id);
        }
    }
    *pending = remaining;
}

fn exclusive_slot(info: &PluginInfo) -> Option<String> {
    info.slots
        .iter()
        .find(|s| matches!(s.slot.as_str(), "mcp" | "router" | "protocol" | "skills"))
        .map(|s| s.slot.clone())
}

fn is_active(s: &Shared, id: &str) -> bool {
    s.plugin_infos()
        .into_iter()
        .any(|p| p.id == id && matches!(p.state, PluginState::Active { .. }))
}
