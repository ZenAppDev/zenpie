use std::sync::{OnceLock, PoisonError, RwLock};

pub use zenpie_api::agent_labels::{
    AgentLabelRecord as AgentLabelEntry, AgentLabelRegistry, AgentLabelSource, is_raw_ascii_slug,
    split_trailing_paren, strip_brand_affixes, strip_prefix_ci,
};
pub use zenpie_api::{AgentAuthDelivery, AgentCapabilities, AgentModelSupport};

use crate::model::plugins::{LocalPluginsSnapshot, RemoteCatalogSnapshot};
use crate::model::session::LiveAgentRow;

fn global_registry() -> &'static RwLock<AgentLabelRegistry> {
    static REG: OnceLock<RwLock<AgentLabelRegistry>> = OnceLock::new();
    REG.get_or_init(|| RwLock::new(AgentLabelRegistry::default()))
}

fn with_registry_write<R>(f: impl FnOnce(&mut AgentLabelRegistry) -> R) -> R {
    let mut guard = global_registry()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    f(&mut guard)
}

fn with_registry_read<R>(f: impl FnOnce(&AgentLabelRegistry) -> R) -> R {
    let guard = global_registry()
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    f(&guard)
}

pub fn register_live_agent_rows(reg: &mut AgentLabelRegistry, rows: &[LiveAgentRow]) {
    for r in rows {
        reg.register_plugin_name(&r.plugin_id, &r.name, AgentLabelSource::DisplayName);
    }
}

pub fn register_local_plugins(reg: &mut AgentLabelRegistry, snap: &LocalPluginsSnapshot) {
    for p in &snap.installed {
        if p.slots.iter().any(|s| s == "agent") || p.id.starts_with("agent-") {
            reg.register_plugin_name(&p.id, &p.name, AgentLabelSource::DisplayName);
        }
    }
}

pub fn register_remote_catalog(reg: &mut AgentLabelRegistry, snap: &RemoteCatalogSnapshot) {
    for item in &snap.catalog {
        let is_agent = item.entry.slots.iter().any(|s| s.slot == "agent")
            || item.entry.id.starts_with("agent-");
        if is_agent {
            reg.register_plugin_name(&item.entry.id, &item.entry.name, AgentLabelSource::Catalog);
        }
    }
}

pub fn snapshot_registry() -> AgentLabelRegistry {
    with_registry_read(Clone::clone)
}

pub fn canonical_agent_key(raw: &str) -> String {
    with_registry_read(|r| r.canonical_key(raw))
}

pub fn resolve_agent_label(raw: &str) -> String {
    with_registry_read(|r| r.resolve_label(raw))
}

pub fn resolve_agent_label_with_fallback(plugin_id: &str, fallback_name: &str) -> String {
    with_registry_read(|r| r.resolve_label_with_fallback(plugin_id, fallback_name))
}

pub fn capabilities_for(raw: &str) -> AgentCapabilities {
    with_registry_read(|r| {
        r.entry(raw)
            .map(AgentLabelEntry::capabilities)
            .unwrap_or_default()
    })
}

pub fn sync_from_live_agent_rows(rows: &[LiveAgentRow]) {
    with_registry_write(|r| register_live_agent_rows(r, rows));
}

pub fn sync_from_local_plugins(snap: &LocalPluginsSnapshot) {
    with_registry_write(|r| register_local_plugins(r, snap));
}

pub fn sync_from_remote_catalog(snap: &RemoteCatalogSnapshot) {
    with_registry_write(|r| register_remote_catalog(r, snap));
}

pub fn sync_from_api_entries(entries: &[zenpie_api::AgentLabelEntry]) {
    with_registry_write(|r| r.register_api_entries(entries));
}
