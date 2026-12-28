use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use deser::{Deserialize, Serialize};
use zenpie_agent::LocalHost;
use zenpie_api::{KeySummary, NetworkZone};
use zenpie_core::config::GatewayConfig;

use super::super::labels;
use crate::gateway::Shared;
use crate::gateway::admin::{ApiKeySpec, create_api_key, delete_api_key};

use super::schema_v1;

pub(crate) const AGENT_KEYS_FILE: &str = "agent-keys.json";
const AGENT_KEYS_LOCK_FILE: &str = "agent-keys.lock";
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

pub fn is_managed_desktop_sync_key(key: &KeySummary, agent_id: &str) -> bool {
    key.agent.as_deref() == Some(agent_id)
        && key.label.trim() == desktop_sync_key_label(agent_id)
        && key.allowed_zones.is_empty()
        && key.allowed_envs.is_empty()
        && key.profile.is_none()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredAgentKey {
    #[deser(default)]
    pub(crate) key_id: String,
    #[deser(default)]
    pub(crate) secret: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AgentKeyStoreFile {
    #[deser(default = schema_v1())]
    schema_version: u32,
    #[deser(default)]
    pub(crate) agents: BTreeMap<String, StoredAgentKey>,
}

impl Default for AgentKeyStoreFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            agents: BTreeMap::new(),
        }
    }
}

pub fn read_agent_key_secret(data_dir: &Path, agent_key_id: &str) -> Option<String> {
    AgentKeyStore::in_data_dir(data_dir).get_secret_case_insensitive(agent_key_id)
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

    pub fn get_secret_case_insensitive(&self, agent_id: &str) -> Option<String> {
        if agent_id.is_empty() {
            return None;
        }
        let file = self.read_file().ok()?;
        let rec = file.agents.get(agent_id).or_else(|| {
            file.agents
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(agent_id))
                .map(|(_, v)| v)
        })?;
        let trimmed = rec.secret.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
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

fn list_api_keys_from_cfg(cfg: &GatewayConfig) -> Vec<KeySummary> {
    cfg.api_keys
        .iter()
        .map(|k| KeySummary {
            id: k.id.clone(),
            label: k.label.clone(),
            agent: k.agent.clone(),
            allowed_zones: k
                .allowed_zones
                .iter()
                .map(|z| NetworkZone::parse_lossy(z))
                .collect(),
            allowed_envs: k.allowed_envs.clone(),
            profile: k.profile.clone(),
            created_at: k.created_at,
        })
        .collect()
}

pub async fn peek_valid_agent_api_key(
    shared: &Shared,
    store: &AgentKeyStore,
    agent_id: &str,
) -> Result<Option<String>, String> {
    let existing = list_api_keys_from_cfg(&shared.config());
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

pub async fn ensure_agent_api_key(
    shared: &Shared,
    store: &AgentKeyStore,
    agent_id: &str,
) -> Result<String, String> {
    let _guard = key_store_lock().lock().await;
    let lock_path = store.path.clone();
    let _file_lock = tokio::task::spawn_blocking(move || acquire_key_file_lock(&lock_path))
        .await
        .ok()
        .flatten();
    if let Some(secret) = peek_valid_agent_api_key(shared, store, agent_id).await? {
        return Ok(secret);
    }

    let created = create_api_key(
        shared,
        ApiKeySpec {
            label: desktop_sync_key_label(agent_id),
            agent: Some(agent_id.to_string()),
            ..ApiKeySpec::default()
        },
    )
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
        let _ = delete_api_key(shared, &created.id);
        return Err(err);
    }

    Ok(created.secret)
}

pub async fn prune_stale_agent_api_keys(
    shared: &Shared,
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

    let existing = list_api_keys_from_cfg(&shared.config());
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
        if delete_api_key(shared, &stale.id).is_ok() {
            pruned += 1;
        }
    }
    Ok(pruned)
}

pub async fn prune_agent_keys_for_plugin(
    shared: &Shared,
    host: &LocalHost,
    data_dir: &Path,
    plugin_id: &str,
) -> usize {
    let store = AgentKeyStore::in_data_dir(data_dir);
    let agent_id = super::plan::resolve_agent_identity(host, plugin_id)
        .await
        .id;
    let mut pruned = prune_stale_agent_api_keys(shared, &store, &agent_id)
        .await
        .unwrap_or(0);
    if let Some(delivery) = labels::auth_delivery_for(plugin_id)
        && matches!(delivery.kind.as_str(), "desktop_key_store" | "env_vars")
        && delivery.agent_key_id != agent_id
    {
        pruned += prune_stale_agent_api_keys(shared, &store, &delivery.agent_key_id)
            .await
            .unwrap_or(0);
    }
    pruned
}
