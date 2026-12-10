//! Per-agent inference API key storage (OS keyring with `0600` file fallback per ADR-0005)
//! and idempotent key issuance/reuse against the local gateway.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zenpie_api::NewKeyRequest;
use zenpie_client::AdminClient;

use crate::federation::{
    AdminKeyStorage, FileOnly, KEYRING_SERVICE, SECRET_STORE_ENV, SecretBackend,
};

use super::schema_v1;

pub(super) const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";

/// 操作系统安全存储中的 Agent 推理 API Key 后端（与节点管理 Key 使用不同账户前缀隔离，ADR-0005）。
#[derive(Debug, Default, Clone, Copy)]
pub struct AgentKeyring;

fn agent_keyring_entry(agent_id: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, &format!("agent-api-key:{agent_id}"))
        .map_err(|e| e.to_string())
}

impl SecretBackend for AgentKeyring {
    fn set(&self, agent_id: &str, secret: &str) -> Result<(), String> {
        agent_keyring_entry(agent_id)?
            .set_password(secret)
            .map_err(|e| e.to_string())
    }

    fn get(&self, agent_id: &str) -> Result<Option<String>, String> {
        match agent_keyring_entry(agent_id)?.get_password() {
            Ok(s) => Ok(Some(s)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn delete(&self, agent_id: &str) -> Result<(), String> {
        match agent_keyring_entry(agent_id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// 按环境选择 Agent API Key 的默认安全存储后端（遵循 `ZENPIE_SECRET_STORE=file`）。
pub fn default_agent_secret_backend() -> Arc<dyn SecretBackend> {
    match std::env::var(SECRET_STORE_ENV) {
        Ok(v) if v.eq_ignore_ascii_case("file") => Arc::new(FileOnly),
        _ => Arc::new(AgentKeyring),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredAgentKey {
    key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    storage: Option<AdminKeyStorage>,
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

/// 桌面端按 Agent 复用的推理 API Key 本地缓存（`<data-dir>/desktop-agent-keys.json` + 系统安全存储）。
#[derive(Debug, Clone)]
pub struct AgentKeyStore {
    path: PathBuf,
    secrets: Arc<dyn SecretBackend>,
}

impl AgentKeyStore {
    /// 指向 `<data-dir>/desktop-agent-keys.json`，优先使用系统安全存储。
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::with_backend(data_dir, default_agent_secret_backend())
    }

    /// 指定安全存储后端（测试可传内存或纯文件后端）。
    pub fn with_backend(data_dir: impl AsRef<Path>, secrets: Arc<dyn SecretBackend>) -> Self {
        Self {
            path: data_dir.as_ref().join(AGENT_KEYS_FILE),
            secrets,
        }
    }

    fn read_file(&self) -> Result<AgentKeyStoreFile, String> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("解析 {AGENT_KEYS_FILE} 失败：{e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AgentKeyStoreFile::default()),
            Err(e) => Err(format!("读取 {AGENT_KEYS_FILE} 失败：{e}")),
        }
    }

    /// 读取指定 Agent 缓存的 `(key_id, secret)`；缺失或后端读不到时返回 `Ok(None)`。
    pub fn get(&self, agent_id: &str) -> Result<Option<(String, String)>, String> {
        let file = self.read_file()?;
        let Some(rec) = file.agents.get(agent_id) else {
            return Ok(None);
        };
        let secret = match rec.storage {
            Some(AdminKeyStorage::System) => match self.secrets.get(agent_id) {
                Ok(Some(s)) if !s.is_empty() => Some(s),
                _ => rec.secret.clone().filter(|s| !s.is_empty()),
            },
            _ => rec.secret.clone().filter(|s| !s.is_empty()),
        };
        Ok(secret.map(|s| (rec.key_id.clone(), s)))
    }

    /// 保存指定 Agent 的 `(key_id, secret)`，返回实际存放位置。
    pub fn save(
        &self,
        agent_id: &str,
        key_id: &str,
        secret: &str,
    ) -> Result<AdminKeyStorage, String> {
        let mut file = self.read_file().unwrap_or_default();
        let (stored_secret, storage) = match self.secrets.set(agent_id, secret) {
            Ok(()) => (None, AdminKeyStorage::System),
            Err(_) => (Some(secret.to_string()), AdminKeyStorage::File),
        };
        file.agents.insert(
            agent_id.to_string(),
            StoredAgentKey {
                key_id: key_id.to_string(),
                secret: stored_secret,
                storage: Some(storage),
            },
        );
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| format!("序列化 {AGENT_KEYS_FILE} 失败：{e}"))?;
        zenpie_x::atomic_write_restricted(&self.path, &bytes)
            .map_err(|e| format!("写入 {AGENT_KEYS_FILE} 失败：{e}"))?;
        Ok(storage)
    }
}

/// 确保指定 Agent 有一把有效且复用的推理面 API Key（存在则直接复用，不存在或已被吊销才签发新 Key）。
pub async fn ensure_agent_api_key(
    admin: &AdminClient,
    store: &AgentKeyStore,
    agent_id: &str,
) -> Result<String, String> {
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
        return Ok(secret);
    }

    let created = admin
        .add_api_key(&NewKeyRequest {
            label: format!("Desktop Sync ({agent_id})"),
            agent: Some(agent_id.to_string()),
            ..NewKeyRequest::default()
        })
        .await
        .map_err(|e| e.to_string())?;

    let store_write = store.clone();
    let agent_write = agent_id.to_string();
    let key_id_write = created.id.clone();
    let secret_write = created.secret.clone();
    tokio::task::spawn_blocking(move || {
        store_write.save(&agent_write, &key_id_write, &secret_write)
    })
    .await
    .map_err(|e| format!("保存本地 Agent Key 缓存任务失败：{e}"))??;

    Ok(created.secret)
}
