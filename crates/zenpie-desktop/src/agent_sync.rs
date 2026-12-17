//! 桌面端 Agent 同步编排（`agent.plan-sync` / `agent.plan-unsync` 输入构造、凭据复用与全局规则读取）。
//!
//! 对齐全部官方 `agent-*` 插件共用的 `zenpie_plugins_kit::agent::plan` 契约：
//! - 嵌套结构：`{"scope": "global", "gateway": {"base_url", "api_key"?, "models": [...]}, "rules"?, "skills"?}`；
//! - 每个 Agent 独立签发并复用 1 把绑定 `agent` 的网关 API Key（直接落盘于
//!   `<data-dir>/desktop-agent-keys.json` `0600` 文件，零 OS 钥匙串依赖），反复点击「预览 Diff」绝不重复签发；
//! - 模型列表优先读取运行中网关的 `GET /v1/models`（自动覆盖任意路由插件、Key 作用域与联邦节点模型），
//!   并结合活跃 `router` 插件的 `default_route` 置顶排序及离线回退；
//! - 自动读取 `<config-dir>/AGENTS.md`（即 `~/.zenpie/config/AGENTS.md`）作为全局受管规则 `rules`；
//! - 静态技能统一以 `id`（合法目录名）作为 `skills[].name` 交给 Agent 插件落盘，避免展示名含空格被执行器拒收。

mod baseline;
mod efforts;
mod inspect;
mod keys;
#[cfg(test)]
mod model_tests;
mod models;
mod plan;
mod protocols;
#[cfg(test)]
mod route_model_tests;
#[cfg(test)]
mod skill_ref_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use self::baseline::{
    TakeoverBaseline, capture_takeover_baseline_if_needed, clear_takeover_baseline,
    load_takeover_baseline, merge_takeover_baseline_into_unsync_preview,
};
use self::inspect::parse_manifest_agent_paths;
pub use self::inspect::{
    AgentPrivateInspectContext, AgentPrivateState, collect_private_skill_prune_files,
    inspect_agent_private_state, inspect_agent_private_state_in_dirs,
    inspect_agent_private_state_in_dirs_with_context,
    inspect_agent_private_state_in_dirs_with_detect, inspect_agent_private_state_with_context,
    inspect_agent_private_state_with_detect, parse_detect_private_mcp_servers,
};
pub use self::keys::{
    AgentKeyStore, desktop_sync_key_label, ensure_agent_api_key, is_managed_desktop_sync_key,
    parse_desktop_sync_key_agent, peek_valid_agent_api_key, prune_agent_keys_for_plugin,
    prune_stale_agent_api_keys, self_heal_duplicate_agent_api_keys,
};
pub(crate) use self::models::available_agent_models_with_keypools;
pub use self::models::{
    apply_agent_default_model, available_agent_models, build_agent_model_details, cap_model_limits,
    highest_supported_effort, merge_gateway_models, reconcile_effort_for_model,
    resolve_effective_agent_effort, resolve_sync_reasoning_effort,
};
pub use self::plan::{
    AgentSyncInputSpec, AgentSyncPlanSpec, DEFERRED_AGENT_KEY_PLACEHOLDER, SharedAgentSyncContext,
    build_agent_sync_input, build_agent_sync_input_for, build_agent_sync_input_with_details,
    build_agent_sync_input_with_policy, build_agent_unsync_input, plan_agent_stop_takeover,
    plan_agent_sync, plan_agent_sync_for, plan_agent_sync_preview, plan_agent_sync_unattended,
    plan_agent_sync_unattended_with_context, plan_agent_sync_with_options,
    plan_agent_sync_with_policy, plan_agent_sync_with_store, plan_agent_sync_with_store_options,
    plan_agent_sync_with_store_policy, plan_agent_unsync, probe_agent_sync_has_changes,
};
pub use self::protocols::{
    CHAT_PROTOCOLS, PASSTHROUGH_PROTOCOLS, is_chat_protocol, is_inference_model_pure_passthrough,
    is_passthrough_only_protocol, is_pure_passthrough_protocols, normalize_protocol,
};
pub(crate) use self::protocols::{
    collect_known_pure_passthrough_ids, is_provider_entry_configured,
    provider_item_effective_protocols, provider_item_is_pure_passthrough,
};

const GLOBAL_RULES_FILE: &str = "AGENTS.md";
const AGENT_POLICIES_FILE: &str = "agent-sync-policies.json";

fn default_true() -> bool {
    true
}

fn schema_v1() -> u32 {
    1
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
    /// 带供应商来源标签的展示名（如 `"Claude Sonnet 4 (Anthropic)"`）。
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
    let snap = load_global_rules_snapshot(config_dir)?;
    Ok((!snap.content.trim().is_empty()).then_some(snap.content))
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
