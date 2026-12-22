mod batch;
mod progressive;
mod skills;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::client::AdminClient;
use serde_json::{Map, Value, json};
use zenpie_agent::{LocalHost, Preview};
use zenpie_api::{InferenceModelItem, PluginInfo, PluginState};

pub use self::batch::SharedAgentSyncContext;
#[cfg(test)]
pub use self::progressive::{
    DYNAMIC_SKILLS_ROUTER_NAME, build_agent_mcp_description, extract_dynamic_skills,
    extract_dynamic_skills_with_root,
};
pub use self::progressive::{
    MCP_DESCRIPTION_MAX_CHARS, collect_managed_skill_keep_names,
    normalize_and_clamp_mcp_description,
};
#[cfg(test)]
pub use self::skills::{SharedSkillsCatalog, resolve_skills_from_index_pure};

use super::inspect::{
    collect_private_skill_prune_files, default_os_config_dir, inspect_agent_private_state,
    inspect_agent_private_state_in_dirs,
};
use super::keys::{AgentKeyStore, ensure_agent_api_key, peek_valid_agent_api_key};
use super::launch::effective_agent_key_id;
use super::models::{
    REASONING_EFFORT_FIELD, apply_agent_default_model, build_agent_model_details,
    merge_live_or_fallback_models_with_plugins, resolve_sync_reasoning_effort, sync_effort_update,
};
use super::protocols::{
    collect_known_pure_passthrough_ids, filter_chat_live_models,
    is_inference_model_pure_passthrough,
};
use super::{AgentModelDetail, AgentOwnershipMode, AgentSyncOptions, AgentSyncPolicy};

#[derive(Debug, Clone, Copy)]
pub struct AgentSyncInputSpec<'a> {
    pub base_url: &'a str,

    pub api_key: Option<&'a str>,

    pub models: &'a [String],

    pub model_details: &'a [AgentModelDetail],

    pub reasoning_effort: Option<&'a str>,

    pub reasoning_effort_changed: bool,

    pub mcp_description: Option<&'a str>,

    pub rules: Option<&'a str>,

    pub skills: &'a [Value],

    pub dynamic_skills: &'a [Value],

    pub remove_skills: &'a [String],

    pub prune_files: &'a [String],

    pub policy: &'a AgentSyncPolicy,
}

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
        && let Ok(details_val) = zenpie_x::json::to_value(spec.model_details)
    {
        gateway.insert("model_details".into(), details_val);
    }
    if let Some(effort) = spec
        .reasoning_effort
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        gateway.insert(
            "reasoning_effort".into(),
            Value::String(effort.to_ascii_lowercase()),
        );
        gateway.insert(
            "reasoning_effort_changed".into(),
            Value::Bool(spec.reasoning_effort_changed),
        );
    } else if spec.reasoning_effort_changed {
        gateway.insert("reasoning_effort".into(), Value::Null);
        gateway.insert("reasoning_effort_changed".into(), Value::Bool(true));
    }
    if spec.policy.sync_mcp
        && let Some(desc) = spec
            .mcp_description
            .and_then(|raw| normalize_and_clamp_mcp_description(raw, MCP_DESCRIPTION_MAX_CHARS))
    {
        gateway.insert("mcp_description".into(), Value::String(desc));
    }
    if spec.policy.tier_rows_hidden {
        gateway.insert("picker_tiers_hidden".into(), Value::Bool(true));
    }
    gateway.insert("yolo_mode".into(), Value::Bool(spec.policy.yolo_mode));
    let attribution = match spec.policy.commit_attribution.as_deref() {
        None => Value::Null,
        Some(text) => json!({
            "commit": if text.trim().is_empty() { "" } else { text },
            "pr": "",
            "sessionUrl": false,
        }),
    };
    gateway.insert("commit_attribution".into(), attribution);
    if !spec.policy.tier_models.is_empty() {
        gateway.insert(
            "tier_models".into(),
            zenpie_x::json::to_value(&spec.policy.tier_models).unwrap_or(Value::Null),
        );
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
    } else {
        root.insert("rules".into(), Value::Null);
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
    Value::Object(root)
}

pub fn build_agent_sync_input(
    base_url: &str,
    api_key: Option<&str>,
    models: &[String],
    rules: Option<&str>,
    skills: &[Value],
) -> Value {
    let policy = AgentSyncPolicy {
        mode: AgentOwnershipMode::DEFAULT_TAKEOVER,
        ..AgentSyncPolicy::default()
    };
    build_agent_sync_input_for(AgentSyncInputSpec {
        base_url,
        api_key,
        models,
        model_details: &[],
        reasoning_effort: None,
        reasoning_effort_changed: false,
        mcp_description: None,
        rules,
        skills,
        dynamic_skills: &[],
        remove_skills: &[],
        prune_files: &[],
        policy: &policy,
    })
}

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
        reasoning_effort_changed: policy.reasoning_effort.is_some(),
        mcp_description: None,
        rules,
        skills,
        dynamic_skills: &[],
        remove_skills,
        prune_files,
        policy,
    })
}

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
        reasoning_effort_changed: reasoning_effort.is_some(),
        mcp_description: None,
        rules,
        skills,
        dynamic_skills: &[],
        remove_skills,
        prune_files,
        policy,
    })
}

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

pub struct AgentIdentity {
    pub id: String,
    pub progressive_skills: bool,
    pub capabilities: crate::agent_labels::AgentCapabilities,
}

pub async fn resolve_agent_identity(host: &LocalHost, plugin_id: &str) -> AgentIdentity {
    let fallback_id = || {
        plugin_id
            .strip_prefix("agent-")
            .unwrap_or(plugin_id)
            .to_string()
    };
    let Ok(list) = host.call_agent(plugin_id, "list-agents", json!({})).await else {
        let capabilities = crate::agent_labels::capabilities_for(plugin_id);
        return AgentIdentity {
            id: fallback_id(),
            progressive_skills: capabilities.progressive_skills,
            capabilities,
        };
    };
    crate::agent_labels::register_list_agents_json(&list, Some(plugin_id));
    let capabilities = crate::agent_labels::capabilities_for(plugin_id);
    let Some(item) = list.as_array().and_then(|a| a.first()) else {
        return AgentIdentity {
            id: fallback_id(),
            progressive_skills: capabilities.progressive_skills,
            capabilities,
        };
    };
    AgentIdentity {
        id: item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(fallback_id),
        progressive_skills: item
            .get("progressive_skills")
            .and_then(Value::as_bool)
            .unwrap_or(capabilities.progressive_skills),
        capabilities,
    }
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
        .and_then(|cfg| zenpie_x::json::to_value(cfg).ok())
}

fn format_host_plan_error(err: zenpie_agent::HostError) -> String {
    match err {
        zenpie_agent::HostError::NotReady { id, state } => {
            if state == "Inactive" {
                format!("插件 {id} 尚未启用，请在卡片右上角点击「启用插件」后再同步")
            } else if state.starts_with("PendingConfirmation") {
                format!("插件 {id} 待确认信任，请前往「插件中心」点击「确认信任」后再同步")
            } else {
                format!("插件 {id} 未就绪（{state}），请前往「插件中心」检查状态或重新安装")
            }
        }
        other => other.to_string(),
    }
}

pub async fn plan_agent_unsync(
    host: &LocalHost,
    plugin_id: &str,
    user_home: Option<&Path>,
    os_config_dir: Option<&Path>,
) -> Result<Preview, String> {
    let agent_id = resolve_agent_identity(host, plugin_id).await.id;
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

#[derive(Debug, Clone, Copy)]
pub struct AgentSyncPlanSpec<'a> {
    pub admin: &'a AdminClient,

    pub host: &'a LocalHost,

    pub config_dir: &'a Path,

    pub store: &'a AgentKeyStore,

    pub inference_url: &'a str,

    pub plugin_id: &'a str,

    pub policy: &'a AgentSyncPolicy,

    pub user_home: Option<&'a Path>,

    pub os_config_dir: Option<&'a Path>,
}

#[derive(Debug, Clone, Copy)]
enum AgentKeyPlanMode {
    EnsureKey,
    ExistingOnly,
}

pub async fn plan_agent_sync_for(spec: AgentSyncPlanSpec<'_>) -> Result<Preview, String> {
    plan_agent_sync_inner(spec, AgentKeyPlanMode::EnsureKey, None).await
}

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
    let has_launch = crate::agent_labels::launch_spec_for(plugin_id).is_some();
    let uses_key_store = !has_launch
        && crate::agent_labels::auth_delivery_for(plugin_id)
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
    let identity = resolve_agent_identity(host, plugin_id).await;
    let agent_id = identity.id;
    let key_id = effective_agent_key_id(plugin_id, &agent_id);
    let needs_key = (policy.sync_models && identity.capabilities.supports_model_sync())
        || (policy.sync_mcp && identity.capabilities.supports_mcp);
    if needs_key
        && peek_valid_agent_api_key(admin, &store, &key_id)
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

async fn plan_agent_sync_inner<'a>(
    spec: AgentSyncPlanSpec<'a>,
    key_mode: AgentKeyPlanMode,
    shared: Option<&'a SharedAgentSyncContext>,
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
            "{plugin_id} 还没接管：ZenPie 不会动它的配置（可以切成「合并本地 / 覆盖本地」，在「AI 工具」页打开接管开关即可）"
        ));
    }

    let identity = resolve_agent_identity(host, plugin_id).await;
    let agent_id = identity.id;
    let caps = &identity.capabilities;
    let effective_sync_models = policy.sync_models && caps.supports_model_sync();
    let effective_sync_mcp = policy.sync_mcp && caps.supports_mcp;
    let effective_supports_effort = effective_sync_models && caps.supports_effort();
    let effective_policy = AgentSyncPolicy {
        sync_models: effective_sync_models,
        sync_mcp: effective_sync_mcp,
        ..policy.clone()
    };

    let owned_shared;
    let ctx = match shared {
        Some(existing) => existing,
        None => {
            owned_shared = SharedAgentSyncContext::load_for_policies(
                admin,
                host,
                config_dir,
                std::slice::from_ref(&effective_policy),
                user_home.map(Path::to_path_buf),
                os_config_dir.map(Path::to_path_buf),
            )
            .await?;
            &owned_shared
        }
    };

    let key_id = effective_agent_key_id(plugin_id, &agent_id);
    let api_key = if effective_sync_models || effective_sync_mcp {
        match key_mode {
            AgentKeyPlanMode::EnsureKey => Some(ensure_agent_api_key(admin, store, &key_id).await?),
            AgentKeyPlanMode::ExistingOnly => {
                peek_valid_agent_api_key(admin, store, &key_id).await?
            }
        }
    } else {
        None
    };

    let (models, model_details, effective_effort) = if effective_sync_models {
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
        let ordered: Vec<String> = ordered
            .into_iter()
            .enumerate()
            .filter(|(idx, model)| *idx == 0 || policy.shows_model(model))
            .map(|(_, model)| model)
            .collect();
        let live_detailed = filtered_live_detailed.unwrap_or_default();
        let details = build_agent_model_details(
            &ordered,
            &live_detailed,
            provider_models,
            router_settings,
            model_policy,
            Some(&agent_id),
        );
        let effort = if effective_supports_effort {
            resolve_sync_reasoning_effort(&details, policy, model_policy, &agent_id)
        } else {
            None
        };
        (ordered, details, effort)
    } else {
        (Vec::new(), Vec::new(), None)
    };
    let applied_effort = host
        .agent_sync_state(plugin_id)
        .and_then(|record| record.applied_fields.get(REASONING_EFFORT_FIELD).cloned());
    let effort_update = if effective_supports_effort {
        sync_effort_update(effective_effort.as_deref(), applied_effort.as_deref())
    } else if applied_effort.is_some() {
        Some(None)
    } else {
        None
    };
    let effort_changed = effective_supports_effort && effort_update.is_some();
    let applied_fields = effort_update
        .map(|value| BTreeMap::from([(REASONING_EFFORT_FIELD.to_string(), value)]))
        .unwrap_or_default();

    let mcp_description = if effective_sync_mcp {
        ctx.mcp_description_for(&agent_id)
    } else {
        None
    };

    let rules = if policy.sync_rules {
        ctx.global_rules.as_deref()
    } else {
        None
    };

    let plugins_dir = host.dirs().plugins();
    let (resolved_skills, remove_skills, prune_files) = if policy.sync_skills {
        let resolved = ctx
            .skills_catalog
            .resolve_for_agent(host, &agent_id)
            .await?;
        let keep_names = collect_managed_skill_keep_names(
            &resolved.skills,
            &resolved.dynamic_skills,
            identity.progressive_skills,
        );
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
        let remove_skills = match (user_home, os_config_dir) {
            (Some(home), Some(os_cfg)) => {
                inspect_agent_private_state_in_dirs(&plugins_dir, plugin_id, home, os_cfg)
                    .managed_skill_names
            }
            _ => inspect_agent_private_state(&plugins_dir, plugin_id).managed_skill_names,
        };
        (
            self::skills::ResolvedAgentSkills::default(),
            remove_skills,
            Vec::new(),
        )
    };

    let input = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: inference_url,
        api_key: api_key.as_deref(),
        models: &models,
        model_details: &model_details,
        reasoning_effort: effective_effort.as_deref(),
        reasoning_effort_changed: effort_changed,
        mcp_description: mcp_description.as_deref(),
        rules,
        skills: &resolved_skills.skills,
        dynamic_skills: &resolved_skills.dynamic_skills,
        remove_skills: &remove_skills,
        prune_files: &prune_files,
        policy: &effective_policy,
    });
    let res = if resolved_skills.refs.is_empty() {
        host.plan_sync(plugin_id, &agent_id, input).await
    } else {
        host.plan_sync_with_refs(plugin_id, &agent_id, input, &resolved_skills.refs)
            .await
    };
    res.map(|mut preview| {
        if let Some(baseline) =
            super::baseline::load_takeover_baseline(&host.dirs().data, plugin_id)
        {
            let restore_all_containers = policy.mode == AgentOwnershipMode::Merge;
            preview = super::baseline::merge_disabled_dimensions_from_baseline(
                preview,
                &baseline,
                effective_sync_models,
                effective_sync_mcp,
                policy.sync_rules,
                policy.sync_skills,
                &caps.rules_paths,
                restore_all_containers,
            );
        }
        preview.applied_fields = applied_fields;
        preview
    })
    .map_err(format_host_plan_error)
}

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
        mode: AgentOwnershipMode::DEFAULT_TAKEOVER,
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
