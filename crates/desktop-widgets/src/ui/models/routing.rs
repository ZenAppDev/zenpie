use zenpie_api::RouterStatus;
use crate::plugins::{LocalPluginsSnapshot, PluginHost};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterEngineAvailability {
    
    Active(String),
    
    Loading,
    
    Disabled {
        id: String,
        host: PluginHost,
        needs_confirm: bool,
    },
    
    Uninstalled,
}

impl RouterEngineAvailability {
    
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Disabled { .. } | Self::Uninstalled)
    }
}

pub fn resolve_router_engine_availability(
    router_status: Option<&RouterStatus>,
    local_plugins: Option<&LocalPluginsSnapshot>,
) -> RouterEngineAvailability {
    if let Some(rs) = router_status
        && let Some(active_id) = rs
            .plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return RouterEngineAvailability::Active(active_id.to_string());
    }
    if router_status.is_none() && local_plugins.is_none() {
        return RouterEngineAvailability::Loading;
    }
    let installed_router = local_plugins.and_then(|snap| {
        snap.installed
            .iter()
            .find(|r| r.slots.iter().any(|s| s == "router"))
    });
    if let Some(row) = installed_router {
        if router_status.is_none() && row.active {
            return RouterEngineAvailability::Active(row.id.clone());
        }
        return RouterEngineAvailability::Disabled {
            id: row.id.clone(),
            host: row.host,
            needs_confirm: !row.pending_reasons.is_empty(),
        };
    }
    RouterEngineAvailability::Uninstalled
}
