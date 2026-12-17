//! `agent.plan-sync` / `agent.plan-unsync` payload builders and end-to-end preview orchestration.

mod batch;
mod progressive;
mod skills;

use std::collections::BTreeSet;
use std::path::Path;

use crate::client::AdminClient;
use serde_json::{Map, Value, json};
use zenpie_agent::{LocalHost, Preview};
use zenpie_api::{InferenceModelItem, PluginInfo, PluginState};

pub use self::batch::SharedAgentSyncContext;
#[cfg(test)]
pub(super) use self::progressive::{
    DYNAMIC_SKILLS_ROUTER_NAME, build_agent_mcp_description, extract_dynamic_skills,
    extract_dynamic_skills_with_root,
};
pub(super) use self::progressive::{
    MCP_DESCRIPTION_MAX_CHARS, collect_managed_skill_keep_names,
    normalize_and_clamp_mcp_description,
};
#[cfg(test)]
pub(super) use self::skills::{SharedSkillsCatalog, resolve_skills_from_index_pure};

use super::inspect::{
    collect_private_skill_prune_files, default_os_config_dir, inspect_agent_private_state,
    inspect_agent_private_state_in_dirs,
};
use super::keys::{AgentKeyStore, ensure_agent_api_key, peek_valid_agent_api_key};
use super::models::{
    apply_agent_default_model, build_agent_model_details,
    merge_live_or_fallback_models_with_plugins, reconcile_effort_for_model,
    resolve_sync_reasoning_effort,
};
use super::protocols::{
    collect_known_pure_passthrough_ids, filter_chat_live_models,
    is_inference_model_pure_passthrough,
};
use super::{AgentModelDetail, AgentOwnershipMode, AgentSyncOptions, AgentSyncPolicy};

/// Structured input specification for building an official `agent-*` `plan-sync` JSON payload.
#[derive(Debug, Clone, Copy)]
pub struct AgentSyncInputSpec<'a> {
    /// Local gateway inference base URL (e.g. `"http://127.0.0.1:3625"`).
    pub base_url: &'a str,
    /// Optional agent-scoped inference API key.
    pub api_key: Option<&'a str>,
    /// Ordered chat-capable model IDs (`gateway.models`).
    pub models: &'a [String],
    /// Enriched model metadata (`gateway.model_details`).
    pub model_details: &'a [AgentModelDetail],
    /// Desired active-model reasoning effort (`gateway.reasoning_effort`).
    pub reasoning_effort: Option<&'a str>,
    /// Compact `<= 250`-char MCP capability summary (`gateway.mcp_description`) for Turn-1 discovery.
    pub mcp_description: Option<&'a str>,
    /// Optional global `AGENTS.md` managed rules body.
    pub rules: Option<&'a str>,
    /// Static skill bundles (`{"name": ..., "files": {...}}`).
    pub skills: &'a [Value],
    /// On-demand dynamic skill entries (`{"name": ..., "description"?, "path"?, "files"?}`) routed via `zenpie-skills`.
    pub dynamic_skills: &'a [Value],
    /// Stale previously-managed skill directory names to remove.
    pub remove_skills: &'a [String],
    /// Non-ZenPie skill file virtual paths to prune in `FullTakeover` mode.
    pub prune_files: &'a [String],
    /// Per-agent ownership & dimension sync policy.
    pub policy: &'a AgentSyncPolicy,
}

/// Build an official `agent-*` `plan-sync` JSON payload from an [`AgentSyncInputSpec`].
pub fn build_agent_sync_input_for(spec: AgentSyncInputSpec<'_>) -> Value {
    let mut gateway = Map::new();
    gateway.insert(
        "base_url".into(),
        Value::String(spec.base_url.trim().trim_end_matches('/').to_string()),
    );
    if let Some(key) = spec.api_key.map(str::trim).filter(|k| !k.is_empty()) {
        gateway.insert("api_key".into(), Value::String(key.to_string()));
    }
    gateway.insert(
        "models".into(),
        Value::Array(spec.models.iter().cloned().map(Value::String).collect()),
    );
    if !spec.model_details.is_empty()
        && let Ok(details_val) = serde_json::to_value(spec.model_details)
    {
        gateway.insert("model_details".into(), details_val);
    }
    let effective_effort = if let Some(active) = spec.model_details.first() {
        reconcile_effort_for_model(spec.reasoning_effort, &active.reasoning_efforts)
    } else {
        spec.reasoning_effort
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
    if spec.policy.sync_mcp
        && let Some(desc) = spec
            .mcp_description
            .and_then(|raw| normalize_and_clamp_mcp_description(raw, MCP_DESCRIPTION_MAX_CHARS))
    {
        gateway.insert("mcp_description".into(), Value::String(desc));
    }

    let mut root = Map::new();
    root.insert("scope".into(), Value::String("global".into()));
    if spec.policy.mode == AgentOwnershipMode::FullTakeover {
        root.insert("mode".into(), Value::String("full_takeover".into()));
    }
    if !spec.policy.sync_models {
        root.insert("sync_models".into(), Value::Bool(false));
    }
    if !spec.policy.sync_mcp {
        root.insert("sync_mcp".into(), Value::Bool(false));
    }
    root.insert("gateway".into(), Value::Object(gateway));
    if spec.policy.sync_rules
        && let Some(body) = spec.rules.filter(|r| !r.trim().is_empty())
    {
        root.insert("rules".into(), Value::String(body.to_string()));
    }
    if spec.policy.sync_skills {
        if !spec.skills.is_empty() {
            root.insert("skills".into(), Value::Array(spec.skills.to_vec()));
        }
        if !spec.dynamic_skills.is_empty() {
            root.insert(
                "dynamic_skills".into(),
                Value::Array(spec.dynamic_skills.to_vec()),
            );
        }
        if !spec.remove_skills.is_empty() {
            root.insert(
                "remove_skills".into(),
                Value::Array(
                    spec.remove_skills
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        if spec.policy.mode == AgentOwnershipMode::FullTakeover && !spec.prune_files.is_empty() {
            root.insert(
                "prune_files".into(),
                Value::Array(
                    spec.prune_files
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
    }
    Value::Object(root)
}

/// 构造符合全部官方 `agent-*` 插件（`zenpie_plugins_kit::agent::plan`）的 `plan-sync` 输入 JSON（合并共管全维度默认）。
pub fn build_agent_sync_input(
    base_url: &str,
    api_key: Option<&str>,
    models: &[String],
    rules: Option<&str>,
    skills: &[Value],
) -> Value {
    let policy = AgentSyncPolicy::default();
    build_agent_sync_input_for(AgentSyncInputSpec {
        base_url,
        api_key,
        models,
        model_details: &[],
        reasoning_effort: None,
        mcp_description: None,
        rules,
        skills,
        dynamic_skills: &[],
        remove_skills: &[],
        prune_files: &[],
        policy: &policy,
    })
}

/// 按单个 Agent 的 [`AgentSyncPolicy`] 构造 `plan-sync` 输入 JSON（含接管模式、维度开关与待清理技能列表）。
#[expect(
    clippy::too_many_arguments,
    reason = "Preserves existing public entry-point signature; delegates to AgentSyncInputSpec"
)]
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
    build_agent_sync_input_for(AgentSyncInputSpec {
        base_url,
        api_key,
        models,
        model_details: &[],
        reasoning_effort: policy.reasoning_effort.as_deref(),
        mcp_description: None,
        rules,
        skills,
        dynamic_skills: &[],
        remove_skills,
        prune_files,
        policy,
    })
}

/// 按单个 Agent 的 [`AgentSyncPolicy`] 与富模型元数据构造 `plan-sync` 输入 JSON：
/// 同时写入兼容旧版 1.0 插件的 `gateway.models` 与新版 `gateway.model_details` + `gateway.reasoning_effort`。
#[expect(
    clippy::too_many_arguments,
    reason = "Preserves existing public entry-point signature; delegates to AgentSyncInputSpec"
)]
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
    build_agent_sync_input_for(AgentSyncInputSpec {
        base_url,
        api_key,
        models,
        model_details,
        reasoning_effort,
        mcp_description: None,
        rules,
        skills,
        dynamic_skills: &[],
        remove_skills,
        prune_files,
        policy,
    })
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

pub(crate) async fn resolve_agent_id(host: &LocalHost, plugin_id: &str) -> String {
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

async fn load_router_settings(
    admin: &AdminClient,
    cached_plugins: Option<&[PluginInfo]>,
) -> Option<Value> {
    let fetched;
    let plugins = match cached_plugins {
        Some(list) => list,
        None => {
            fetched = admin.plugins().await.ok()?;
            &fetched
        }
    };
    let router_id = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })
        .map(|p| p.id.as_str())?;
    if let Ok(val) = admin.settings(router_id, "default").await
        && val.as_object().is_some_and(|o| !o.is_empty())
    {
        return Some(val);
    }
    admin
        .router_config()
        .await
        .ok()
        .and_then(|cfg| serde_json::to_value(cfg).ok())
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

/// 生成「停止接管」预览：在 `plan-unsync` 清理 ZenPie 写入的基础上，
/// 若存在「覆盖本地」接管前基线备份，则将原规则文件、原私有 Skill 与被移除的私有 MCP 合并还原。
pub async fn plan_agent_stop_takeover(
    host: &LocalHost,
    data_dir: &Path,
    plugin_id: &str,
    user_home: Option<&Path>,
    os_config_dir: Option<&Path>,
) -> Result<Preview, String> {
    let preview = plan_agent_unsync(host, plugin_id, user_home, os_config_dir).await?;
    if let Some(baseline) = super::baseline::load_takeover_baseline(data_dir, plugin_id) {
        Ok(super::baseline::merge_takeover_baseline_into_unsync_preview(preview, &baseline))
    } else {
        Ok(preview)
    }
}

/// Structured orchestration parameters for [`plan_agent_sync_for`].
#[derive(Debug, Clone, Copy)]
pub struct AgentSyncPlanSpec<'a> {
    /// Gateway admin API client.
    pub admin: &'a AdminClient,
    /// Embedded local agent host.
    pub host: &'a LocalHost,
    /// ZenPie config directory (`<home>/config`).
    pub config_dir: &'a Path,
    /// Per-agent inference API key cache/secret store.
    pub store: &'a AgentKeyStore,
    /// Local gateway inference base URL.
    pub inference_url: &'a str,
    /// Target agent plugin ID (e.g. `"agent-codex"`).
    pub plugin_id: &'a str,
    /// Per-agent ownership & dimension sync policy.
    pub policy: &'a AgentSyncPolicy,
    /// Optional sandboxed user home directory for private/managed skill inspection.
    pub user_home: Option<&'a Path>,
    /// Optional sandboxed OS config directory for private/managed skill inspection.
    pub os_config_dir: Option<&'a Path>,
}

/// Placeholder key passed to `plan-sync` only when rendering an unapplied Diff preview for an
/// agent that does not yet have a cached gateway API key (prevents minting orphan keys if the user
/// cancels the preview drawer).
pub const DEFERRED_AGENT_KEY_PLACEHOLDER: &str = "<将在确认应用时自动创建专属密钥>";

#[derive(Debug, Clone, Copy)]
enum AgentKeyPlanMode<'a> {
    EnsureKey,
    ExistingOnly,
    Placeholder(&'a str),
}

/// Execute `agent.plan-sync` orchestration from a structured [`AgentSyncPlanSpec`].
pub async fn plan_agent_sync_for(spec: AgentSyncPlanSpec<'_>) -> Result<Preview, String> {
    plan_agent_sync_inner(spec, AgentKeyPlanMode::EnsureKey, None).await
}

/// Build an interactive Diff preview for `PlanAgentSync` without minting a new gateway API key
/// until the user confirms `ApplyAgentSync`. Returns `(preview, deferred_new_key)`.
pub async fn plan_agent_sync_preview(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
) -> Result<(Preview, bool), String> {
    let store = AgentKeyStore::in_data_dir(data_dir);
    let agent_id = resolve_agent_id(host, plugin_id).await;
    let needs_new_key = policy.mode != AgentOwnershipMode::Private
        && (policy.sync_models || policy.sync_mcp)
        && peek_valid_agent_api_key(admin, &store, &agent_id)
            .await?
            .is_none();
    let mode = if needs_new_key {
        AgentKeyPlanMode::Placeholder(DEFERRED_AGENT_KEY_PLACEHOLDER)
    } else {
        AgentKeyPlanMode::ExistingOnly
    };
    let home = zenpie_x::dirs::home_dir();
    let os_config = home.as_deref().map(default_os_config_dir);
    let preview = plan_agent_sync_inner(
        AgentSyncPlanSpec {
            admin,
            host,
            config_dir,
            store: &store,
            inference_url,
            plugin_id,
            policy,
            user_home: home.as_deref(),
            os_config_dir: os_config.as_deref(),
        },
        mode,
        None,
    )
    .await?;
    Ok((preview, needs_new_key))
}

/// Build a sync plan for unattended background resyncs (`auto_resync_local_agents` and system tray).
///
/// For agents whose API key is delivered via OS keychain / `desktop_key_store` (e.g. Zed), avoids
/// minting a new key when local cache is missing because unattended sync strips keychain writes and
/// would otherwise leave an unused orphan key in the gateway.
pub async fn plan_agent_sync_unattended(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
) -> Result<Preview, String> {
    let home = zenpie_x::dirs::home_dir();
    let os_config = home.as_deref().map(default_os_config_dir);
    plan_agent_sync_unattended_inner(
        admin,
        host,
        config_dir,
        data_dir,
        inference_url,
        plugin_id,
        policy,
        home.as_deref(),
        os_config.as_deref(),
        None,
    )
    .await
}

/// Multi-agent batch variant of [`plan_agent_sync_unattended`] reusing a pre-fetched
/// [`SharedAgentSyncContext`] across all agents in the batch.
pub async fn plan_agent_sync_unattended_with_context(
    shared: &SharedAgentSyncContext,
    admin: &AdminClient,
    host: &LocalHost,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
) -> Result<Preview, String> {
    plan_agent_sync_unattended_inner(
        admin,
        host,
        &shared.config_dir,
        data_dir,
        inference_url,
        plugin_id,
        policy,
        shared.user_home.as_deref(),
        shared.os_config_dir.as_deref(),
        Some(shared),
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "Internal helper factoring single-agent and shared-batch unattended sync entry points"
)]
async fn plan_agent_sync_unattended_inner(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
    user_home: Option<&Path>,
    os_config_dir: Option<&Path>,
    shared: Option<&SharedAgentSyncContext>,
) -> Result<Preview, String> {
    let store = AgentKeyStore::in_data_dir(data_dir);
    let uses_key_store = crate::agent_labels::auth_delivery_for(plugin_id)
        .is_some_and(|d| d.kind == "desktop_key_store");
    let mode = if uses_key_store {
        AgentKeyPlanMode::ExistingOnly
    } else {
        AgentKeyPlanMode::EnsureKey
    };
    plan_agent_sync_inner(
        AgentSyncPlanSpec {
            admin,
            host,
            config_dir,
            store: &store,
            inference_url,
            plugin_id,
            policy,
            user_home,
            os_config_dir,
        },
        mode,
        shared,
    )
    .await
}

/// Read-only background probe checking whether `plugin_id` currently has pending sync changes.
///
/// Unlike [`plan_agent_sync_for`], this never mints a new gateway API key: if models/MCP sync is
/// enabled and no valid cached key exists yet, it immediately reports `Ok(true)` (pending changes)
/// without side effects.
pub async fn probe_agent_sync_has_changes(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
) -> Result<bool, String> {
    if policy.mode == AgentOwnershipMode::Private {
        return plan_agent_unsync(host, plugin_id, None, None)
            .await
            .map(|preview| !preview.is_empty());
    }
    let store = AgentKeyStore::in_data_dir(data_dir);
    let agent_id = resolve_agent_id(host, plugin_id).await;
    if (policy.sync_models || policy.sync_mcp)
        && peek_valid_agent_api_key(admin, &store, &agent_id)
            .await?
            .is_none()
    {
        return Ok(true);
    }
    let home = zenpie_x::dirs::home_dir();
    let os_config = home.as_deref().map(default_os_config_dir);
    plan_agent_sync_inner(
        AgentSyncPlanSpec {
            admin,
            host,
            config_dir,
            store: &store,
            inference_url,
            plugin_id,
            policy,
            user_home: home.as_deref(),
            os_config_dir: os_config.as_deref(),
        },
        AgentKeyPlanMode::ExistingOnly,
        None,
    )
    .await
    .map(|preview| !preview.is_empty())
}

async fn plan_agent_sync_inner(
    spec: AgentSyncPlanSpec<'_>,
    key_mode: AgentKeyPlanMode<'_>,
    shared: Option<&SharedAgentSyncContext>,
) -> Result<Preview, String> {
    let AgentSyncPlanSpec {
        admin,
        host,
        config_dir,
        store,
        inference_url,
        plugin_id,
        policy,
        user_home,
        os_config_dir,
    } = spec;

    if policy.mode == AgentOwnershipMode::Private {
        return Err(format!(
            "{plugin_id} 当前设为「私有保留」模式：ZenPie 不会写入其配置（可切为「合并共管 / 全权接管」，或点击「预览解绑」撤回旧条目）"
        ));
    }

    let owned_shared;
    let ctx = match shared {
        Some(existing) => existing,
        None => {
            owned_shared = SharedAgentSyncContext::load_for_policies(
                admin,
                host,
                config_dir,
                std::slice::from_ref(policy),
                user_home.map(Path::to_path_buf),
                os_config_dir.map(Path::to_path_buf),
            )
            .await?;
            &owned_shared
        }
    };

    let agent_id = resolve_agent_id(host, plugin_id).await;
    let api_key = if policy.sync_models || policy.sync_mcp {
        match key_mode {
            AgentKeyPlanMode::EnsureKey => {
                Some(ensure_agent_api_key(admin, store, &agent_id).await?)
            }
            AgentKeyPlanMode::ExistingOnly => {
                peek_valid_agent_api_key(admin, store, &agent_id).await?
            }
            AgentKeyPlanMode::Placeholder(placeholder) => {
                match peek_valid_agent_api_key(admin, store, &agent_id).await? {
                    Some(secret) => Some(secret),
                    None => Some(placeholder.to_string()),
                }
            }
        }
    } else {
        None
    };

    let (models, model_details, effective_effort) = if policy.sync_models {
        let router_settings = ctx.router_settings.as_ref();
        let provider_models = ctx.provider_models.as_ref();
        let keypools = ctx.keypools.as_deref();
        let model_policy = ctx.model_policy.as_ref();
        let active_provider_plugins = ctx.active_provider_plugins.as_ref();
        let live_detailed_res = match api_key.as_deref() {
            Some(key) => admin
                .inference_models_detailed(inference_url, key)
                .await
                .ok(),
            None => None,
        };
        let passthrough_ids = collect_known_pure_passthrough_ids(router_settings, provider_models);
        let mut live_passthrough_ids = BTreeSet::new();
        if let Some(items) = live_detailed_res.as_ref() {
            for item in items {
                if is_inference_model_pure_passthrough(item, &passthrough_ids) {
                    live_passthrough_ids.insert(item.id.trim().to_string());
                }
            }
        }
        let filtered_live_detailed: Option<Vec<InferenceModelItem>> = live_detailed_res
            .as_deref()
            .map(|items| filter_chat_live_models(items, router_settings, provider_models));
        let live_ids: Option<Vec<String>> = filtered_live_detailed
            .as_ref()
            .map(|items| items.iter().map(|m| m.id.clone()).collect());
        let merged = merge_live_or_fallback_models_with_plugins(
            live_ids.as_deref(),
            router_settings,
            provider_models,
            keypools,
            active_provider_plugins,
        );
        let has_authoritative_catalog = live_ids.is_some()
            || provider_models.is_some_and(|pm| !pm.providers.is_empty())
            || active_provider_plugins.is_some();
        let preferred_default: Option<String> = policy
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|trimmed| {
                !trimmed.is_empty()
                    && !passthrough_ids.contains(*trimmed)
                    && !live_passthrough_ids.contains(*trimmed)
            })
            .and_then(|trimmed| {
                if merged.iter().any(|m| m == trimmed) {
                    return Some(trimmed.to_string());
                }
                let suffix = format!("/{trimmed}");
                if let Some(qualified) = merged.iter().find(|m| m.ends_with(&suffix)) {
                    return Some(qualified.clone());
                }
                if !has_authoritative_catalog {
                    if router_settings.is_some() || trimmed.contains('/') {
                        return Some(trimmed.to_string());
                    }
                    return None;
                }
                // Drop stale pinned `default_model` values from uninstalled/disabled providers
                // instead of resurrecting an unlabeled broken model in agent configs.
                if let Some((prefix, _)) = trimmed.split_once('/') {
                    let active_direct_provider = provider_models.is_some_and(|pm| {
                        pm.providers.iter().any(|e| {
                            e.provider_id == prefix
                                && active_provider_plugins.is_none_or(|a| a.contains(&e.plugin_id))
                                && super::is_provider_entry_configured(e, keypools)
                        })
                    });
                    let active_peer = filtered_live_detailed.as_ref().is_some_and(|items| {
                        let peer_owner = format!("peer:{prefix}");
                        items.iter().any(|m| m.owned_by == peer_owner)
                    });
                    if active_direct_provider || active_peer {
                        return Some(trimmed.to_string());
                    }
                }
                None
            });
        let ordered = apply_agent_default_model(merged, preferred_default.as_deref());
        let live_detailed = filtered_live_detailed.unwrap_or_default();
        let details = build_agent_model_details(
            &ordered,
            &live_detailed,
            provider_models,
            router_settings,
            model_policy,
            Some(&agent_id),
        );
        let effort = resolve_sync_reasoning_effort(&details, policy, model_policy, &agent_id);
        (ordered, details, effort)
    } else {
        (Vec::new(), Vec::new(), None)
    };

    let mcp_description = if policy.sync_mcp {
        ctx.mcp_description_for(&agent_id)
    } else {
        None
    };

    let rules = if policy.sync_rules {
        ctx.global_rules.as_deref()
    } else {
        None
    };

    let (resolved_skills, remove_skills, prune_files) = if policy.sync_skills {
        let resolved = ctx
            .skills_catalog
            .resolve_for_agent(host, &agent_id)
            .await?;
        let keep_names =
            collect_managed_skill_keep_names(&resolved.skills, &resolved.dynamic_skills);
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
        (resolved, remove_skills, prune_files)
    } else {
        (
            self::skills::ResolvedAgentSkills::default(),
            Vec::new(),
            Vec::new(),
        )
    };

    let input = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: inference_url,
        api_key: api_key.as_deref(),
        models: &models,
        model_details: &model_details,
        reasoning_effort: effective_effort.as_deref(),
        mcp_description: mcp_description.as_deref(),
        rules,
        skills: &resolved_skills.skills,
        dynamic_skills: &resolved_skills.dynamic_skills,
        remove_skills: &remove_skills,
        prune_files: &prune_files,
        policy,
    });
    let res = if resolved_skills.refs.is_empty() {
        host.plan_sync(plugin_id, &agent_id, input).await
    } else {
        host.plan_sync_with_refs(plugin_id, &agent_id, input, &resolved_skills.refs)
            .await
    };
    res.map_err(format_host_plan_error)
}

/// 端到端构造参数并调用本机 Agent 插件生成 `Preview`（使用 `<data-dir>/desktop-agent-keys.json` `0600` 文件）。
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
    plan_agent_sync_for(AgentSyncPlanSpec {
        admin,
        host,
        config_dir,
        store: &store,
        inference_url,
        plugin_id,
        policy,
        user_home: home.as_deref(),
        os_config_dir: os_config.as_deref(),
    })
    .await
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
    plan_agent_sync_for(AgentSyncPlanSpec {
        admin,
        host,
        config_dir,
        store,
        inference_url,
        plugin_id,
        policy: &policy,
        user_home: None,
        os_config_dir: None,
    })
    .await
}

/// 指定 [`AgentKeyStore`]、[`AgentSyncPolicy`] 与可选沙箱主目录执行 `plan-sync`（供无头 E2E 完整验证私有/合并/全权接管）。
#[expect(
    clippy::too_many_arguments,
    reason = "Preserves E2E sandbox entry-point signature; delegates to AgentSyncPlanSpec"
)]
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
    plan_agent_sync_for(AgentSyncPlanSpec {
        admin,
        host,
        config_dir,
        store,
        inference_url,
        plugin_id,
        policy,
        user_home,
        os_config_dir,
    })
    .await
}
