use std::sync::Arc;

use zenpie_api::{PluginInfo, PluginState};
use zenpie_x::json::Value;

use crate::gateway::Shared;

pub(super) async fn auto_install_pending_plugins(s: &Arc<Shared>, pending: &mut Vec<String>) {
    if pending.is_empty() {
        return;
    }
    let source_ids: Vec<String> = s
        .sources()
        .map(|src| {
            src.sources
                .into_iter()
                .filter(|x| x.enabled)
                .map(|x| x.id)
                .collect()
        })
        .unwrap_or_else(|_| vec!["official".to_string()]);
    let mut remaining = Vec::new();
    for id in pending.drain(..) {
        if let Some(info) = find_info(s, &id) {
            if is_state_active(&info) {
                continue;
            }
            if matches!(info.state, PluginState::PendingConfirmation { .. })
                && let Some(sha) = info.sha256.as_deref()
                && let Err(err) = s.confirm_plugin(&id, sha).await
            {
                tracing::warn!(plugin = %id, error = %err, "sync auto-install confirm failed");
            }
            if activate_if_exclusive(s, &id, &info).await {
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
            match s
                .apply_staged_with_options(&id, &diff.new_combined_sha256, Some(true))
                .await
            {
                Ok(val) if val.get("applied").and_then(Value::as_bool) != Some(false) => {
                    if let Some(info) = find_info(s, &id)
                        && (is_state_active(&info) || activate_if_exclusive(s, &id, &info).await)
                    {
                        installed = true;
                        break;
                    }
                }
                Ok(_) => tracing::warn!(plugin = %id, "sync auto-install rolled back"),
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

async fn activate_if_exclusive(s: &Arc<Shared>, id: &str, info: &PluginInfo) -> bool {
    if find_info(s, id).is_some_and(|p| is_state_active(&p)) {
        return true;
    }
    if let Some(slot) = info
        .slots
        .iter()
        .find(|sl| matches!(sl.slot.as_str(), "mcp" | "router" | "protocol" | "skills"))
        .map(|sl| sl.slot.as_str())
        && let Err(err) = s.activate_exclusive(id).await
    {
        tracing::warn!(plugin = %id, slot = %slot, error = %err, "sync auto-install exclusive switch failed");
    }
    find_info(s, id).is_some_and(|p| is_state_active(&p))
}

fn find_info(s: &Shared, id: &str) -> Option<PluginInfo> {
    s.plugin_infos().into_iter().find(|p| p.id == id)
}

fn is_state_active(info: &PluginInfo) -> bool {
    matches!(info.state, PluginState::Active { .. })
}
