use std::collections::{BTreeSet, HashMap, HashSet};

use zenpie_api::PluginState;
use zenpie_host::Slot;

use super::{PluginRecord, Shared, lock};

impl PluginRecord {
    pub(super) fn effective_manifest(&self) -> Option<&zenpie_host::Manifest> {
        self.candidate
            .as_ref()
            .map(|c| &c.manifest)
            .or(self.rejected_manifest.as_ref())
    }

    pub(super) fn has_slot(&self, slot: Slot) -> bool {
        self.effective_manifest()
            .is_some_and(|m| m.modules.iter().any(|md| md.slot == slot))
    }

    pub(super) fn is_active(&self) -> bool {
        matches!(self.state, PluginState::Active { .. })
    }
}

impl Shared {
    pub(crate) fn has_any_plugins(&self) -> bool {
        !lock(&self.plugins).is_empty()
    }

    pub(crate) fn has_active_slot(&self, slot: Slot) -> bool {
        lock(&self.plugins)
            .values()
            .any(|rec| rec.is_active() && rec.has_slot(slot))
    }

    pub(crate) fn active_slot_plugin_id(&self, slot: Slot) -> Option<String> {
        lock(&self.plugins)
            .iter()
            .find(|(_, rec)| rec.is_active() && rec.has_slot(slot))
            .map(|(id, _)| id.clone())
    }

    pub(crate) fn active_slot_plugin_ids(&self, slot: Slot) -> Vec<String> {
        lock(&self.plugins)
            .iter()
            .filter(|(_, rec)| rec.is_active() && rec.has_slot(slot))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn active_slot_plugin_id_names(&self, slot: Slot) -> Vec<(String, String)> {
        lock(&self.plugins)
            .iter()
            .filter(|(_, rec)| rec.is_active() && rec.has_slot(slot))
            .map(|(id, rec)| {
                let name = rec
                    .effective_manifest()
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| id.clone());
                (id.clone(), name)
            })
            .collect()
    }

    pub(crate) fn enabled_slot_plugin_ids(&self, slot: Slot) -> BTreeSet<String> {
        let active: HashSet<String> = self.config().active_plugins.iter().cloned().collect();
        lock(&self.plugins)
            .iter()
            .filter(|(id, rec)| rec.has_slot(slot) && active.contains(*id))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn installed_slot_plugin_id(&self, slot: Slot) -> Option<String> {
        lock(&self.plugins)
            .iter()
            .find(|(_, rec)| {
                rec.candidate
                    .as_ref()
                    .is_some_and(|c| c.manifest.modules.iter().any(|md| md.slot == slot))
            })
            .map(|(id, _)| id.clone())
    }

    pub(crate) fn is_plugin_active_for_slot(&self, plugin_id: &str, slot: Slot) -> bool {
        lock(&self.plugins)
            .get(plugin_id)
            .is_some_and(|rec| rec.is_active() && rec.has_slot(slot))
    }

    pub(crate) fn plugin_has_slot(&self, plugin_id: &str, slot: Slot) -> bool {
        lock(&self.plugins)
            .get(plugin_id)
            .is_some_and(|rec| rec.has_slot(slot))
    }

    pub(crate) fn plugin_name(&self, plugin_id: &str) -> Option<String> {
        lock(&self.plugins).get(plugin_id).map(|rec| {
            rec.effective_manifest()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| plugin_id.to_string())
        })
    }

    pub(crate) fn plugin_display_meta_map(
        &self,
        plugin_ids: &[String],
    ) -> HashMap<String, (String, String)> {
        let map = lock(&self.plugins);
        let mut out = HashMap::new();
        for id in plugin_ids {
            if let Some(rec) = map.get(id)
                && let Some(m) = rec.effective_manifest()
            {
                out.insert(id.clone(), (m.name.clone(), m.description.clone()));
            }
        }
        out
    }
}
