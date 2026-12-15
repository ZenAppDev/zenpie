//! Per-agent inference API key storage (`<data-dir>/desktop-agent-keys.json`, `0600` regular file,
//! zero OS keyring dependency) and idempotent key issuance/reuse against the local gateway.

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

pub(super) const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";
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

/// Pure-Rust cross-process advisory lock using atomic `create_new(true)` lock file
/// (`<data-dir>/desktop-agent-keys.lock`), with stale lock recovery after 30 seconds.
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

/// Canonical label used for auto-issued per-agent desktop sync API keys.
pub fn desktop_sync_key_label(agent_id: &str) -> String {
    format!("{DESKTOP_SYNC_LABEL_PREFIX}{agent_id})")
}

/// Extract the bound agent slug from a managed `Desktop Sync (<agent>)` key label.
pub fn parse_desktop_sync_key_agent(label: &str) -> Option<&str> {
    label
        .trim()
        .strip_prefix(DESKTOP_SYNC_LABEL_PREFIX)?
        .strip_suffix(')')
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Return `true` only for unmodified auto-issued `Desktop Sync (<agent_id>)` keys
/// (never matches user-created custom keys or keys with custom model/zone/profile scopes).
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

    /// 保存指定 Agent 的 `(key_id, secret)` 到 `0600` 文件（带纯 Rust 跨进程文件锁保护）。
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
        let bytes = serde_json::to_vec_pretty(&file)
            .map_err(|e| format!("序列化 {AGENT_KEYS_FILE} 失败：{e}"))?;
        zenpie_x::atomic_write_restricted(&self.path, &bytes)
            .map_err(|e| format!("写入 {AGENT_KEYS_FILE} 失败：{e}"))?;
        Ok(())
    }
}

/// Read-only check for an existing valid cached inference API key for `agent_id`.
/// Never mints a new key or modifies disk state (safe for background `ProbeAgentPending`).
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

/// 确保指定 Agent 有一把有效且复用的推理面 API Key（进程内互斥锁 + 跨进程文件锁串行化，
/// 存在则直接复用，不存在或已被吊销才创建新 Key）。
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
        // Best-effort rollback so a local disk write failure does not leave an orphan key behind.
        let _ = admin.remove_api_key(&created.id).await;
        return Err(err);
    }

    Ok(created.secret)
}

/// Revoke orphaned older `Desktop Sync (<agent_id>)` keys in the gateway once the active cached
/// key for `agent_id` has been written to the agent's config on disk.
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

/// Prune stale `Desktop Sync (<agent>)` keys for a synced agent plugin (including any distinct
/// `auth_delivery.agent_key_id` declared by `list-agents`).
pub async fn prune_agent_keys_for_plugin(
    admin: &AdminClient,
    host: &LocalHost,
    data_dir: &Path,
    plugin_id: &str,
) -> usize {
    let store = AgentKeyStore::in_data_dir(data_dir);
    let agent_id = super::plan::resolve_agent_id(host, plugin_id).await;
    let mut pruned = prune_stale_agent_api_keys(admin, &store, &agent_id)
        .await
        .unwrap_or(0);
    if let Some(delivery) = crate::agent_labels::auth_delivery_for(plugin_id)
        && delivery.kind == "desktop_key_store"
        && delivery.agent_key_id != agent_id
    {
        pruned += prune_stale_agent_api_keys(admin, &store, &delivery.agent_key_id)
            .await
            .unwrap_or(0);
    }
    pruned
}

/// Safe startup self-heal for legacy duplicate `Desktop Sync (<agent>)` keys against the local
/// gateway.
///
/// Safety invariants:
/// 1. Only prunes duplicates for agents that have a cached `(active_id, secret)` in
///    `desktop-agent-keys.json` AND whose `active_id` exists in `existing_keys` (when local cache
///    is missing or mismatched, skips safely so keys still used by external tools are never deleted).
/// 2. Only removes unmodified managed keys matching [`is_managed_desktop_sync_key`]; never touches
///    `initial-api` or any user-created / scoped keys.
/// 3. Zero network calls when no duplicate managed keys exist.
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

    #[test]
    fn managed_desktop_sync_key_predicate_excludes_custom_or_scoped_keys() {
        let managed = KeySummary {
            id: "key_1".into(),
            label: "Desktop Sync (pi)".into(),
            agent: Some("pi".into()),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: 1,
        };
        assert!(is_managed_desktop_sync_key(&managed, "pi"));
        assert!(!is_managed_desktop_sync_key(&managed, "zed"));
        assert_eq!(parse_desktop_sync_key_agent(&managed.label), Some("pi"));
        assert_eq!(parse_desktop_sync_key_agent("initial-api"), None);

        let custom_label = KeySummary {
            label: "My Pi Key".into(),
            ..managed.clone()
        };
        assert!(!is_managed_desktop_sync_key(&custom_label, "pi"));

        let scoped_profile = KeySummary {
            profile: Some("intranet-only".into()),
            ..managed
        };
        assert!(!is_managed_desktop_sync_key(&scoped_profile, "pi"));
    }

    #[tokio::test]
    async fn peek_does_not_mint_and_concurrent_ensure_plus_prune_keeps_single_key() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[derive(Default)]
        struct FakeGateway {
            keys: Mutex<Vec<KeySummary>>,
            seq: Mutex<u64>,
        }

        let state = Arc::new(FakeGateway::default());
        // Seed a legacy orphaned Desktop Sync (pi) key as left behind by older keyring storage.
        state.keys.lock().expect("lock").push(KeySummary {
            id: "key_legacy_pi".into(),
            label: "Desktop Sync (pi)".into(),
            agent: Some("pi".into()),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: 1,
        });
        // Seed a user custom key for pi that must never be pruned.
        state.keys.lock().expect("lock").push(KeySummary {
            id: "key_custom_pi".into(),
            label: "My Custom Pi Key".into(),
            agent: Some("pi".into()),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: 2,
        });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv_state = Arc::clone(&state);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let st = Arc::clone(&srv_state);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let Ok(n) = sock.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let body_str = req.split("\r\n\r\n").nth(1).unwrap_or("");

                    let resp_json = match (method, path) {
                        ("GET", p) if p == zenpie_api::paths::API_KEYS => {
                            let list = st.keys.lock().expect("lock").clone();
                            serde_json::to_string(&list).expect("json")
                        }
                        ("POST", p) if p == zenpie_api::paths::API_KEYS => {
                            let payload: NewKeyRequest =
                                serde_json::from_str(body_str).expect("parse NewKeyRequest");
                            let mut seq = st.seq.lock().expect("seq");
                            *seq += 1;
                            let id = format!("key_new_{}", *seq);
                            let secret = format!("zpk_secret_{}", *seq);
                            st.keys.lock().expect("keys").push(KeySummary {
                                id: id.clone(),
                                label: payload.label,
                                agent: payload.agent,
                                allowed_zones: payload.allowed_zones,
                                allowed_envs: payload.allowed_envs,
                                profile: payload.profile,
                                created_at: *seq,
                            });
                            serde_json::to_string(&zenpie_api::NewKeyResponse { id, secret })
                                .expect("json")
                        }
                        ("DELETE", p)
                            if p.starts_with(&format!("{}/", zenpie_api::paths::API_KEYS)) =>
                        {
                            let id = p.rsplit('/').next().unwrap_or("");
                            st.keys.lock().expect("keys").retain(|k| k.id != id);
                            r#"{"ok":true}"#.to_string()
                        }
                        _ => r#"{"error":"not_found"}"#.to_string(),
                    };

                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_json.len(),
                        resp_json
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let admin = AdminClient::new(format!("http://{addr}"), "admin_secret").expect("client");
        let dir = tempfile::tempdir().expect("tempdir");
        let store = AgentKeyStore::in_data_dir(dir.path());

        // 1) Read-only peek must return None and NOT mint any new key.
        assert_eq!(
            peek_valid_agent_api_key(&admin, &store, "pi")
                .await
                .expect("peek"),
            None
        );
        assert_eq!(state.keys.lock().expect("keys").len(), 2);

        // 2) Concurrent ensure_agent_api_key calls for the same agent must mint only ONE key.
        let (r1, r2) = tokio::join!(
            ensure_agent_api_key(&admin, &store, "pi"),
            ensure_agent_api_key(&admin, &store, "pi"),
        );
        let s1 = r1.expect("first ensure");
        let s2 = r2.expect("second ensure");
        assert_eq!(s1, s2);
        assert_eq!(*state.seq.lock().expect("seq"), 1);

        // 3) Read-only peek now finds the cached key.
        assert_eq!(
            peek_valid_agent_api_key(&admin, &store, "pi")
                .await
                .expect("peek after ensure"),
            Some(s1)
        );

        // 4) After ApplyAgentSync writes the new key to disk, prune revokes only the legacy
        //    Desktop Sync (pi) orphan and preserves both the active key and the user custom key.
        let pruned = prune_stale_agent_api_keys(&admin, &store, "pi")
            .await
            .expect("prune");
        assert_eq!(pruned, 1);
        let remaining_ids: Vec<String> = state
            .keys
            .lock()
            .expect("keys")
            .iter()
            .map(|k| k.id.clone())
            .collect();
        assert_eq!(remaining_ids, vec!["key_custom_pi", "key_new_1"]);

        srv.abort();
    }

    #[tokio::test]
    async fn startup_self_heal_prunes_legacy_duplicates_safely_and_skips_uncached_agents() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let keys_state = Arc::new(Mutex::new(vec![
            KeySummary {
                id: "key_initial".into(),
                label: "initial-api".into(),
                agent: None,
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 1,
            },
            KeySummary {
                id: "key_pi_old".into(),
                label: "Desktop Sync (pi)".into(),
                agent: Some("pi".into()),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 2,
            },
            KeySummary {
                id: "key_pi_active".into(),
                label: "Desktop Sync (pi)".into(),
                agent: Some("pi".into()),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 3,
            },
            KeySummary {
                id: "key_zed_old".into(),
                label: "Desktop Sync (zed)".into(),
                agent: Some("zed".into()),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 4,
            },
            KeySummary {
                id: "key_zed_active".into(),
                label: "Desktop Sync (zed)".into(),
                agent: Some("zed".into()),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 5,
            },
            KeySummary {
                id: "key_custom_pi".into(),
                label: "My Pi Key".into(),
                agent: Some("pi".into()),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 6,
            },
            // Agent with duplicate keys in gateway but NO local cache entry -> must NOT be touched.
            KeySummary {
                id: "key_codex_1".into(),
                label: "Desktop Sync (codex)".into(),
                agent: Some("codex".into()),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 7,
            },
            KeySummary {
                id: "key_codex_2".into(),
                label: "Desktop Sync (codex)".into(),
                agent: Some("codex".into()),
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 8,
            },
        ]));
        let delete_calls = Arc::new(Mutex::new(Vec::<String>::new()));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let srv_keys = Arc::clone(&keys_state);
        let srv_dels = Arc::clone(&delete_calls);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let ks = Arc::clone(&srv_keys);
                let ds = Arc::clone(&srv_dels);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = sock.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let body = if method == "DELETE"
                        && path.starts_with(&format!("{}/", zenpie_api::paths::API_KEYS))
                    {
                        let id = path.rsplit('/').next().unwrap_or("").to_string();
                        ds.lock().expect("dels").push(id.clone());
                        ks.lock().expect("keys").retain(|k| k.id != id);
                        r#"{"ok":true}"#.to_string()
                    } else {
                        let list = ks.lock().expect("keys").clone();
                        serde_json::to_string(&list).expect("json")
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let admin = AdminClient::new(format!("http://{addr}"), "admin_secret").expect("client");
        let dir = tempfile::tempdir().expect("tempdir");
        let store = AgentKeyStore::in_data_dir(dir.path());
        store
            .save("pi", "key_pi_active", "zpk_pi")
            .expect("save pi");
        store
            .save("zed", "key_zed_active", "zpk_zed")
            .expect("save zed");
        // Ensure lock file is cleaned up after save().
        assert!(!dir.path().join(AGENT_KEYS_LOCK_FILE).exists());

        let snapshot = keys_state.lock().expect("keys").clone();
        let pruned = self_heal_duplicate_agent_api_keys(&admin, &store, &snapshot)
            .await
            .expect("self-heal");
        assert_eq!(pruned, 2);

        let remaining: Vec<String> = keys_state
            .lock()
            .expect("keys")
            .iter()
            .map(|k| k.id.clone())
            .collect();
        assert_eq!(
            remaining,
            vec![
                "key_initial",
                "key_pi_active",
                "key_zed_active",
                "key_custom_pi",
                "key_codex_1",
                "key_codex_2",
            ]
        );

        // Second run is a zero-HTTP no-op.
        let before_dels = delete_calls.lock().expect("dels").len();
        let after_snap = keys_state.lock().expect("keys").clone();
        let pruned_again = self_heal_duplicate_agent_api_keys(&admin, &store, &after_snap)
            .await
            .expect("self-heal idempotent");
        assert_eq!(pruned_again, 0);
        assert_eq!(delete_calls.lock().expect("dels").len(), before_dels);

        srv.abort();
    }
}
