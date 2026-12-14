//! Per-agent inference API key storage (`<data-dir>/desktop-agent-keys.json`, `0600` regular file,
//! zero OS keyring dependency) and idempotent key issuance/reuse against the local gateway.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::client::AdminClient;
use serde::{Deserialize, Serialize};
use zenpie_api::NewKeyRequest;

use super::schema_v1;

pub(super) const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";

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

/// 桌面端按 Agent 复用的推理 API Key 本地文件存储（`<data-dir>/desktop-agent-keys.json`，`0600`）。
#[derive(Debug, Clone)]
pub struct AgentKeyStore {
    path: PathBuf,
}

impl AgentKeyStore {
    /// 指向 `<data-dir>/desktop-agent-keys.json`（`0600` 权限普通文件）。
    pub fn in_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self {
            path: data_dir.as_ref().join(AGENT_KEYS_FILE),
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

    /// 一次性读取全部非空 Agent 缓存密钥（避免循环逐个读盘）。
    pub fn load_all(&self) -> Result<BTreeMap<String, (String, String)>, String> {
        let file = self.read_file()?;
        Ok(file
            .agents
            .into_iter()
            .filter(|(_, rec)| !rec.secret.is_empty())
            .map(|(id, rec)| (id, (rec.key_id, rec.secret)))
            .collect())
    }

    /// 读取指定 Agent 缓存的 `(key_id, secret)`；缺失或为空时返回 `Ok(None)`。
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

    /// 保存指定 Agent 的 `(key_id, secret)` 到 `0600` 文件。
    pub fn save(&self, agent_id: &str, key_id: &str, secret: &str) -> Result<(), String> {
        let mut file = self.read_file().unwrap_or_default();
        file.agents.retain(|_, rec| !rec.secret.is_empty());
        file.agents.insert(
            agent_id.to_string(),
            StoredAgentKey {
                key_id: key_id.to_string(),
                secret: secret.to_string(),
            },
        );
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| format!("序列化 {AGENT_KEYS_FILE} 失败：{e}"))?;
        zenpie_x::atomic_write_restricted(&self.path, &bytes)
            .map_err(|e| format!("写入 {AGENT_KEYS_FILE} 失败：{e}"))?;
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_keyring_entries_without_secret_deserialize_as_empty_and_self_heal_on_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let legacy = serde_json::json!({
            "schema_version": 1,
            "agents": {
                "pi": { "key_id": "key_old_pi", "storage": "keyring" },
                "zed": { "key_id": "key_old_zed", "storage": "keyring" }
            }
        });
        std::fs::write(
            dir.path().join(AGENT_KEYS_FILE),
            serde_json::to_vec_pretty(&legacy).expect("json"),
        )
        .expect("write legacy");

        let store = AgentKeyStore::in_data_dir(dir.path());
        assert_eq!(
            store.get("pi").expect("legacy pi must not fail to parse"),
            None
        );
        assert_eq!(
            store.get("zed").expect("legacy zed must not fail to parse"),
            None
        );

        store
            .save("pi", "key_new_pi", "zp_secret_pi")
            .expect("save new pi key");
        assert_eq!(
            store.get("pi").expect("read healed pi"),
            Some(("key_new_pi".into(), "zp_secret_pi".into()))
        );
        assert_eq!(store.get("zed").expect("stale secretless zed pruned"), None);
    }
}
