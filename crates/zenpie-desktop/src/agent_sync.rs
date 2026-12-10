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
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, NewKeyRequest, PluginState, PoolStatus,
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry, ProviderModelsResponse,
};
use zenpie_client::AdminClient;

use crate::federation::{
    AdminKeyStorage, FileOnly, KEYRING_SERVICE, SECRET_STORE_ENV, SecretBackend,
};

const AGENT_KEYS_FILE: &str = "desktop-agent-keys.json";
const GLOBAL_RULES_FILE: &str = "AGENTS.md";
const AGENT_POLICIES_FILE: &str = "agent-sync-policies.json";
const SKILL_MANIFEST_FILE: &str = ".zenpie-managed.json";

fn default_true() -> bool {
    true
}

/// 单个 Agent 的接管模式（保留私有 / 合并共管 / 全权交给 ZenPie 接管）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentOwnershipMode {
    /// 私有保留：不主动修改该 Agent 的任何配置；如之前同步过，可点击「预览解绑 Diff」干净移除 ZenPie 条目。
    Private,
    /// 合并共管（默认）：保留该 Agent 既有的私有 `AGENTS.md` / `MCP` / `Skills`，仅合并写入 ZenPie 受管条目与区块。
    #[default]
    Merge,
    /// 全权接管：由 ZenPie 接管已勾选维度的全部配置（替换私有规则正文、用 ZenPie 聚合入口覆盖私有 MCP 列表、清理非 ZenPie 技能；落盘前强制展示完整 Diff 并自动创建还原快照）。
    FullTakeover,
}

impl AgentOwnershipMode {
    /// 传给官方 `agent-*` 插件 `plan-sync` 的协议模式字符串。
    pub fn as_plan_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Merge => "merge",
            Self::FullTakeover => "full_takeover",
        }
    }

    /// 界面可读中文短标签。
    pub fn label(self) -> &'static str {
        match self {
            Self::Private => "私有保留",
            Self::Merge => "合并共管",
            Self::FullTakeover => "全权接管",
        }
    }
}

/// 单个 Agent 的持久化接管与分维度同步策略（`<config-dir>/agent-sync-policies.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSyncPolicy {
    /// 接管模式（默认 `Merge`）。
    #[serde(default)]
    pub mode: AgentOwnershipMode,
    /// 是否同步模型与路由入口（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_models: bool,
    /// 是否同步 MCP 聚合网关接入（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_mcp: bool,
    /// 是否同步静态 Skills（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_skills: bool,
    /// 是否同步全局 `AGENTS.md` 指令规则（默认 `true`）。
    #[serde(default = "default_true")]
    pub sync_rules: bool,
    /// 该 Agent 独立指定的默认模型（`None` 跟随网关 `router-core` 的 `default_route`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// 该 Agent 独立指定的默认思考强度（`None` 跟随网关 `model_policy` 或模型默认）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl Default for AgentSyncPolicy {
    fn default() -> Self {
        Self {
            mode: AgentOwnershipMode::Merge,
            sync_models: true,
            sync_mcp: true,
            sync_skills: true,
            sync_rules: true,
            default_model: None,
            reasoning_effort: None,
        }
    }
}

/// 传给官方 `agent-*` 插件 `plan-sync` 的富模型元数据（`gateway.model_details`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentModelDetail {
    /// 路由模型 ID（如 `"claude-sonnet-4"` 或 `"copilot/claude-sonnet-4"`）。
    pub id: String,
    /// 带供应商来源标签的展示名（如 `"claude-sonnet-4 (Anthropic)"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// 主承接供应商 ID（如 `"anthropic"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// 供应商展示标签（多候选故障转移时形如 `"Anthropic → Copilot"`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,
    /// 已应用 `effective_context_cap` 裁剪后的上下文窗口上限（绝不放大更小的模型）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// 单次最大输出 Token 上限。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// 该模型真实支持的思考强度档位列表（非推理模型为空）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    /// 该模型是否支持图像/视觉输入（来自 `capabilities.input.image` / `capabilities.vision`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
}

fn capabilities_supports_images(capabilities: &Option<Value>) -> Option<bool> {
    let caps = capabilities.as_ref()?.as_object()?;
    if let Some(img) = caps
        .get("input")
        .and_then(|i| i.get("image"))
        .and_then(Value::as_bool)
    {
        return Some(img);
    }
    if let Some(vision) = caps.get("vision").and_then(Value::as_bool) {
        return Some(vision);
    }
    if let Some(arr) = caps
        .get("modalities")
        .and_then(|m| m.get("input"))
        .and_then(Value::as_array)
    {
        return Some(arr.iter().any(|v| {
            v.as_str()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("image"))
        }));
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AgentSyncPoliciesFile {
    #[serde(default = "schema_v1")]
    schema_version: u32,
    #[serde(default)]
    policies: BTreeMap<String, AgentSyncPolicy>,
}

impl Default for AgentSyncPoliciesFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            policies: BTreeMap::new(),
        }
    }
}

/// 读取 `<config-dir>/agent-sync-policies.json`（文件损坏时自动隔离备份并回退默认）。
pub fn load_agent_sync_policies(config_dir: &Path) -> BTreeMap<String, AgentSyncPolicy> {
    let path = config_dir.join(AGENT_POLICIES_FILE);
    let (file, _): (AgentSyncPoliciesFile, _) = zenpie_x::load_json_or_quarantine(&path);
    file.policies
}

/// 原子更新单个 Agent 的同步策略并返回全部策略表。
pub fn save_agent_sync_policy(
    config_dir: &Path,
    plugin_id: &str,
    policy: AgentSyncPolicy,
) -> Result<BTreeMap<String, AgentSyncPolicy>, String> {
    let path = config_dir.join(AGENT_POLICIES_FILE);
    let mut policies = load_agent_sync_policies(config_dir);
    policies.insert(plugin_id.to_string(), policy);
    let file = AgentSyncPoliciesFile {
        schema_version: 1,
        policies: policies.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&file)
        .map_err(|e| format!("序列化 {AGENT_POLICIES_FILE} 失败：{e}"))?;
    zenpie_x::atomic_write(&path, &bytes)
        .map_err(|e| format!("保存 {AGENT_POLICIES_FILE} 失败：{e}"))?;
    Ok(policies)
}

/// 探测单个本机 Agent 现有的私有与受管配置（纯只读，供 GUI 展示与全权接管预览）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentPrivateState {
    /// 目标全局规则文件是否存在。
    pub has_rules_file: bool,
    /// 规则文件中是否包含 ZenPie 受管区块之外的手写/私有正文。
    pub has_private_rules: bool,
    /// 规则文件中是否已写入本插件的 `<!-- zenpie:begin -->` 受管区块。
    pub has_managed_rules: bool,
    /// 在原生配置文件中检出的非 ZenPie 私有 MCP 服务名称列表。
    pub private_mcp_names: Vec<String>,
    /// 技能目录中非 ZenPie 管理的私有 Skill 目录名列表。
    pub private_skill_names: Vec<String>,
    /// 技能目录中由当前插件托管的 ZenPie Skill 目录名列表。
    pub managed_skill_names: Vec<String>,
    /// 全局技能根目录虚拟路径（如 `~/.config/opencode/skills`）。
    pub skills_dir: Option<String>,
}

impl AgentPrivateState {
    /// 是否检测到任何私有配置（手写规则、私有 MCP 或私有 Skills）。
    pub fn has_any_private(&self) -> bool {
        self.has_private_rules
            || !self.private_mcp_names.is_empty()
            || !self.private_skill_names.is_empty()
    }
}

fn default_os_config_dir(home: &Path) -> PathBuf {
    if cfg!(windows) {
        if let Some(a) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(a);
        }
        return home.join("AppData/Roaming");
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
}

fn resolve_global_virtual_path(virt: &str, home: &Path, os_config_dir: &Path) -> Option<PathBuf> {
    let (base, rest) = if let Some(r) = virt.strip_prefix("~/") {
        (home, r)
    } else if let Some(r) = virt.strip_prefix("$HOME/") {
        (home, r)
    } else {
        let r = virt.strip_prefix("$CONFIG_DIR/")?;
        (os_config_dir, r)
    };
    if rest.contains('\\')
        || rest
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some(base.join(rest))
}

fn parse_manifest_agent_paths(plugins_dir: &Path, plugin_id: &str) -> Vec<String> {
    let manifest_path = plugins_dir.join(plugin_id).join("plugin.toml");
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return Vec::new();
    };
    let mut inside = false;
    let mut paths = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("agent_paths") {
            inside = true;
        }
        if inside {
            for seg in t.split('"').skip(1).step_by(2) {
                if !seg.is_empty() {
                    paths.push(seg.to_string());
                }
            }
            if t.ends_with(']') {
                break;
            }
        }
    }
    paths
}

fn strip_jsonc_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn inspect_rules_text(doc: &str, plugin_id: &str) -> (bool, bool) {
    let owner_marker = format!("<!-- zenpie:begin owner=\"{plugin_id}\"");
    let mut has_managed = false;
    let mut in_managed_block = false;
    let mut outside = String::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("<!-- zenpie:begin") {
            if trimmed.starts_with(&owner_marker) {
                has_managed = true;
            }
            in_managed_block = true;
            continue;
        }
        if trimmed == "<!-- zenpie:end -->" {
            in_managed_block = false;
            continue;
        }
        if !in_managed_block {
            outside.push_str(line);
            outside.push('\n');
        }
    }
    let has_private = !outside.trim().is_empty();
    (has_private, has_managed)
}

fn inspect_private_mcp_from_jsonc(raw: &str, out: &mut BTreeSet<String>) {
    let clean = strip_jsonc_comments(raw);
    let Ok(val) = serde_json::from_str::<Value>(&clean) else {
        return;
    };
    let maps = [
        val.get("mcp")
            .and_then(|m| m.get("servers"))
            .and_then(Value::as_object),
        val.get("mcpServers").and_then(Value::as_object),
        val.get("context_servers").and_then(Value::as_object),
    ];
    for map in maps.into_iter().flatten() {
        for key in map.keys() {
            if !key.eq_ignore_ascii_case("zenpie") {
                out.insert(key.clone());
            }
        }
    }
}

fn inspect_private_mcp_from_toml(raw: &str, out: &mut BTreeSet<String>) {
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t
            .strip_prefix("[mcp_servers.")
            .and_then(|s| s.strip_suffix(']'))
        {
            let name = rest
                .split('.')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if !name.is_empty() && !name.eq_ignore_ascii_case("zenpie") {
                out.insert(name.to_string());
            }
        }
    }
}

/// 探测当前用户主目录下指定 Agent 的私有配置状态（规则、MCP、Skills）。
pub fn inspect_agent_private_state(plugins_dir: &Path, plugin_id: &str) -> AgentPrivateState {
    let Some(home) = zenpie_x::dirs::home_dir() else {
        return AgentPrivateState::default();
    };
    let os_config = default_os_config_dir(&home);
    inspect_agent_private_state_in_dirs(plugins_dir, plugin_id, &home, &os_config)
}

/// 在指定沙箱 `home` / `os_config_dir` 中只读探测 Agent 私有与受管配置（单测与 E2E 共用）。
pub fn inspect_agent_private_state_in_dirs(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
) -> AgentPrivateState {
    let paths = parse_manifest_agent_paths(plugins_dir, plugin_id);
    let mut state = AgentPrivateState::default();
    let mut private_mcps = BTreeSet::new();

    for virt in &paths {
        if virt.starts_with("$WORKSPACE/") {
            continue;
        }
        if let Some(dir_virt) = virt.strip_suffix("/**").or_else(|| virt.strip_suffix("/*")) {
            if state.skills_dir.is_none() {
                state.skills_dir = Some(dir_virt.to_string());
            }
            if let Some(real_dir) = resolve_global_virtual_path(dir_virt, home, os_config_dir)
                && real_dir.is_dir()
                && let Ok(entries) = std::fs::read_dir(&real_dir)
            {
                for entry in entries.flatten() {
                    if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                        continue;
                    }
                    let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                        continue;
                    };
                    if name.starts_with('.') {
                        continue;
                    }
                    let manifest = entry.path().join(SKILL_MANIFEST_FILE);
                    let owned_by_plugin = std::fs::read_to_string(&manifest)
                        .ok()
                        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                        .and_then(|v| {
                            v.get("owner")
                                .and_then(Value::as_str)
                                .map(|o| o == plugin_id)
                        })
                        .unwrap_or(false);
                    if owned_by_plugin {
                        state.managed_skill_names.push(name);
                    } else if std::fs::read_dir(entry.path())
                        .ok()
                        .and_then(|mut it| it.next())
                        .is_some()
                    {
                        state.private_skill_names.push(name);
                    }
                }
            }
            continue;
        }
        if virt.ends_with(".md") || virt.ends_with(".rules") {
            if let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
                && let Ok(doc) = std::fs::read_to_string(&real)
            {
                state.has_rules_file = true;
                let (has_priv, has_managed) = inspect_rules_text(&doc, plugin_id);
                state.has_private_rules |= has_priv;
                state.has_managed_rules |= has_managed;
            }
            continue;
        }
        if (virt.ends_with(".json") || virt.ends_with(".jsonc"))
            && let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
            && let Ok(raw) = std::fs::read_to_string(&real)
        {
            inspect_private_mcp_from_jsonc(&raw, &mut private_mcps);
        } else if virt.ends_with(".toml")
            && let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
            && let Ok(raw) = std::fs::read_to_string(&real)
        {
            inspect_private_mcp_from_toml(&raw, &mut private_mcps);
        }
    }

    state.private_mcp_names = private_mcps.into_iter().collect();
    state.private_skill_names.sort();
    state.managed_skill_names.sort();
    state
}

fn collect_skill_files_recursive(virt_prefix: &str, real_dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(real_dir) else {
        return;
    };
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by_key(|e| e.file_name());
    for entry in items {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.contains('/') || name.contains('\\') {
            continue;
        }
        let next_virt = format!("{virt_prefix}/{name}");
        if ft.is_dir() {
            collect_skill_files_recursive(&next_virt, &entry.path(), out);
        } else if ft.is_file() {
            out.push(next_virt);
        }
    }
}

/// 收集全权接管模式下待清理的非 ZenPie 私有技能文件虚拟路径（跳过符号链接，确保 Plan-Only 可预览且可回滚）。
pub fn collect_private_skill_prune_files(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    keep_skill_names: &BTreeSet<String>,
) -> Vec<String> {
    let private_state =
        inspect_agent_private_state_in_dirs(plugins_dir, plugin_id, home, os_config_dir);
    let Some(skills_virt) = private_state.skills_dir else {
        return Vec::new();
    };
    let Some(skills_real) = resolve_global_virtual_path(&skills_virt, home, os_config_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dir_name in private_state.private_skill_names {
        if keep_skill_names.contains(&dir_name) {
            continue;
        }
        let sub_virt = format!("{}/{dir_name}", skills_virt.trim_end_matches('/'));
        collect_skill_files_recursive(&sub_virt, &skills_real.join(&dir_name), &mut out);
    }
    out.sort();
    out.dedup();
    out
}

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

/// 单个 Agent 插件的规则文件落点信息（从已安装 `plugin.toml` 的 `agent_paths` 解析，无需拉起 Wasm）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentRulesSupport {
    /// 全局级受管 Markdown 路径（如 `~/.claude/CLAUDE.md`、`~/.config/opencode/AGENTS.md`）。
    pub global_path: Option<String>,
    /// 项目级受管规则路径（如 `$WORKSPACE/AGENTS.md`、`$WORKSPACE/.rules`）。
    pub workspace_path: Option<String>,
}

/// 从 `<data-dir>/plugins/<plugin-id>/plugin.toml` 解析该 Agent 的规则文件目标路径。
pub fn rules_support_from_manifest(plugins_dir: &Path, plugin_id: &str) -> AgentRulesSupport {
    let paths = parse_manifest_agent_paths(plugins_dir, plugin_id);
    let mut support = AgentRulesSupport::default();
    for path in paths {
        let is_rule_file = path.ends_with(".md") || path.ends_with(".rules");
        if !is_rule_file {
            continue;
        }
        if path.starts_with("$WORKSPACE/") {
            if support.workspace_path.is_none() {
                support.workspace_path = Some(path);
            }
        } else if support.global_path.is_none() {
            support.global_path = Some(path);
        }
    }
    support
}

/// 本地 Agent 同步选项（控制是否同步全局 `AGENTS.md` 受管规则区块）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSyncOptions {
    /// 是否包含 `~/.zenpie/config/AGENTS.md` 全局受管规则（默认 `true`）。
    pub include_rules: bool,
}

impl Default for AgentSyncOptions {
    fn default() -> Self {
        Self {
            include_rules: true,
        }
    }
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

/// 对话生成协议规范标识（与 `zenpie_core::router::CHAT_PROTOCOLS` 保持一致）。
pub const CHAT_PROTOCOLS: &[&str] = &["openai_chat", "openai_responses", "anthropic", "gemini"];

/// 非对话同协议透传协议规范标识（与 `zenpie_core::router::PASSTHROUGH_PROTOCOLS` 保持一致）。
pub const PASSTHROUGH_PROTOCOLS: &[&str] = &["embeddings", "rerank", "systemone"];

/// 将协议名或兼容别名归一化为网关规范协议 ID（大小写不敏感，去除首尾空白，对齐规范 §2.1）。
pub fn normalize_protocol(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai_chat" | "openai-chat" | "chat" => "openai_chat".into(),
        "responses" | "openai_responses" | "openai-responses" => "openai_responses".into(),
        "anthropic" | "claude" => "anthropic".into(),
        "gemini" | "google" => "gemini".into(),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            "embeddings".into()
        }
        "rerank" | "reranking" | "openai_rerank" | "cohere_rerank" => "rerank".into(),
        "systemone" | "system_one" | "system-one" | "decisions" | "decision" | "jev" => {
            "systemone".into()
        }
        other => other.to_string(),
    }
}

/// 判断协议是否属于 4 套对话生成协议（`CHAT_PROTOCOLS`）。
pub fn is_chat_protocol(raw: &str) -> bool {
    let norm = normalize_protocol(raw);
    CHAT_PROTOCOLS.contains(&norm.as_str())
}

/// 判断协议是否属于非对话同协议透传协议（`PASSTHROUGH_PROTOCOLS`）。
pub fn is_passthrough_only_protocol(raw: &str) -> bool {
    let norm = normalize_protocol(raw);
    PASSTHROUGH_PROTOCOLS.contains(&norm.as_str())
}

/// 判断模型的协议集合是否**仅支持非对话透传协议**（有效协议非空，且不含任何 `CHAT_PROTOCOLS`）。
///
/// - 空列表（未携带协议元数据的旧自定义路由）返回 `false`（保留）；
/// - 同时含对话协议与透传协议的多能力模型返回 `false`（保留）；
/// - 仅含非对话协议（如 `["embeddings"]`、`["rerank"]`、`["systemone"]`）返回 `true`（从编程 Agent 列表中剔除）。
pub fn is_pure_passthrough_protocols<S: AsRef<str>>(protocols: &[S]) -> bool {
    let mut has_non_empty = false;
    for raw in protocols {
        let norm = normalize_protocol(raw.as_ref());
        if norm.is_empty() {
            continue;
        }
        has_non_empty = true;
        if CHAT_PROTOCOLS.contains(&norm.as_str()) {
            return false;
        }
    }
    has_non_empty
}

fn supported_api_to_protocol(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("/v1beta/")
        .or_else(|| lower.strip_prefix("v1beta/"))
        .or_else(|| lower.strip_prefix("/v1/"))
        .or_else(|| lower.strip_prefix("v1/"))
        .unwrap_or(lower.trim_start_matches('/'));
    match stripped {
        "chat.completions" | "chat_completions" | "chat/completions" | "chat" | "openai_chat"
        | "openai-chat" => Some("openai_chat"),
        "responses" | "openai_responses" | "openai-responses" => Some("openai_responses"),
        "messages" | "anthropic" => Some("anthropic"),
        "generatecontent" | "streamgeneratecontent" | "gemini" => Some("gemini"),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            Some("embeddings")
        }
        "rerank" | "reranking" | "openai_rerank" | "cohere_rerank" => Some("rerank"),
        "systemone" | "system_one" | "system-one" | "decisions" | "decision" | "jev" => {
            Some("systemone")
        }
        _ => None,
    }
}

pub(crate) fn provider_item_effective_protocols(
    entry: &ProviderModelsEntry,
    item: &ProviderModelItem,
) -> Vec<String> {
    let mut derived_from_apis = Vec::new();
    for api in &item.supported_apis {
        if let Some(proto) = supported_api_to_protocol(api)
            && !derived_from_apis.iter().any(|p| p == proto)
        {
            derived_from_apis.push(proto.to_string());
        }
    }
    if !derived_from_apis.is_empty() && is_pure_passthrough_protocols(&derived_from_apis) {
        return derived_from_apis;
    }

    let mut out = Vec::new();
    let source = if !item.protocols.is_empty() {
        &item.protocols
    } else {
        &entry.protocols
    };
    for raw in source {
        let norm = normalize_protocol(raw);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    for extra in derived_from_apis {
        if !out.contains(&extra) {
            out.push(extra);
        }
    }
    out
}

pub(crate) fn provider_item_is_pure_passthrough(
    entry: &ProviderModelsEntry,
    item: &ProviderModelItem,
) -> bool {
    let eff = provider_item_effective_protocols(entry, item);
    is_pure_passthrough_protocols(&eff)
}

fn extract_json_protocols(obj: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = obj.get("protocols").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let norm = normalize_protocol(s);
                if !norm.is_empty() && !out.contains(&norm) {
                    out.push(norm);
                }
            }
        }
    }
    if let Some(single) = obj.get("protocol").and_then(Value::as_str) {
        let norm = normalize_protocol(single);
        if !norm.is_empty() && !out.contains(&norm) {
            out.push(norm);
        }
    }
    out
}

/// 从 `router_settings` 与 `provider_models` 收集已知**仅支持非对话透传协议**的模型/路由/别名 ID。
pub(crate) fn collect_known_pure_passthrough_ids(
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
) -> BTreeSet<String> {
    let mut passthrough_ids = BTreeSet::new();
    let mut bare_has_chat: BTreeMap<String, bool> = BTreeMap::new();
    let mut pm_pair_passthrough: BTreeMap<(String, String), bool> = BTreeMap::new();

    if let Some(pm) = provider_models {
        for entry in &pm.providers {
            if entry.status == ProviderModelFetchStatus::Unconfigured {
                continue;
            }
            let prov_id = entry.provider_id.trim();
            for item in &entry.models {
                let mid = item.id.trim();
                if mid.is_empty() {
                    continue;
                }
                let pure_pass = provider_item_is_pure_passthrough(entry, item);
                pm_pair_passthrough.insert((prov_id.to_string(), mid.to_string()), pure_pass);
                if !item.enabled {
                    continue;
                }
                if pure_pass {
                    if !prov_id.is_empty() {
                        passthrough_ids.insert(format!("{prov_id}/{mid}"));
                    }
                    bare_has_chat.entry(mid.to_string()).or_insert(false);
                } else {
                    if !prov_id.is_empty() {
                        passthrough_ids.remove(&format!("{prov_id}/{mid}"));
                    }
                    bare_has_chat.insert(mid.to_string(), true);
                }
            }
        }
    }

    for (bare, has_chat) in &bare_has_chat {
        if !has_chat {
            passthrough_ids.insert(bare.clone());
        }
    }

    if let Some(settings) = router_settings {
        for route in settings
            .get("routes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = route
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let route_is_pure_pass = match route.get("candidates").and_then(Value::as_array) {
                Some(cands) if !cands.is_empty() => cands.iter().all(|c| {
                    let explicit = extract_json_protocols(c);
                    if !explicit.is_empty() {
                        return is_pure_passthrough_protocols(&explicit);
                    }
                    let prov = c
                        .get("provider")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default();
                    let up_model = c
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    if !prov.is_empty()
                        && let Some(&pure_pass) =
                            pm_pair_passthrough.get(&(prov.to_string(), up_model.to_string()))
                    {
                        return pure_pass;
                    }
                    false
                }),
                _ => {
                    let route_explicit = extract_json_protocols(route);
                    if !route_explicit.is_empty() {
                        is_pure_passthrough_protocols(&route_explicit)
                    } else {
                        passthrough_ids.contains(name)
                    }
                }
            };
            if route_is_pure_pass {
                passthrough_ids.insert(name.to_string());
            } else {
                passthrough_ids.remove(name);
            }
        }

        if let Some(aliases) = settings.get("aliases").and_then(Value::as_object) {
            for (raw_alias, val) in aliases {
                let alias = raw_alias.trim();
                let Some(target) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                if !alias.is_empty() && passthrough_ids.contains(target) {
                    passthrough_ids.insert(alias.to_string());
                }
            }
        }
    }

    passthrough_ids
}

/// 判断单条 `/v1/models` 条目是否仅支持非对话透传协议。
pub fn is_inference_model_pure_passthrough(
    item: &InferenceModelItem,
    known_passthrough_ids: &BTreeSet<String>,
) -> bool {
    if !item.protocols.is_empty() {
        return is_pure_passthrough_protocols(&item.protocols);
    }
    known_passthrough_ids.contains(item.id.trim())
}

/// 过滤实时 `/v1/models` 富模型列表，剔除仅支持非对话透传协议的模型。
pub(crate) fn filter_chat_live_models(
    live_items: &[InferenceModelItem],
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
) -> Vec<InferenceModelItem> {
    let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, provider_models);
    live_items
        .iter()
        .filter(|item| !is_inference_model_pure_passthrough(item, &passthrough_ids))
        .cloned()
        .collect()
}

/// 判断某条 `ProviderModelsEntry` 是否属于当前已配置凭据的供应商。
///
/// - `ProviderModelFetchStatus::Unconfigured` 一律视为未配置；
/// - 若传入了实时 `keypools` 快照，则必须存在至少一把密钥的非空 KeyPool。
pub(crate) fn is_provider_entry_configured(
    entry: &ProviderModelsEntry,
    keypools: Option<&[PoolStatus]>,
) -> bool {
    if entry.status == ProviderModelFetchStatus::Unconfigured {
        return false;
    }
    let Some(pools) = keypools else {
        return true;
    };
    let eff_pool = if entry.pool.trim().is_empty() {
        entry.provider_id.as_str()
    } else {
        entry.pool.trim()
    };
    pools.iter().any(|kp| {
        kp.plugin == entry.plugin_id
            && (kp.pool == eff_pool || kp.pool == entry.provider_id)
            && !kp.keys.is_empty()
    })
}

/// 合并运行中网关 `/v1/models` 列表与活跃路由设置，输出去重且确定有序的 `gateway.models`。
///
/// - 若 `router_settings` 声明了 `default_route`，仅当其仍存在于活跃模型列表（或离线回退列表）时将其置顶
///   （绝不把已被停用的 `default_route` 重新塞回 `gateway.models`）；
/// - 自动剔除指向已有本地路由组名的冗余短别名（如 `aliases.default -> MiniMax-M4`、`aliases.minimax -> MiniMax-M4`），
///   避免把网关侧兼容别名当作假模型污染 Agent 模型选择器；指向远端联邦节点（`<peer_id>/<model>`）或独立目标的别名仍原样保留；
/// - 当 `/v1/models` 为空时，自动回退读取 `routes[].name`、非冗余 `aliases` 键与 `models[]`。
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

    let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, None);

    let default_route = router_settings
        .and_then(|s| s.get("default_route"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !passthrough_ids.contains(*s));

    let mut route_names = BTreeSet::new();
    let mut redundant_aliases = BTreeSet::new();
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
                route_names.insert(name.to_string());
                if !passthrough_ids.contains(name) {
                    fallback.push(name.to_string());
                }
            }
        }
        if let Some(aliases) = settings.get("aliases").and_then(Value::as_object) {
            let mut alias_pairs: Vec<(&str, Option<&str>)> = aliases
                .iter()
                .filter_map(|(k, v)| {
                    let key = k.trim();
                    (!key.is_empty()).then_some((key, v.as_str().map(str::trim)))
                })
                .collect();
            alias_pairs.sort_unstable_by_key(|(k, _)| *k);
            for (alias, target) in alias_pairs {
                if passthrough_ids.contains(alias)
                    || target.is_some_and(|t| passthrough_ids.contains(t))
                {
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                let points_to_existing_route = target.is_some_and(|t| route_names.contains(t));
                if points_to_existing_route && default_route != Some(alias) {
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                fallback.push(alias.to_string());
            }
        }
        for model in settings
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = model
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !passthrough_ids.contains(*s))
            {
                fallback.push(id.to_string());
            }
        }
    }

    if let Some(def) = default_route
        && ((live_models.is_empty() && (fallback.is_empty() || fallback.iter().any(|m| m == def)))
            || live_models
                .iter()
                .any(|m| m.trim() == def && !passthrough_ids.contains(m.trim())))
    {
        push(def);
    }

    if !live_models.is_empty() {
        for m in live_models {
            let trimmed = m.trim();
            if redundant_aliases.contains(trimmed) || passthrough_ids.contains(trimmed) {
                continue;
            }
            push(trimmed);
        }
    } else {
        for m in &fallback {
            if !passthrough_ids.contains(m.as_str()) {
                push(m);
            }
        }
    }

    out
}

/// 合并实时 `/v1/models` 结果（区分明确成功返回空列表 vs 网络/未鉴权回退）与过滤后的路由/供应商目录。
pub(crate) fn merge_live_or_fallback_models(
    live_models: Option<&[String]>,
    router_settings: Option<&Value>,
    provider_models: Option<&ProviderModelsResponse>,
) -> Vec<String> {
    if let Some(live) = live_models {
        let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, provider_models);
        let filtered_live: Vec<String> = live
            .iter()
            .filter(|id| !passthrough_ids.contains(id.trim()))
            .cloned()
            .collect();
        if filtered_live.is_empty() {
            return Vec::new();
        }
        return merge_gateway_models(&filtered_live, router_settings);
    }
    if let Some(pm) = provider_models {
        let empty = Value::Null;
        let (_, filtered) = available_agent_models(router_settings.unwrap_or(&empty), pm);
        return filtered;
    }
    merge_gateway_models(&[], router_settings)
}

/// 应用单个 Agent 指定的默认模型：若已配置非空 `default_model`，将其置顶到模型列表第 0 项
/// （如原列表不存在则前置追加），使所有 Agent 插件（OpenCode / Claude / Codex / Pi / Dsh / Zed）
/// 自动将该模型写入各自的默认模型字段，且不影响网关全局 `default_route`。
pub fn apply_agent_default_model(
    mut models: Vec<String>,
    default_model: Option<&str>,
) -> Vec<String> {
    let Some(preferred) = default_model.map(str::trim).filter(|s| !s.is_empty()) else {
        return models;
    };
    if let Some(pos) = models.iter().position(|m| m == preferred) {
        if pos > 0 {
            let item = models.remove(pos);
            models.insert(0, item);
        }
    } else {
        models.insert(0, preferred.to_string());
    }
    models
}

/// 聚合可供桌面端「Agent 接入」选择的 ZenPie 模型列表，返回 `(网关默认模型, 去重有序候选模型列表)`。
///
/// 排序优先级：`router-core` 的 `default_route` > 活跃 `routes[].name` > 非冗余别名（如对等联邦节点别名）
/// > 已配置供应商目录中已启用的模型；严格剔除已停用模型、未配置供应商对应的陈旧路由以及指向本机既有路由的冗余别名。
pub fn available_agent_models(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
) -> (Option<String>, Vec<String>) {
    available_agent_models_with_keypools(router_settings, provider_models, None)
}

/// 与 [`available_agent_models`] 相同，支持附加实时 `keypools` 快照进一步拦截未配置凭据的供应商。
pub(crate) fn available_agent_models_with_keypools(
    router_settings: &Value,
    provider_models: &ProviderModelsResponse,
    keypools: Option<&[PoolStatus]>,
) -> (Option<String>, Vec<String>) {
    let raw_default = router_settings
        .get("default_route")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let has_catalog = !provider_models.providers.is_empty();
    let mut entries_by_pair: BTreeMap<(&str, &str), &ProviderModelsEntry> = BTreeMap::new();
    let mut entries_by_provider: BTreeMap<&str, Vec<&ProviderModelsEntry>> = BTreeMap::new();
    let mut known_model_enabled: BTreeMap<&str, bool> = BTreeMap::new();

    for entry in &provider_models.providers {
        entries_by_pair.insert(
            (entry.plugin_id.as_str(), entry.provider_id.as_str()),
            entry,
        );
        entries_by_provider
            .entry(entry.provider_id.as_str())
            .or_default()
            .push(entry);
        let configured = is_provider_entry_configured(entry, keypools);
        for item in &entry.models {
            let id = item.id.trim();
            if id.is_empty() {
                continue;
            }
            let active =
                configured && item.enabled && !provider_item_is_pure_passthrough(entry, item);
            let slot = known_model_enabled.entry(id).or_insert(false);
            if active {
                *slot = true;
            }
        }
    }

    let candidate_is_active = |cand: &Value, route_name: &str, auto_discovered: bool| -> bool {
        let explicit_protos = extract_json_protocols(cand);
        if is_pure_passthrough_protocols(&explicit_protos) {
            return false;
        }
        let is_peer = cand.get("target").and_then(Value::as_str) == Some("peer")
            || cand.get("plugin").and_then(Value::as_str) == Some("peer");
        if is_peer {
            return true;
        }
        let plugin = cand
            .get("plugin")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let provider = cand
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if provider.is_empty() {
            return false;
        }
        let up_model = cand
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(route_name);

        let matched_entry: Option<&ProviderModelsEntry> = if !plugin.is_empty() {
            entries_by_pair.get(&(plugin, provider)).copied()
        } else {
            entries_by_provider
                .get(provider)
                .and_then(|list| list.first().copied())
        };

        if let Some(entry) = matched_entry {
            if !is_provider_entry_configured(entry, keypools) {
                return false;
            }
            if let Some(item) = entry.models.iter().find(|m| m.id.trim() == up_model) {
                if !item.enabled {
                    return false;
                }
                if explicit_protos.is_empty() && provider_item_is_pure_passthrough(entry, item) {
                    return false;
                }
                return true;
            }
            if entry.selection_mode.eq_ignore_ascii_case("allowlist") {
                return false;
            }
            if auto_discovered
                && entry.status == ProviderModelFetchStatus::Ok
                && !entry.models.is_empty()
            {
                return false;
            }
            if explicit_protos.is_empty() && is_pure_passthrough_protocols(&entry.protocols) {
                return false;
            }
            return true;
        }

        if has_catalog {
            // Gateway already provided configured provider catalogs; a local candidate whose
            // provider is absent from the configured catalog belongs to an unconfigured provider.
            return false;
        }
        if let Some(pools) = keypools
            && !plugin.is_empty()
        {
            let pool = cand
                .get("pool")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(provider);
            return pools.iter().any(|kp| {
                kp.plugin == plugin
                    && (kp.pool == pool || kp.pool == provider)
                    && !kp.keys.is_empty()
            });
        }
        true
    };

    let mut all_route_names = BTreeSet::new();
    let mut active_route_names = BTreeSet::new();
    let mut active_routes = Vec::new();
    let mut redundant_aliases = BTreeSet::new();
    let mut active_aliases = Vec::new();

    if let Some(obj) = router_settings.as_object() {
        for route in obj
            .get("routes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = route.get("name").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            all_route_names.insert(name.to_string());
            let auto_discovered = route
                .get("auto_discovered")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_active = match route.get("candidates").and_then(Value::as_array) {
                Some(cands) if !cands.is_empty() => cands
                    .iter()
                    .any(|c| candidate_is_active(c, name, auto_discovered)),
                _ => {
                    let route_protos = extract_json_protocols(route);
                    !is_pure_passthrough_protocols(&route_protos)
                        && known_model_enabled.get(name).copied().unwrap_or(true)
                }
            };
            if is_active {
                active_route_names.insert(name.to_string());
                active_routes.push(name.to_string());
            }
        }
        if let Some(aliases) = obj.get("aliases").and_then(Value::as_object) {
            let mut pairs: Vec<(&str, Option<&str>)> = aliases
                .iter()
                .filter_map(|(k, v)| {
                    let alias = k.trim();
                    (!alias.is_empty()).then_some((alias, v.as_str().map(str::trim)))
                })
                .collect();
            pairs.sort_unstable_by_key(|(k, _)| *k);
            for (alias, target) in pairs {
                let target_is_local_route = target.is_some_and(|t| all_route_names.contains(t));
                if target_is_local_route {
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                let target_disabled = target.is_some_and(|t| {
                    if let Some(&enabled) = known_model_enabled.get(t) {
                        return !enabled;
                    }
                    if let Some((prefix, rest)) = t.split_once('/')
                        && let Some(entries) = entries_by_provider.get(prefix)
                    {
                        return !entries.iter().any(|entry| {
                            is_provider_entry_configured(entry, keypools)
                                && entry.models.iter().any(|m| {
                                    m.id.trim() == rest
                                        && m.enabled
                                        && !provider_item_is_pure_passthrough(entry, m)
                                })
                        });
                    }
                    false
                });
                if target_disabled {
                    redundant_aliases.insert(alias.to_string());
                    continue;
                }
                active_aliases.push(alias.to_string());
            }
        }
    }

    let default_is_active = |def: &str| -> bool {
        if all_route_names.contains(def) {
            return active_route_names.contains(def);
        }
        if let Some(&enabled) = known_model_enabled.get(def) {
            return enabled;
        }
        if let Some((prefix, rest)) = def.split_once('/')
            && let Some(entries) = entries_by_provider.get(prefix)
        {
            return entries.iter().any(|entry| {
                is_provider_entry_configured(entry, keypools)
                    && entry.models.iter().any(|m| {
                        m.id.trim() == rest
                            && m.enabled
                            && !provider_item_is_pure_passthrough(entry, m)
                    })
            });
        }
        !has_catalog || active_aliases.iter().any(|a| a == def)
    };

    let gateway_default = raw_default.filter(|def| default_is_active(def));

    let mut seen = BTreeSet::new();
    let mut models = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            models.push(trimmed.to_string());
        }
    };

    if let Some(def) = gateway_default.as_deref() {
        push(def);
    }
    for name in &active_routes {
        push(name);
    }
    for alias in &active_aliases {
        push(alias);
    }

    for entry in &provider_models.providers {
        if !is_provider_entry_configured(entry, keypools) {
            continue;
        }
        for item in &entry.models {
            if !item.enabled || provider_item_is_pure_passthrough(entry, item) {
                continue;
            }
            let id = item.id.trim();
            if !id.is_empty() && !redundant_aliases.contains(id) {
                push(id);
            }
        }
    }

    (gateway_default, models)
}

fn format_model_display_name(
    model_id: &str,
    provider_id: Option<&str>,
    provider_label: Option<&str>,
) -> Option<String> {
    let label = provider_label.map(str::trim).filter(|s| !s.is_empty())?;
    let base = match provider_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(pid) => model_id
            .strip_prefix(&format!("{pid}/"))
            .filter(|rest| !rest.is_empty())
            .unwrap_or(model_id),
        None => model_id,
    };
    Some(format!("{base} ({label})"))
}

/// 为有序 `models` 列表组装富元数据 `gateway.model_details`（供应商展示名、裁剪后上下文上限、输出上限、思考强度）。
///
/// 优先使用运行中网关 `/v1/models` 返回的富条目，缺失时回退结合 `router_settings` 与 `provider_models`，
/// 并统一应用 `ModelPolicyDto::cap_context(agent_id, native)`（绝不放大更小的模型）。
pub fn build_agent_model_details(
    models: &[String],
    live_items: &[InferenceModelItem],
    provider_models: Option<&ProviderModelsResponse>,
    router_settings: Option<&Value>,
    model_policy: Option<&ModelPolicyDto>,
    agent_id: Option<&str>,
) -> Vec<AgentModelDetail> {
    let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, provider_models);
    let live_by_id: BTreeMap<&str, &InferenceModelItem> = live_items
        .iter()
        .map(|item| (item.id.as_str(), item))
        .collect();

    let mut provider_labels: BTreeMap<&str, String> = BTreeMap::new();
    let mut pm_by_provider_model: BTreeMap<
        (&str, &str),
        (&str, &str, &zenpie_api::ProviderModelItem),
    > = BTreeMap::new();
    let mut pm_by_bare: BTreeMap<&str, Vec<(&str, &str, &zenpie_api::ProviderModelItem)>> =
        BTreeMap::new();
    if let Some(pm) = provider_models {
        for entry in &pm.providers {
            if entry.status == ProviderModelFetchStatus::Unconfigured {
                continue;
            }
            let lbl = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            provider_labels
                .entry(entry.provider_id.as_str())
                .or_insert_with(|| lbl.clone());
            for item in &entry.models {
                if !item.enabled || provider_item_is_pure_passthrough(entry, item) {
                    continue;
                }
                pm_by_provider_model.insert(
                    (entry.provider_id.as_str(), item.id.as_str()),
                    (entry.provider_id.as_str(), entry.label.as_str(), item),
                );
                pm_by_bare.entry(item.id.as_str()).or_default().push((
                    entry.provider_id.as_str(),
                    entry.label.as_str(),
                    item,
                ));
            }
        }
    }

    let mut route_candidates: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    if let Some(routes) = router_settings
        .and_then(|s| s.get("routes"))
        .and_then(Value::as_array)
    {
        for r in routes {
            let Some(name) = r.get("name").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let cands: Vec<(String, String)> = r
                .get("candidates")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let prov = c.get("provider").and_then(Value::as_str)?.trim();
                    if prov.is_empty() {
                        return None;
                    }
                    let up = c
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    Some((prov.to_string(), up.to_string()))
                })
                .collect();
            if !cands.is_empty() {
                route_candidates.insert(name.to_string(), cands);
            }
        }
    }

    let apply_cap = |native: Option<u64>| -> Option<u64> {
        match model_policy {
            Some(p) => p.cap_context(agent_id, native),
            None => native,
        }
    };

    models
        .iter()
        .filter(|raw| {
            let id = raw.trim();
            if id.is_empty() {
                return false;
            }
            if let Some(live) = live_by_id.get(id) {
                return !is_inference_model_pure_passthrough(live, &passthrough_ids);
            }
            !passthrough_ids.contains(id)
        })
        .map(|id| {
            let id = id.trim();
            if let Some(live) = live_by_id.get(id) {
                let (provider, provider_label) = if !live.providers.is_empty() {
                    let first_prov = live.providers[0].provider.clone();
                    let labels: Vec<String> = live
                        .providers
                        .iter()
                        .map(|p| {
                            if !p.label.trim().is_empty() {
                                p.label.clone()
                            } else {
                                p.provider.clone()
                            }
                        })
                        .collect();
                    (Some(first_prov), Some(labels.join(" → ")))
                } else if let Some(peer) = live.owned_by.strip_prefix("peer:") {
                    (Some(live.owned_by.clone()), Some(format!("Peer: {peer}")))
                } else if !live.owned_by.is_empty() && live.owned_by != "zenpie" {
                    (Some(live.owned_by.clone()), Some(live.owned_by.clone()))
                } else {
                    (None, None)
                };
                let native_ctx = live.limit.as_ref().and_then(|l| l.context);
                let max_output = live.limit.as_ref().and_then(|l| l.output);
                let display_name =
                    format_model_display_name(id, provider.as_deref(), provider_label.as_deref());
                let supports_images =
                    live.providers
                        .iter()
                        .find_map(|p| {
                            let up_id = id.strip_prefix(&format!("{}/", p.provider)).unwrap_or(id);
                            pm_by_provider_model
                                .get(&(p.provider.as_str(), up_id))
                                .or_else(|| pm_by_provider_model.get(&(p.provider.as_str(), id)))
                                .and_then(|(_, _, item)| {
                                    capabilities_supports_images(&item.capabilities)
                                })
                        })
                        .or_else(|| {
                            id.split_once('/').and_then(|(prefix, rest)| {
                                pm_by_provider_model.get(&(prefix, rest)).and_then(
                                    |(_, _, item)| capabilities_supports_images(&item.capabilities),
                                )
                            })
                        })
                        .or_else(|| {
                            pm_by_bare.get(id).and_then(|matches| {
                                matches.iter().find_map(|(_, _, item)| {
                                    capabilities_supports_images(&item.capabilities)
                                })
                            })
                        });
                return AgentModelDetail {
                    id: id.to_string(),
                    display_name,
                    provider,
                    provider_label,
                    max_tokens: apply_cap(native_ctx),
                    max_output_tokens: max_output,
                    reasoning_efforts: live.reasoning_efforts.clone(),
                    supports_images,
                };
            }

            // Fallback: inspect provider-qualified `{provider_id}/{model_id}` in provider_models
            if let Some((prefix, rest)) = id.split_once('/')
                && let Some((prov_id, lbl_raw, item)) = pm_by_provider_model.get(&(prefix, rest))
            {
                let lbl = if lbl_raw.trim().is_empty() {
                    (*prov_id).to_string()
                } else {
                    (*lbl_raw).to_string()
                };
                let display_name = format_model_display_name(id, Some(prov_id), Some(&lbl));
                return AgentModelDetail {
                    id: id.to_string(),
                    display_name,
                    provider: Some((*prov_id).to_string()),
                    provider_label: Some(lbl),
                    max_tokens: apply_cap(item.limit.as_ref().and_then(|l| l.context)),
                    max_output_tokens: item.limit.as_ref().and_then(|l| l.output),
                    reasoning_efforts: item.reasoning_efforts.clone(),
                    supports_images: capabilities_supports_images(&item.capabilities),
                };
            }

            // Fallback: router_settings candidates -> provider_models lookup
            if let Some(cands) = route_candidates.get(id) {
                let first_prov = cands[0].0.clone();
                let mut labels = Vec::new();
                let mut native_ctx = None;
                let mut max_output = None;
                let mut efforts = Vec::new();
                let mut supports_images: Option<bool> = None;
                for (prov, up_model) in cands {
                    let lbl = provider_labels
                        .get(prov.as_str())
                        .cloned()
                        .unwrap_or_else(|| prov.clone());
                    if !labels.contains(&lbl) {
                        labels.push(lbl);
                    }
                    if let Some((_, _, item)) =
                        pm_by_provider_model.get(&(prov.as_str(), up_model.as_str()))
                    {
                        if native_ctx.is_none() {
                            native_ctx = item.limit.as_ref().and_then(|l| l.context);
                        }
                        if max_output.is_none() {
                            max_output = item.limit.as_ref().and_then(|l| l.output);
                        }
                        for e in &item.reasoning_efforts {
                            if !efforts.contains(e) {
                                efforts.push(e.clone());
                            }
                        }
                        match capabilities_supports_images(&item.capabilities) {
                            Some(true) => supports_images = Some(true),
                            Some(false) if supports_images.is_none() => {
                                supports_images = Some(false);
                            }
                            _ => {}
                        }
                    }
                }
                let combined_label = labels.join(" → ");
                let display_name =
                    format_model_display_name(id, Some(&first_prov), Some(&combined_label));
                return AgentModelDetail {
                    id: id.to_string(),
                    display_name,
                    provider: Some(first_prov),
                    provider_label: Some(combined_label),
                    max_tokens: apply_cap(native_ctx),
                    max_output_tokens: max_output,
                    reasoning_efforts: efforts,
                    supports_images,
                };
            }

            // Fallback: bare model ID in provider_models
            if let Some(matches) = pm_by_bare.get(id)
                && let Some((prov_id, lbl_raw, item)) = matches.first()
            {
                let lbl = if lbl_raw.trim().is_empty() {
                    (*prov_id).to_string()
                } else {
                    (*lbl_raw).to_string()
                };
                let display_name = format_model_display_name(id, Some(prov_id), Some(&lbl));
                return AgentModelDetail {
                    id: id.to_string(),
                    display_name,
                    provider: Some((*prov_id).to_string()),
                    provider_label: Some(lbl),
                    max_tokens: apply_cap(item.limit.as_ref().and_then(|l| l.context)),
                    max_output_tokens: item.limit.as_ref().and_then(|l| l.output),
                    reasoning_efforts: item.reasoning_efforts.clone(),
                    supports_images: capabilities_supports_images(&item.capabilities),
                };
            }

            AgentModelDetail {
                id: id.to_string(),
                ..AgentModelDetail::default()
            }
        })
        .collect()
}

/// Return the highest active thinking effort level supported by a model.
///
/// Ranking: `max` > `xhigh` > `high` > `medium` > `low` > `minimal`, ignoring `off` / `none`.
/// Falls back to the last non-off custom token when no standard tier is present.
pub fn highest_supported_effort(efforts: &[String]) -> Option<&str> {
    const RANKED: [&str; 6] = ["max", "xhigh", "high", "medium", "low", "minimal"];
    for target in RANKED {
        if let Some(found) = efforts
            .iter()
            .find(|e| e.trim().eq_ignore_ascii_case(target))
        {
            return Some(found.trim());
        }
    }
    efforts.iter().rev().map(|e| e.trim()).find(|e| {
        !e.is_empty()
            && !e.eq_ignore_ascii_case("off")
            && !e.eq_ignore_ascii_case("none")
            && !e.eq_ignore_ascii_case("default")
    })
}

/// Canonical reasoning effort ladder ordered from lowest to highest intensity (matches `zenpied`).
const CANONICAL_EFFORT_ORDER: &[&str] = &[
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

fn effort_rank(level: &str) -> Option<usize> {
    CANONICAL_EFFORT_ORDER.iter().position(|&e| e == level)
}

/// Clamp `desired` effort onto the nearest supported level in `efforts`.
///
/// Exact match wins first, then `"off"` <-> `"none"` equivalence, then minimum distance along
/// [`CANONICAL_EFFORT_ORDER`] with ties preferring the lower (safer) effort level.
fn clamp_effort_nearest(desired: &str, efforts: &[String]) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    let norm = desired.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "default" {
        return None;
    }
    if let Some(matched) = efforts
        .iter()
        .find(|e| e.trim().eq_ignore_ascii_case(&norm))
    {
        return Some(matched.trim().to_string());
    }
    if norm == "off"
        && let Some(matched) = efforts
            .iter()
            .find(|e| e.trim().eq_ignore_ascii_case("none"))
    {
        return Some(matched.trim().to_string());
    }
    if norm == "none"
        && let Some(matched) = efforts
            .iter()
            .find(|e| e.trim().eq_ignore_ascii_case("off"))
    {
        return Some(matched.trim().to_string());
    }
    let want_rank = effort_rank(&norm)?;
    let mut best: Option<(usize, usize, &str)> = None;
    for candidate in efforts {
        let trimmed = candidate.trim();
        let cand_lower = trimmed.to_ascii_lowercase();
        let Some(rank) = effort_rank(&cand_lower) else {
            continue;
        };
        let dist = want_rank.abs_diff(rank);
        match best {
            None => best = Some((dist, rank, trimmed)),
            Some((best_dist, best_rank, _))
                if dist < best_dist || (dist == best_dist && rank < best_rank) =>
            {
                best = Some((dist, rank, trimmed));
            }
            _ => {}
        }
    }
    best.map(|(_, _, s)| s.to_string())
}

/// Reconcile a saved thinking effort against a target model's supported `efforts`.
///
/// - Non-reasoning model (`efforts.is_empty()`): returns `None`.
/// - Explicit choice: exact match -> `"off"`/`"none"` equivalence -> nearest supported effort
///   (tie-breaks to the lower level) instead of silently jumping to the highest tier.
/// - Missing (`None`, blank, or `"default"`) or unrecognized custom token: defaults to
///   [`highest_supported_effort(efforts)`].
pub fn reconcile_effort_for_model(current: Option<&str>, efforts: &[String]) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    if let Some(cur) = current
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        && let Some(clamped) = clamp_effort_nearest(cur, efforts)
    {
        return Some(clamped);
    }
    highest_supported_effort(efforts).map(ToString::to_string)
}

/// Resolve the effective thinking effort for an agent against a model's real supported `efforts`.
///
/// Precedence:
/// 1. Explicit per-agent `policy_effort` (clamped to the nearest level in `efforts`)
/// 2. Gateway `gateway_effort` (`model_policy.reasoning_effort_for_agent`, clamped to nearest)
/// 3. Highest supported effort for the model ([`highest_supported_effort`])
///
/// Always returns `None` when `efforts` is empty (non-reasoning model).
pub fn resolve_effective_agent_effort(
    policy_effort: Option<&str>,
    gateway_effort: Option<&str>,
    efforts: &[String],
) -> Option<String> {
    if efforts.is_empty() {
        return None;
    }
    for candidate in [policy_effort, gateway_effort] {
        if let Some(cur) = candidate
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
            && let Some(clamped) = clamp_effort_nearest(cur, efforts)
        {
            return Some(clamped);
        }
    }
    highest_supported_effort(efforts).map(ToString::to_string)
}

/// Resolve the active model's effective thinking effort to emit in `plan-sync`.
///
/// Inspects the active (index 0) model's real `reasoning_efforts` from `model_details`:
/// - Non-reasoning or unknown active model (`reasoning_efforts.is_empty()`): returns `None`.
/// - Reasoning active model: follows explicit `policy.reasoning_effort` -> gateway `model_policy`
///   -> [`highest_supported_effort`] by default.
pub fn resolve_sync_reasoning_effort(
    model_details: &[AgentModelDetail],
    policy: &AgentSyncPolicy,
    model_policy: Option<&ModelPolicyDto>,
    agent_id: &str,
) -> Option<String> {
    let active_efforts = model_details
        .first()
        .map(|d| d.reasoning_efforts.as_slice())
        .unwrap_or(&[]);
    let gateway_effort = model_policy.and_then(|p| p.reasoning_effort_for_agent(Some(agent_id)));
    resolve_effective_agent_effort(
        policy.reasoning_effort.as_deref(),
        gateway_effort,
        active_efforts,
    )
}

/// 构造符合全部官方 `agent-*` 插件（`zenpie_plugins_kit::agent::plan`）的 `plan-sync` 输入 JSON（合并共管全维度默认）。
pub fn build_agent_sync_input(
    base_url: &str,
    api_key: Option<&str>,
    models: &[String],
    rules: Option<&str>,
    skills: &[Value],
) -> Value {
    build_agent_sync_input_with_policy(
        base_url,
        api_key,
        models,
        rules,
        skills,
        &[],
        &[],
        &AgentSyncPolicy::default(),
    )
}

/// 按单个 Agent 的 [`AgentSyncPolicy`] 构造 `plan-sync` 输入 JSON（含接管模式、维度开关与待清理技能列表）。
#[allow(clippy::too_many_arguments)]
pub fn build_agent_sync_input_with_policy(
    base_url: &str,
    api_key: Option<&str>,
    models: &[String],
    rules: Option<&str>,
    skills: &[Value],
    remove_skills: &[String],
    prune_files: &[String],
    policy: &AgentSyncPolicy,
) -> Value {
    build_agent_sync_input_with_details(
        base_url,
        api_key,
        models,
        &[],
        policy.reasoning_effort.as_deref(),
        rules,
        skills,
        remove_skills,
        prune_files,
        policy,
    )
}

/// 按单个 Agent 的 [`AgentSyncPolicy`] 与富模型元数据构造 `plan-sync` 输入 JSON：
/// 同时写入兼容旧版 1.0 插件的 `gateway.models` 与新版 `gateway.model_details` + `gateway.reasoning_effort`。
#[allow(clippy::too_many_arguments)]
pub fn build_agent_sync_input_with_details(
    base_url: &str,
    api_key: Option<&str>,
    models: &[String],
    model_details: &[AgentModelDetail],
    reasoning_effort: Option<&str>,
    rules: Option<&str>,
    skills: &[Value],
    remove_skills: &[String],
    prune_files: &[String],
    policy: &AgentSyncPolicy,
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
    if !model_details.is_empty()
        && let Ok(details_val) = serde_json::to_value(model_details)
    {
        gateway.insert("model_details".into(), details_val);
    }
    let effective_effort = if let Some(active) = model_details.first() {
        reconcile_effort_for_model(reasoning_effort, &active.reasoning_efforts)
    } else {
        reasoning_effort
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
            .map(str::to_string)
    };
    if let Some(effort) = effective_effort {
        gateway.insert(
            "reasoning_effort".into(),
            Value::String(effort.to_ascii_lowercase()),
        );
    }

    let mut root = Map::new();
    root.insert("scope".into(), Value::String("global".into()));
    if policy.mode == AgentOwnershipMode::FullTakeover {
        root.insert("mode".into(), Value::String("full_takeover".into()));
    }
    if !policy.sync_models {
        root.insert("sync_models".into(), Value::Bool(false));
    }
    if !policy.sync_mcp {
        root.insert("sync_mcp".into(), Value::Bool(false));
    }
    root.insert("gateway".into(), Value::Object(gateway));
    if policy.sync_rules
        && let Some(body) = rules.filter(|r| !r.trim().is_empty())
    {
        root.insert("rules".into(), Value::String(body.to_string()));
    }
    if policy.sync_skills {
        if !skills.is_empty() {
            root.insert("skills".into(), Value::Array(skills.to_vec()));
        }
        if !remove_skills.is_empty() {
            root.insert(
                "remove_skills".into(),
                Value::Array(remove_skills.iter().cloned().map(Value::String).collect()),
            );
        }
        if policy.mode == AgentOwnershipMode::FullTakeover && !prune_files.is_empty() {
            root.insert(
                "prune_files".into(),
                Value::Array(prune_files.iter().cloned().map(Value::String).collect()),
            );
        }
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
    if let Ok(plugins) = admin.plugins().await
        && let Some(router_id) = plugins
            .into_iter()
            .find(|p| {
                matches!(p.state, PluginState::Active { .. })
                    && p.slots.iter().any(|s| s.slot == "router")
            })
            .map(|p| p.id)
        && let Ok(val) = admin.settings(&router_id, "default").await
    {
        return Some(val);
    }
    admin
        .router_config()
        .await
        .ok()
        .and_then(|cfg| serde_json::to_value(cfg).ok())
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
    plan_agent_sync_with_options(
        admin,
        host,
        config_dir,
        data_dir,
        inference_url,
        plugin_id,
        AgentSyncOptions::default(),
    )
    .await
}

/// 带同步选项的端到端 `plan-sync`（支持按 Agent 开关是否同步全局 `AGENTS.md`）。
pub async fn plan_agent_sync_with_options(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    options: AgentSyncOptions,
) -> Result<Preview, String> {
    let store = AgentKeyStore::in_data_dir(data_dir);
    plan_agent_sync_with_store_options(
        admin,
        host,
        config_dir,
        &store,
        inference_url,
        plugin_id,
        options,
    )
    .await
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
    plan_agent_sync_with_store_options(
        admin,
        host,
        config_dir,
        store,
        inference_url,
        plugin_id,
        AgentSyncOptions::default(),
    )
    .await
}

/// 带完整 [`AgentSyncPolicy`] 的端到端 `plan-sync`（生产路径：自动解析当前用户主目录用于检测受管/私有技能）。
pub async fn plan_agent_sync_with_policy(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
) -> Result<Preview, String> {
    let store = AgentKeyStore::in_data_dir(data_dir);
    let home = zenpie_x::dirs::home_dir();
    let os_config = home.as_deref().map(default_os_config_dir);
    plan_agent_sync_with_store_policy(
        admin,
        host,
        config_dir,
        &store,
        inference_url,
        plugin_id,
        policy,
        home.as_deref(),
        os_config.as_deref(),
    )
    .await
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

fn format_host_plan_error(err: zenpie_agent::HostError) -> String {
    match err {
        zenpie_agent::HostError::NotReady { id, state } => {
            if state == "Inactive" {
                format!("插件 {id} 尚未启用，请在卡片右上角点击「启用插件」后再预览 Diff")
            } else if state.starts_with("PendingConfirmation") {
                format!("插件 {id} 待确认信任，请前往「插件中心」点击「确认信任」后再预览 Diff")
            } else {
                format!("插件 {id} 未就绪（{state}），请前往「插件中心」检查状态或重新安装")
            }
        }
        other => other.to_string(),
    }
}

/// 生成「解绑 ZenPie」预览（用于私有保留模式下干净撤回 ZenPie 写入的键、受管区块与受管技能，保留所有用户私有配置）。
pub async fn plan_agent_unsync(
    host: &LocalHost,
    plugin_id: &str,
    user_home: Option<&Path>,
    os_config_dir: Option<&Path>,
) -> Result<Preview, String> {
    let agent_id = resolve_agent_id(host, plugin_id).await;
    let plugins_dir = host.dirs().plugins();
    let managed_skills = match (user_home, os_config_dir) {
        (Some(h), Some(c)) => {
            inspect_agent_private_state_in_dirs(&plugins_dir, plugin_id, h, c).managed_skill_names
        }
        _ => inspect_agent_private_state(&plugins_dir, plugin_id).managed_skill_names,
    };
    let input = build_agent_unsync_input("global", &managed_skills);
    host.plan_unsync(plugin_id, &agent_id, input)
        .await
        .map_err(format_host_plan_error)
}

/// 指定 [`AgentKeyStore`] 与 [`AgentSyncOptions`] 执行 `plan-sync`。
pub async fn plan_agent_sync_with_store_options(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    store: &AgentKeyStore,
    inference_url: &str,
    plugin_id: &str,
    options: AgentSyncOptions,
) -> Result<Preview, String> {
    let policy = AgentSyncPolicy {
        sync_rules: options.include_rules,
        ..AgentSyncPolicy::default()
    };
    plan_agent_sync_with_store_policy(
        admin,
        host,
        config_dir,
        store,
        inference_url,
        plugin_id,
        &policy,
        None,
        None,
    )
    .await
}

/// 指定 [`AgentKeyStore`]、[`AgentSyncPolicy`] 与可选沙箱主目录执行 `plan-sync`（供无头 E2E 完整验证私有/合并/全权接管）。
#[allow(clippy::too_many_arguments)]
pub async fn plan_agent_sync_with_store_policy(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    store: &AgentKeyStore,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
    user_home: Option<&Path>,
    os_config_dir: Option<&Path>,
) -> Result<Preview, String> {
    if policy.mode == AgentOwnershipMode::Private {
        return Err(format!(
            "{plugin_id} 当前设为「私有保留」模式：ZenPie 不会写入其配置（可切为「合并共管 / 全权接管」，或点击「预览解绑」撤回旧条目）"
        ));
    }

    let agent_id = resolve_agent_id(host, plugin_id).await;
    let api_key = if policy.sync_models || policy.sync_mcp {
        Some(ensure_agent_api_key(admin, store, &agent_id).await?)
    } else {
        None
    };

    let (models, model_details, effective_effort) = if policy.sync_models {
        let router_settings = load_router_settings(admin).await;
        let provider_models = admin.provider_models().await.ok();
        let model_policy = admin.model_policy().await.ok();
        let live_detailed_res = match api_key.as_deref() {
            Some(key) => admin
                .inference_models_detailed(inference_url, key)
                .await
                .ok(),
            None => None,
        };
        let passthrough_ids =
            collect_known_pure_passthrough_ids(router_settings.as_ref(), provider_models.as_ref());
        let mut live_passthrough_ids = BTreeSet::new();
        if let Some(items) = live_detailed_res.as_ref() {
            for item in items {
                if is_inference_model_pure_passthrough(item, &passthrough_ids) {
                    live_passthrough_ids.insert(item.id.trim().to_string());
                }
            }
        }
        let filtered_live_detailed: Option<Vec<InferenceModelItem>> =
            live_detailed_res.as_deref().map(|items| {
                filter_chat_live_models(items, router_settings.as_ref(), provider_models.as_ref())
            });
        let live_ids: Option<Vec<String>> = filtered_live_detailed
            .as_ref()
            .map(|items| items.iter().map(|m| m.id.clone()).collect());
        let merged = merge_live_or_fallback_models(
            live_ids.as_deref(),
            router_settings.as_ref(),
            provider_models.as_ref(),
        );
        let preferred_default = policy.default_model.as_deref().filter(|def| {
            let trimmed = def.trim();
            !trimmed.is_empty()
                && !passthrough_ids.contains(trimmed)
                && !live_passthrough_ids.contains(trimmed)
        });
        let ordered = apply_agent_default_model(merged, preferred_default);
        let live_detailed = filtered_live_detailed.unwrap_or_default();
        let details = build_agent_model_details(
            &ordered,
            &live_detailed,
            provider_models.as_ref(),
            router_settings.as_ref(),
            model_policy.as_ref(),
            Some(&agent_id),
        );
        let effort =
            resolve_sync_reasoning_effort(&details, policy, model_policy.as_ref(), &agent_id);
        (ordered, details, effort)
    } else {
        (Vec::new(), Vec::new(), None)
    };

    let rules = if policy.sync_rules {
        read_global_rules(config_dir)?
    } else {
        None
    };

    let (skills, remove_skills, prune_files) = if policy.sync_skills {
        let skills = if host.skills_hub().is_some() {
            let index = host
                .call_skills("list-index", json!({"scope": {"agent": agent_id}}))
                .await
                .map_err(|e| e.to_string())?;
            extract_static_skills(&index)
        } else {
            Vec::new()
        };
        let keep_names: BTreeSet<String> = skills
            .iter()
            .filter_map(|s| s.get("name").and_then(Value::as_str).map(str::to_string))
            .collect();
        let plugins_dir = host.dirs().plugins();
        let (remove_skills, prune_files) =
            if let (Some(home), Some(os_cfg)) = (user_home, os_config_dir) {
                let inspected =
                    inspect_agent_private_state_in_dirs(&plugins_dir, plugin_id, home, os_cfg);
                let stale: Vec<String> = inspected
                    .managed_skill_names
                    .into_iter()
                    .filter(|name| !keep_names.contains(name))
                    .collect();
                let prune = if policy.mode == AgentOwnershipMode::FullTakeover {
                    collect_private_skill_prune_files(
                        &plugins_dir,
                        plugin_id,
                        home,
                        os_cfg,
                        &keep_names,
                    )
                } else {
                    Vec::new()
                };
                (stale, prune)
            } else {
                (Vec::new(), Vec::new())
            };
        (skills, remove_skills, prune_files)
    } else {
        (Vec::new(), Vec::new(), Vec::new())
    };

    let input = build_agent_sync_input_with_details(
        inference_url,
        api_key.as_deref(),
        &models,
        &model_details,
        effective_effort.as_deref(),
        rules.as_deref(),
        &skills,
        &remove_skills,
        &prune_files,
        policy,
    );
    host.plan_sync(plugin_id, &agent_id, input)
        .await
        .map_err(format_host_plan_error)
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
    fn merge_gateway_models_promotes_default_route_filters_redundant_aliases_and_keeps_peer_aliases()
     {
        let settings = json!({
            "default_route": "MiniMax-M4",
            "routes": [
                {"name": "MiniMax-M3"},
                {"name": "MiniMax-M4"}
            ],
            "aliases": {
                "default": "MiniMax-M4",
                "minimax": "MiniMax-M4",
                "fast": "MiniMax-M3",
                "claude-sonnet": "cloud-hk/claude-sonnet"
            }
        });

        // 实时 /v1/models 存在时：保留真实路由与远端别名、将 default_route 置顶，并过滤指向本地已有路由的冗余别名（default / minimax / fast）
        let merged = merge_gateway_models(
            &[
                "MiniMax-M3".into(),
                "MiniMax-M4".into(),
                "default".into(),
                "minimax".into(),
                "fast".into(),
                "claude-sonnet".into(),
                "peer-a/claude-sonnet".into(),
            ],
            Some(&settings),
        );
        assert_eq!(
            merged,
            vec![
                "MiniMax-M4",
                "MiniMax-M3",
                "claude-sonnet",
                "peer-a/claude-sonnet"
            ]
        );

        // 实时 /v1/models 为空时：回退到 router settings（default_route 优先 + routes + 非冗余 peer 别名）
        let fallback = merge_gateway_models(&[], Some(&settings));
        assert_eq!(fallback, vec!["MiniMax-M4", "MiniMax-M3", "claude-sonnet"]);
    }

    #[test]
    fn read_and_save_global_rules_and_parse_manifest_rules_support() {
        let dir = tempfile::tempdir().expect("tempdir");
        let empty = load_global_rules_snapshot(dir.path()).expect("missing snapshot");
        assert!(!empty.exists);
        assert!(empty.content.is_empty());
        assert_eq!(read_global_rules(dir.path()).expect("missing"), None);

        std::fs::write(dir.path().join("AGENTS.md"), "  \n\t\n").expect("write blank");
        assert_eq!(read_global_rules(dir.path()).expect("blank"), None);

        let saved = save_global_rules(
            dir.path(),
            "# ZenPie Global Instructions\r\n\r\n- Reply concisely.",
        )
        .expect("save rules");
        assert!(saved.exists);
        assert_eq!(
            saved.content,
            "# ZenPie Global Instructions\n\n- Reply concisely.\n"
        );
        assert_eq!(
            read_global_rules(dir.path()).expect("rules").as_deref(),
            Some("# ZenPie Global Instructions\n\n- Reply concisely.\n")
        );

        // 校验从 plugin.toml 解析规则路径
        let plugins_dir = dir.path().join("plugins");
        std::fs::create_dir_all(plugins_dir.join("agent-opencode")).expect("mkdir oc");
        std::fs::write(
            plugins_dir.join("agent-opencode/plugin.toml"),
            "agent_paths = [\n  \"~/.config/opencode/opencode.json\",\n  \"~/.config/opencode/AGENTS.md\",\n  \"$WORKSPACE/AGENTS.md\",\n]\n",
        )
        .expect("write oc manifest");
        let oc = rules_support_from_manifest(&plugins_dir, "agent-opencode");
        assert_eq!(
            oc.global_path.as_deref(),
            Some("~/.config/opencode/AGENTS.md")
        );
        assert_eq!(oc.workspace_path.as_deref(), Some("$WORKSPACE/AGENTS.md"));

        std::fs::create_dir_all(plugins_dir.join("agent-zed")).expect("mkdir zed");
        std::fs::write(
            plugins_dir.join("agent-zed/plugin.toml"),
            "agent_paths = [\n  \"$CONFIG_DIR/zed/settings.json\",\n  \"$CONFIG_DIR/zed/AGENTS.md\",\n  \"$WORKSPACE/.rules\",\n]\n",
        )
        .expect("write zed manifest");
        let zed = rules_support_from_manifest(&plugins_dir, "agent-zed");
        assert_eq!(
            zed.global_path.as_deref(),
            Some("$CONFIG_DIR/zed/AGENTS.md")
        );
        assert_eq!(zed.workspace_path.as_deref(), Some("$WORKSPACE/.rules"));

        std::fs::create_dir_all(plugins_dir.join("agent-workspace-only")).expect("mkdir ws");
        std::fs::write(
            plugins_dir.join("agent-workspace-only/plugin.toml"),
            "agent_paths = [\n  \"$WORKSPACE/.rules\",\n]\n",
        )
        .expect("write ws manifest");
        let ws_only = rules_support_from_manifest(&plugins_dir, "agent-workspace-only");
        assert_eq!(ws_only.global_path, None);
        assert_eq!(ws_only.workspace_path.as_deref(), Some("$WORKSPACE/.rules"));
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

    #[test]
    fn agent_sync_policy_persists_and_inspects_private_configs() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(load_agent_sync_policies(dir.path()).is_empty());

        let policy = AgentSyncPolicy {
            mode: AgentOwnershipMode::FullTakeover,
            sync_models: true,
            sync_mcp: true,
            sync_skills: true,
            sync_rules: false,
            default_model: Some("claude-sonnet-4".into()),
            reasoning_effort: Some("high".into()),
        };
        let saved = save_agent_sync_policy(dir.path(), "agent-opencode", policy.clone())
            .expect("save policy");
        assert_eq!(saved.get("agent-opencode"), Some(&policy));
        assert_eq!(
            load_agent_sync_policies(dir.path()).get("agent-opencode"),
            Some(&policy)
        );

        let home = dir.path().join("home");
        let plugins_dir = dir.path().join("plugins");
        std::fs::create_dir_all(plugins_dir.join("agent-opencode")).expect("mkdir plugin");
        std::fs::write(
            plugins_dir.join("agent-opencode/plugin.toml"),
            "agent_paths = [\n  \"~/.config/opencode/opencode.json\",\n  \"~/.config/opencode/AGENTS.md\",\n  \"~/.config/opencode/skills/**\",\n]\n",
        )
        .expect("manifest");
        let oc_dir = home.join(".config/opencode");
        std::fs::create_dir_all(oc_dir.join("skills/my-private-skill")).expect("mkdir priv skill");
        std::fs::create_dir_all(oc_dir.join("skills/zen-skill")).expect("mkdir zen skill");
        std::fs::write(
            oc_dir.join("opencode.json"),
            r#"{
              // user comment
              "mcp": { "servers": { "browse": {"type": "local"}, "zenpie": {"type": "remote"} } }
            }"#,
        )
        .expect("write oc json");
        std::fs::write(
            oc_dir.join("AGENTS.md"),
            "# My Private Header\n<!-- zenpie:begin owner=\"agent-opencode\" sha256=\"0000\" -->\nmanaged\n<!-- zenpie:end -->\n",
        )
        .expect("write agents md");
        std::fs::write(
            oc_dir.join("skills/my-private-skill/SKILL.md"),
            "# Private skill\n",
        )
        .expect("write priv skill");
        std::fs::write(
            oc_dir.join("skills/zen-skill/.zenpie-managed.json"),
            r#"{"owner":"agent-opencode","files":{}}"#,
        )
        .expect("write managed manifest");

        let inspected = inspect_agent_private_state_in_dirs(
            &plugins_dir,
            "agent-opencode",
            &home,
            &home.join(".config"),
        );
        assert!(inspected.has_rules_file);
        assert!(inspected.has_private_rules);
        assert!(inspected.has_managed_rules);
        assert_eq!(inspected.private_mcp_names, vec!["browse"]);
        assert_eq!(inspected.private_skill_names, vec!["my-private-skill"]);
        assert_eq!(inspected.managed_skill_names, vec!["zen-skill"]);
        assert!(inspected.has_any_private());

        let prune = collect_private_skill_prune_files(
            &plugins_dir,
            "agent-opencode",
            &home,
            &home.join(".config"),
            &BTreeSet::new(),
        );
        assert_eq!(
            prune,
            vec!["~/.config/opencode/skills/my-private-skill/SKILL.md"]
        );

        let takeover_input = build_agent_sync_input_with_policy(
            "http://127.0.0.1:3625",
            Some("zpk_1"),
            &["MiniMax-M4".into()],
            Some("# Rules"),
            &[],
            &["zen-skill".into()],
            &prune,
            &AgentSyncPolicy {
                mode: AgentOwnershipMode::FullTakeover,
                ..AgentSyncPolicy::default()
            },
        );
        assert_eq!(takeover_input["mode"], "full_takeover");
        assert_eq!(takeover_input["remove_skills"], json!(["zen-skill"]));
        assert_eq!(takeover_input["prune_files"], json!(prune));
    }

    #[test]
    fn per_agent_default_model_promotes_or_prepends_and_collects_available_models() {
        let base = vec![
            "MiniMax-M4".to_string(),
            "claude-sonnet-4".to_string(),
            "gpt-5".to_string(),
        ];
        assert_eq!(apply_agent_default_model(base.clone(), None), base);
        assert_eq!(apply_agent_default_model(base.clone(), Some("   ")), base);
        assert_eq!(
            apply_agent_default_model(base.clone(), Some("claude-sonnet-4")),
            vec![
                "claude-sonnet-4".to_string(),
                "MiniMax-M4".to_string(),
                "gpt-5".to_string(),
            ]
        );
        assert_eq!(
            apply_agent_default_model(base, Some("office-gpu/deepseek-r1")),
            vec![
                "office-gpu/deepseek-r1".to_string(),
                "MiniMax-M4".to_string(),
                "claude-sonnet-4".to_string(),
                "gpt-5".to_string(),
            ]
        );

        let router = json!({
            "default_route": "MiniMax-M4",
            "routes": [
                {"name": "claude-sonnet-4"},
                {"name": "MiniMax-M4"}
            ],
            "aliases": {
                "default": "MiniMax-M4",
                "minimax": "MiniMax-M4",
                "remote-claude": "peer-office/claude-sonnet-4"
            }
        });
        let provider_models = ProviderModelsResponse {
            providers: vec![zenpie_api::ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                models: vec![
                    zenpie_api::ProviderModelItem {
                        id: "gpt-5".into(),
                        ..Default::default()
                    },
                    zenpie_api::ProviderModelItem {
                        id: "MiniMax-M4".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let (gw_default, avail) = available_agent_models(&router, &provider_models);
        assert_eq!(gw_default.as_deref(), Some("MiniMax-M4"));
        assert_eq!(
            avail,
            vec![
                "MiniMax-M4".to_string(),
                "claude-sonnet-4".to_string(),
                "remote-claude".to_string(),
                "gpt-5".to_string(),
            ]
        );

        // 旧格式 JSON 缺省 default_model 仍应兼容反序列化为 None
        let legacy: AgentSyncPolicy =
            serde_json::from_str(r#"{"mode":"merge","sync_models":true}"#).expect("legacy policy");
        assert_eq!(legacy.default_model, None);
    }

    #[test]
    fn zed_credential_sync_detects_write_delete_and_non_zed_skip() {
        let sync_preview = Preview {
            agent: "agent-zed".into(),
            digest: "d1".into(),
            changes: vec![zenpie_agent::FileChange {
                path: "$CONFIG_DIR/zed/settings.json".into(),
                real: PathBuf::from("settings.json"),
                before: Some("{}".into()),
                after: Some(
                    r#"{"language_models":{"openai_compatible":{"ZenPie":{"api_url":"http://127.0.0.1:3625/v1"}}}}"#
                        .into(),
                ),
            }],
        };
        assert_eq!(
            zed_credential_sync_for_preview(
                "agent-opencode",
                &sync_preview,
                "http://127.0.0.1:3625"
            ),
            None
        );
        assert_eq!(
            zed_credential_sync_for_preview("agent-zed", &sync_preview, "http://127.0.0.1:3625"),
            Some(ZedCredentialSync::Write {
                api_url: "http://127.0.0.1:3625/v1".into(),
            })
        );

        let unsync_preview = Preview {
            agent: "agent-zed".into(),
            digest: "d2".into(),
            changes: vec![zenpie_agent::FileChange {
                path: "$CONFIG_DIR/zed/settings.json".into(),
                real: PathBuf::from("settings.json"),
                before: Some(
                    r#"{"language_models":{"openai_compatible":{"ZenPie":{"api_url":"http://127.0.0.1:3625/v1"}}}}"#
                        .into(),
                ),
                after: Some(r#"{"language_models":{"openai_compatible":{}}}"#.into()),
            }],
        };
        assert_eq!(
            zed_credential_sync_for_preview("agent-zed", &unsync_preview, "http://127.0.0.1:3625"),
            Some(ZedCredentialSync::Delete {
                api_url: "http://127.0.0.1:3625/v1".into(),
            })
        );
    }

    #[test]
    fn enriched_model_details_cap_context_preserve_provider_labels_and_effort_in_sync_input() {
        let policy = ModelPolicyDto {
            global_max_context_tokens: Some(524_288),
            per_agent_max_context_tokens: BTreeMap::from([("zed".into(), 200_000)]),
            per_agent_reasoning_effort: BTreeMap::from([("zed".into(), "high".into())]),
        };
        let live_items = vec![
            InferenceModelItem {
                id: "claude-sonnet-4".into(),
                owned_by: "Anthropic".into(),
                providers: vec![zenpie_api::ModelProviderOrigin {
                    plugin: "provider-std".into(),
                    provider: "anthropic".into(),
                    label: "Anthropic".into(),
                }],
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into(), "max".into()],
                limit: Some(zenpie_api::ProviderModelLimit {
                    context: Some(1_048_576),
                    output: Some(64_000),
                }),
                ..Default::default()
            },
            InferenceModelItem {
                id: "copilot/claude-sonnet-4".into(),
                owned_by: "GitHub Copilot".into(),
                providers: vec![zenpie_api::ModelProviderOrigin {
                    plugin: "provider-copilot".into(),
                    provider: "copilot".into(),
                    label: "GitHub Copilot".into(),
                }],
                reasoning_efforts: vec!["low".into(), "high".into()],
                limit: Some(zenpie_api::ProviderModelLimit {
                    context: Some(128_000),
                    output: Some(16_000),
                }),
                ..Default::default()
            },
        ];

        let models = vec![
            "claude-sonnet-4".to_string(),
            "copilot/claude-sonnet-4".to_string(),
        ];
        let details =
            build_agent_model_details(&models, &live_items, None, None, Some(&policy), Some("zed"));
        assert_eq!(details.len(), 2);
        assert_eq!(details[0].id, "claude-sonnet-4");
        assert_eq!(
            details[0].display_name.as_deref(),
            Some("claude-sonnet-4 (Anthropic)")
        );
        assert_eq!(details[0].provider.as_deref(), Some("anthropic"));
        assert_eq!(details[0].provider_label.as_deref(), Some("Anthropic"));
        // Capped by zed's 200k override
        assert_eq!(details[0].max_tokens, Some(200_000));
        assert_eq!(details[0].max_output_tokens, Some(64_000));
        assert_eq!(
            details[0].reasoning_efforts,
            vec!["low", "medium", "high", "max"]
        );

        assert_eq!(details[1].id, "copilot/claude-sonnet-4");
        // Provider prefix stripped in human-facing display_name
        assert_eq!(
            details[1].display_name.as_deref(),
            Some("claude-sonnet-4 (GitHub Copilot)")
        );
        // Smaller 128k model MUST NOT be inflated to 200k!
        assert_eq!(details[1].max_tokens, Some(128_000));

        // `supports_images` extracted from `ProviderModelItem::capabilities` and serialized into `model_details`.
        let pm_caps = ProviderModelsResponse {
            providers: vec![
                ProviderModelsEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![zenpie_api::ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        capabilities: Some(json!({"input": {"text": true, "image": true}})),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-copilot".into(),
                    provider_id: "copilot".into(),
                    label: "GitHub Copilot".into(),
                    status: ProviderModelFetchStatus::Ok,
                    models: vec![zenpie_api::ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        capabilities: Some(json!({"input": {"text": true, "image": false}})),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let details_with_vision = build_agent_model_details(
            &models,
            &live_items,
            Some(&pm_caps),
            None,
            Some(&policy),
            Some("zed"),
        );
        assert_eq!(details_with_vision[0].supports_images, Some(true));
        assert_eq!(details_with_vision[1].supports_images, Some(false));
        let vision_input = build_agent_sync_input_with_details(
            "http://127.0.0.1:3625",
            Some("zpk_zed"),
            &models,
            &details_with_vision,
            policy.reasoning_effort_for_agent(Some("zed")),
            None,
            &[],
            &[],
            &[],
            &AgentSyncPolicy::default(),
        );
        assert_eq!(
            vision_input["gateway"]["model_details"][0]["supports_images"],
            json!(true)
        );
        assert_eq!(
            vision_input["gateway"]["model_details"][1]["supports_images"],
            json!(false)
        );

        let sync_input = build_agent_sync_input_with_details(
            "http://127.0.0.1:3625",
            Some("zpk_zed"),
            &models,
            &details,
            policy.reasoning_effort_for_agent(Some("zed")),
            None,
            &[],
            &[],
            &[],
            &AgentSyncPolicy::default(),
        );
        // Legacy gateway.models preserved alongside enriched gateway.model_details + gateway.reasoning_effort!
        assert_eq!(
            sync_input["gateway"]["models"],
            json!(["claude-sonnet-4", "copilot/claude-sonnet-4"])
        );
        assert_eq!(
            sync_input["gateway"]["model_details"][0]["display_name"],
            "claude-sonnet-4 (Anthropic)"
        );
        assert_eq!(
            sync_input["gateway"]["model_details"][0]["max_tokens"],
            200_000
        );
        assert_eq!(
            sync_input["gateway"]["model_details"][1]["max_tokens"],
            128_000
        );
        assert_eq!(sync_input["gateway"]["reasoning_effort"], "high");

        // Disabled provider models are excluded from available_agent_models
        let pm = ProviderModelsResponse {
            providers: vec![zenpie_api::ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "openai".into(),
                models: vec![
                    zenpie_api::ProviderModelItem {
                        id: "gpt-5".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    zenpie_api::ProviderModelItem {
                        id: "gpt-disabled".into(),
                        enabled: false,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let (_, avail) = available_agent_models(&json!({}), &pm);
        assert_eq!(avail, vec!["gpt-5".to_string()]);
    }

    #[test]
    fn available_and_merged_models_filter_disabled_legacy_routes_and_unconfigured_providers() {
        // Legacy routes (without `auto_discovered: true`) pointing to disabled ZenMux models
        // and an unconfigured GLM Pay-As-You-Go variant MUST be filtered out.
        let router = json!({
            "default_route": "baidu/ernie-x1",
            "routes": [
                {
                    "name": "glm-5.4",
                    "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel", "model": "glm-5.4"}]
                },
                {
                    "name": "glm-coding-5.4",
                    "candidates": [{"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-5.4"}]
                },
                {
                    "name": "anthropic/claude-sonnet-4",
                    "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "anthropic/claude-sonnet-4"}]
                },
                {
                    "name": "baidu/ernie-x1",
                    "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "baidu/ernie-x1"}]
                },
                {
                    "name": "deepseek/deepseek-r1",
                    "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "deepseek/deepseek-r1"}]
                }
            ],
            "aliases": {
                "baidu-alias": "baidu/ernie-x1",
                "remote-peer": "office-gpu/llama-4"
            }
        });
        let pm = ProviderModelsResponse {
            providers: vec![
                ProviderModelsEntry {
                    plugin_id: "provider-glm".into(),
                    provider_id: "glm-bigmodel-coding".into(),
                    label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                    pool: "glm-bigmodel-coding".into(),
                    selection_mode: "allowlist".into(),
                    models: vec![
                        zenpie_api::ProviderModelItem {
                            id: "glm-5.4".into(),
                            enabled: true,
                            ..Default::default()
                        },
                        zenpie_api::ProviderModelItem {
                            id: "glm-4.5".into(),
                            enabled: false,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-glm".into(),
                    provider_id: "glm-bigmodel".into(),
                    label: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                    pool: "glm-bigmodel".into(),
                    status: ProviderModelFetchStatus::Unconfigured,
                    models: vec![zenpie_api::ProviderModelItem {
                        id: "glm-5.4".into(),
                        enabled: true,
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                ProviderModelsEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux-builder".into(),
                    label: "ZenMux Builder Plan".into(),
                    pool: "zenmux-builder".into(),
                    selection_mode: "allowlist".into(),
                    models: vec![
                        zenpie_api::ProviderModelItem {
                            id: "anthropic/claude-sonnet-4".into(),
                            enabled: true,
                            ..Default::default()
                        },
                        zenpie_api::ProviderModelItem {
                            id: "baidu/ernie-x1".into(),
                            enabled: false,
                            ..Default::default()
                        },
                        zenpie_api::ProviderModelItem {
                            id: "deepseek/deepseek-r1".into(),
                            enabled: false,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let (gw_default, avail) = available_agent_models(&router, &pm);
        // Disabled default_route is cleared instead of resurrected.
        assert_eq!(gw_default, None);
        assert!(avail.iter().any(|m| m == "glm-coding-5.4"));
        assert!(avail.iter().any(|m| m == "glm-5.4"));
        assert!(avail.iter().any(|m| m == "anthropic/claude-sonnet-4"));
        assert!(avail.iter().any(|m| m == "remote-peer"));
        assert!(!avail.iter().any(|m| m == "baidu/ernie-x1"));
        assert!(!avail.iter().any(|m| m == "deepseek/deepseek-r1"));
        assert!(!avail.iter().any(|m| m == "baidu-alias"));
        assert!(!avail.iter().any(|m| m == "glm-4.5"));

        // `merge_gateway_models` must NOT resurrect disabled `default_route` when live /v1/models omitted it.
        let merged = merge_gateway_models(&["glm-5.4".into()], Some(&router));
        assert_eq!(merged, vec!["glm-5.4".to_string()]);

        // Explicit empty live `/v1/models` (0 enabled models) must stay empty instead of falling back.
        let empty_live = merge_live_or_fallback_models(Some(&[]), Some(&router), Some(&pm));
        assert!(empty_live.is_empty());

        // Offline fallback (live = None) uses filtered `available_agent_models`.
        let fallback = merge_live_or_fallback_models(None, Some(&router), Some(&pm));
        assert!(!fallback.iter().any(|m| m == "baidu/ernie-x1"));
        assert!(!fallback.iter().any(|m| m == "deepseek/deepseek-r1"));
    }

    #[test]
    fn adaptive_effort_defaults_to_highest_adapts_unsupported_and_clears_non_reasoning() {
        let to_vec =
            |items: &[&str]| -> Vec<String> { items.iter().map(|s| (*s).to_string()).collect() };

        // 1. `highest_supported_effort` follows canonical ranking and ignores off/none.
        assert_eq!(highest_supported_effort(&[]), None);
        assert_eq!(highest_supported_effort(&to_vec(&["off", "none"])), None);
        assert_eq!(
            highest_supported_effort(&to_vec(&["off", "minimal"])),
            Some("minimal")
        );
        assert_eq!(
            highest_supported_effort(&to_vec(&["low", "medium", "high"])),
            Some("high")
        );
        assert_eq!(
            highest_supported_effort(&to_vec(&["low", "medium", "high", "xhigh"])),
            Some("xhigh")
        );
        assert_eq!(
            highest_supported_effort(&to_vec(&["low", "medium", "high", "xhigh", "max"])),
            Some("max")
        );
        assert_eq!(
            highest_supported_effort(&to_vec(&["off", "turbo", "ultra"])),
            Some("ultra")
        );

        // 2. `reconcile_effort_for_model` clears non-reasoning, keeps supported, adapts missing/unsupported.
        let gpt5 = to_vec(&["low", "medium", "high", "xhigh"]);
        let claude46 = to_vec(&["low", "medium", "high", "max"]);
        let with_off = to_vec(&["off", "low", "medium", "high"]);

        assert_eq!(reconcile_effort_for_model(Some("high"), &[]), None);
        assert_eq!(reconcile_effort_for_model(None, &[]), None);
        assert_eq!(
            reconcile_effort_for_model(None, &claude46).as_deref(),
            Some("max")
        );
        assert_eq!(
            reconcile_effort_for_model(Some("default"), &gpt5).as_deref(),
            Some("xhigh")
        );
        // Switching from Claude 4.6 (`max`) to GPT-5 (`low..xhigh`) adapts automatically to `xhigh`.
        assert_eq!(
            reconcile_effort_for_model(Some("max"), &gpt5).as_deref(),
            Some("xhigh")
        );
        // Supported choice is preserved (case-insensitive).
        assert_eq!(
            reconcile_effort_for_model(Some("MEDIUM"), &gpt5).as_deref(),
            Some("medium")
        );
        assert_eq!(
            reconcile_effort_for_model(Some("off"), &with_off).as_deref(),
            Some("off")
        );

        // 3. `resolve_sync_reasoning_effort` & `build_agent_sync_input_with_details` enforce real model efforts.
        let non_reasoning_details = vec![AgentModelDetail {
            id: "gpt-4o".into(),
            reasoning_efforts: vec![],
            ..AgentModelDetail::default()
        }];
        let reasoning_details = vec![AgentModelDetail {
            id: "claude-sonnet-4-6".into(),
            reasoning_efforts: claude46.clone(),
            ..AgentModelDetail::default()
        }];
        let mut gw_policy = ModelPolicyDto::default();
        gw_policy
            .per_agent_reasoning_effort
            .insert("opencode".into(), "medium".into());

        // Non-reasoning model MUST NOT receive any `reasoning_effort`, even if policy/gateway set one.
        let policy_with_high = AgentSyncPolicy {
            reasoning_effort: Some("high".into()),
            ..AgentSyncPolicy::default()
        };
        assert_eq!(
            resolve_sync_reasoning_effort(
                &non_reasoning_details,
                &policy_with_high,
                Some(&gw_policy),
                "opencode"
            ),
            None
        );
        let non_reasoning_input = build_agent_sync_input_with_details(
            "http://127.0.0.1:3625",
            Some("zpk_test"),
            &["gpt-4o".into()],
            &non_reasoning_details,
            Some("high"),
            None,
            &[],
            &[],
            &[],
            &policy_with_high,
        );
        assert!(
            non_reasoning_input["gateway"]
                .get("reasoning_effort")
                .is_none()
        );

        // Reasoning model with unset policy & unset gateway defaults to highest supported (`max`).
        let unset_policy = AgentSyncPolicy::default();
        let default_eff =
            resolve_sync_reasoning_effort(&reasoning_details, &unset_policy, None, "opencode");
        assert_eq!(default_eff.as_deref(), Some("max"));
        let default_sync_input = build_agent_sync_input_with_details(
            "http://127.0.0.1:3625",
            Some("zpk_test"),
            &["claude-sonnet-4-6".into()],
            &reasoning_details,
            None,
            None,
            &[],
            &[],
            &[],
            &unset_policy,
        );
        assert_eq!(default_sync_input["gateway"]["reasoning_effort"], "max");

        // Precedence: supported explicit agent policy > supported gateway policy > highest supported.
        assert_eq!(
            resolve_sync_reasoning_effort(
                &reasoning_details,
                &policy_with_high,
                Some(&gw_policy),
                "opencode"
            )
            .as_deref(),
            Some("high")
        );
        assert_eq!(
            resolve_sync_reasoning_effort(
                &reasoning_details,
                &unset_policy,
                Some(&gw_policy),
                "opencode"
            )
            .as_deref(),
            Some("medium")
        );
        // Nearest-effort clamping: unsupported explicit choices clamp to closest level (tie -> lower)
        // instead of jumping to highest_supported_effort; off <-> none are treated as equivalent.
        let glm = to_vec(&["low", "high", "max"]);
        let with_none = to_vec(&["none", "high"]);
        assert_eq!(
            reconcile_effort_for_model(Some("medium"), &glm).as_deref(),
            Some("low")
        );
        assert_eq!(
            reconcile_effort_for_model(Some("xhigh"), &glm).as_deref(),
            Some("high")
        );
        assert_eq!(
            reconcile_effort_for_model(Some("off"), &with_none).as_deref(),
            Some("none")
        );
        assert_eq!(
            reconcile_effort_for_model(Some("none"), &with_off).as_deref(),
            Some("off")
        );
        assert_eq!(
            reconcile_effort_for_model(Some("low"), &to_vec(&["medium", "high", "xhigh"]))
                .as_deref(),
            Some("medium")
        );

        let unsupported_both_policy = AgentSyncPolicy {
            reasoning_effort: Some("xhigh".into()),
            ..AgentSyncPolicy::default()
        };
        let mut unsupported_gw = ModelPolicyDto::default();
        unsupported_gw
            .per_agent_reasoning_effort
            .insert("opencode".into(), "minimal".into());
        // `xhigh` on Claude 4.6 (`low, medium, high, max`) clamps to nearest lower tier `high`.
        assert_eq!(
            resolve_sync_reasoning_effort(
                &reasoning_details,
                &unsupported_both_policy,
                Some(&unsupported_gw),
                "opencode"
            )
            .as_deref(),
            Some("high")
        );
        // When policy is unset and gateway requests `minimal` on Claude 4.6, clamps to `low`.
        assert_eq!(
            resolve_sync_reasoning_effort(
                &reasoning_details,
                &unset_policy,
                Some(&unsupported_gw),
                "opencode"
            )
            .as_deref(),
            Some("low")
        );
    }

    #[test]
    fn protocol_normalization_and_pure_passthrough_classification_match_spec() {
        for alias in ["openai", "openai_chat", "OpenAI-Chat", " CHAT "] {
            assert_eq!(normalize_protocol(alias), "openai_chat");
            assert!(is_chat_protocol(alias));
            assert!(!is_passthrough_only_protocol(alias));
        }
        for alias in ["responses", "openai_responses", "OpenAI-Responses"] {
            assert_eq!(normalize_protocol(alias), "openai_responses");
            assert!(is_chat_protocol(alias));
            assert!(!is_passthrough_only_protocol(alias));
        }
        for alias in ["anthropic", "Claude"] {
            assert_eq!(normalize_protocol(alias), "anthropic");
            assert!(is_chat_protocol(alias));
        }
        for alias in ["gemini", "GOOGLE"] {
            assert_eq!(normalize_protocol(alias), "gemini");
            assert!(is_chat_protocol(alias));
        }
        for alias in [
            "embeddings",
            "embedding",
            "openai_embeddings",
            "OpenAI-Embeddings",
        ] {
            assert_eq!(normalize_protocol(alias), "embeddings");
            assert!(!is_chat_protocol(alias));
            assert!(is_passthrough_only_protocol(alias));
        }
        for alias in ["rerank", "reranking", "openai_rerank", "Cohere_Rerank"] {
            assert_eq!(normalize_protocol(alias), "rerank");
            assert!(!is_chat_protocol(alias));
            assert!(is_passthrough_only_protocol(alias));
        }
        for alias in [
            "systemone",
            "system_one",
            "System-One",
            "decisions",
            "decision",
            "JEV",
        ] {
            assert_eq!(normalize_protocol(alias), "systemone");
            assert!(!is_chat_protocol(alias));
            assert!(is_passthrough_only_protocol(alias));
        }
        assert_eq!(normalize_protocol(" Custom_Proto "), "custom_proto");

        // Empty/untagged protocols and mixed chat+passthrough are NOT pure passthrough.
        let empty: Vec<&str> = vec![];
        assert!(!is_pure_passthrough_protocols(&empty));
        assert!(!is_pure_passthrough_protocols(&["  "]));
        assert!(!is_pure_passthrough_protocols(&["openai", "embeddings"]));
        assert!(!is_pure_passthrough_protocols(&["anthropic", "rerank"]));
        assert!(!is_pure_passthrough_protocols(&[
            "gemini",
            "systemone",
            "embeddings"
        ]));

        // Pure passthrough (including aliases and multi-passthrough) ARE excluded.
        assert!(is_pure_passthrough_protocols(&["embeddings"]));
        assert!(is_pure_passthrough_protocols(&["openai-embeddings"]));
        assert!(is_pure_passthrough_protocols(&["cohere_rerank"]));
        assert!(is_pure_passthrough_protocols(&["decisions"]));
        assert!(is_pure_passthrough_protocols(&[
            "embeddings",
            "rerank",
            "jev"
        ]));
    }

    #[test]
    fn agent_sync_excludes_pure_passthrough_across_local_config_catalog_and_live_models() {
        let router = json!({
            "default_route": "text-embedding-3-large",
            "routes": [
                {
                    "name": "claude-sonnet-4",
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "claude-sonnet-4", "protocols": ["anthropic", "openai_chat"]}
                    ]
                },
                {
                    "name": "omni-chat-embed",
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "omni-chat-embed", "protocols": ["openai_chat", "embeddings"]}
                    ]
                },
                {
                    "name": "legacy-untagged-custom",
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "legacy-untagged-custom"}
                    ]
                },
                {
                    "name": "text-embedding-3-large",
                    "auto_discovered": true,
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "text-embedding-3-large", "protocols": ["embeddings"]}
                    ]
                },
                {
                    "name": "jina-reranker-v2",
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "jina-reranker-v2", "protocol": "rerank"}
                    ]
                },
                {
                    "name": "jev-decision-v1",
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "jev-decision-v1", "protocol": "decisions"}
                    ]
                }
            ],
            "aliases": {
                "embed-alias": "text-embedding-3-large",
                "rerank-route-alias": "jina-reranker-v2",
                "rerank-direct": "zenmux-builder/bge-reranker-v2-m3",
                "remote-chat": "peer-office/deepseek-r1"
            }
        });

        let pm = ProviderModelsResponse {
            providers: vec![ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder".into(),
                pool: "zenmux-builder".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        protocols: vec!["anthropic".into(), "openai_chat".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "omni-chat-embed".into(),
                        protocols: vec!["openai_chat".into(), "embeddings".into()],
                        supported_apis: vec!["chat.completions".into(), "embeddings".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "legacy-untagged-custom".into(),
                        protocols: Vec::new(),
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "text-embedding-3-large".into(),
                        protocols: vec!["embeddings".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "bge-reranker-v2-m3".into(),
                        // Stale default "openai" in protocols overridden by pure passthrough supported_apis
                        protocols: vec!["openai".into()],
                        supported_apis: vec!["/v1/rerank".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "jev-decision-v1".into(),
                        protocols: vec!["systemone".into()],
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                ],
                ..ProviderModelsEntry::default()
            }],
            ..ProviderModelsResponse::default()
        };

        // 1. Offline catalog + router_settings (`available_agent_models_with_keypools`)
        let (gw_default, avail) = available_agent_models_with_keypools(&router, &pm, None);
        assert_eq!(
            gw_default, None,
            "pure passthrough default_route must not be promoted for coding agents"
        );
        assert_eq!(
            avail,
            vec![
                "claude-sonnet-4".to_string(),
                "omni-chat-embed".to_string(),
                "legacy-untagged-custom".to_string(),
                "remote-chat".to_string(),
            ]
        );

        // 2. Router-only fallback (`provider_models = None`) strips pure passthrough routes & their aliases,
        //    while keeping untagged external targets that have no protocol metadata when catalog is absent.
        let router_only = merge_live_or_fallback_models(None, Some(&router), None);
        assert_eq!(
            router_only,
            vec![
                "claude-sonnet-4".to_string(),
                "omni-chat-embed".to_string(),
                "legacy-untagged-custom".to_string(),
                "remote-chat".to_string(),
                "rerank-direct".to_string(),
            ]
        );
        // With `provider_models = Some(&pm)`, `rerank-direct` is also recognized as pure passthrough and stripped.
        let with_catalog_fallback = merge_live_or_fallback_models(None, Some(&router), Some(&pm));
        assert_eq!(
            with_catalog_fallback,
            vec![
                "claude-sonnet-4".to_string(),
                "omni-chat-embed".to_string(),
                "legacy-untagged-custom".to_string(),
                "remote-chat".to_string(),
            ]
        );

        // 3. Live `/v1/models` with `InferenceModelItem.protocols` filters pure passthrough EVEN when
        //    `provider_models` and `router_settings` caches are both `None` (including peer passthrough models).
        let live_items = vec![
            InferenceModelItem {
                id: "claude-sonnet-4".into(),
                owned_by: "ZenMux".into(),
                protocols: vec!["anthropic".into(), "openai_chat".into()],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "omni-chat-embed".into(),
                owned_by: "ZenMux".into(),
                protocols: vec!["openai_chat".into(), "embeddings".into()],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "legacy-untagged-custom".into(),
                owned_by: "zenpie".into(),
                protocols: Vec::new(),
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "text-embedding-3-large".into(),
                owned_by: "ZenMux".into(),
                protocols: vec!["embeddings".into()],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "peer-gpu/bge-reranker-v2".into(),
                owned_by: "peer:peer-gpu".into(),
                protocols: vec!["rerank".into()],
                ..InferenceModelItem::default()
            },
            InferenceModelItem {
                id: "jev-decision-v1".into(),
                owned_by: "ZenMux".into(),
                protocols: vec!["systemone".into()],
                ..InferenceModelItem::default()
            },
        ];
        let chat_live = filter_chat_live_models(&live_items, None, None);
        let chat_live_ids: Vec<String> = chat_live.iter().map(|m| m.id.clone()).collect();
        assert_eq!(
            chat_live_ids,
            vec![
                "claude-sonnet-4".to_string(),
                "omni-chat-embed".to_string(),
                "legacy-untagged-custom".to_string(),
            ]
        );

        let merged_live = merge_live_or_fallback_models(Some(&chat_live_ids), None, None);
        let details = build_agent_model_details(&merged_live, &chat_live, None, None, None, None);
        let detail_ids: Vec<&str> = details.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            detail_ids,
            vec![
                "claude-sonnet-4",
                "omni-chat-embed",
                "legacy-untagged-custom"
            ]
        );

        // 4. Live `/v1/models` containing ONLY passthrough models yields empty `gateway.models` (no fallback resurrection).
        let passthrough_only_live = vec![InferenceModelItem {
            id: "text-embedding-3-large".into(),
            protocols: vec!["embeddings".into()],
            ..InferenceModelItem::default()
        }];
        let filtered_empty =
            filter_chat_live_models(&passthrough_only_live, Some(&router), Some(&pm));
        let empty_ids: Vec<String> = filtered_empty.iter().map(|m| m.id.clone()).collect();
        assert!(empty_ids.is_empty());
        assert!(
            merge_live_or_fallback_models(Some(&empty_ids), Some(&router), Some(&pm)).is_empty()
        );
    }
}
