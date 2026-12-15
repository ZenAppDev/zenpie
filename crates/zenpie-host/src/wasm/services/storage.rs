use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use crate::bus::{ErrorCode, PluginError};

/// 易失内存存储键前缀：仅存于宿主进程内存，绝不落盘至 `data/`（03-plugin-abi.md 的「插件包与清单」一节）。
pub const VOLATILE_KEY_PREFIX: &str = "mem.";

/// 可选原子版本比较（CAS）帧魔数（8 字节，首字节 `0x00` 不会与合法 UTF-8 / JSON 冲突）。
pub const VOLATILE_CAS_MAGIC: &[u8; 8] = b"\x00ZPCAS01";

/// 单条易失键值大小上限（1 MiB）。
pub const MAX_VOLATILE_VALUE_BYTES: usize = 1 << 20;

/// 单插件易失键数量上限（4,096 个）。
pub const MAX_VOLATILE_KEYS_PER_PLUGIN: usize = 4_096;

/// 单插件易失存储总字节上限（16 MiB）。
pub const MAX_VOLATILE_BYTES_PER_PLUGIN: usize = 16 << 20;

/// 插件隔离 KV 存储（`capabilities.storage = true` 时开放）。
pub trait PluginStorage: Send + Sync + 'static {
    /// 读；键不存在返回 `None`。
    fn read(&self, plugin_id: &str, key: &str) -> Result<Option<Vec<u8>>, PluginError>;
    /// 写（覆盖）。
    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError>;
    /// 删除；键不存在视为成功。
    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError>;
    /// 清空指定插件的全部 `mem.*` 易失内存键；持久化键不受影响。
    fn clear_volatile(&self, _plugin_id: &str) {}
}

/// 键名约束：1–128 字节，只允许 `[A-Za-z0-9._-]`，不允许以 `.` 开头（防 `..` 与隐藏文件）。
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

/// 落在 `<plugins-dir>/<id>/data/` 下的文件存储（03-plugin-abi.md 的「插件包与清单」一节）；每个键一个文件，原子写入。
///
/// 以 `mem.` 开头的键直接读写宿主进程内的隔离内存表（跨并发实例共享，绝不落盘，支持可选 `\x00ZPCAS01` 乐观 CAS 帧）。
#[derive(Debug, Clone)]
pub struct DirStorage {
    plugins_dir: PathBuf,
    volatile: Arc<Mutex<BTreeMap<String, PluginVolatileStore>>>,
}

impl DirStorage {
    /// 以插件根目录构造。
    pub fn new(plugins_dir: impl Into<PathBuf>) -> Self {
        Self {
            plugins_dir: plugins_dir.into(),
            volatile: Arc::new(Mutex::new(BTreeMap::new())),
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
            let mut framed = Vec::with_capacity(16 + entry.payload.len());
            framed.extend_from_slice(VOLATILE_CAS_MAGIC);
            framed.extend_from_slice(&entry.version.to_le_bytes());
            framed.extend_from_slice(&entry.payload);
            Some(framed)
        } else {
            Some(entry.payload.clone())
        }
    }

    fn write_volatile(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        let (expected_ver, cas_framed, payload) =
            if data.len() >= VOLATILE_CAS_MAGIC.len() && &data[..8] == VOLATILE_CAS_MAGIC {
                if data.len() < 16 {
                    return Err(PluginError::invalid_input(
                        "易失存储 CAS 帧长度不足 16 字节",
                    ));
                }
                let mut ver_bytes = [0u8; 8];
                ver_bytes.copy_from_slice(&data[8..16]);
                (Some(u64::from_le_bytes(ver_bytes)), true, &data[16..])
            } else {
                (None, false, data)
            };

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
        match std::fs::read(self.path(plugin_id, key)) {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err(&e)),
        }
    }

    fn write(&self, plugin_id: &str, key: &str, data: &[u8]) -> Result<(), PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            return self.write_volatile(plugin_id, key, data);
        }
        zenpie_x::atomic_write(&self.path(plugin_id, key), data).map_err(|e| io_err(&e))
    }

    fn delete(&self, plugin_id: &str, key: &str) -> Result<(), PluginError> {
        validate_storage_key(key)?;
        if Self::is_volatile(key) {
            self.delete_volatile(plugin_id, key);
            return Ok(());
        }
        zenpie_x::remove_if_exists(&self.path(plugin_id, key)).map_err(|e| io_err(&e))
    }

    fn clear_volatile(&self, plugin_id: &str) {
        self.volatile
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(plugin_id);
    }
}
