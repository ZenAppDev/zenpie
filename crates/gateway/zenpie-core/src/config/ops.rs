use std::path::Path;

use zenpie_x::json::Value;

use crate::crypto::MasterKey;

use super::{
    CONFIG_SCHEMA_VERSION, ConfigError, GatewayConfig, NewPoolKey, PlainKey,
    ProviderModelSelection, StoredKey, UpdatePoolKey, WebSearchMode, key_context,
    model_visibility_key, peer_admin_key_context, peer_key_context,
};

impl GatewayConfig {
    pub fn load(path: &Path, key: &MasterKey) -> Result<Self, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(ConfigError::Io {
                    path: path.display().to_string(),
                    reason: e.to_string(),
                });
            }
        };
        let mut cfg: Self = zenpie_x::json::from_str(&text).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        if cfg.schema_version != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::Schema(cfg.schema_version));
        }
        cfg.router.normalize();
        cfg.decrypt_all(key)?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let io = |e: std::io::Error| ConfigError::Io {
            path: path.display().to_string(),
            reason: e.to_string(),
        };
        let text = zenpie_x::json::to_vec_pretty(self).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        zenpie_x::atomic_write_restricted(path, &text).map_err(io)
    }

    pub fn pool_keys(
        &self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
    ) -> Result<Vec<PlainKey>, ConfigError> {
        let Some(pool) = self.keypools.get(plugin_id).and_then(|p| p.get(pool_id)) else {
            return Ok(Vec::new());
        };
        pool.keys
            .iter()
            .map(|k| {
                let context = key_context(plugin_id, pool_id, k.id);
                let secret = key
                    .open(&context, &k.secret)
                    .map_err(|source| ConfigError::Crypto { context, source })?;
                Ok(PlainKey {
                    id: k.id,
                    label: k.label.clone(),
                    secret: String::from_utf8(secret)
                        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
                    weight: k.weight,
                    priority: k.priority,
                })
            })
            .collect()
    }

    fn decrypt_all(&self, key: &MasterKey) -> Result<(), ConfigError> {
        for (plugin, pools) in &self.keypools {
            for (pool, spec) in pools {
                for stored in &spec.keys {
                    let context = key_context(plugin, pool, stored.id);
                    key.open(&context, &stored.secret)
                        .map_err(|source| ConfigError::Crypto { context, source })?;
                }
            }
        }
        for peer in &self.peers {
            let context = peer_key_context(&peer.id);
            key.open(&context, &peer.api_key)
                .map_err(|source| ConfigError::Crypto { context, source })?;
            if let Some(admin_key) = peer.admin_key.as_deref() {
                let context = peer_admin_key_context(&peer.id);
                key.open(&context, admin_key)
                    .map_err(|source| ConfigError::Crypto { context, source })?;
            }
        }
        Ok(())
    }

    pub fn seal_peer_api_key(
        key: &MasterKey,
        peer_id: &str,
        secret: &str,
    ) -> Result<String, ConfigError> {
        let context = peer_key_context(peer_id);
        key.seal(&context, secret.as_bytes())
            .map_err(|source| ConfigError::Crypto { context, source })
    }

    pub fn seal_peer_admin_key(
        key: &MasterKey,
        peer_id: &str,
        secret: &str,
    ) -> Result<String, ConfigError> {
        let context = peer_admin_key_context(peer_id);
        key.seal(&context, secret.as_bytes())
            .map_err(|source| ConfigError::Crypto { context, source })
    }

    pub fn peer_api_key(&self, key: &MasterKey, peer_id: &str) -> Result<String, ConfigError> {
        let Some(peer) = self.peers.iter().find(|p| p.id == peer_id) else {
            return Err(ConfigError::Parse {
                path: "peers".into(),
                reason: format!("对等节点 {peer_id} 不存在"),
            });
        };
        let context = peer_key_context(peer_id);
        let plain = key
            .open(&context, &peer.api_key)
            .map_err(|source| ConfigError::Crypto { context, source })?;
        Ok(String::from_utf8(plain)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }

    pub fn peer_admin_key(
        &self,
        key: &MasterKey,
        peer_id: &str,
    ) -> Result<Option<String>, ConfigError> {
        let Some(peer) = self.peers.iter().find(|p| p.id == peer_id) else {
            return Err(ConfigError::Parse {
                path: "peers".into(),
                reason: format!("对等节点 {peer_id} 不存在"),
            });
        };
        let Some(sealed) = peer.admin_key.as_deref() else {
            return Ok(None);
        };
        let context = peer_admin_key_context(peer_id);
        let plain = key
            .open(&context, sealed)
            .map_err(|source| ConfigError::Crypto { context, source })?;
        Ok(Some(String::from_utf8(plain).unwrap_or_else(|e| {
            String::from_utf8_lossy(e.as_bytes()).into_owned()
        })))
    }

    pub fn add_pool_key(
        &mut self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
        new: NewPoolKey<'_>,
    ) -> Result<u64, ConfigError> {
        let NewPoolKey {
            label,
            secret,
            weight,
            priority,
        } = new;
        let pool = self
            .keypools
            .entry(plugin_id.to_string())
            .or_default()
            .entry(pool_id.to_string())
            .or_default();
        let id = pool.keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
        let context = key_context(plugin_id, pool_id, id);
        let sealed = key
            .seal(&context, secret.as_bytes())
            .map_err(|source| ConfigError::Crypto { context, source })?;
        pool.keys.push(StoredKey {
            id,
            label: label.to_string(),
            secret: sealed,
            weight: weight.max(1),
            priority,
        });
        Ok(id)
    }

    pub fn update_pool_key(
        &mut self,
        key: &MasterKey,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
        update: UpdatePoolKey<'_>,
    ) -> Result<Option<bool>, ConfigError> {
        let Some(stored) = self
            .keypools
            .get_mut(plugin_id)
            .and_then(|pools| pools.get_mut(pool_id))
            .and_then(|pool| pool.keys.iter_mut().find(|k| k.id == key_id))
        else {
            return Ok(None);
        };
        let mut secret_rotated = false;
        if let Some(secret) = update.secret {
            let context = key_context(plugin_id, pool_id, key_id);
            let sealed = key
                .seal(&context, secret.as_bytes())
                .map_err(|source| ConfigError::Crypto { context, source })?;
            stored.secret = sealed;
            secret_rotated = true;
        }
        if let Some(label) = update.label {
            stored.label = label.to_string();
        }
        if let Some(weight) = update.weight {
            stored.weight = weight.max(1);
        }
        if let Some(priority) = update.priority {
            stored.priority = priority;
        }
        Ok(Some(secret_rotated))
    }

    pub fn remove_pool(&mut self, plugin_id: &str, pool_id: &str) -> bool {
        let Some(pools) = self.keypools.get_mut(plugin_id) else {
            return false;
        };
        let removed = pools.remove(pool_id).is_some();
        if pools.is_empty() {
            self.keypools.remove(plugin_id);
        }
        removed
    }

    pub fn has_pool_keys(&self, plugin_id: &str, pool_id: &str) -> bool {
        self.keypools
            .get(plugin_id)
            .and_then(|pools| pools.get(pool_id))
            .is_some_and(|spec| !spec.keys.is_empty())
    }

    pub fn settings(&self, plugin_id: &str, module_id: &str) -> Value {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(module_id))
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()))
    }

    pub fn has_model_selection(&self, plugin_id: &str, provider_id: &str) -> bool {
        if self.model_visibility.is_empty() {
            return false;
        }
        let key = model_visibility_key(plugin_id, provider_id);
        self.model_visibility.contains_key(&key)
    }

    pub fn model_selection(&self, plugin_id: &str, provider_id: &str) -> ProviderModelSelection {
        if self.model_visibility.is_empty() {
            return ProviderModelSelection::default();
        }
        let key = model_visibility_key(plugin_id, provider_id);
        self.model_visibility.get(&key).cloned().unwrap_or_default()
    }

    pub fn is_model_enabled(&self, plugin_id: &str, provider_id: &str, model_id: &str) -> bool {
        if self.model_visibility.is_empty() {
            return !model_id.trim().is_empty();
        }
        let key = model_visibility_key(plugin_id, provider_id);
        match self.model_visibility.get(&key) {
            Some(sel) => sel.is_model_enabled(model_id),
            None => !model_id.trim().is_empty(),
        }
    }

    pub fn set_model_selection(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        selection: ProviderModelSelection,
    ) {
        let key = model_visibility_key(plugin_id, provider_id);
        let norm = selection.normalized();
        if norm.is_default() {
            self.model_visibility.remove(&key);
        } else {
            self.model_visibility.insert(key, norm);
        }
    }

    pub fn effective_web_search_mode(&self, plugin_id: &str, provider_id: &str) -> WebSearchMode {
        if self.provider_web_search_modes.is_empty() {
            return self.web_search_mode;
        }
        let qualified = model_visibility_key(plugin_id, provider_id);
        if let Some(&mode) = self.provider_web_search_modes.get(&qualified) {
            return mode;
        }
        let pid = provider_id.trim();
        if !pid.is_empty()
            && let Some(&mode) = self.provider_web_search_modes.get(pid)
        {
            return mode;
        }
        self.web_search_mode
    }
}
