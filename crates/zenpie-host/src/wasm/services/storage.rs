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

fn strip_legacy_cas_prefix(raw: &[u8]) -> &[u8] {
    if raw.len() >= 16 && &raw[..8] == VOLATILE_CAS_MAGIC {
        &raw[16..]
    } else {
        raw
    }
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
        if let Some(existing) = map.get(&map_key) {
            return Arc::clone(existing);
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
                        && let Ok(mut entry) = slot.try_lock()
                        && entry.cached.is_some()
                    {
                        entry.cached = None;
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
                    let payload = strip_legacy_cas_prefix(&raw);
                    let payload_vec = if payload.len() == raw.len() {
                        raw
                    } else {
                        payload.to_vec()
                    };
                    let out = if entry.cas_framed {
                        frame_cas(entry.version, &payload_vec)
                    } else {
                        payload_vec.clone()
                    };
                    entry.cached = Some(Some(payload_vec));
                    return Ok(Some(out));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(e) => return Err(io_err(&e)),
            }
        };
        if not_found {
            // Do not retain unbounded miss tombstones in the in-memory cache map.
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
        entry.cached = Some(Some(payload.to_vec()));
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
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "zenpie-host-storage-test-{tag}-{}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn seed_disk_key(root: &std::path::Path, plugin_id: &str, key: &str, value: &[u8]) {
        let path = root.join(plugin_id).join("data").join(key);
        let parent = path.parent().expect("key path has parent");
        std::fs::create_dir_all(parent).expect("create plugin data dir");
        std::fs::write(&path, value).expect("seed disk key");
    }

    #[test]
    fn read_vs_cas_write_never_poisons_cache_or_corrupts_version() {
        let tmp = TempDir::new("read-vs-cas-write");
        let storage = DirStorage::new(&tmp.0);
        let plugin = "p1";
        let old_val = b"old-payload";
        let new_val = b"new-payload";

        for i in 0..64 {
            let key = format!("cas-race-{i}");
            seed_disk_key(&tmp.0, plugin, &key, old_val);

            let barrier = Arc::new(Barrier::new(2));
            let s_reader = storage.clone();
            let s_writer = storage.clone();
            let b_reader = Arc::clone(&barrier);
            let b_writer = Arc::clone(&barrier);
            let k_reader = key.clone();
            let k_writer = key.clone();

            let reader = thread::spawn(move || {
                b_reader.wait();
                s_reader.read(plugin, &k_reader).expect("read succeeds")
            });
            let writer = thread::spawn(move || {
                b_writer.wait();
                let framed = frame_cas(0, new_val);
                s_writer
                    .write(plugin, &k_writer, &framed)
                    .expect("cas write succeeds");
            });

            let observed = reader.join().expect("reader thread");
            writer.join().expect("writer thread");

            let expected_after = frame_cas(1, new_val);
            assert!(
                observed.as_deref() == Some(old_val.as_slice())
                    || observed.as_deref() == Some(expected_after.as_slice()),
                "racing reader observed corrupted state for {key}: {observed:?}"
            );

            let cached_after = storage.read(plugin, &key).expect("post-race read");
            assert_eq!(cached_after.as_deref(), Some(expected_after.as_slice()));

            let disk_after =
                std::fs::read(tmp.0.join(plugin).join("data").join(&key)).expect("read disk");
            assert_eq!(disk_after.as_slice(), new_val);

            let v2_val = b"v2-payload";
            storage
                .write(plugin, &key, &frame_cas(1, v2_val))
                .expect("follow-up CAS write v1 -> v2");
            assert_eq!(
                storage.read(plugin, &key).expect("read v2").as_deref(),
                Some(frame_cas(2, v2_val).as_slice())
            );
        }
    }

    #[test]
    fn read_vs_non_cas_write_and_concurrent_writes_stay_consistent_with_disk() {
        let tmp = TempDir::new("read-vs-write");
        let storage = DirStorage::new(&tmp.0);
        let plugin = "p1";

        for i in 0..64 {
            let key = format!("plain-race-{i}");
            seed_disk_key(&tmp.0, plugin, &key, b"stale");

            let barrier = Arc::new(Barrier::new(2));
            let s_reader = storage.clone();
            let s_writer = storage.clone();
            let b_reader = Arc::clone(&barrier);
            let b_writer = Arc::clone(&barrier);
            let k_reader = key.clone();
            let k_writer = key.clone();

            let reader = thread::spawn(move || {
                b_reader.wait();
                s_reader.read(plugin, &k_reader).expect("read succeeds")
            });
            let writer = thread::spawn(move || {
                b_writer.wait();
                s_writer
                    .write(plugin, &k_writer, b"fresh")
                    .expect("write succeeds");
            });

            let observed = reader.join().expect("reader thread");
            writer.join().expect("writer thread");

            assert!(
                observed.as_deref() == Some(b"stale".as_slice())
                    || observed.as_deref() == Some(b"fresh".as_slice()),
                "unexpected observed value: {observed:?}"
            );
            assert_eq!(
                storage
                    .read(plugin, &key)
                    .expect("post-race read")
                    .as_deref(),
                Some(b"fresh".as_slice())
            );
            assert_eq!(
                std::fs::read(tmp.0.join(plugin).join("data").join(&key)).expect("disk"),
                b"fresh"
            );
        }

        // Concurrent non-CAS writers must never leave cache and disk diverged.
        for i in 0..32 {
            let key = format!("multi-write-{i}");
            let barrier = Arc::new(Barrier::new(4));
            let mut handles = Vec::with_capacity(4);
            for t in 0..4usize {
                let s = storage.clone();
                let b = Arc::clone(&barrier);
                let k = key.clone();
                handles.push(thread::spawn(move || {
                    b.wait();
                    let payload = format!("writer-{t}-iter-{i}");
                    s.write(plugin, &k, payload.as_bytes())
                        .expect("concurrent write");
                }));
            }
            for h in handles {
                h.join().expect("writer join");
            }
            let cached = storage
                .read(plugin, &key)
                .expect("read after concurrent writes")
                .expect("key exists");
            let disk = std::fs::read(tmp.0.join(plugin).join("data").join(&key)).expect("disk");
            assert_eq!(cached, disk, "cache and disk diverged for {key}");
        }
    }

    #[test]
    fn read_vs_delete_never_resurrects_deleted_data() {
        let tmp = TempDir::new("read-vs-delete");
        let storage = DirStorage::new(&tmp.0);
        let plugin = "p1";

        for i in 0..64 {
            let key = format!("del-race-{i}");
            seed_disk_key(&tmp.0, plugin, &key, b"do-not-resurrect");

            let barrier = Arc::new(Barrier::new(2));
            let s_reader = storage.clone();
            let s_deleter = storage.clone();
            let b_reader = Arc::clone(&barrier);
            let b_deleter = Arc::clone(&barrier);
            let k_reader = key.clone();
            let k_deleter = key.clone();

            let reader = thread::spawn(move || {
                b_reader.wait();
                s_reader.read(plugin, &k_reader).expect("read succeeds")
            });
            let deleter = thread::spawn(move || {
                b_deleter.wait();
                s_deleter
                    .delete(plugin, &k_deleter)
                    .expect("delete succeeds");
            });

            let observed = reader.join().expect("reader thread");
            deleter.join().expect("deleter thread");

            assert!(
                observed.is_none() || observed.as_deref() == Some(b"do-not-resurrect".as_slice()),
                "unexpected read-vs-delete value: {observed:?}"
            );
            assert_eq!(storage.read(plugin, &key).expect("post-delete read"), None);
            assert!(!tmp.0.join(plugin).join("data").join(&key).exists());
        }

        // Write vs delete must also leave cache and disk agreeing.
        for i in 0..32 {
            let key = format!("write-del-{i}");
            let barrier = Arc::new(Barrier::new(2));
            let s_writer = storage.clone();
            let s_deleter = storage.clone();
            let b_writer = Arc::clone(&barrier);
            let b_deleter = Arc::clone(&barrier);
            let k_writer = key.clone();
            let k_deleter = key.clone();

            let writer = thread::spawn(move || {
                b_writer.wait();
                s_writer.write(plugin, &k_writer, b"alive").expect("write");
            });
            let deleter = thread::spawn(move || {
                b_deleter.wait();
                s_deleter.delete(plugin, &k_deleter).expect("delete");
            });
            writer.join().expect("writer");
            deleter.join().expect("deleter");

            let cached = storage.read(plugin, &key).expect("post write-del read");
            let path = tmp.0.join(plugin).join("data").join(&key);
            match cached {
                Some(bytes) => {
                    assert_eq!(bytes, b"alive");
                    assert_eq!(std::fs::read(&path).expect("disk exists"), b"alive");
                }
                None => {
                    assert!(!path.exists(), "cache says deleted but disk file exists");
                }
            }
        }
    }

    #[test]
    fn concurrent_cas_writers_are_strictly_linearizable() {
        let tmp = TempDir::new("cas-linearizable");
        let storage = DirStorage::new(&tmp.0);
        let plugin = "p1";

        // 1. Single-version contention: exactly one of 8 racers wins v0 -> v1.
        let race_key = "single-winner";
        let barrier = Arc::new(Barrier::new(8));
        let wins = Arc::new(AtomicUsize::new(0));
        let mismatches = Arc::new(AtomicUsize::new(0));
        let mut racers = Vec::with_capacity(8);
        for t in 0..8usize {
            let s = storage.clone();
            let b = Arc::clone(&barrier);
            let w = Arc::clone(&wins);
            let m = Arc::clone(&mismatches);
            racers.push(thread::spawn(move || {
                b.wait();
                let payload = format!("winner-{t}");
                match s.write(plugin, race_key, &frame_cas(0, payload.as_bytes())) {
                    Ok(()) => {
                        w.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) if e.code == ErrorCode::StateMismatch => {
                        m.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => panic!("unexpected CAS error: {e:?}"),
                }
            }));
        }
        for r in racers {
            r.join().expect("racer join");
        }
        assert_eq!(wins.load(Ordering::Relaxed), 1);
        assert_eq!(mismatches.load(Ordering::Relaxed), 7);

        let disk_winner =
            std::fs::read(tmp.0.join(plugin).join("data").join(race_key)).expect("winner disk");
        let cached_winner = storage
            .read(plugin, race_key)
            .expect("winner read")
            .expect("winner cached");
        assert_eq!(cached_winner, frame_cas(1, &disk_winner));

        // 2. Multi-threaded CAS increment counter with concurrent observer.
        let counter_key = "cas-counter";
        let threads = 8usize;
        let increments_per_thread = 20usize;
        let done = Arc::new(AtomicBool::new(false));
        let observer_storage = storage.clone();
        let observer_done = Arc::clone(&done);
        let observer = thread::spawn(move || {
            let mut last_ver = 0u64;
            while !observer_done.load(Ordering::Acquire) {
                if let Some(raw) = observer_storage
                    .read(plugin, counter_key)
                    .expect("observer read")
                {
                    let (ver, framed, payload) = parse_cas_input(&raw).expect("valid cas frame");
                    assert!(framed, "counter must always be CAS framed once created");
                    let ver = ver.expect("version present");
                    assert_eq!(payload.len(), 8);
                    let mut bytes = [0u8; 8];
                    bytes.copy_from_slice(payload);
                    let count = u64::from_le_bytes(bytes);
                    assert_eq!(ver, count, "CAS version and counter payload diverged");
                    assert!(ver >= last_ver, "CAS version moved backwards");
                    last_ver = ver;
                }
            }
        });

        let start = Arc::new(Barrier::new(threads));
        let mut workers = Vec::with_capacity(threads);
        for _ in 0..threads {
            let s = storage.clone();
            let b = Arc::clone(&start);
            workers.push(thread::spawn(move || {
                b.wait();
                for _ in 0..increments_per_thread {
                    loop {
                        let (ver, count) = match s.read(plugin, counter_key).expect("cas read") {
                            None => (0u64, 0u64),
                            Some(raw) => {
                                let (v, framed, payload) =
                                    parse_cas_input(&raw).expect("parse cas");
                                assert!(framed);
                                let mut bytes = [0u8; 8];
                                bytes.copy_from_slice(payload);
                                (v.expect("ver"), u64::from_le_bytes(bytes))
                            }
                        };
                        assert_eq!(ver, count);
                        let next = count + 1;
                        match s.write(plugin, counter_key, &frame_cas(ver, &next.to_le_bytes())) {
                            Ok(()) => break,
                            Err(e) if e.code == ErrorCode::StateMismatch => continue,
                            Err(e) => panic!("unexpected CAS write error: {e:?}"),
                        }
                    }
                }
            }));
        }
        for w in workers {
            w.join().expect("worker join");
        }
        done.store(true, Ordering::Release);
        observer.join().expect("observer join");

        let expected = (threads * increments_per_thread) as u64;
        let final_cached = storage
            .read(plugin, counter_key)
            .expect("final read")
            .expect("counter exists");
        assert_eq!(final_cached, frame_cas(expected, &expected.to_le_bytes()));
        let final_disk =
            std::fs::read(tmp.0.join(plugin).join("data").join(counter_key)).expect("final disk");
        assert_eq!(final_disk, expected.to_le_bytes());
    }

    #[test]
    fn persistent_storage_enforces_quotas_and_avoids_miss_tombstone_growth() {
        let tmp = TempDir::new("persistent-quotas");
        let storage = DirStorage::new(&tmp.0);
        let plugin = "p-quota";

        // Oversized single value is rejected before touching disk.
        let oversized = vec![b'x'; MAX_PERSISTENT_VALUE_BYTES + 1];
        let err = storage
            .write(plugin, "too-big", &oversized)
            .expect_err("oversized persistent value must fail");
        assert_eq!(err.code, ErrorCode::QuotaExhausted);
        assert!(!tmp.0.join(plugin).join("data").join("too-big").exists());

        // Total per-plugin persistent byte ceiling is enforced across keys.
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

        // Overwriting an existing key within total bytes succeeds.
        storage
            .write(plugin, "chunk-0", b"small")
            .expect("shrinking existing key frees quota");
        storage
            .write(plugin, "chunk-overflow", b"now-fits")
            .expect("new key fits after shrinking");

        // Repeated NotFound reads must not grow the in-memory persistent map.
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

        // Deleting a key removes its slot from the in-memory map.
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
