use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use crate::{Cardinality, Slot};

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EntityError {
    Conflict {
        slot: Slot,
        entity_id: String,
        owner: String,
    },
    NotMultiSlot(Slot),
}

impl std::fmt::Display for EntityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict {
                slot,
                entity_id,
                owner,
            } => write!(
                f,
                "槽位 `{}` 下的实体 `{entity_id}` 已由插件 `{owner}` 注册",
                slot.as_str()
            ),
            Self::NotMultiSlot(v0) => write!(f, "槽位 `{}` 是独占槽位，不注册实体 id", v0.as_str()),
        }
    }
}

impl std::error::Error for EntityError {}

#[derive(Debug, Default)]
pub struct EntityRegistry {
    owners: Mutex<BTreeMap<(Slot, String), String>>,
}

impl EntityRegistry {
    pub fn register(
        &self,
        slot: Slot,
        entity_id: &str,
        plugin_id: &str,
    ) -> Result<(), EntityError> {
        if slot.cardinality() != Cardinality::Multi {
            return Err(EntityError::NotMultiSlot(slot));
        }
        let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (slot, entity_id.to_string());
        match owners.get(&key) {
            Some(owner) if owner != plugin_id => Err(EntityError::Conflict {
                slot,
                entity_id: entity_id.to_string(),
                owner: owner.clone(),
            }),
            Some(_) => Ok(()),
            None => {
                owners.insert(key, plugin_id.to_string());
                Ok(())
            }
        }
    }

    pub fn owner(&self, slot: Slot, entity_id: &str) -> Option<String> {
        let owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        owners.get(&(slot, entity_id.to_string())).cloned()
    }

    pub fn entities_of(&self, plugin_id: &str) -> Vec<(Slot, String)> {
        let owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        owners
            .iter()
            .filter(|(_, owner)| owner.as_str() == plugin_id)
            .map(|(key, _)| key.clone())
            .collect()
    }

    pub fn unregister_plugin(&self, plugin_id: &str) -> usize {
        let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        let before = owners.len();
        owners.retain(|_, owner| owner != plugin_id);
        before - owners.len()
    }
}
