use std::collections::BTreeSet;
use std::path::Path;

use crate::client::AdminClient;
use serde_json::{Map, Value, json};
use zenpie_agent::{DriftPolicy, LocalHost, Preview};
use zenpie_api::{InferenceModelItem, PluginState};

use super::credentials::{AgentKeyStore, ensure_agent_api_key, read_global_rules};
use super::models::{
    annotate_managed_route_detail, build_agent_model_details, extract_static_skills,
    merge_live_or_fallback_models, resolve_agent_sync_models,
};
use super::policy::{
    AgentModelDetail, AgentOwnershipMode, AgentSyncOptions, AgentSyncPolicy,
    collect_private_skill_prune_files, default_os_config_dir, inspect_agent_private_state,
    inspect_agent_private_state_in_dirs,
};
use super::protocols::{
    collect_known_pure_passthrough_ids, filter_chat_live_models,
    is_inference_model_pure_passthrough,
};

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
#[expect(
    clippy::too_many_arguments,
    reason = "public agent sync builder signature preserved for external callers and tests"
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
#[expect(
    clippy::too_many_arguments,
    reason = "public agent sync detail builder signature preserved for external callers and tests"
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
    if let Some(effort) = reasoning_effort
        .map(str::trim)
        .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
    {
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

/// `plan-sync` 失败分类：显式区分外部手改漂移（`Drift`）与常规错误，便于桌面端弹出逐文件跳过/覆盖引导。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanSyncError {
    /// 目标受管文件被外部手工修改，暂停自动覆盖。
    Drift {
        /// 发生漂移的虚拟路径（如 `~/.claude/CLAUDE.md`）。
        path: String,
        /// 面向用户的事实说明。
        message: String,
    },
    /// 其他错误（插件未就绪、权限不足、IO 错误等）。
    Other(String),
}

impl PlanSyncError {
    /// 转为平面错误文案。
    pub fn into_message(self) -> String {
        match self {
            Self::Drift { message, .. } | Self::Other(message) => message,
        }
    }
}

fn classify_host_plan_error(err: zenpie_agent::HostError) -> PlanSyncError {
    match err {
        zenpie_agent::HostError::Sync(zenpie_agent::SyncError::Drift(path)) => {
            let message = format!("{path} 已被手动修改，已暂停自动覆盖");
            PlanSyncError::Drift { path, message }
        }
        other => PlanSyncError::Other(format_host_plan_error(other)),
    }
}

fn format_host_plan_error(err: zenpie_agent::HostError) -> String {
    match err {
        zenpie_agent::HostError::NotReady { id, state } => {
            if state == "Inactive" {
                format!("插件 {id} 尚未启用，请先在「插件」页启用后再预览变更")
            } else if state.starts_with("PendingConfirmation") {
                format!("插件 {id} 待确认信任，请先在「插件」页确认信任后再预览变更")
            } else {
                format!("插件 {id} 未就绪（{state}），请在「插件」页检查状态或重新安装")
            }
        }
        other => other.to_string(),
    }
}

/// 带完整 [`AgentSyncPolicy`] 的端到端 `plan-sync`，保留结构化 `Drift` 错误分支供桌面端展示漂移决策。
pub async fn plan_agent_sync_with_policy_outcome(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
) -> Result<Preview, PlanSyncError> {
    plan_agent_sync_with_policy_and_drift_outcome(
        admin,
        host,
        config_dir,
        data_dir,
        inference_url,
        plugin_id,
        policy,
        &DriftPolicy::default(),
    )
    .await
}

/// 带完整 [`AgentSyncPolicy`] 与逐文件 [`DriftPolicy`] 的端到端 `plan-sync`。
#[expect(
    clippy::too_many_arguments,
    reason = "public plan-sync entry point signature preserved for callers"
)]
pub async fn plan_agent_sync_with_policy_and_drift_outcome(
    admin: &AdminClient,
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
    inference_url: &str,
    plugin_id: &str,
    policy: &AgentSyncPolicy,
    drift_policy: &DriftPolicy,
) -> Result<Preview, PlanSyncError> {
    let store = AgentKeyStore::in_data_dir(data_dir);
    let home = zenpie_x::dirs::home_dir();
    let os_config = home.as_deref().map(default_os_config_dir);
    plan_agent_sync_with_store_policy_outcome(PlanSyncStoreParams {
        admin,
        host,
        config_dir,
        store: &store,
        inference_url,
        plugin_id,
        policy,
        drift_policy,
        user_home: home.as_deref(),
        os_config_dir: os_config.as_deref(),
    })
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
    plan_agent_sync_with_policy_outcome(
        admin,
        host,
        config_dir,
        data_dir,
        inference_url,
        plugin_id,
        policy,
    )
    .await
    .map_err(PlanSyncError::into_message)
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
#[expect(
    clippy::too_many_arguments,
    reason = "public E2E plan-sync entry point signature preserved for integration tests"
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
    plan_agent_sync_with_store_policy_outcome(PlanSyncStoreParams {
        admin,
        host,
        config_dir,
        store,
        inference_url,
        plugin_id,
        policy,
        drift_policy: &DriftPolicy::default(),
        user_home,
        os_config_dir,
    })
    .await
    .map_err(PlanSyncError::into_message)
}

struct PlanSyncStoreParams<'a> {
    admin: &'a AdminClient,
    host: &'a LocalHost,
    config_dir: &'a Path,
    store: &'a AgentKeyStore,
    inference_url: &'a str,
    plugin_id: &'a str,
    policy: &'a AgentSyncPolicy,
    drift_policy: &'a DriftPolicy,
    user_home: Option<&'a Path>,
    os_config_dir: Option<&'a Path>,
}

async fn plan_agent_sync_with_store_policy_outcome(
    params: PlanSyncStoreParams<'_>,
) -> Result<Preview, PlanSyncError> {
    let PlanSyncStoreParams {
        admin,
        host,
        config_dir,
        store,
        inference_url,
        plugin_id,
        policy,
        drift_policy,
        user_home,
        os_config_dir,
    } = params;

    if policy.mode == AgentOwnershipMode::Private {
        return Err(PlanSyncError::Other(format!(
            "{plugin_id} 当前为「不接管」模式，不会写入其配置（可切换为「合并接管 / 完全接管」，或点击「预览解绑」撤回旧条目）"
        )));
    }

    let agent_id = resolve_agent_id(host, plugin_id).await;
    let api_key = if policy.sync_models || policy.sync_mcp {
        Some(
            ensure_agent_api_key(admin, store, &agent_id)
                .await
                .map_err(PlanSyncError::Other)?,
        )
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
        // 嵌入 / 重排这类纯透传模型不能给编程 Agent 当对话模型用，实时列表与离线回退都要剔除。
        let passthrough_ids =
            collect_known_pure_passthrough_ids(router_settings.as_ref(), provider_models.as_ref());
        let live_passthrough_ids: BTreeSet<String> = live_detailed_res
            .iter()
            .flatten()
            .filter(|item| is_inference_model_pure_passthrough(item, &passthrough_ids))
            .map(|item| item.id.trim().to_string())
            .collect();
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
        let is_passthrough = |m: &Option<String>| {
            m.as_deref()
                .map(str::trim)
                .is_some_and(|id| passthrough_ids.contains(id) || live_passthrough_ids.contains(id))
        };
        let mut chat_policy = policy.clone();
        if is_passthrough(&chat_policy.default_model) {
            chat_policy.default_model = None;
        }
        if is_passthrough(&chat_policy.backup_model) {
            chat_policy.backup_model = None;
        }
        let (ordered, managed_route) = resolve_agent_sync_models(merged, &agent_id, &chat_policy);
        let live_detailed = filtered_live_detailed.unwrap_or_default();
        let mut details = build_agent_model_details(
            &ordered,
            &live_detailed,
            provider_models.as_ref(),
            router_settings.as_ref(),
            model_policy.as_ref(),
            Some(&agent_id),
        );
        annotate_managed_route_detail(&mut details, managed_route.as_ref());
        let effort = policy
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                model_policy
                    .as_ref()
                    .and_then(|p| p.reasoning_effort_for_agent(Some(&agent_id)))
                    .map(str::to_string)
            });
        (ordered, details, effort)
    } else {
        (Vec::new(), Vec::new(), None)
    };

    let rules = if policy.sync_rules {
        read_global_rules(config_dir).map_err(PlanSyncError::Other)?
    } else {
        None
    };

    let (skills, remove_skills, prune_files) = if policy.sync_skills {
        let skills = if host.skills_hub().is_some() {
            let index = host
                .call_skills("list-index", json!({"scope": {"agent": agent_id}}))
                .await
                .map_err(|e| PlanSyncError::Other(e.to_string()))?;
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
    host.plan_sync_with_policy(plugin_id, &agent_id, input, drift_policy)
        .await
        .map_err(classify_host_plan_error)
}
