use std::collections::{BTreeMap, BTreeSet};
use std::sync::{LazyLock, RwLock};

use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::agent_labels::{AgentLabelRecord, AgentLabelRegistry, AgentLabelSource};
use zenpie_api::{AgentAuthDelivery, AgentCapabilities, AgentLabelEntry as ApiAgentLabelEntry};
use zenpie_decl::AgentLaunchSpec;
use zenpie_x::json::{Value, json};

#[derive(Default)]
struct GlobalAgentLabelState {
    registry: AgentLabelRegistry,
    queried_wasm_plugins: BTreeMap<String, Option<String>>,
}

static GLOBAL_AGENT_LABELS: LazyLock<RwLock<GlobalAgentLabelState>> =
    LazyLock::new(|| RwLock::new(GlobalAgentLabelState::default()));

fn read_global<R>(f: impl FnOnce(&AgentLabelRegistry) -> R) -> R {
    f(&GLOBAL_AGENT_LABELS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .registry)
}

fn write_global<R>(f: impl FnOnce(&mut GlobalAgentLabelState) -> R) -> R {
    f(&mut GLOBAL_AGENT_LABELS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner))
}

pub(crate) fn canonical_agent_key(raw: &str) -> String {
    read_global(|reg| reg.canonical_key(raw))
}

pub(crate) fn resolve_agent_label(raw: &str) -> String {
    read_global(|reg| reg.resolve_label(raw))
}

pub(crate) fn resolve_agent_label_with_fallback(plugin_id: &str, fallback_name: &str) -> String {
    read_global(|reg| reg.resolve_label_with_fallback(plugin_id, fallback_name))
}

pub(crate) fn auth_delivery_for(raw: &str) -> Option<AgentAuthDelivery> {
    read_global(|reg| reg.entry(raw).and_then(|e| e.auth_delivery.clone()))
}

pub(crate) fn launch_spec_for(raw: &str) -> Option<AgentLaunchSpec> {
    read_global(|reg| reg.entry(raw).and_then(|e| e.launch.clone()))
}

pub(crate) fn binary_for(raw: &str) -> Option<String> {
    read_global(|reg| reg.entry(raw).and_then(|e| e.binary.clone()))
}

pub(crate) fn capabilities_for(raw: &str) -> AgentCapabilities {
    read_global(|reg| {
        reg.entry(raw)
            .map(AgentLabelRecord::capabilities)
            .unwrap_or_default()
    })
}

pub(crate) fn register_list_agents_json(value: &Value, fallback_plugin_id: Option<&str>) -> usize {
    write_global(|state| {
        state
            .registry
            .register_from_list_agents_json(value, fallback_plugin_id)
    })
}

pub(crate) fn to_api_entries() -> Vec<ApiAgentLabelEntry> {
    read_global(AgentLabelRegistry::to_api_entries)
}

pub(crate) fn sync_from_local_host(host: &LocalHost) {
    let plugins = host.plugins();
    write_global(|state| {
        for p in plugins
            .iter()
            .filter(|p| p.slots.iter().any(|s| s == "agent"))
        {
            let display = p.ui_label.as_deref().unwrap_or(&p.name);
            state
                .registry
                .register_plugin_name(&p.id, display, AgentLabelSource::DisplayName);
        }
    });
}

pub(crate) async fn refresh_from_local_host_async(host: &LocalHost) {
    sync_from_local_host(host);
    let installed_agents: Vec<_> = host
        .plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .collect();
    let installed_ids: BTreeSet<String> = installed_agents.iter().map(|p| p.id.clone()).collect();
    let active_wasm_ids: BTreeSet<String> = installed_agents
        .iter()
        .filter(|p| p.state == LocalState::Active && p.kind == "wasm")
        .map(|p| p.id.clone())
        .collect();
    write_global(|state| {
        let removed: Vec<String> = state
            .queried_wasm_plugins
            .keys()
            .filter(|id| !installed_ids.contains(*id))
            .cloned()
            .collect();
        for pid in &removed {
            state.registry.remove_plugin(pid);
        }
        state
            .queried_wasm_plugins
            .retain(|id, _| active_wasm_ids.contains(id));
    });

    let candidates: Vec<(String, Option<String>)> = {
        let guard = GLOBAL_AGENT_LABELS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        installed_agents
            .into_iter()
            .filter(|p| {
                p.state == LocalState::Active
                    && p.kind == "wasm"
                    && guard.queried_wasm_plugins.get(&p.id) != Some(&p.sha256)
            })
            .map(|p| (p.id, p.sha256))
            .collect()
    };

    for (plugin_id, sha256) in candidates {
        let payload = host
            .call_agent(&plugin_id, "list-agents", json!({}))
            .await
            .ok();
        write_global(|state| {
            if let Some(p) = payload {
                state
                    .registry
                    .register_from_list_agents_json(&p, Some(&plugin_id));
                state.queried_wasm_plugins.insert(plugin_id, sha256);
            }
        });
    }
}
