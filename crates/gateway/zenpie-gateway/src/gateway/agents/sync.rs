pub mod baseline;
mod inspect;
pub mod keys;
mod launch;
mod models;
mod plan;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use zenpie_api::agent_sync::is_provider_entry_configured;
pub use zenpie_api::{
    AgentModelDetail, AgentOwnershipMode, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};

pub use self::baseline::{capture_takeover_baseline_if_needed, clear_takeover_baseline};
pub use self::inspect::inspect_agent_private_state;
use self::inspect::parse_manifest_agent_paths;
pub use self::keys::prune_agent_keys_for_plugin;
pub use self::launch::{
    ManualLaunchCommandInput, build_manual_launch_command, inspect_agent_launch_ui_status,
};
pub use self::plan::{
    SharedAgentSyncContext, plan_agent_stop_takeover, plan_agent_sync_unattended,
    plan_agent_sync_unattended_with_context, preview_agent_changes, probe_agent_sync_has_changes,
};

const GLOBAL_RULES_FILE: &str = "AGENTS.md";
const AGENT_POLICIES_FILE: &str = "agent-sync-policies.json";

fn schema_v1() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

static POLICIES_IO_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn save_agent_sync_policy(
    config_dir: &Path,
    plugin_id: &str,
    policy: AgentSyncPolicy,
) -> Result<BTreeMap<String, AgentSyncPolicy>, String> {
    let _guard = POLICIES_IO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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

pub fn read_global_rules(config_dir: &Path) -> Result<Option<String>, String> {
    let snap = load_global_rules_snapshot(config_dir)?;
    Ok((!snap.content.trim().is_empty()).then_some(snap.content))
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
