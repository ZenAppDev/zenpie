use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use crate::client::AdminClient;
use serde::{Deserialize, Serialize};
use zenpie_agent::LocalHost;
use zenpie_api::{KeySummary, NewKeyRequest};

use super::schema_v1;

pub const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";
const AGENT_KEYS_LOCK_FILE: &str = "desktop-agent-keys.lock";
const DESKTOP_SYNC_LABEL_PREFIX: &str = "Desktop Sync (";
const FILE_LOCK_STALE_SECS: u64 = 30;
const FILE_LOCK_WAIT_MS: u64 = 15;
const FILE_LOCK_MAX_WAIT_MS: u64 = 3_000;

struct FileLockGuard {
    path: PathBuf,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn acquire_key_file_lock(store_path: &Path) -> Option<FileLockGuard> {
    let lock_path = store_path.parent().map_or_else(
        || PathBuf::from(AGENT_KEYS_LOCK_FILE),
        |p| p.join(AGENT_KEYS_LOCK_FILE),
    );
    if let Some(parent) = lock_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(FILE_LOCK_MAX_WAIT_MS);
    loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(_) => return Some(FileLockGuard { path: lock_path }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Ok(meta) = std::fs::metadata(&lock_path)
                    && let Ok(modified) = meta.modified()
                    && SystemTime::now()
                        .duration_since(modified)
                        .is_ok_and(|age| age >= Duration::from_secs(FILE_LOCK_STALE_SECS))
                {
                    let _ = std::fs::remove_file(&lock_path);
                    continue;
                }
                if std::time::Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(FILE_LOCK_WAIT_MS));
            }
            Err(_) => return None,
        }
    }
}

fn key_store_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub fn desktop_sync_key_label(agent_id: &str) -> String {
    format!("{DESKTOP_SYNC_LABEL_PREFIX}{agent_id})")
}

pub fn parse_desktop_sync_key_agent(label: &str) -> Option<&str> {
    label
        .trim()
        .strip_prefix(DESKTOP_SYNC_LABEL_PREFIX)?
        .strip_suffix(')')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn is_managed_desktop_sync_key(key: &KeySummary, agent_id: &str) -> bool {
    key.agent.as_deref() == Some(agent_id)
        && key.label.trim() == desktop_sync_key_label(agent_id)
        && key.allowed_zones.is_empty()
        && key.allowed_envs.is_empty()
        && key.profile.is_none()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredAgentKey {
    #[serde(default)]
    key_id: String,
    #[serde(default)]
    secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AgentKeyStoreFile {
    #[serde(default = "schema_v1")]
    schema_version: u32,
    #[serde(default)]
    agents: BTreeMap<String, StoredAgentKey>,
}

impl Default for AgentKeyStoreFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            agents: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AgentKeyStore {
    path: PathBuf,
}

impl AgentKeyStore {
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self {
            path: data_dir.as_ref().join(AGENT_KEYS_FILE),
        }
    }

    fn read_file(&self) -> Result<AgentKeyStoreFile, String> {
        match std::fs::read(&self.path) {
            Ok(bytes) => zenpie_x::json::from_slice(&bytes)
                .map_err(|e| format!("解析 {AGENT_KEYS_FILE} 失败：{e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AgentKeyStoreFile::default()),
            Err(e) => Err(format!("读取 {AGENT_KEYS_FILE} 失败：{e}")),
        }
    }

    pub fn load_all(&self) -> Result<BTreeMap<String, (String, String)>, String> {
        let file = self.read_file()?;
        Ok(file
            .agents
            .into_iter()
            .filter(|(_, rec)| !rec.secret.is_empty())
            .map(|(id, rec)| (id, (rec.key_id, rec.secret)))
            .collect())
    }

    pub fn get(&self, agent_id: &str) -> Result<Option<(String, String)>, String> {
        let file = self.read_file()?;
        let Some(rec) = file.agents.get(agent_id) else {
            return Ok(None);
        };
        if rec.secret.is_empty() {
            return Ok(None);
        }
        Ok(Some((rec.key_id.clone(), rec.secret.clone())))
    }

    pub fn save(&self, agent_id: &str, key_id: &str, secret: &str) -> Result<(), String> {
        let _file_lock = acquire_key_file_lock(&self.path);
        self.save_unlocked(agent_id, key_id, secret)
    }

    fn save_unlocked(&self, agent_id: &str, key_id: &str, secret: &str) -> Result<(), String> {
        let mut file = self.read_file().unwrap_or_default();
        file.agents.retain(|_, rec| !rec.secret.is_empty());
        file.agents.insert(
            agent_id.to_string(),
            StoredAgentKey {
                key_id: key_id.to_string(),
                secret: secret.to_string(),
            },
        );
        let bytes = zenpie_x::json::to_vec_pretty(&file)
            .map_err(|e| format!("序列化 {AGENT_KEYS_FILE} 失败：{e}"))?;
        zenpie_x::atomic_write_restricted(&self.path, &bytes)
            .map_err(|e| format!("写入 {AGENT_KEYS_FILE} 失败：{e}"))?;
        Ok(())
    }
}

pub async fn peek_valid_agent_api_key(
    admin: &AdminClient,
    store: &AgentKeyStore,
    agent_id: &str,
) -> Result<Option<String>, String> {
    let existing = admin.api_keys().await.map_err(|e| e.to_string())?;
    let store_read = store.clone();
    let agent_read = agent_id.to_string();
    let cached = tokio::task::spawn_blocking(move || store_read.get(&agent_read))
        .await
        .map_err(|e| format!("读取本地 Agent Key 缓存任务失败：{e}"))??;

    if let Some((key_id, secret)) = cached
        && existing
            .iter()
            .any(|k| k.id == key_id && k.agent.as_deref() == Some(agent_id))
    {
        return Ok(Some(secret));
    }
    Ok(None)
}

pub fn local_key_id_for(plugin_id: &str, sync_models: bool) -> Option<String> {
    let delivery = crate::agent_labels::auth_delivery_for(plugin_id);
    let has_launch = crate::agent_labels::launch_spec_for(plugin_id).is_some();
    let needs_local_key = (has_launch && sync_models)
        || delivery.as_ref().is_some_and(|d| {
            d.kind == "desktop_key_store" || (d.kind == "env_vars" && sync_models)
        });
    if !needs_local_key {
        return None;
    }
    delivery
        .map(|d| d.agent_key_id.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| Some(crate::agent_labels::canonical_agent_key(plugin_id)))
        .filter(|s| !s.is_empty())
}

pub async fn ensure_agent_api_key(
    admin: &AdminClient,
    store: &AgentKeyStore,
    agent_id: &str,
) -> Result<String, String> {
    let _guard = key_store_lock().lock().await;
    let lock_path = store.path.clone();
    let _file_lock = tokio::task::spawn_blocking(move || acquire_key_file_lock(&lock_path))
        .await
        .ok()
        .flatten();
    if let Some(secret) = peek_valid_agent_api_key(admin, store, agent_id).await? {
        return Ok(secret);
    }

    let created = admin
        .add_api_key(&NewKeyRequest {
            label: desktop_sync_key_label(agent_id),
            agent: Some(agent_id.to_string()),
            ..NewKeyRequest::default()
        })
        .await
        .map_err(|e| e.to_string())?;

    let store_write = store.clone();
    let agent_write = agent_id.to_string();
    let key_id_write = created.id.clone();
    let secret_write = created.secret.clone();
    let save_res = tokio::task::spawn_blocking(move || {
        store_write.save_unlocked(&agent_write, &key_id_write, &secret_write)
    })
    .await
    .map_err(|e| format!("保存本地 Agent Key 缓存任务失败：{e}"))?;
    if let Err(err) = save_res {
        let _ = admin.remove_api_key(&created.id).await;
        return Err(err);
    }

    Ok(created.secret)
}

pub async fn prune_stale_agent_api_keys(
    admin: &AdminClient,
    store: &AgentKeyStore,
    agent_id: &str,
) -> Result<usize, String> {
    let _guard = key_store_lock().lock().await;
    let store_read = store.clone();
    let agent_read = agent_id.to_string();
    let Some((active_id, _)) = tokio::task::spawn_blocking(move || store_read.get(&agent_read))
        .await
        .map_err(|e| format!("读取本地 Agent Key 缓存任务失败：{e}"))??
    else {
        return Ok(0);
    };

    let existing = admin.api_keys().await.map_err(|e| e.to_string())?;
    if !existing
        .iter()
        .any(|k| k.id == active_id && k.agent.as_deref() == Some(agent_id))
    {
        return Ok(0);
    }

    let mut pruned = 0usize;
    for stale in existing
        .iter()
        .filter(|k| k.id != active_id && is_managed_desktop_sync_key(k, agent_id))
    {
        if admin.remove_api_key(&stale.id).await.is_ok() {
            pruned += 1;
        }
    }
    Ok(pruned)
}

pub async fn prune_agent_keys_for_plugin(
    admin: &AdminClient,
    host: &LocalHost,
    data_dir: &Path,
    plugin_id: &str,
) -> usize {
    let store = AgentKeyStore::in_data_dir(data_dir);
    let agent_id = super::plan::resolve_agent_identity(host, plugin_id)
        .await
        .id;
    let mut pruned = prune_stale_agent_api_keys(admin, &store, &agent_id)
        .await
        .unwrap_or(0);
    if let Some(delivery) = crate::agent_labels::auth_delivery_for(plugin_id)
        && matches!(delivery.kind.as_str(), "desktop_key_store" | "env_vars")
        && delivery.agent_key_id != agent_id
    {
        pruned += prune_stale_agent_api_keys(admin, &store, &delivery.agent_key_id)
            .await
            .unwrap_or(0);
    }
    pruned
}

pub async fn self_heal_duplicate_agent_api_keys(
    admin: &AdminClient,
    store: &AgentKeyStore,
    existing_keys: &[KeySummary],
) -> Result<usize, String> {
    if existing_keys.len() < 2 {
        return Ok(0);
    }
    let store_read = store.clone();
    let cached = tokio::task::spawn_blocking(move || store_read.load_all())
        .await
        .map_err(|e| format!("读取本地 Agent Key 缓存任务失败：{e}"))??;
    if cached.is_empty() {
        return Ok(0);
    }

    let mut to_remove: Vec<String> = Vec::new();
    for (agent_id, (active_id, _)) in &cached {
        let active_exists = existing_keys
            .iter()
            .any(|k| k.id == *active_id && k.agent.as_deref() == Some(agent_id.as_str()));
        if !active_exists {
            continue;
        }
        for stale in existing_keys
            .iter()
            .filter(|k| k.id != *active_id && is_managed_desktop_sync_key(k, agent_id))
        {
            to_remove.push(stale.id.clone());
        }
    }
    if to_remove.is_empty() {
        return Ok(0);
    }

    let _guard = key_store_lock().lock().await;
    let mut pruned = 0usize;
    for key_id in to_remove {
        if admin.remove_api_key(&key_id).await.is_ok() {
            pruned += 1;
        }
    }
    Ok(pruned)
}
