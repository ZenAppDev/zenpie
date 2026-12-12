use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::client::AdminClient;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_agent::Preview;
use zenpie_api::NewKeyRequest;

use super::policy::{schema_v1, strip_jsonc_comments};
use crate::federation::{
    AdminKeyStorage, FileOnly, KEYRING_SERVICE, SECRET_STORE_ENV, SecretBackend,
};

pub(super) const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";
const GLOBAL_RULES_FILE: &str = "AGENTS.md";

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

/// 仅检查指定 Agent 是否已有在网关侧仍有效的复用 API Key（绝不签发新 Key，供后台自动同步防吊销回流）。
pub async fn existing_agent_api_key(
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
    Ok(cached.and_then(|(key_id, secret)| {
        existing
            .iter()
            .any(|k| k.id == key_id && k.agent.as_deref() == Some(agent_id))
            .then_some(secret)
    }))
}

/// 确保指定 Agent 有一把有效且复用的推理面 API Key（存在则直接复用，不存在或已被吊销才签发新 Key）。
pub async fn ensure_agent_api_key(
    admin: &AdminClient,
    store: &AgentKeyStore,
    agent_id: &str,
) -> Result<String, String> {
    if let Some(secret) = existing_agent_api_key(admin, store, agent_id).await? {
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

/// 返回全局受管指令规则文件路径（`<config-dir>/AGENTS.md`）。
pub fn global_rules_path(config_dir: &Path) -> PathBuf {
    config_dir.join(GLOBAL_RULES_FILE)
}

/// 全局受管指令规则（`<config-dir>/AGENTS.md`）的只读快照，供桌面端展示与编辑。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GlobalRulesSnapshot {
    /// 磁盘绝对路径。
    pub path: PathBuf,
    /// 文件是否已存在。
    pub exists: bool,
    /// 当前文本正文（不存在时为空串）。
    pub content: String,
    /// 字节大小。
    pub bytes: usize,
}

/// 读取 `<config-dir>/AGENTS.md` 的完整快照（区分不存在与空文件）。
pub fn load_global_rules_snapshot(config_dir: &Path) -> Result<GlobalRulesSnapshot, String> {
    let path = global_rules_path(config_dir);
    match std::fs::read_to_string(&path) {
        Ok(content) => {
            let bytes = content.len();
            Ok(GlobalRulesSnapshot {
                path,
                exists: true,
                content,
                bytes,
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GlobalRulesSnapshot {
            path,
            exists: false,
            content: String::new(),
            bytes: 0,
        }),
        Err(e) => Err(format!("读取全局规则 {} 失败：{e}", path.display())),
    }
}

/// 原子保存 `<config-dir>/AGENTS.md`（统一 LF 换行），并返回最新快照。
pub fn save_global_rules(config_dir: &Path, content: &str) -> Result<GlobalRulesSnapshot, String> {
    let path = global_rules_path(config_dir);
    let normalized = if content.trim().is_empty() {
        Vec::new()
    } else {
        zenpie_x::sync::normalize_lf(content)
    };
    zenpie_x::atomic_write(&path, &normalized)
        .map_err(|e| format!("保存全局规则 {} 失败：{e}", path.display()))?;
    let saved = String::from_utf8(normalized).unwrap_or_default();
    let bytes = saved.len();
    Ok(GlobalRulesSnapshot {
        path,
        exists: true,
        content: saved,
        bytes,
    })
}

/// 读取 `<config-dir>/AGENTS.md` 作为全局受管指令规则；文件不存在或全空白时返回 `Ok(None)`。
pub fn read_global_rules(config_dir: &Path) -> Result<Option<String>, String> {
    let path = global_rules_path(config_dir);
    match std::fs::read_to_string(&path) {
        Ok(content) => {
            if content.trim().is_empty() {
                Ok(None)
            } else {
                Ok(Some(content))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("读取全局规则 {} 失败：{e}", path.display())),
    }
}

/// Zed 同步落盘后需同步到平台系统钥匙串的凭据动作。
///
/// Zed 要求 `language_models.openai_compatible.ZenPie` 必须在 OS 钥匙串中存在以 `api_url` 为键、
/// `Bearer` 为用户名的凭据条目（Windows `zed:url=<api_url>`、macOS Internet Password、Linux `zed-github-account`），
/// 否则 `OpenAiCompatibleLanguageModelProvider::is_authenticated` 返回 `false`，Agent 模型下拉列表会隐藏全部 ZenPie 模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZedCredentialSync {
    /// 写入或更新 Zed 钥匙串条目。
    Write { api_url: String },
    /// 解绑时删除对应 `api_url` 的 Zed 钥匙串条目。
    Delete { api_url: String },
}

fn extract_zed_zenpie_api_url(raw: &str) -> Option<String> {
    let cleaned = strip_jsonc_comments(raw);
    let val: Value = serde_json::from_str(&cleaned).ok()?;
    val.pointer("/language_models/openai_compatible/ZenPie/api_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// 根据 `agent-zed` 已审阅的 `Preview` 判断应用落盘后需要写入还是清理 Zed 系统钥匙串凭据。
pub fn zed_credential_sync_for_preview(
    plugin_id: &str,
    preview: &Preview,
    inference_url: &str,
) -> Option<ZedCredentialSync> {
    if plugin_id != "agent-zed" {
        return None;
    }
    let default_api_url = format!("{}/v1", inference_url.trim_end_matches('/'));
    if let Some(ch) = preview
        .changes
        .iter()
        .find(|c| c.path == "$CONFIG_DIR/zed/settings.json")
    {
        let before_url = ch.before.as_deref().and_then(extract_zed_zenpie_api_url);
        let after_url = ch.after.as_deref().and_then(extract_zed_zenpie_api_url);
        return match (before_url, after_url) {
            (_, Some(api_url)) => Some(ZedCredentialSync::Write { api_url }),
            (Some(api_url), None) => Some(ZedCredentialSync::Delete { api_url }),
            (None, None) => None,
        };
    }
    Some(ZedCredentialSync::Write {
        api_url: default_api_url,
    })
}
