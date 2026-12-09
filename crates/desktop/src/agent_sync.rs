//! 桌面端 Agent 同步编排（`agent.plan-sync` / `agent.plan-unsync` 输入构造、凭据复用与全局规则读取）。
//!
//! 对齐全部官方 `agent-*` 插件共用的 `zenpie_plugins_kit::agent::plan` 契约：
//! - 嵌套结构：`{"scope": "global", "gateway": {"base_url", "api_key"?, "models": [...]}, "rules"?, "skills"?}`；
//! - 每个 Agent 独立签发并复用 1 把绑定 `agent` 的网关 API Key（优先存系统安全存储，不可用时回退
//!   `<data-dir>/desktop-agent-keys.json` `0600` 文件，遵循 ADR-0005），反复点击「预览 Diff」绝不重复签发；
//! - 模型列表优先读取运行中网关的 `GET /v1/models`（自动覆盖任意路由插件、Key 作用域与联邦节点模型），
//!   并结合活跃 `router` 插件的 `default_route` 置顶排序及离线回退；
//! - 自动读取 `<config-dir>/AGENTS.md`（即 `~/.zenpie/config/AGENTS.md`）作为全局受管规则 `rules`；
//! - 静态技能统一以 `id`（合法目录名）作为 `skills[].name` 交给 Agent 插件落盘，避免展示名含空格被执行器拒收。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use zenpie_agent::{LocalHost, Preview};
use zenpie_api::{NewKeyRequest, PluginState};
use zenpie_client::AdminClient;

use crate::federation::{
    AdminKeyStorage, FileOnly, KEYRING_SERVICE, SECRET_STORE_ENV, SecretBackend,
};

const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";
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

fn schema_v1() -> u32 {
    1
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

/// 读取 `<config-dir>/AGENTS.md` 作为全局受管指令规则；文件不存在或全空白时返回 `Ok(None)`。
pub fn read_global_rules(config_dir: &Path) -> Result<Option<String>, String> {
    let path = config_dir.join(GLOBAL_RULES_FILE);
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

/// 从 `skills-hub.list-index` 结果中筛选静态落盘技能，并归一化为 `{"name": <id>, "files": {...}}`。
///
/// `SyncExecutor` 要求技能目录名满足安全标识符规则，因此优先取 `skills-hub` 已校验的 `id` 而非展示名 `name`。
pub fn extract_static_skills(index: &Value) -> Vec<Value> {
    index
        .get("skills")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|skill| skill.get("load_mode").and_then(Value::as_str) == Some("static"))
        .filter_map(|skill| {
            let dir_name = skill
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    skill
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })?;
            let files = skill
                .get("files")
                .and_then(Value::as_object)
                .filter(|f| !f.is_empty() && f.values().all(Value::is_string))?;
            Some(json!({
                "name": dir_name,
                "files": files,
            }))
        })
        .collect()
}

/// 合并运行中网关 `/v1/models` 列表与活跃路由设置，输出去重且确定有序的 `gateway.models`。
///
/// 若 `router_settings` 声明了 `default_route`，会将其置顶（`agent-claude` / `agent-codex` / `agent-pi`
/// 以首项作为默认模型）；当 `/v1/models` 为空时，自动回退读取 `routes[].name`、`aliases` 键与 `models[]`。
pub fn merge_gateway_models(
    live_models: &[String],
    router_settings: Option<&Value>,
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut push = |m: &str| {
        let trimmed = m.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    };

    let default_route = router_settings
        .and_then(|s| s.get("default_route"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut fallback = Vec::new();
    if let Some(settings) = router_settings {
        for route in settings
            .get("routes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(name) = route
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                fallback.push(name.to_string());
            }
        }
        if let Some(aliases) = settings.get("aliases").and_then(Value::as_object) {
            let mut alias_names: Vec<&str> = aliases
                .keys()
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            alias_names.sort_unstable();
            for alias in alias_names {
                fallback.push(alias.to_string());
            }
        }
        for model in settings
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = model.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                fallback.push(id.to_string());
            }
        }
    }

    if let Some(def) = default_route
        && (live_models.is_empty()
            || live_models.iter().any(|m| m.trim() == def)
            || fallback.iter().any(|m| m == def))
    {
        push(def);
    }

    if !live_models.is_empty() {
        for m in live_models {
            push(m);
        }
    } else {
        for m in &fallback {
            push(m);
        }
    }

    out
}

/// 构造符合全部官方 `agent-*` 插件（`zenpie_plugins_kit::agent::plan`）的 `plan-sync` 输入 JSON。
pub fn build_agent_sync_input(
    base_url: &str,
    api_key: Option<&str>,
    models: &[String],
    rules: Option<&str>,
    skills: &[Value],
) -> Value {
    let mut gateway = Map::new();
    gateway.insert(
        "base_url".into(),
        Value::String(base_url.trim().trim_end_matches('/').to_string()),
    );
    if let Some(key) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
        gateway.insert("api_key".into(), Value::String(key.to_string()));
    }
    gateway.insert(
        "models".into(),
        Value::Array(models.iter().cloned().map(Value::String).collect()),
    );

    let mut root = Map::new();
    root.insert("scope".into(), Value::String("global".into()));
    root.insert("gateway".into(), Value::Object(gateway));
    if let Some(body) = rules.filter(|r| !r.trim().is_empty()) {
        root.insert("rules".into(), Value::String(body.to_string()));
    }
    if !skills.is_empty() {
        root.insert("skills".into(), Value::Array(skills.to_vec()));
    }
    Value::Object(root)
}

/// 构造符合 `zenpie_plugins_kit::agent::plan(..., unsync=true)` 的 `plan-unsync` 输入 JSON。
pub fn build_agent_unsync_input(scope: &str, skill_names: &[String]) -> Value {
    let mut root = Map::new();
    root.insert("scope".into(), Value::String(scope.to_string()));
    if !skill_names.is_empty() {
        root.insert(
            "skills".into(),
            Value::Array(skill_names.iter().cloned().map(Value::String).collect()),
        );
    }
    Value::Object(root)
}

async fn resolve_agent_id(host: &LocalHost, plugin_id: &str) -> String {
    if let Ok(list) = host.call_agent(plugin_id, "list-agents", json!({})).await
        && let Some(id) = list
            .as_array()
            .and_then(|a| a.first())
            .and_then(|item| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return id.to_string();
    }
    plugin_id
        .strip_prefix("agent-")
        .unwrap_or(plugin_id)
        .to_string()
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

async fn load_router_settings(admin: &AdminClient) -> Option<Value> {
    let plugins = admin.plugins().await.ok()?;
    let router_id = plugins
        .into_iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })
        .map(|p| p.id)?;
    admin.settings(&router_id, "default").await.ok()
}

/// 端到端构造参数并调用本机 Agent 插件生成 `Preview`（使用默认系统安全存储/0600 文件回退）。
pub async fn plan_agent_sync(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
) -> Result<Preview, String> {
    let store = AgentKeyStore::in_data_dir(data_dir);
    plan_agent_sync_with_store(admin, host, config_dir, &store, inference_url, plugin_id).await
}

/// 指定 [`AgentKeyStore`] 执行 `plan-sync`（供无头测试注入内存或文件安全后端）。
pub async fn plan_agent_sync_with_store(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    store: &AgentKeyStore,
    inference_url: &str,
    plugin_id: &str,
) -> Result<Preview, String> {
    let agent_id = resolve_agent_id(host, plugin_id).await;
    let api_key = ensure_agent_api_key(admin, store, &agent_id).await?;

    let router_settings = load_router_settings(admin).await;
    let live_models = admin
        .inference_models(inference_url, &api_key)
        .await
        .unwrap_or_default();
    let models = merge_gateway_models(&live_models, router_settings.as_ref());

    let rules = read_global_rules(config_dir)?;
    let skills = if host.skills_hub().is_some() {
        let index = host
            .call_skills("list-index", json!({"scope": {"agent": agent_id}}))
            .await
            .map_err(|e| e.to_string())?;
        extract_static_skills(&index)
    } else {
        Vec::new()
    };

    let input = build_agent_sync_input(
        inference_url,
        Some(&api_key),
        &models,
        rules.as_deref(),
        &skills,
    );
    host.plan_sync(plugin_id, &agent_id, input)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::MemorySecrets;

    #[test]
    fn build_agent_sync_input_matches_official_agent_kit_contract() {
        let skills = extract_static_skills(&json!({
            "skills": [
                {
                    "id": "codebase-maintenance",
                    "name": "Codebase Maintenance",
                    "load_mode": "static",
                    "files": {"SKILL.md": "# cleanup\n"}
                },
                {
                    "id": "dynamic-only",
                    "name": "Dynamic Only",
                    "load_mode": "dynamic",
                    "files": {"SKILL.md": "# dyn\n"}
                },
                {
                    "id": "empty-files",
                    "name": "Empty",
                    "load_mode": "static",
                    "files": {}
                }
            ]
        }));
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0]["name"], "codebase-maintenance");

        let input = build_agent_sync_input(
            "http://127.0.0.1:3625/",
            Some("zpk_opencode_test"),
            &["MiniMax-M4".into(), "gemini-2.5-pro".into()],
            Some("# Global Rules\nUse ZenPie."),
            &skills,
        );
        assert_eq!(input["scope"], "global");
        assert_eq!(input["gateway"]["base_url"], "http://127.0.0.1:3625");
        assert_eq!(input["gateway"]["api_key"], "zpk_opencode_test");
        assert_eq!(
            input["gateway"]["models"],
            json!(["MiniMax-M4", "gemini-2.5-pro"])
        );
        assert_eq!(input["rules"], "# Global Rules\nUse ZenPie.");
        assert_eq!(
            input["skills"],
            json!([{"name": "codebase-maintenance", "files": {"SKILL.md": "# cleanup\n"}}])
        );
        // 不再发出旧版扁平字段
        assert!(input.get("gateway_url").is_none());
        assert!(input.get("mcp_url").is_none());

        // 空 rules 与空 skills 时省略对应字段，避免清空用户现有文件
        let minimal =
            build_agent_sync_input("http://127.0.0.1:3625", None, &[], Some("   \n"), &[]);
        assert_eq!(minimal["scope"], "global");
        assert!(minimal["gateway"].get("api_key").is_none());
        assert_eq!(minimal["gateway"]["models"], json!([]));
        assert!(minimal.get("rules").is_none());
        assert!(minimal.get("skills").is_none());

        let unsync = build_agent_unsync_input("global", &["codebase-maintenance".into()]);
        assert_eq!(
            unsync,
            json!({"scope": "global", "skills": ["codebase-maintenance"]})
        );
    }

    #[test]
    fn merge_gateway_models_promotes_default_route_and_falls_back_to_router_settings() {
        let settings = json!({
            "default_route": "MiniMax-M4",
            "routes": [
                {"name": "MiniMax-M3"},
                {"name": "MiniMax-M4"}
            ],
            "aliases": {
                "fast": "MiniMax-M3",
                "smart": "MiniMax-M4"
            }
        });

        // 实时 /v1/models 存在时：保留全部模型并将 default_route 置顶
        let merged = merge_gateway_models(
            &[
                "MiniMax-M3".into(),
                "MiniMax-M4".into(),
                "peer-a/claude-sonnet".into(),
            ],
            Some(&settings),
        );
        assert_eq!(
            merged,
            vec!["MiniMax-M4", "MiniMax-M3", "peer-a/claude-sonnet"]
        );

        // 实时 /v1/models 为空时：回退到 router settings（default_route 优先 + routes + 排序后的 aliases）
        let fallback = merge_gateway_models(&[], Some(&settings));
        assert_eq!(fallback, vec!["MiniMax-M4", "MiniMax-M3", "fast", "smart"]);
    }

    #[test]
    fn read_global_rules_handles_missing_blank_and_markdown_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(read_global_rules(dir.path()).expect("missing"), None);

        std::fs::write(dir.path().join("AGENTS.md"), "  \n\t\n").expect("write blank");
        assert_eq!(read_global_rules(dir.path()).expect("blank"), None);

        let body = "# ZenPie Global Instructions\n\n- Reply concisely.\n";
        std::fs::write(dir.path().join("AGENTS.md"), body).expect("write rules");
        assert_eq!(
            read_global_rules(dir.path()).expect("rules").as_deref(),
            Some(body)
        );
    }

    #[test]
    fn agent_key_store_uses_secret_backend_and_falls_back_to_0600_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mem = Arc::new(MemorySecrets::default());
        let store = AgentKeyStore::with_backend(dir.path(), mem);
        assert_eq!(store.get("opencode").expect("empty"), None);

        let storage = store
            .save("opencode", "key_1", "zpk_super_secret_123")
            .expect("save system");
        assert_eq!(storage, AdminKeyStorage::System);
        let on_disk = std::fs::read_to_string(dir.path().join(AGENT_KEYS_FILE)).expect("read json");
        assert!(
            !on_disk.contains("zpk_super_secret_123"),
            "系统安全存储可用时明文不得落盘：{on_disk}"
        );
        assert_eq!(
            store.get("opencode").expect("get system"),
            Some(("key_1".into(), "zpk_super_secret_123".into()))
        );

        let fallback_dir = tempfile::tempdir().expect("fallback dir");
        let file_store = AgentKeyStore::with_backend(fallback_dir.path(), Arc::new(FileOnly));
        let fallback_storage = file_store
            .save("pi", "key_2", "zpk_fallback_456")
            .expect("save file");
        assert_eq!(fallback_storage, AdminKeyStorage::File);
        assert_eq!(
            file_store.get("pi").expect("get file"),
            Some(("key_2".into(), "zpk_fallback_456".into()))
        );
    }
}
