mod baseline;
mod efforts;
mod inspect;
mod keys;
mod launch;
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
    collect_private_skill_prune_files_from_state, inspect_agent_private_state,
    inspect_agent_private_state_in_dirs, inspect_agent_private_state_in_dirs_with_context,
    inspect_agent_private_state_in_dirs_with_detect, inspect_agent_private_state_with_context,
    inspect_agent_private_state_with_detect, parse_detect_private_mcp_servers,
};
pub use self::keys::{
    AgentKeyStore, desktop_sync_key_label, ensure_agent_api_key, is_managed_desktop_sync_key,
    local_key_id_for, parse_desktop_sync_key_agent, peek_valid_agent_api_key,
    prune_agent_keys_for_plugin, prune_stale_agent_api_keys, self_heal_duplicate_agent_api_keys,
};
pub use self::launch::{
    AgentLaunchUiStatus, ManualLaunchCommandInput, build_manual_launch_command,
    effective_agent_key_id, inspect_agent_launch_ui_status,
};
pub use self::models::available_agent_models_with_keypools;
pub use self::models::{
    DEFAULT_REASONING_EFFORT, REASONING_EFFORT_FIELD, apply_agent_default_model,
    available_agent_models, build_agent_model_details, cap_model_limits, default_supported_effort,
    explicit_agent_effort, highest_supported_effort, merge_gateway_models,
    reconcile_effort_for_model, resolve_effective_agent_effort, resolve_sync_reasoning_effort,
    sync_effort_update,
};
pub use self::plan::{
    AgentSyncInputSpec, AgentSyncPlanSpec, SharedAgentSyncContext, build_agent_sync_input,
    build_agent_sync_input_for, build_agent_sync_input_with_details,
    build_agent_sync_input_with_policy, build_agent_unsync_input, plan_agent_stop_takeover,
    plan_agent_sync_for, plan_agent_sync_unattended, plan_agent_sync_unattended_with_context,
    plan_agent_sync_with_store, plan_agent_sync_with_store_options,
    plan_agent_sync_with_store_policy, plan_agent_unsync, probe_agent_sync_has_changes,
};
pub use self::protocols::{
    CHAT_PROTOCOLS, PASSTHROUGH_PROTOCOLS, is_chat_protocol, is_inference_model_pure_passthrough,
    is_passthrough_only_protocol, is_pure_passthrough_protocols, normalize_protocol,
};
pub use self::protocols::{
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentOwnershipMode {
    #[default]
    Private,

    Merge,

    FullTakeover,
}

impl AgentOwnershipMode {
    pub const DEFAULT_TAKEOVER: Self = Self::FullTakeover;

    pub fn as_plan_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Merge => "merge",
            Self::FullTakeover => "full_takeover",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Private => "未接管",
            Self::Merge => "合并本地",
            Self::FullTakeover => "覆盖本地",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSyncPolicy {
    #[serde(default)]
    pub mode: AgentOwnershipMode,

    #[serde(default = "default_true")]
    pub sync_models: bool,

    #[serde(default = "default_true")]
    pub sync_mcp: bool,

    #[serde(default = "default_true")]
    pub sync_skills: bool,

    #[serde(default = "default_true")]
    pub sync_rules: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_models: Vec<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked_models: Option<Vec<String>>,

    #[serde(default)]
    pub tier_rows_hidden: bool,

    #[serde(default = "default_true")]
    pub yolo_mode: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_attribution: Option<String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tier_models: BTreeMap<String, String>,
}

impl AgentSyncPolicy {
    pub fn shows_model(&self, model_id: &str) -> bool {
        match &self.picked_models {
            Some(picked) => picked.iter().any(|id| id == model_id),
            None => !self.hidden_models.iter().any(|id| id == model_id),
        }
    }
}

impl Default for AgentSyncPolicy {
    fn default() -> Self {
        Self {
            mode: AgentOwnershipMode::default(),
            sync_models: true,
            sync_mcp: true,
            sync_skills: true,
            sync_rules: true,
            default_model: None,
            reasoning_effort: None,
            hidden_models: Vec::new(),
            picked_models: None,
            tier_rows_hidden: false,
            yolo_mode: true,
            commit_attribution: None,
            tier_models: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AgentModelDetail {
    pub id: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_label: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,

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

pub fn load_agent_sync_policies(config_dir: &Path) -> BTreeMap<String, AgentSyncPolicy> {
    let path = config_dir.join(AGENT_POLICIES_FILE);
    let (file, _): (AgentSyncPoliciesFile, _) = zenpie_x::load_json_or_quarantine(&path);
    file.policies
}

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
        policies,
    };
    let bytes = zenpie_x::json::to_vec_pretty(&file)
        .map_err(|e| format!("序列化 {AGENT_POLICIES_FILE} 失败：{e}"))?;
    zenpie_x::atomic_write(&path, &bytes)
        .map_err(|e| format!("保存 {AGENT_POLICIES_FILE} 失败：{e}"))?;
    Ok(file.policies)
}

pub fn global_rules_path(config_dir: &Path) -> PathBuf {
    config_dir.join(GLOBAL_RULES_FILE)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GlobalRulesSnapshot {
    pub path: PathBuf,

    pub exists: bool,

    pub content: String,

    pub bytes: usize,
}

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

pub fn read_global_rules(config_dir: &Path) -> Result<Option<String>, String> {
    let snap = load_global_rules_snapshot(config_dir)?;
    Ok((!snap.content.trim().is_empty()).then_some(snap.content))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentRulesSupport {
    pub global_path: Option<String>,

    pub workspace_path: Option<String>,
}

pub(crate) fn is_rule_file_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".md")
        || lower.ends_with(".mdc")
        || lower.ends_with(".rules")
        || lower.ends_with(".goosehints")
}

pub fn rules_support_from_paths(paths: &[String]) -> AgentRulesSupport {
    let mut support = AgentRulesSupport::default();
    for path in paths {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("$WORKSPACE/") {
            if support.workspace_path.is_none() {
                support.workspace_path = Some(trimmed.to_string());
            }
        } else if support.global_path.is_none() {
            support.global_path = Some(trimmed.to_string());
        }
    }
    support
}

pub fn resolve_rules_support(
    plugins_dir: &Path,
    plugin_id: &str,
    declared_rules_paths: &[String],
) -> AgentRulesSupport {
    if !declared_rules_paths.is_empty() {
        return rules_support_from_paths(declared_rules_paths);
    }
    rules_support_from_manifest(plugins_dir, plugin_id)
}

pub fn rules_support_from_manifest(plugins_dir: &Path, plugin_id: &str) -> AgentRulesSupport {
    let paths: Vec<String> = parse_manifest_agent_paths(plugins_dir, plugin_id)
        .into_iter()
        .filter(|path| is_rule_file_path(path))
        .collect();
    rules_support_from_paths(&paths)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentSyncOptions {
    pub include_rules: bool,
}

impl Default for AgentSyncOptions {
    fn default() -> Self {
        Self {
            include_rules: true,
        }
    }
}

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
