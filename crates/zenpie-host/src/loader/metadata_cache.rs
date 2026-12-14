//! 插件静态元数据缓存（`provider#list-providers` / `tools#discover-tools` 等）。
//!
//! 按 `(plugin_id, sha256)` 缓存元数据调用结果，并自动记录插件读取过的设置键指纹与
//! 归一化入参指纹：
//! - 未实例化（`Dormant`）的 `lazy` 插件命中缓存时零编译、零实例化；
//! - 缓存未命中时通过临时一次性 `WasmModule`/`WasmPlugin` 完成探测并立即释放，不把冷插件钉在内存中；
//! - 插件升级（`sha256` 变更）、相关 `settings` 变更或入参上下文变更时自动失效重建。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bus::PluginError;
use crate::wasm::SettingsProvider;

const METADATA_CACHE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SettingsDep {
    pub(super) module_id: String,
    #[serde(default)]
    pub(super) scope: Option<String>,
    pub(super) value_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct MetadataCacheEntry {
    pub(super) sha256: String,
    pub(super) args_hash: String,
    #[serde(default)]
    pub(super) settings_deps: Vec<SettingsDep>,
    pub(super) value: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MetadataCacheFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    entries: BTreeMap<String, MetadataCacheEntry>,
}

/// 按 `(plugin_id, interface, function)` 组织、按 `sha256` + 依赖指纹校验的元数据缓存。
pub(super) struct MetadataCache {
    path: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, MetadataCacheEntry>>,
}

impl MetadataCache {
    pub(super) fn in_memory() -> Self {
        Self {
            path: None,
            entries: Mutex::new(BTreeMap::new()),
        }
    }

    pub(super) fn open(path: PathBuf) -> Self {
        let entries = zenpie_x::load_cache_json::<MetadataCacheFile>(&path)
            .filter(|file| file.schema_version == METADATA_CACHE_SCHEMA_VERSION)
            .map(|file| file.entries)
            .unwrap_or_default();
        Self {
            path: Some(path),
            entries: Mutex::new(entries),
        }
    }

    fn key(plugin_id: &str, interface: &str, function: &str) -> String {
        format!("{plugin_id}::{interface}#{function}")
    }

    pub(super) fn get(
        &self,
        plugin_id: &str,
        sha256: &str,
        interface: &str,
        function: &str,
        args_hash: &str,
        settings: Option<&dyn SettingsProvider>,
    ) -> Option<Value> {
        let key = Self::key(plugin_id, interface, function);
        let deps = {
            let map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = map.get(&key)?;
            if entry.sha256 != sha256 || entry.args_hash != args_hash {
                return None;
            }
            if entry.settings_deps.is_empty() {
                return Some(entry.value.clone());
            }
            entry.settings_deps.clone()
        };
        if !settings_deps_match(plugin_id, &deps, settings) {
            return None;
        }
        let map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = map.get(&key)?;
        (entry.sha256 == sha256 && entry.args_hash == args_hash).then(|| entry.value.clone())
    }

    pub(super) fn put(
        &self,
        plugin_id: &str,
        interface: &str,
        function: &str,
        entry: MetadataCacheEntry,
    ) {
        let snapshot = {
            let mut map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            map.insert(Self::key(plugin_id, interface, function), entry);
            self.path.as_ref().map(|_| map.clone())
        };
        if let (Some(path), Some(entries)) = (self.path.as_deref(), snapshot) {
            persist_cache(path, entries);
        }
    }

    pub(super) fn remove_plugin(&self, plugin_id: &str) {
        let prefix = format!("{plugin_id}::");
        let snapshot = {
            let mut map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let before = map.len();
            map.retain(|k, _| !k.starts_with(&prefix));
            (map.len() != before)
                .then(|| self.path.as_ref().map(|_| map.clone()))
                .flatten()
        };
        if let (Some(path), Some(entries)) = (self.path.as_deref(), snapshot) {
            persist_cache(path, entries);
        }
    }

    pub(super) fn retain_sha(&self, plugin_id: &str, sha256: &str) {
        let prefix = format!("{plugin_id}::");
        let snapshot = {
            let mut map = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let before = map.len();
            map.retain(|k, v| !k.starts_with(&prefix) || v.sha256 == sha256);
            (map.len() != before)
                .then(|| self.path.as_ref().map(|_| map.clone()))
                .flatten()
        };
        if let (Some(path), Some(entries)) = (self.path.as_deref(), snapshot) {
            persist_cache(path, entries);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

fn persist_cache(path: &Path, entries: BTreeMap<String, MetadataCacheEntry>) {
    let payload = MetadataCacheFile {
        schema_version: METADATA_CACHE_SCHEMA_VERSION,
        entries,
    };
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = zenpie_x::atomic_write(path, &bytes);
    }
}

fn settings_deps_match(
    plugin_id: &str,
    deps: &[SettingsDep],
    settings: Option<&dyn SettingsProvider>,
) -> bool {
    if deps.is_empty() {
        return true;
    }
    let Some(provider) = settings else {
        return false;
    };
    for dep in deps {
        let Ok(current) = provider.settings(plugin_id, &dep.module_id, dep.scope.as_deref()) else {
            return false;
        };
        if hash_json(&current) != dep.value_hash {
            return false;
        }
    }
    true
}

/// 剥离入参 JSON 中的易失时间戳字段（如 `now_unix_secs`），再计算确定性 SHA-256 指纹。
pub(super) fn normalize_args_hash(args: &[u8]) -> String {
    if let Ok(mut parsed) = serde_json::from_slice::<Value>(args) {
        strip_volatile_fields(&mut parsed);
        hash_json(&parsed)
    } else {
        zenpie_x::crypto::sha256_hex(args)
    }
}

fn strip_volatile_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("now_unix_secs");
            map.remove("now_unix_ms");
            for child in map.values_mut() {
                strip_volatile_fields(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                strip_volatile_fields(child);
            }
        }
        _ => {}
    }
}

pub(super) fn hash_json(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    zenpie_x::crypto::sha256_hex(&bytes)
}

/// 包装 [`SettingsProvider`]，在元数据探测期间记录插件实际读取过的设置键及其哈希。
pub(super) struct RecordingSettings {
    inner: Arc<dyn SettingsProvider>,
    recorded: Mutex<Vec<SettingsDep>>,
}

impl RecordingSettings {
    pub(super) fn new(inner: Arc<dyn SettingsProvider>) -> Self {
        Self {
            inner,
            recorded: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn recorded_deps(&self) -> Vec<SettingsDep> {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl SettingsProvider for RecordingSettings {
    fn settings(
        &self,
        plugin_id: &str,
        module_id: &str,
        scope: Option<&str>,
    ) -> Result<Value, PluginError> {
        let value = self.inner.settings(plugin_id, module_id, scope)?;
        let dep = SettingsDep {
            module_id: module_id.to_string(),
            scope: scope.map(str::to_string),
            value_hash: hash_json(&value),
        };
        let mut recorded = self.recorded.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = recorded
            .iter_mut()
            .find(|d| d.module_id == dep.module_id && d.scope == dep.scope)
        {
            existing.value_hash = dep.value_hash;
        } else {
            recorded.push(dep);
        }
        Ok(value)
    }
}

/// 为已热加载插件构造默认的 `"default"` 模块设置依赖指纹，确保配置变更后仍能失效缓存。
pub(super) fn default_settings_deps(
    plugin_id: &str,
    settings: Option<&dyn SettingsProvider>,
) -> Vec<SettingsDep> {
    let Some(provider) = settings else {
        return Vec::new();
    };
    let Ok(val) = provider.settings(plugin_id, "default", None) else {
        return Vec::new();
    };
    vec![SettingsDep {
        module_id: "default".to_string(),
        scope: None,
        value_hash: hash_json(&val),
    }]
}
