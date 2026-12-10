use std::path::Path;

use serde_json::Value;

use crate::crypto::MasterKey;

use super::{
    CONFIG_SCHEMA_VERSION, ConfigError, GatewayConfig, NewPoolKey, PlainKey,
    ProviderModelSelection, StoredKey, UpdatePoolKey, WebSearchMode, key_context,
    model_visibility_key, peer_key_context,
};

impl GatewayConfig {
    /// 读取；文件不存在时返回默认配置。所有 KeyPool 凭据会被试解密一遍（fail-closed）。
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
        let cfg: Self = serde_json::from_str(&text).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        if cfg.schema_version != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::Schema(cfg.schema_version));
        }
        cfg.decrypt_all(key)?;
        Ok(cfg)
    }

    /// 原子写回（`0600`）。
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let io = |e: std::io::Error| ConfigError::Io {
            path: path.display().to_string(),
            reason: e.to_string(),
        };
        let text = serde_json::to_vec_pretty(self).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        zenpie_x::atomic_write_restricted(path, &text).map_err(io)
    }

    /// 解密某个池的全部 Key。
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
                let secret =
                    key.open(&context, &k.secret)
                        .map_err(|source| ConfigError::Crypto {
                            context: context.clone(),
                            source,
                        })?;
                Ok(PlainKey {
                    id: k.id,
                    label: k.label.clone(),
                    secret: String::from_utf8_lossy(&secret).into_owned(),
                    weight: k.weight,
                    priority: k.priority,
                })
            })
            .collect()
    }

    fn decrypt_all(&self, key: &MasterKey) -> Result<(), ConfigError> {
        for (plugin, pools) in &self.keypools {
            for pool in pools.keys() {
                self.pool_keys(key, plugin, pool)?;
            }
        }
        for peer in &self.peers {
            self.peer_api_key(key, &peer.id)?;
        }
        Ok(())
    }

    /// 加密并写入或更新一条 Peer 的推理 API Key（明文不落盘）。
    pub fn seal_peer_api_key(
        key: &MasterKey,
        peer_id: &str,
        secret: &str,
    ) -> Result<String, ConfigError> {
        let context = peer_key_context(peer_id);
        key.seal(&context, secret.as_bytes())
            .map_err(|source| ConfigError::Crypto { context, source })
    }

    /// 解密某个 Peer 的推理 API Key 明文。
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
        Ok(String::from_utf8_lossy(&plain).into_owned())
    }

    /// 往池里加一把 Key（明文在这里加密），返回分配的 id。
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

    /// 原地更新池内一把 Key（支持仅改备注/权重/优先级，或同时轮换加密明文）。
    ///
    /// 返回 `Ok(Some(true))` 表示凭据明文已轮换，`Ok(Some(false))` 表示仅更新了元数据，
    /// `Ok(None)` 表示池或 Key 不存在。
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

    /// 删除整个 KeyPool（并在该插件下无剩余池时一并清理空表），返回池是否存在。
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

    /// 判断指定插件的指定 KeyPool 是否至少配置了一把 Key。
    pub fn has_pool_keys(&self, plugin_id: &str, pool_id: &str) -> bool {
        self.keypools
            .get(plugin_id)
            .and_then(|pools| pools.get(pool_id))
            .is_some_and(|spec| !spec.keys.is_empty())
    }

    /// 某个插件某个模块的设置（没有时为空对象）。
    pub fn settings(&self, plugin_id: &str, module_id: &str) -> Value {
        self.plugin_settings
            .get(plugin_id)
            .and_then(|m| m.get(module_id))
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()))
    }

    /// Return the configured model selection for `(plugin_id, provider_id)` (defaults to `All`).
    pub fn model_selection(&self, plugin_id: &str, provider_id: &str) -> ProviderModelSelection {
        let key = model_visibility_key(plugin_id, provider_id);
        self.model_visibility.get(&key).cloned().unwrap_or_default()
    }

    /// Check whether `model_id` is enabled for `(plugin_id, provider_id)`.
    pub fn is_model_enabled(&self, plugin_id: &str, provider_id: &str, model_id: &str) -> bool {
        let key = model_visibility_key(plugin_id, provider_id);
        match self.model_visibility.get(&key) {
            Some(sel) => sel.is_model_enabled(model_id),
            None => !model_id.trim().is_empty(),
        }
    }

    /// Update per-provider model visibility selection (removes default entries to keep JSON minimal).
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

    /// Resolve effective inference [`WebSearchMode`] for `(plugin_id, provider_id)`:
    /// checks `"{plugin_id}/{provider_id}"`, then `"{provider_id}"`, then global `web_search_mode`.
    pub fn effective_web_search_mode(&self, plugin_id: &str, provider_id: &str) -> WebSearchMode {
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

    /// Set or clear a per-provider [`WebSearchMode`] override (`"{plugin_id}/{provider_id}"`).
    pub fn set_provider_web_search_mode(
        &mut self,
        plugin_id: &str,
        provider_id: &str,
        mode: Option<WebSearchMode>,
    ) {
        let key = model_visibility_key(plugin_id, provider_id);
        match mode {
            Some(m) => {
                self.provider_web_search_modes.insert(key, m);
            }
            None => {
                self.provider_web_search_modes.remove(&key);
            }
        }
    }

    /// Mirror first-class `router` config back into `plugin_settings["router-core"]["default"]`
    /// so `router-core` 1.x plugins continue reading synchronized route rules.
    pub fn sync_router_legacy_mirror(&mut self) {
        let mut base = match self.settings("router-core", "default") {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        if let Value::Object(router_obj) = self.router.to_legacy_value() {
            for (k, v) in router_obj {
                base.insert(k, v);
            }
            if self.router.default_route.is_none() {
                base.remove("default_route");
            }
        }
        self.plugin_settings
            .entry("router-core".to_string())
            .or_default()
            .insert("default".to_string(), Value::Object(base));
    }
}
