use std::collections::BTreeSet;
use std::sync::Arc;

use zenpie_api::{PluginInfo, PluginState};

use crate::gateway::Shared;

/// Keep synced plugins that are missing or awaiting trust approval in `pending`
/// so the operator explicitly previews and approves them; never silently trust,
/// download, stage, or activate plugins during sync.
pub(super) async fn auto_install_pending_plugins(s: &Arc<Shared>, pending: &mut Vec<String>) {
    if pending.is_empty() {
        return;
    }
    let active_ids: BTreeSet<String> = s
        .plugin_infos()
        .into_iter()
        .filter(is_state_active)
        .map(|info| info.id)
        .collect();
    pending.retain(|id| !active_ids.contains(id));
    if !pending.is_empty() {
        tracing::info!(
            pending = ?pending,
            "sync deferred pending plugins for explicit user confirmation"
        );
    }
}

fn is_state_active(info: &PluginInfo) -> bool {
    matches!(info.state, PluginState::Active { .. })
}

#[cfg(test)]
mod tests {
    use zenpie_api::PluginState;

    use super::auto_install_pending_plugins;
    use crate::gateway::lock;
    use crate::gateway::state::test_support::new_test_gateway;

    #[tokio::test]
    async fn sync_never_silently_approves_pending_or_missing_plugins() {
        let gw = new_test_gateway("trust-a1-pending", false);
        let shared = &gw.shared;
        let plugin_dir = shared.dirs.plugins().join("demo-pending");
        std::fs::create_dir_all(&plugin_dir).expect("create plugin dir");
        std::fs::write(plugin_dir.join("plugin.wasm"), b"\0asm\x01\0\0\0")
            .expect("write minimal wasm");
        std::fs::write(
            plugin_dir.join("plugin.toml"),
            r#"
schema_version = 1
id = "demo-pending"
name = "Demo Pending"
version = "0.1.0"
abi_version = "1.1"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/example/demo-pending"
description = "Test wasm plugin"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#,
        )
        .expect("write plugin.toml");
        {
            let mut edit = shared.begin_config_edit("test.active");
            edit.config.active_plugins.push("demo-pending".into());
            edit.commit().expect("activate in config");
        }
        shared.refresh_plugins().await.expect("refresh plugins");
        let before = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "demo-pending")
            .expect("plugin present");
        assert!(
            matches!(before.state, PluginState::PendingConfirmation { .. }),
            "precondition: plugin must start in PendingConfirmation, got {:?}",
            before.state
        );

        let mut pending = vec!["demo-pending".to_string(), "missing-plugin".to_string()];
        auto_install_pending_plugins(shared, &mut pending).await;

        assert_eq!(
            pending,
            vec!["demo-pending".to_string(), "missing-plugin".to_string()],
            "untrusted and missing synced plugins must stay in pending_install_plugins"
        );
        let after = shared
            .plugin_infos()
            .into_iter()
            .find(|p| p.id == "demo-pending")
            .expect("plugin still present");
        assert!(
            matches!(after.state, PluginState::PendingConfirmation { .. }),
            "sync must NOT silently transition PendingConfirmation to {:?}",
            after.state
        );
        assert!(
            lock(&shared.ledger).get("demo-pending").is_none(),
            "sync must NOT insert unapproved plugin into TrustLedger"
        );
    }
}
