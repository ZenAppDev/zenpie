use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use crate::bus::{ErrorCode, PluginError};

pub const VOLATILE_KEY_PREFIX: &str = "mem.";

pub const VOLATILE_CAS_MAGIC: &[u8; 8] = b"\x00ZPCAS01";

pub const MAX_VOLATILE_VALUE_BYTES: usize = 1 << 20;

pub const MAX_VOLATILE_KEYS_PER_PLUGIN: usize = 4_096;

pub const MAX_VOLATILE_BYTES_PER_PLUGIN: usize = 16 << 20;

pub const MAX_PERSISTENT_VALUE_BYTES: usize = 2 << 20;

pub const MAX_PERSISTENT_KEYS_PER_PLUGIN: usize = 1_024;

pub const MAX_PERSISTENT_BYTES_PER_PLUGIN: usize = 32 << 20;

const MAX_PERSISTENT_CACHE_ENTRIES: usize = 512;

pub trait PluginStorage: Send + Sync + 'static {
    fn read(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError>;
    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError>;
    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError>;
    fn clear_volatile(&self, _plugin_id: &str) {}
}

pub fn validate_storage_key(key: &str) -> Result<(), PluginError> {
    let ok = !key.is_empty()
        && key.len() <= 128
        && !key.starts_with('.')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(PluginError::invalid_input(format!(
            "存储键 `{key}` 不合法：1–128 字节，只允许字母、数字与 . _ -，且不能以 . 开头"
        )))
    }
}

fn parse_cas_input(data: &[u8]) -> Result<(Option<u64>, bool, &[u8]), PluginError> {
    if data.len() >= VOLATILE_CAS_MAGIC.len() && &data[..8] == VOLATILE_CAS_MAGIC {
        if data.len() < 16 {
            return Err(PluginError::invalid_input("存储 CAS 帧长度不足 16 字节"));
        }
        let mut ver_bytes = [0u8; 8];
        ver_bytes.copy_from_slice(&data[8..16]);
        Ok((Some(u64::from_le_bytes(ver_bytes)), true, &data[16..]))
    } else {
        Ok((None, false, data))
    }
}

fn frame_cas(version: u64, payload: &[u8]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(16 + payload.len());
    framed.extend_from_slice(VOLATILE_CAS_MAGIC);
    framed.extend_from_slice(&version.to_le_bytes());
    framed.extend_from_slice(payload);
    framed
}

#[derive(Debug, Default)]
struct VolatileEntry {
    version: u64,
    cas_framed: bool,
    payload: Vec<u8>,
}

#[derive(Debug, Default)]
struct PluginVolatileStore {
    entries: BTreeMap<String, VolatileEntry>,
    total_bytes: usize,
}

#[derive(Debug, Default)]
struct PersistentEntry {
    version: u64,
    cas_framed: bool,
    cached: Option<Option<Vec<u8>>>,
}

type PersistentSlot = Arc<Mutex<PersistentEntry>>;
type PersistentMap = BTreeMap<(String, String), PersistentSlot>;

#[derive(Debug, Clone)]
pub struct DirStorage {
    plugins_dir: PathBuf,
    volatile: Arc<Mutex<BTreeMap<String, PluginVolatileStore>>>,
    persistent: Arc<Mutex<PersistentMap>>,
}

const MAX_PERSISTENT_CACHE_PAYLOAD: usize = 64 * 1024;

impl DirStorage {
    pub fn new(plugins_dir: impl Into<PathBuf>) -> Self {
        Self {
            plugins_dir: plugins_dir.into(),
            volatile: Arc::new(Mutex::new(BTreeMap::new())),
            persistent: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn path(&self, plugin_id: &str, key: &str) -> PathBuf {
        self.plugins_dir.join(plugin_id).join("data").join(key)
    }

    fn is_volatile(key: &str) -> bool {
        key.starts_with(VOLATILE_KEY_PREFIX)
    }

    fn read_volatile(&self, plugin_id: &str, key: &str) -> Option<Vec<u8>> {
        let map = self.volatile.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = map.get(plugin_id)?.entries.get(key)?;
        if entry.cas_framed {
            Some(frame_cas(entry.version, &entry.payload))
        } else {
            Some(entry.payload.clone())
        }
    }

    fn write_volatile(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        let (expected_ver, cas_framed, payload) = parse_cas_input(data)?;

        if payload.len() > MAX_VOLATILE_VALUE_BYTES {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单个 mem.* 值超过 {MAX_VOLATILE_VALUE_BYTES} 字节上限"),
            ));
        }

        let mut map = self.volatile.lock().unwrap_or_else(PoisonError::into_inner);
        let (actual_ver, old_len, existed, current_keys, current_total) = match map.get(plugin_id) {
            Some(store) => match store.entries.get(key) {
                Some(e) => (
                    e.version,
                    e.payload.len(),
                    true,
                    store.entries.len(),
                    store.total_bytes,
                ),
                None => (0, 0, false, store.entries.len(), store.total_bytes),
            },
            None => (0, 0, false, 0, 0),
        };
        if let Some(expected) = expected_ver
            && actual_ver != expected
        {
            return Err(PluginError::new(
                ErrorCode::StateMismatch,
                "易失存储键并发版本冲突",
            ));
        }
        if !existed && current_keys >= MAX_VOLATILE_KEYS_PER_PLUGIN {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单插件 mem.* 键数超过 {MAX_VOLATILE_KEYS_PER_PLUGIN} 上限"),
            ));
        }
        let new_total = current_total
            .saturating_sub(old_len)
            .saturating_add(payload.len());
        if new_total > MAX_VOLATILE_BYTES_PER_PLUGIN {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单插件 mem.* 总字节超过 {MAX_VOLATILE_BYTES_PER_PLUGIN} 上限"),
            ));
        }
        let next_version = actual_ver.wrapping_add(1).max(1);
        let store = if let Some(existing) = map.get_mut(plugin_id) {
            existing
        } else {
            map.entry(plugin_id.to_string()).or_default()
        };
        if let Some(entry) = store.entries.get_mut(key) {
            entry.version = next_version;
            entry.cas_framed = cas_framed;
            entry.payload.clear();
            entry.payload.extend_from_slice(payload);
            if entry.payload.capacity() > entry.payload.len().saturating_mul(4)
                && entry.payload.capacity() > 4096
            {
                entry.payload.shrink_to(entry.payload.len().max(4096));
            }
        } else {
            store.entries.insert(
                key.to_string(),
                VolatileEntry {
                    version: next_version,
                    cas_framed,
                    payload: payload.to_vec(),
                },
            );
        }
        store.total_bytes = new_total;
        Ok(())
    }

    fn delete_volatile(&self, plugin_id: &str, key: &str) {
        let mut map = self.volatile.lock().unwrap_or_else(PoisonError::into_inner);
        let remove_plugin = if let Some(store) = map.get_mut(plugin_id) {
            if let Some(old) = store.entries.remove(key) {
                store.total_bytes = store.total_bytes.saturating_sub(old.payload.len());
            }
            store.entries.is_empty()
        } else {
            false
        };
        if remove_plugin {
            map.remove(plugin_id);
        }
    }

    fn persistent_entry(&self, plugin_id: &str, key: &str) -> PersistentSlot {
        let mut map = self
            .persistent
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let map_key = (plugin_id.to_string(), key.to_string());
        if let Some(slot) = map.get(&map_key) {
            return Arc::clone(slot);
        }
        if map.len() >= MAX_PERSISTENT_CACHE_ENTRIES {
            let evict = map
                .iter()
                .find(|(_, slot)| {
                    Arc::strong_count(slot) == 1
                        && slot
                            .try_lock()
                            .is_ok_and(|e| !e.cas_framed && e.version == 0)
                })
                .map(|(k, _)| k.clone());
            if let Some(old_key) = evict {
                map.remove(&old_key);
            } else {
                for slot in map.values() {
                    if Arc::strong_count(slot) == 1
                        && let Ok(mut e) = slot.try_lock()
                        && e.cached.is_some()
                    {
                        e.cached = None;
                        break;
                    }
                }
            }
        }
        Arc::clone(
            map.entry(map_key)
                .or_insert_with(|| Arc::new(Mutex::new(PersistentEntry::default()))),
        )
    }

    fn cleanup_idle_persistent_slot(&self, plugin_id: &str, key: &str, slot: &PersistentSlot) {
        let mut map = self
            .persistent
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let map_key = (plugin_id.to_string(), key.to_string());
        let removable = map.get(&map_key).is_some_and(|cur| {
            Arc::ptr_eq(cur, slot)
                && Arc::strong_count(cur) == 2
                && cur
                    .try_lock()
                    .is_ok_and(|e| e.cached.is_none() && e.version == 0)
        });
        if removable {
            map.remove(&map_key);
        }
    }

    fn plugin_persistent_usage(
        &self,
        plugin_id: &str,
        target_key: &str,
    ) -> (usize, u64, bool, u64) {
        let dir = self.plugins_dir.join(plugin_id).join("data");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return (0, 0, false, 0);
        };
        let mut count = 0usize;
        let mut total_bytes = 0u64;
        let mut existed = false;
        let mut old_len = 0u64;
        for item in entries.flatten() {
            let Ok(meta) = item.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let len = meta.len();
            count += 1;
            total_bytes = total_bytes.saturating_add(len);
            if item.file_name().to_str() == Some(target_key) {
                existed = true;
                old_len = len;
            }
        }
        (count, total_bytes, existed, old_len)
    }

    fn read_persistent(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        let slot = self.persistent_entry(plugin_id, key);
        let not_found = {
            let mut entry = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(cached) = &entry.cached {
                return Ok(cached.as_ref().map(|payload| {
                    if entry.cas_framed {
                        frame_cas(entry.version, payload)
                    } else {
                        payload.clone()
                    }
                }));
            }
            match std::fs::read(self.path(plugin_id, key)) {
                Ok(raw) => {
                    if raw.len() <= MAX_PERSISTENT_CACHE_PAYLOAD {
                        let out = if entry.cas_framed {
                            frame_cas(entry.version, &raw)
                        } else {
                            raw.clone()
                        };
                        entry.cached = Some(Some(raw));
                        return Ok(Some(out));
                    }
                    entry.cached = None;
                    let out = if entry.cas_framed {
                        frame_cas(entry.version, &raw)
                    } else {
                        raw
                    };
                    return Ok(Some(out));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) => return Err(io_err(&e)),
            }
        };
        if not_found {
            self.cleanup_idle_persistent_slot(plugin_id, key, &slot);
        }
        Ok(None)
    }

    fn write_persistent(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        let (expected_ver, cas_framed, payload) = parse_cas_input(data)?;
        if payload.len() > MAX_PERSISTENT_VALUE_BYTES {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单个持久化值超过 {MAX_PERSISTENT_VALUE_BYTES} 字节上限"),
            ));
        }
        let slot = self.persistent_entry(plugin_id, key);
        let mut entry = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(expected) = expected_ver
            && entry.version != expected
        {
            return Err(PluginError::new(
                ErrorCode::StateMismatch,
                "持久化存储键并发版本冲突",
            ));
        }
        let (count, total_bytes, existed, old_len) = self.plugin_persistent_usage(plugin_id, key);
        if !existed && count >= MAX_PERSISTENT_KEYS_PER_PLUGIN {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单插件持久化键数超过 {MAX_PERSISTENT_KEYS_PER_PLUGIN} 上限"),
            ));
        }
        let next_total = total_bytes
            .saturating_sub(old_len)
            .saturating_add(payload.len() as u64);
        if next_total > MAX_PERSISTENT_BYTES_PER_PLUGIN as u64 {
            return Err(PluginError::new(
                ErrorCode::QuotaExhausted,
                format!("单插件持久化总字节超过 {MAX_PERSISTENT_BYTES_PER_PLUGIN} 上限"),
            ));
        }
        zenpie_x::atomic_write(&self.path(plugin_id, key), payload).map_err(|e| io_err(&e))?;
        entry.version = entry.version.wrapping_add(1).max(1);
        entry.cas_framed = cas_framed;
        entry.cached =
            (payload.len() <= MAX_PERSISTENT_CACHE_PAYLOAD).then(|| Some(payload.to_vec()));
        Ok(())
    }

    fn delete_persistent(&self, plugin_id: &str, key: &str) -> Result<(), PluginError> {
        let slot = self.persistent_entry(plugin_id, key);
        {
            let mut entry = slot.lock().unwrap_or_else(PoisonError::into_inner);
            zenpie_x::remove_if_exists(&self.path(plugin_id, key)).map_err(|e| io_err(&e))?;
            entry.version = 0;
            entry.cas_framed = false;
            entry.cached = None;
        }
        self.cleanup_idle_persistent_slot(plugin_id, key, &slot);
        Ok(())
    }
}

pub(super) fn io_err(e: &std::io::Error) -> PluginError {
    PluginError::internal(format!("存储 IO 失败：{e}"))
}

impl PluginStorage for DirStorage {
    fn read(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            return Ok(self.read_volatile(plugin_id, key));
        }
        self.read_persistent(plugin_id, key)
    }

    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            return self.write_volatile(plugin_id, key, data);
        }
        self.write_persistent(plugin_id, key, data)
    }

    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            self.delete_volatile(plugin_id, key);
            return Ok(());
        }
        self.delete_persistent(plugin_id, key)
    }

    fn clear_volatile(&self, plugin_id: &str) {
        self.volatile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(plugin_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_storage_enforces_quotas_and_avoids_miss_tombstone_growth() {
        let tmp = zenpie_x::tmp::TempDir::create_in(&std::env::temp_dir(), "zenpie-stor-quota-")
            .expect("temp dir");
        let storage = DirStorage::new(tmp.path());
        let plugin = "p-quota";

        let oversized = vec![b'x'; MAX_PERSISTENT_VALUE_BYTES + 1];
        let err = storage
            .write(plugin, "too-big", &oversized)
            .expect_err("oversized persistent value must fail");
        assert_eq!(err.code, ErrorCode::QuotaExhausted);
        assert!(
            !tmp.path()
                .join(plugin)
                .join("data")
                .join("too-big")
                .exists()
        );

        let chunk = vec![b'a'; MAX_PERSISTENT_VALUE_BYTES];
        let max_chunks = MAX_PERSISTENT_BYTES_PER_PLUGIN / MAX_PERSISTENT_VALUE_BYTES;
        for i in 0..max_chunks {
            storage
                .write(plugin, &format!("chunk-{i}"), &chunk)
                .expect("within total byte quota");
        }
        let err = storage
            .write(plugin, "chunk-overflow", b"z")
            .expect_err("exceeding total persistent bytes must fail");
        assert_eq!(err.code, ErrorCode::QuotaExhausted);

        storage
            .write(plugin, "chunk-0", b"small")
            .expect("shrinking existing key frees quota");
        storage
            .write(plugin, "chunk-overflow", b"now-fits")
            .expect("new key fits after shrinking");

        for i in 0..300 {
            assert_eq!(
                storage
                    .read("p-miss", &format!("missing-{i}"))
                    .expect("miss read"),
                None
            );
        }
        let miss_entries = storage
            .persistent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .filter(|(p, _)| p == "p-miss")
            .count();
        assert_eq!(
            miss_entries, 0,
            "miss reads must not retain cache tombstones"
        );

        storage.write("p-del", "k1", b"v1").expect("write");
        storage.delete("p-del", "k1").expect("delete");
        let del_entries = storage
            .persistent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .filter(|(p, _)| p == "p-del")
            .count();
        assert_eq!(del_entries, 0, "deleted keys must not linger in cache map");
    }
}
