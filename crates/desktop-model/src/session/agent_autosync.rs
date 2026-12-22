use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, LocalPlugin, LocalState};

use super::Update;
use super::views::live_agent_rows;
use super::worker::WorkspaceRuntime;
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy, SharedAgentSyncContext};
use crate::client::AdminClient;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AutoResyncScope {
    pub models: bool,
    pub mcp: bool,
    pub skills: bool,
    pub rules: bool,
}

impl AutoResyncScope {
    pub const fn models() -> Self {
        Self {
            models: true,
            mcp: false,
            skills: false,
            rules: false,
        }
    }

    pub const fn mcp() -> Self {
        Self {
            models: false,
            mcp: true,
            skills: false,
            rules: false,
        }
    }

    pub const fn skills() -> Self {
        Self {
            models: false,
            mcp: false,
            skills: true,
            rules: false,
        }
    }

    pub const fn rules() -> Self {
        Self {
            models: false,
            mcp: false,
            skills: false,
            rules: true,
        }
    }

    pub const fn all() -> Self {
        Self {
            models: true,
            mcp: true,
            skills: true,
            rules: true,
        }
    }

    pub const fn is_empty(self) -> bool {
        !self.models && !self.mcp && !self.skills && !self.rules
    }

    pub fn for_sse_event(event: &str) -> Option<Self> {
        match event {
            "hello"
            | "resync"
            | "provider.models_updated"
            | "keypool.changed"
            | "router.changed"
            | "models.policy_updated"
            | "peer.state_changed"
            | "peer.catalog_changed" => Some(Self::models()),
            "mcp.changed" => Some(Self::mcp()),
            "skills.changed" | "skills.updated" => Some(Self::skills()),
            "agent_rules.updated" => Some(Self::rules()),
            "config.changed"
            | "agent_policies.updated"
            | "plugin.state_changed"
            | "plugin.reloaded"
            | "plugin.updated"
            | "plugin.rolled_back"
            | "plugin.removed"
            | "plugin.exclusive_switched"
            | "sync.status_changed" => Some(Self::all()),
            _ => None,
        }
    }

    pub fn for_hub_request(request: &crate::hub::Request) -> Option<Self> {
        use crate::hub::Request;
        match request {
            Request::AddPoolKey { .. }
            | Request::UpdatePoolKey { .. }
            | Request::ProviderFinish { .. }
            | Request::ProviderFinishLocalImport { .. }
            | Request::GrantProviderHostAndFinish { .. }
            | Request::SaveProviderStdInstance { .. }
            | Request::DeleteProviderStdInstance { .. }
            | Request::ValidateAndSaveRouterSettings { .. } => Some(Self::models()),
            Request::McpConfirm(_)
            | Request::McpAddManual(_)
            | Request::McpImportBatch(_)
            | Request::McpPrepareAndAdd { .. }
            | Request::McpPrepareAndUpdate { .. }
            | Request::McpDeleteServer { .. } => Some(Self::mcp()),
            Request::SkillsConfirm { .. } => Some(Self::skills()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoResyncCandidate {
    pub plugin_id: String,
    pub plugin_name: String,
    pub policy: AgentSyncPolicy,
    pub first_takeover: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AutoResyncReport {
    pub synced_names: Vec<String>,
    pub failed_count: usize,
}

#[derive(Clone)]
pub struct AutoResyncContext {
    pub admin: AdminClient,
    pub host: Arc<LocalHost>,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub inference_url: String,
    pub lock: Arc<Mutex<()>>,
    pub tx: UnboundedSender<Update>,
}

fn policy_matches_scope(plugin_id: &str, policy: &AgentSyncPolicy, scope: AutoResyncScope) -> bool {
    let caps = crate::agent_labels::capabilities_for(plugin_id);
    (scope.models && policy.sync_models && caps.supports_model_sync())
        || (scope.mcp && policy.sync_mcp && caps.supports_mcp)
        || (scope.skills && policy.sync_skills)
        || (scope.rules && policy.sync_rules)
}

fn target_matches_plugin(targets: &zenpie_decl::Targets, plugin_id: &str) -> bool {
    let norm = crate::matrix::canonical_agent_id(plugin_id);
    match targets {
        zenpie_decl::Targets::Specific { agents } => agents
            .iter()
            .any(|a| crate::matrix::canonical_agent_id(a) == norm),
        zenpie_decl::Targets::Global | _ => true,
    }
}

pub fn select_auto_resync_candidates(
    plugins: &[LocalPlugin],
    detections: &BTreeMap<String, (bool, Option<String>)>,
    synced_plugin_ids: &BTreeSet<String>,
    policies: &BTreeMap<String, AgentSyncPolicy>,
    scope: AutoResyncScope,
    only_plugin_id: Option<&str>,
    only_targets: Option<&zenpie_decl::Targets>,
) -> Vec<AutoResyncCandidate> {
    if scope.is_empty() {
        return Vec::new();
    }
    plugins
        .iter()
        .filter(|p| p.state == LocalState::Active && p.slots.iter().any(|s| s == "agent"))
        .filter(|p| detections.get(&p.id).is_some_and(|(det, _)| *det))
        .filter(|p| only_plugin_id.is_none_or(|want| want == p.id))
        .filter(|p| only_targets.is_none_or(|targets| target_matches_plugin(targets, &p.id)))
        .filter_map(|p| {
            let policy = policies
                .get(&p.id)
                .filter(|policy| policy.mode != AgentOwnershipMode::Private)?;
            let first_takeover = !synced_plugin_ids.contains(&p.id);
            if !first_takeover && !policy_matches_scope(&p.id, policy, scope) {
                return None;
            }
            Some(AutoResyncCandidate {
                plugin_id: p.id.clone(),
                plugin_name: p.name.clone(),
                policy: policy.clone(),
                first_takeover,
            })
        })
        .collect()
}

async fn finish_first_takeover(ctx: &AutoResyncContext, candidate: &AutoResyncCandidate) {
    if let Err(e) = crate::agent_sync::save_agent_sync_policy(
        &ctx.config_dir,
        &candidate.plugin_id,
        candidate.policy.clone(),
    ) {
        tracing::warn!(
            plugin_id = %candidate.plugin_id,
            error = %e,
            "auto-takeover failed to persist policy"
        );
    }
    let caps = crate::agent_labels::capabilities_for(&candidate.plugin_id);
    if let Some(key_id) = crate::agent_sync::local_key_id_for(
        &candidate.plugin_id,
        candidate.policy.sync_models && caps.supports_model_sync(),
    ) {
        let store = crate::agent_sync::AgentKeyStore::in_data_dir(&ctx.data_dir);
        if let Err(e) = crate::agent_sync::ensure_agent_api_key(&ctx.admin, &store, &key_id).await {
            tracing::warn!(
                plugin_id = %candidate.plugin_id,
                error = %e,
                "auto-takeover failed to provision local key"
            );
        }
    }
}

pub async fn auto_resync_local_agents(
    ctx: &AutoResyncContext,
    scope: AutoResyncScope,
    only_plugin_id: Option<&str>,
    only_targets: Option<&zenpie_decl::Targets>,
) -> AutoResyncReport {
    if scope.is_empty() {
        return AutoResyncReport::default();
    }
    let _guard = ctx.lock.lock().await;
    let synced_ids = ctx.host.agent_synced_ids();
    let detections = ctx.host.detect_agents();
    let policies = crate::agent_sync::load_agent_sync_policies(&ctx.config_dir);
    let plugins = ctx.host.plugins();
    let candidates = select_auto_resync_candidates(
        &plugins,
        &detections,
        &synced_ids,
        &policies,
        scope,
        only_plugin_id,
        only_targets,
    );
    if candidates.is_empty() {
        return AutoResyncReport::default();
    }

    let batch_policies: Vec<AgentSyncPolicy> = candidates
        .iter()
        .map(|c| {
            let caps = crate::agent_labels::capabilities_for(&c.plugin_id);
            AgentSyncPolicy {
                sync_models: c.policy.sync_models && caps.supports_model_sync(),
                sync_mcp: c.policy.sync_mcp && caps.supports_mcp,
                ..c.policy.clone()
            }
        })
        .collect();
    let shared_ctx = match SharedAgentSyncContext::load_for_current_user(
        &ctx.admin,
        &ctx.host,
        &ctx.config_dir,
        &batch_policies,
    )
    .await
    {
        Ok(shared) => Some(shared),
        Err(e) => {
            tracing::warn!(error = %e, "auto-resync failed to load shared batch context; falling back per agent");
            None
        }
    };

    let mut report = AutoResyncReport::default();
    let mut keys_changed = false;
    let mut takeover_names = Vec::new();
    for candidate in candidates {
        let plan_res = match shared_ctx.as_ref() {
            Some(shared) => {
                Box::pin(crate::agent_sync::plan_agent_sync_unattended_with_context(
                    shared,
                    &ctx.admin,
                    &ctx.host,
                    &ctx.data_dir,
                    &ctx.inference_url,
                    &candidate.plugin_id,
                    &candidate.policy,
                ))
                .await
            }
            None => {
                Box::pin(crate::agent_sync::plan_agent_sync_unattended(
                    &ctx.admin,
                    &ctx.host,
                    &ctx.config_dir,
                    &ctx.data_dir,
                    &ctx.inference_url,
                    &candidate.plugin_id,
                    &candidate.policy,
                ))
                .await
            }
        };
        match plan_res {
            Ok(preview) => {
                let preview = if candidate.first_takeover {
                    preview
                } else {
                    preview.without_keychain()
                };
                if preview.is_empty() {
                    let _ = ctx
                        .host
                        .record_applied_fields(&candidate.plugin_id, &preview.applied_fields);
                    continue;
                }
                if candidate.policy.mode == AgentOwnershipMode::FullTakeover
                    && let Err(e) = crate::agent_sync::capture_takeover_baseline_if_needed(
                        &ctx.data_dir,
                        &candidate.plugin_id,
                        &preview,
                    )
                {
                    tracing::warn!(
                        plugin_id = %candidate.plugin_id,
                        error = %e,
                        "auto-resync failed to capture takeover baseline"
                    );
                }
                match ctx.host.apply(&preview, &preview.digest) {
                    Ok(_) => {
                        let _ = ctx
                            .host
                            .record_applied_fields(&candidate.plugin_id, &preview.applied_fields);
                        if candidate.first_takeover {
                            finish_first_takeover(ctx, &candidate).await;
                            takeover_names.push(candidate.plugin_name.clone());
                            keys_changed = true;
                        }
                        let pruned = crate::agent_sync::prune_agent_keys_for_plugin(
                            &ctx.admin,
                            &ctx.host,
                            &ctx.data_dir,
                            &candidate.plugin_id,
                        )
                        .await;
                        if pruned > 0 {
                            keys_changed = true;
                        }
                        report.synced_names.push(candidate.plugin_name);
                    }
                    Err(e) => {
                        report.failed_count += 1;
                        tracing::warn!(
                            plugin_id = %candidate.plugin_id,
                            error = %e,
                            "auto-resync local agent failed on apply"
                        );
                    }
                }
            }
            Err(e) => {
                report.failed_count += 1;
                tracing::warn!(
                    plugin_id = %candidate.plugin_id,
                    error = %e,
                    "auto-resync local agent failed on plan"
                );
            }
        }
    }

    if !report.synced_names.is_empty() {
        let _ = ctx.tx.send(Update::Agents(
            live_agent_rows(&ctx.host, &ctx.config_dir, &ctx.data_dir).await,
        ));
    }
    if !takeover_names.is_empty() {
        let _ = ctx.tx.send(Update::Notice(format!(
            "已接管 {}，之后的改动会自动写入（不想接管可在「AI 工具」关闭接管开关）",
            takeover_names.join("、")
        )));
    }
    if keys_changed && let Ok(keys) = ctx.admin.api_keys().await {
        let _ = ctx.tx.send(Update::ApiKeys(keys));
    }
    report
}

pub fn spawn_auto_resync_local_agents(
    ctx: AutoResyncContext,
    scope: AutoResyncScope,
    only_plugin_id: Option<String>,
) {
    if scope.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let _ = auto_resync_local_agents(&ctx, scope, only_plugin_id.as_deref(), None).await;
    });
}

pub async fn stop_agent_takeover(
    rt: &mut WorkspaceRuntime,
    plugin_id: &str,
    tx: &UnboundedSender<Update>,
) {
    let display_name = crate::agent_labels::resolve_agent_label_with_fallback(plugin_id, plugin_id);
    let preview = match crate::agent_sync::plan_agent_stop_takeover(
        &rt.host,
        &rt.data_dir,
        plugin_id,
        None,
        None,
    )
    .await
    {
        Ok(preview) => preview,
        Err(e) => {
            let _ = tx.send(Update::Error(e));
            return;
        }
    };
    let snapshot = if preview.is_empty() {
        String::new()
    } else {
        match rt.host.apply(&preview, &preview.digest) {
            Ok(id) => id,
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
                return;
            }
        }
    };
    let _ = rt.host.clear_applied_fields(plugin_id);
    crate::agent_sync::clear_takeover_baseline(&rt.data_dir, plugin_id);
    let _ = tx.send(Update::AgentSynced {
        plugin_id: plugin_id.to_string(),
        snapshot,
    });
    let _ = tx.send(Update::Agents(
        live_agent_rows(&rt.host, &rt.config_dir, &rt.data_dir).await,
    ));
    let _ = tx.send(Update::Notice(format!(
        "已停止接管 {display_name}，本机配置已恢复"
    )));
}
