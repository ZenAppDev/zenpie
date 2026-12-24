mod batch;
mod progressive;
mod skills;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Map, Value, json};
use zenpie_agent::{LocalHost, Preview};
use zenpie_api::{InferenceModelItem, PluginInfo, PluginState};

pub use self::batch::SharedAgentSyncContext;
pub use self::progressive::{
    MCP_DESCRIPTION_MAX_CHARS, collect_managed_skill_keep_names,
    normalize_and_clamp_mcp_description,
};
use super::inspect::{
    collect_private_skill_prune_files_from_state, default_os_config_dir,
    inspect_agent_private_state, inspect_agent_private_state_in_dirs,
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
use crate::client::AdminClient;

fn str_arr(items: &[String]) -> Value {
    Value::Array(items.iter().cloned().map(Value::String).collect())
}

fn put_strs(map: &mut Map<String, Value>, k: &str, items: &[String]) {
    if !items.is_empty() {
        map.insert(k.into(), str_arr(items));
    }
}

fn put_vals(map: &mut Map<String, Value>, k: &str, items: &[Value]) {
    if !items.is_empty() {
        map.insert(k.into(), Value::Array(items.to_vec()));
    }
}

fn managed_skills(
    plugins_dir: &Path,
    pid: &str,
    home: Option<&Path>,
    cfg: Option<&Path>,
) -> Vec<String> {
    match (home, cfg) {
        (Some(h), Some(c)) => {
            inspect_agent_private_state_in_dirs(plugins_dir, pid, h, c).managed_skill_names
        }
        _ => inspect_agent_private_state(plugins_dir, pid).managed_skill_names,
    }
}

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
    let mut gw = Map::from_iter([
        (
            "base_url".into(),
            Value::String(spec.base_url.trim().trim_end_matches('/').into()),
        ),
        ("models".into(), str_arr(spec.models)),
        ("yolo_mode".into(), Value::Bool(spec.policy.yolo_mode)),
        (
            "commit_attribution".into(),
            match spec.policy.commit_attribution.as_deref() {
                None => Value::Null,
                Some(t) => {
                    json!({"commit": if t.trim().is_empty() { "" } else { t }, "pr": "", "sessionUrl": false})
                }
            },
        ),
    ]);
    if let Some(k) = spec.api_key.map(str::trim).filter(|k| !k.is_empty()) {
        gw.insert("api_key".into(), Value::String(k.into()));
    }
    if !spec.model_details.is_empty()
        && let Ok(v) = zenpie_x::json::to_value(spec.model_details)
    {
        gw.insert("model_details".into(), v);
    }
    if let Some(e) = spec
        .reasoning_effort
        .map(str::trim)
        .filter(|e| !e.is_empty())
    {
        gw.insert(
            "reasoning_effort".into(),
            Value::String(e.to_ascii_lowercase()),
        );
        gw.insert(
            "reasoning_effort_changed".into(),
            Value::Bool(spec.reasoning_effort_changed),
        );
    } else if spec.reasoning_effort_changed {
        gw.insert("reasoning_effort".into(), Value::Null);
        gw.insert("reasoning_effort_changed".into(), Value::Bool(true));
    }
    if spec.policy.sync_mcp
        && let Some(d) = spec
            .mcp_description
            .and_then(|r| normalize_and_clamp_mcp_description(r, MCP_DESCRIPTION_MAX_CHARS))
    {
        gw.insert("mcp_description".into(), Value::String(d));
    }
    if spec.policy.tier_rows_hidden {
        gw.insert("picker_tiers_hidden".into(), Value::Bool(true));
    }
    if !spec.policy.tier_models.is_empty() {
        gw.insert(
            "tier_models".into(),
            zenpie_x::json::to_value(&spec.policy.tier_models).unwrap_or(Value::Null),
        );
    }
    let mut root = Map::from_iter([
        ("scope".into(), Value::String("global".into())),
        ("gateway".into(), Value::Object(gw)),
        (
            "rules".into(),
            if spec.policy.sync_rules {
                spec.rules
                    .filter(|r| !r.trim().is_empty())
                    .map_or(Value::Null, |b| Value::String(b.into()))
            } else {
                Value::Null
            },
        ),
    ]);
    if spec.policy.mode == AgentOwnershipMode::FullTakeover {
        root.insert("mode".into(), Value::String("full_takeover".into()));
    }
    if !spec.policy.sync_models {
        root.insert("sync_models".into(), Value::Bool(false));
    }
    if !spec.policy.sync_mcp {
        root.insert("sync_mcp".into(), Value::Bool(false));
    }
    if spec.policy.sync_skills {
        put_vals(&mut root, "skills", spec.skills);
        put_vals(&mut root, "dynamic_skills", spec.dynamic_skills);
        if spec.policy.mode == AgentOwnershipMode::FullTakeover {
            put_strs(&mut root, "prune_files", spec.prune_files);
        }
    }
    put_strs(&mut root, "remove_skills", spec.remove_skills);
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
    build_agent_sync_input_with_details(
        base_url,
        api_key,
        models,
        &[],
        None,
        rules,
        skills,
        &[],
        &[],
        &policy,
    )
}

#[expect(clippy::too_many_arguments, reason = "Preserves public signature")]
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

#[expect(clippy::too_many_arguments, reason = "Preserves public signature")]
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
    let mut root = Map::from_iter([("scope".into(), Value::String(scope.into()))]);
    put_strs(&mut root, "skills", skill_names);
    Value::Object(root)
}

pub struct AgentIdentity {
    pub id: String,
    pub progressive_skills: bool,
    pub capabilities: crate::agent_labels::AgentCapabilities,
}

pub async fn resolve_agent_identity(host: &LocalHost, plugin_id: &str) -> AgentIdentity {
    let list = host
        .call_agent(plugin_id, "list-agents", json!({}))
        .await
        .ok();
    if let Some(ref l) = list {
        crate::agent_labels::register_list_agents_json(l, Some(plugin_id));
    }
    let capabilities = crate::agent_labels::capabilities_for(plugin_id);
    let item = list
        .as_ref()
        .and_then(|l| l.as_array())
        .and_then(|a| a.first());
    AgentIdentity {
        id: item
            .and_then(|i| i.get("id").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| plugin_id.strip_prefix("agent-").unwrap_or(plugin_id))
            .into(),
        progressive_skills: item
            .and_then(|i| i.get("progressive_skills").and_then(Value::as_bool))
            .unwrap_or(capabilities.progressive_skills),
        capabilities,
    }
}

async fn load_router_settings(admin: &AdminClient, cached: Option<&[PluginInfo]>) -> Option<Value> {
    let fetched;
    let plugins = match cached {
        Some(l) => l,
        None => {
            fetched = admin.plugins().await.ok()?;
            &fetched
        }
    };
    let rid = plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "router")
        })?
        .id
        .as_str();
    if let Ok(v) = admin.settings(rid, "default").await
        && v.as_object().is_some_and(|o| !o.is_empty())
    {
        return Some(v);
    }
    admin
        .router_config()
        .await
        .ok()
        .and_then(|c| zenpie_x::json::to_value(c).ok())
}

fn host_err(err: zenpie_agent::HostError) -> String {
    match err {
        zenpie_agent::HostError::NotReady { id, state } if state == "Inactive" => {
            format!("插件 {id} 尚未启用，请在卡片右上角点击「启用插件」后再同步")
        }
        zenpie_agent::HostError::NotReady { id, state }
            if state.starts_with("PendingConfirmation") =>
        {
            format!("插件 {id} 待确认信任，请前往「插件中心」点击「确认信任」后再同步")
        }
        zenpie_agent::HostError::NotReady { id, state } => {
            format!("插件 {id} 未就绪（{state}），请前往「插件中心」检查状态或重新安装")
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
    let skills = managed_skills(&host.dirs().plugins(), plugin_id, user_home, os_config_dir);
    host.plan_unsync(
        plugin_id,
        &agent_id,
        build_agent_unsync_input("global", &skills),
    )
    .await
    .map_err(host_err)
}

pub async fn plan_agent_stop_takeover(
    host: &LocalHost,
    data_dir: &Path,
    plugin_id: &str,
    user_home: Option<&Path>,
    os_config_dir: Option<&Path>,
) -> Result<Preview, String> {
    let preview = plan_agent_unsync(host, plugin_id, user_home, os_config_dir).await?;
    Ok(
        match super::baseline::load_takeover_baseline(data_dir, plugin_id) {
            Some(b) => super::baseline::merge_takeover_baseline_into_unsync_preview(preview, &b),
            None => preview,
        },
    )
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
enum KeyMode {
    Ensure,
    Existing,
}

fn unattended_key_mode(plugin_id: &str) -> KeyMode {
    let uses_store = crate::agent_labels::launch_spec_for(plugin_id).is_none()
        && crate::agent_labels::auth_delivery_for(plugin_id)
            .is_some_and(|d| d.kind == "desktop_key_store");
    if uses_store {
        KeyMode::Existing
    } else {
        KeyMode::Ensure
    }
}

pub async fn plan_agent_sync_for(spec: AgentSyncPlanSpec<'_>) -> Result<Preview, String> {
    plan_inner(spec, KeyMode::Ensure, None).await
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
    let (home, store) = (
        zenpie_x::dirs::home_dir(),
        AgentKeyStore::in_data_dir(data_dir),
    );
    let os_cfg = home.as_deref().map(default_os_config_dir);
    let spec = AgentSyncPlanSpec {
        admin,
        host,
        config_dir,
        store: &store,
        inference_url,
        plugin_id,
        policy,
        user_home: home.as_deref(),
        os_config_dir: os_cfg.as_deref(),
    };
    plan_inner(spec, unattended_key_mode(plugin_id), None).await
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
    let store = AgentKeyStore::in_data_dir(data_dir);
    let spec = AgentSyncPlanSpec {
        admin,
        host,
        config_dir: &shared.config_dir,
        store: &store,
        inference_url,
        plugin_id,
        policy,
        user_home: shared.user_home.as_deref(),
        os_config_dir: shared.os_config_dir.as_deref(),
    };
    plan_inner(spec, unattended_key_mode(plugin_id), Some(shared)).await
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
            .map(|p| !p.is_empty());
    }
    let store = AgentKeyStore::in_data_dir(data_dir);
    let id = resolve_agent_identity(host, plugin_id).await;
    let key_id = effective_agent_key_id(plugin_id, &id.id);
    let needs_key = (policy.sync_models && id.capabilities.supports_model_sync())
        || (policy.sync_mcp && id.capabilities.supports_mcp);
    if needs_key
        && peek_valid_agent_api_key(admin, &store, &key_id)
            .await?
            .is_none()
    {
        return Ok(true);
    }
    let home = zenpie_x::dirs::home_dir();
    let os_cfg = home.as_deref().map(default_os_config_dir);
    let spec = AgentSyncPlanSpec {
        admin,
        host,
        config_dir,
        store: &store,
        inference_url,
        plugin_id,
        policy,
        user_home: home.as_deref(),
        os_config_dir: os_cfg.as_deref(),
    };
    plan_inner(spec, KeyMode::Existing, None)
        .await
        .map(|p| !p.is_empty())
}

async fn resolve_models(
    admin: &AdminClient,
    inference_url: &str,
    api_key: Option<&str>,
    ctx: &SharedAgentSyncContext,
    policy: &AgentSyncPolicy,
    agent_id: &str,
    supports_effort: bool,
) -> (Vec<String>, Vec<AgentModelDetail>, Option<String>) {
    let (router, pm, keypools, mp, active) = (
        ctx.router_settings.as_ref(),
        ctx.provider_models.as_ref(),
        ctx.keypools.as_deref(),
        ctx.model_policy.as_ref(),
        ctx.active_provider_plugins.as_ref(),
    );
    let live_raw = match api_key {
        Some(k) => admin.inference_models_detailed(inference_url, k).await.ok(),
        None => None,
    };
    let pt = collect_known_pure_passthrough_ids(router, pm);
    let live_pt: BTreeSet<&str> = live_raw
        .iter()
        .flatten()
        .filter(|i| is_inference_model_pure_passthrough(i, &pt))
        .map(|i| i.id.trim())
        .collect();
    let filtered: Option<Vec<InferenceModelItem>> = live_raw
        .as_deref()
        .map(|i| filter_chat_live_models(i, router, pm));
    let live_ids: Option<Vec<String>> = filtered
        .as_ref()
        .map(|i| i.iter().map(|m| m.id.clone()).collect());
    let merged = merge_live_or_fallback_models_with_plugins(
        live_ids.as_deref(),
        router,
        pm,
        keypools,
        active,
    );
    let has_cat =
        live_ids.is_some() || pm.is_some_and(|p| !p.providers.is_empty()) || active.is_some();
    let pref = policy
        .default_model
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && !pt.contains(*t) && !live_pt.contains(*t))
        .and_then(|t| {
            if merged.iter().any(|m| m == t) {
                return Some(t.to_string());
            }
            let suffix = format!("/{t}");
            if let Some(q) = merged.iter().find(|m| m.ends_with(&suffix)) {
                return Some(q.clone());
            }
            if !has_cat {
                return (router.is_some() || t.contains('/')).then(|| t.to_string());
            }
            let (prefix, _) = t.split_once('/')?;
            let direct = pm.is_some_and(|p| {
                p.providers.iter().any(|e| {
                    e.provider_id == prefix
                        && active.is_none_or(|a| a.contains(&e.plugin_id))
                        && super::is_provider_entry_configured(e, keypools)
                })
            });
            let peer = filtered
                .as_ref()
                .is_some_and(|is| is.iter().any(|m| m.owned_by == format!("peer:{prefix}")));
            (direct || peer).then(|| t.to_string())
        });
    let ordered: Vec<String> = apply_agent_default_model(merged, pref.as_deref())
        .into_iter()
        .enumerate()
        .filter(|(i, m)| *i == 0 || policy.shows_model(m))
        .map(|(_, m)| m)
        .collect();
    let details = build_agent_model_details(
        &ordered,
        filtered.as_deref().unwrap_or_default(),
        pm,
        router,
        mp,
        Some(agent_id),
    );
    let effort = supports_effort
        .then(|| resolve_sync_reasoning_effort(&details, policy, mp, agent_id))
        .flatten();
    (ordered, details, effort)
}

async fn plan_inner<'a>(
    spec: AgentSyncPlanSpec<'a>,
    key_mode: KeyMode,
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
    let (agent_id, caps) = (identity.id, &identity.capabilities);
    let sync_models = policy.sync_models && caps.supports_model_sync();
    let sync_mcp = policy.sync_mcp && caps.supports_mcp;
    let supports_effort = sync_models && caps.supports_effort();
    let eff_policy = AgentSyncPolicy {
        sync_models,
        sync_mcp,
        ..policy.clone()
    };
    let owned_shared;
    let ctx = match shared {
        Some(s) => s,
        None => {
            owned_shared = SharedAgentSyncContext::load_for_policies(
                admin,
                host,
                config_dir,
                std::slice::from_ref(&eff_policy),
                user_home.map(Path::to_path_buf),
                os_config_dir.map(Path::to_path_buf),
            )
            .await?;
            &owned_shared
        }
    };
    let key_id = effective_agent_key_id(plugin_id, &agent_id);
    let api_key = if sync_models || sync_mcp {
        match key_mode {
            KeyMode::Ensure => Some(ensure_agent_api_key(admin, store, &key_id).await?),
            KeyMode::Existing => peek_valid_agent_api_key(admin, store, &key_id).await?,
        }
    } else {
        None
    };
    let (models, details, effort) = if sync_models {
        resolve_models(
            admin,
            inference_url,
            api_key.as_deref(),
            ctx,
            policy,
            &agent_id,
            supports_effort,
        )
        .await
    } else {
        (Vec::new(), Vec::new(), None)
    };
    let applied_effort = host
        .agent_sync_state(plugin_id)
        .and_then(|r| r.applied_fields.get(REASONING_EFFORT_FIELD).cloned());
    let effort_upd = if supports_effort {
        sync_effort_update(effort.as_deref(), applied_effort.as_deref())
    } else {
        applied_effort.is_some().then_some(None)
    };
    let effort_changed = supports_effort && effort_upd.is_some();
    let applied_fields = effort_upd
        .map(|v| BTreeMap::from([(REASONING_EFFORT_FIELD.into(), v)]))
        .unwrap_or_default();
    let plugins_dir = host.dirs().plugins();
    let (res_skills, remove_skills, prune_files) = if policy.sync_skills {
        let resolved = ctx
            .skills_catalog
            .resolve_for_agent(host, &agent_id)
            .await?;
        let keep = collect_managed_skill_keep_names(
            &resolved.skills,
            &resolved.dynamic_skills,
            identity.progressive_skills,
        );
        let (stale, prune) = match (user_home, os_config_dir) {
            (Some(h), Some(c)) => {
                let st = inspect_agent_private_state_in_dirs(&plugins_dir, plugin_id, h, c);
                let pr = if policy.mode == AgentOwnershipMode::FullTakeover {
                    collect_private_skill_prune_files_from_state(&st, h, c, &keep)
                } else {
                    Vec::new()
                };
                (
                    st.managed_skill_names
                        .into_iter()
                        .filter(|n| !keep.contains(n))
                        .collect(),
                    pr,
                )
            }
            _ => (Vec::new(), Vec::new()),
        };
        (resolved, stale, prune)
    } else {
        (
            self::skills::ResolvedAgentSkills::default(),
            managed_skills(&plugins_dir, plugin_id, user_home, os_config_dir),
            Vec::new(),
        )
    };
    let mcp_desc = sync_mcp
        .then(|| ctx.mcp_description_for(&agent_id))
        .flatten();
    let input = build_agent_sync_input_for(AgentSyncInputSpec {
        base_url: inference_url,
        api_key: api_key.as_deref(),
        models: &models,
        model_details: &details,
        reasoning_effort: effort.as_deref(),
        reasoning_effort_changed: effort_changed,
        mcp_description: mcp_desc.as_deref(),
        rules: policy
            .sync_rules
            .then_some(ctx.global_rules.as_deref())
            .flatten(),
        skills: &res_skills.skills,
        dynamic_skills: &res_skills.dynamic_skills,
        remove_skills: &remove_skills,
        prune_files: &prune_files,
        policy: &eff_policy,
    });
    let res = if res_skills.refs.is_empty() {
        host.plan_sync(plugin_id, &agent_id, input).await
    } else {
        host.plan_sync_with_refs(plugin_id, &agent_id, input, &res_skills.refs)
            .await
    };
    res.map(|mut preview| {
        if let Some(b) = super::baseline::load_takeover_baseline(&host.dirs().data, plugin_id) {
            preview = super::baseline::merge_disabled_dimensions_from_baseline(
                preview,
                &b,
                sync_models,
                sync_mcp,
                policy.sync_rules,
                policy.sync_skills,
                &caps.rules_paths,
                policy.mode == AgentOwnershipMode::Merge,
            );
        }
        preview.applied_fields = applied_fields;
        preview
    })
    .map_err(host_err)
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

#[expect(clippy::too_many_arguments, reason = "Preserves E2E sandbox signature")]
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
