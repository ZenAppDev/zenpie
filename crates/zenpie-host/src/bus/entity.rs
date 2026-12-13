//! 多例槽位的实体 id 冲突守门（03-plugin-abi.md 的「槽位与跨插件调用」一节）。

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use thiserror::Error;

use crate::{Cardinality, Slot};

/// 实体注册失败。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum EntityError {
    /// 同一多例槽位下实体 id 已被其它插件注册：后注册者失败，已有插件不受影响。
    #[error("槽位 `{}` 下的实体 `{entity_id}` 已由插件 `{owner}` 注册", .slot.as_str())]
    Conflict {
        /// 槽位。
        slot: Slot,
        /// 冲突的实体 id。
        entity_id: String,
        /// 已注册该 id 的插件。
        owner: String,
    },
    /// 独占槽位没有实体 id 的概念。
    #[error("槽位 `{}` 是独占槽位，不注册实体 id", .0.as_str())]
    NotMultiSlot(Slot),
}

/// 多例槽位中 `provider_id` / `agent_id` 等实体 id 的归属表。
#[derive(Debug, Default)]
pub struct EntityRegistry {
    owners: Mutex<BTreeMap<(Slot, String), String>>,
}

impl EntityRegistry {
    /// 注册实体 id。同一插件重复注册同一 id 视为成功（热重载会重放注册）。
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

    /// 查询实体 id 的归属插件。
    pub fn owner(&self, slot: Slot, entity_id: &str) -> Option<String> {
        let owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        owners.get(&(slot, entity_id.to_string())).cloned()
    }

    /// 某个插件注册的全部实体（按槽位、id 排序）。
    pub fn entities_of(&self, plugin_id: &str) -> Vec<(Slot, String)> {
        let owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        owners
            .iter()
            .filter(|(_, owner)| owner.as_str() == plugin_id)
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// 插件停用或卸载时释放它注册的全部实体，返回释放数量。
    pub fn unregister_plugin(&self, plugin_id: &str) -> usize {
        let mut owners = self.owners.lock().unwrap_or_else(PoisonError::into_inner);
        let before = owners.len();
        owners.retain(|_, owner| owner != plugin_id);
        before - owners.len()
    }
}
