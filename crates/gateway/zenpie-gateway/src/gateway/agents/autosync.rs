use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_x::json::json;

use super::sync::{
    AgentOwnershipMode, SharedAgentSyncContext, capture_takeover_baseline_if_needed,
    load_agent_sync_policies, plan_agent_sync_unattended_with_context, prune_agent_keys_for_plugin,
};
use super::{labels, local_inference_url};
use crate::gateway::Shared;

const AUTOSYNC_DEBOUNCE: Duration = Duration::from_millis(250);

fn is_label_event(event: &str) -> bool {
    matches!(
        event,
        "plugin.state_changed"
            | "plugin.reloaded"
            | "plugin.updated"
            | "plugin.rolled_back"
            | "plugin.removed"
    )
}

fn is_sync_event(event: &str, data: &zenpie_x::json::Value) -> bool {
    if event == "config.changed"
        && data
            .get("what")
            .and_then(zenpie_x::json::Value::as_str)
            .is_some_and(|w| w.starts_with("api_key."))
    {
        return false;
    }
    matches!(
        event,
        "provider.models_updated"
            | "keypool.changed"
            | "router.updated"
            | "router.changed"
            | "models.policy_updated"
            | "peer.state_changed"
            | "peer.catalog_changed"
            | "mcp.changed"
            | "plugin.settings_changed"
            | "skills.changed"
            | "skills.updated"
            | "agent_rules.updated"
            | "agent_policies.updated"
            | "plugin.state_changed"
            | "plugin.reloaded"
            | "plugin.updated"
            | "plugin.rolled_back"
            | "plugin.removed"
            | "plugin.exclusive_switched"
            | "sync.status_changed"
            | "config.changed"
    )
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

async fn run_autosync_pass(s: &Arc<Shared>, host: &Arc<LocalHost>, last_event: &str) {
    let _guard = s.agent_autosync_lock.lock().await;
    let policies = load_agent_sync_policies(&s.dirs.config);
    let candidates: Vec<_> = host
        .plugins()
        .into_iter()
        .filter(|p| p.state == LocalState::Active && p.slots.iter().any(|sl| sl == "agent"))
        .filter_map(|p| {
            let pol = policies.get(&p.id)?;
            (pol.mode != AgentOwnershipMode::Private).then(|| (p.id, pol.clone()))
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    let pol_slice: Vec<_> = candidates.iter().map(|(_, p)| p.clone()).collect();
    let Ok(ctx) =
        SharedAgentSyncContext::load_for_current_user(s, host, &s.dirs.config, &pol_slice).await
    else {
        return;
    };
    let inf_url = local_inference_url(s);
    let mut synced_any = false;
    for (pid, pol) in candidates {
        if let Ok(preview) = plan_agent_sync_unattended_with_context(
            &ctx,
            s,
            host,
            &s.dirs.data,
            &inf_url,
            &pid,
            &pol,
        )
        .await
        {
            // Background autosync must never touch OS Keychain without explicit user action.
            let preview = preview.without_keychain();
            if preview.is_empty() {
                let _ = host.record_applied_fields(&pid, &preview.applied_fields);
            } else {
                let _ = capture_takeover_baseline_if_needed(&s.dirs.data, &pid, &preview);
                let digest = preview.digest.clone();
                if host.apply(&preview, &digest).is_ok() {
                    let _ = prune_agent_keys_for_plugin(s, host, &s.dirs.data, &pid).await;
                    synced_any = true;
                }
            }
        }
    }
    if synced_any {
        s.emit("agents.updated", json!({"source": last_event}));
    }
}

pub(crate) async fn background_autosync_loop(
    shared: Arc<Shared>,
    mut shutdown: watch::Receiver<bool>,
) {
    let Some(host) = shared.local_host.clone() else {
        return;
    };
    let mut rx = shared.events.subscribe();
    let mut dirty = false;
    let mut refresh_labels = false;
    let mut last_event = String::new();
    let debounce = tokio::time::sleep(AUTOSYNC_DEBOUNCE);
    tokio::pin!(debounce);
    loop {
        tokio::select! {
            _ = wait_shutdown(&mut shutdown) => break,
            ev = rx.recv() => {
                match ev {
                    Ok(msg) => {
                        let name = msg.event.as_str();
                        if name == "agents.updated" {
                            continue;
                        }
                        let lbl = is_label_event(name);
                        let sync = is_sync_event(name, &msg.data);
                        if lbl || sync {
                            if lbl {
                                refresh_labels = true;
                            }
                            if sync {
                                last_event.clear();
                                last_event.push_str(name);
                            }
                            dirty = true;
                            debounce.as_mut().reset(tokio::time::Instant::now() + AUTOSYNC_DEBOUNCE);
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        refresh_labels = true;
                        last_event.clear();
                        last_event.push_str("lagged");
                        dirty = true;
                        debounce.as_mut().reset(tokio::time::Instant::now() + AUTOSYNC_DEBOUNCE);
                    }
                    Err(RecvError::Closed) => break,
                }
            }
            () = &mut debounce, if dirty => {
                dirty = false;
                if refresh_labels {
                    refresh_labels = false;
                    labels::refresh_from_local_host_async(&host).await;
                }
                if !last_event.is_empty() {
                    let ev = std::mem::take(&mut last_event);
                    run_autosync_pass(&shared, &host, &ev).await;
                }
            }
        }
    }
}
