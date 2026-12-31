use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zenpie_x::json::Value;

use crate::bus::PluginError;
use crate::wasm::SettingsProvider;

const METADATA_CACHE_SCHEMA_VERSION: u32 = 1;

fn lock_m<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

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

const MAX_ENTRIES_PER_PLUGIN: usize = 64;

pub(super) struct MetadataCache {
    path: Option<PathBuf>,
    entries: Arc<Mutex<HashMap<String, MetadataCacheEntry>>>,
    flush_scheduled: Arc<AtomicBool>,
    flush_lock: Arc<Mutex<()>>,
}

impl MetadataCache {
    fn from_parts(path: Option<PathBuf>, entries: HashMap<String, MetadataCacheEntry>) -> Self {
        Self {
            path,
            entries: Arc::new(Mutex::new(entries)),
            flush_scheduled: Arc::new(AtomicBool::new(false)),
            flush_lock: Arc::new(Mutex::new(())),
        }
    }

    pub(super) fn in_memory() -> Self {
        Self::from_parts(None, HashMap::new())
    }

    pub(super) fn open(path: PathBuf) -> Self {
        let entries = zenpie_x::load_cache_json::<MetadataCacheFile>(&path)
            .filter(|f| f.schema_version == METADATA_CACHE_SCHEMA_VERSION)
            .map(|f| f.entries.into_iter().collect())
            .unwrap_or_default();
        Self::from_parts(Some(path), entries)
    }

    fn schedule_flush(&self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self
            .flush_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let (entries, flag, flush_lock) = (
            Arc::clone(&self.entries),
            Arc::clone(&self.flush_scheduled),
            Arc::clone(&self.flush_lock),
        );
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            let _guard = lock_m(&flush_lock);
            flag.store(false, Ordering::Release);
            let payload = MetadataCacheFile {
                schema_version: METADATA_CACHE_SCHEMA_VERSION,
                entries: lock_m(&entries)
                    .iter()
                    .map(|(key, entry)| (key.clone(), entry.clone()))
                    .collect(),
            };
            if let Ok(bytes) = zenpie_x::json::to_vec(&payload) {
                let _ = zenpie_x::atomic_write(&path, &bytes);
            }
        });
    }

    fn key(plugin_id: &str, interface: &str, function: &str, args_hash: &str) -> String {
        format!("{plugin_id}::{interface}#{function}::{args_hash}")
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
        let key = Self::key(plugin_id, interface, function, args_hash);
        let deps = {
            let map = lock_m(&self.entries);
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
        let map = lock_m(&self.entries);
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
        let key = Self::key(plugin_id, interface, function, &entry.args_hash);
        let prefix = format!("{plugin_id}::");
        {
            let mut map = lock_m(&self.entries);
            if !map.contains_key(&key) {
                let count = map.keys().filter(|k| k.starts_with(&prefix)).count();
                if count >= MAX_ENTRIES_PER_PLUGIN
                    && let Some(evict) = map.keys().find(|k| k.starts_with(&prefix)).cloned()
                {
                    map.remove(&evict);
                }
            }
            map.insert(key, entry);
        }
        self.schedule_flush();
    }

    fn retain_plugin_entries(&self, plugin_id: &str, keep: impl Fn(&MetadataCacheEntry) -> bool) {
        let prefix = format!("{plugin_id}::");
        let changed = {
            let mut map = lock_m(&self.entries);
            let before = map.len();
            map.retain(|k, v| !k.starts_with(&prefix) || keep(v));
            map.len() != before
        };
        if changed {
            self.schedule_flush();
        }
    }

    pub(super) fn remove_plugin(&self, plugin_id: &str) {
        self.retain_plugin_entries(plugin_id, |_| false);
    }

    pub(super) fn retain_sha(&self, plugin_id: &str, sha256: &str) {
        self.retain_plugin_entries(plugin_id, |v| v.sha256 == sha256);
    }
}

fn settings_deps_match(
    plugin_id: &str,
    deps: &[SettingsDep],
    settings: Option<&dyn SettingsProvider>,
) -> bool {
    let Some(provider) = settings else {
        return deps.is_empty();
    };
    deps.iter().all(|dep| {
        provider
            .settings(plugin_id, &dep.module_id, dep.scope.as_deref())
            .is_ok_and(|cur| hash_json(&cur) == dep.value_hash)
    })
}

pub(super) fn normalize_args_hash(args: &[u8]) -> String {
    if let Ok(mut parsed) = zenpie_x::json::from_slice::<Value>(args) {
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
            map.values_mut().for_each(strip_volatile_fields);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_volatile_fields),
        _ => {}
    }
}

pub(super) fn hash_json(value: &Value) -> String {
    zenpie_x::crypto::sha256_hex(&zenpie_x::json::to_vec(value).unwrap_or_default())
}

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
        lock_m(&self.recorded).clone()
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
        let hash = hash_json(&value);
        let mut recorded = lock_m(&self.recorded);
        if let Some(existing) = recorded
            .iter_mut()
            .find(|d| d.module_id == module_id && d.scope.as_deref() == scope)
        {
            existing.value_hash = hash;
        } else {
            recorded.push(SettingsDep {
                module_id: module_id.to_string(),
                scope: scope.map(str::to_string),
                value_hash: hash,
            });
        }
        Ok(value)
    }
}

pub(super) fn default_settings_deps(
    plugin_id: &str,
    settings: Option<&dyn SettingsProvider>,
) -> Vec<SettingsDep> {
    let Some(val) = settings.and_then(|p| p.settings(plugin_id, "default", None).ok()) else {
        return Vec::new();
    };
    vec![SettingsDep {
        module_id: "default".into(),
        scope: None,
        value_hash: hash_json(&val),
    }]
}
