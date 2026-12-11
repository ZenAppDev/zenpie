//! 本机已接入 AI 工具（如 `agent-pi`、`agent-zed` 等）的统一自动重同步调度器。
//!
//! 任何改变可用模型目录、密钥池、路由、模型/思考策略、MCP、Skills、全局规则或插件启停的操作，
//! 都会通过本模块对「已启用 + 本机已检测到二进制 + 曾经同步过 + 非私有保留 + 开启对应维度」的本机工具
//! 执行幂等重算与增量落盘；若 `Preview::is_empty()` 则直接跳过落盘，避免产生空快照或清空哈希跟踪状态。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, LocalPlugin, LocalState};

use super::views::live_agent_rows;
use super::{Update, ZedCredentialUpdate};
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::client::AdminClient;

/// 触发本机 AI 工具自动重同步的变更维度掩码。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct AutoResyncScope {
    pub(super) models: bool,
    pub(super) mcp: bool,
    pub(super) skills: bool,
    pub(super) rules: bool,
}

impl AutoResyncScope {
    pub(super) const fn models() -> Self {
        Self {
            models: true,
            mcp: false,
            skills: false,
            rules: false,
        }
    }

    pub(super) const fn mcp() -> Self {
        Self {
            models: false,
            mcp: true,
            skills: false,
            rules: false,
        }
    }

    pub(super) const fn skills() -> Self {
        Self {
            models: false,
            mcp: false,
            skills: true,
            rules: false,
        }
    }

    pub(super) const fn rules() -> Self {
        Self {
            models: false,
            mcp: false,
            skills: false,
            rules: true,
        }
    }

    pub(super) const fn all() -> Self {
        Self {
            models: true,
            mcp: true,
            skills: true,
            rules: true,
        }
    }

    pub(super) const fn is_empty(self) -> bool {
        !self.models && !self.mcp && !self.skills && !self.rules
    }

    /// 映射网关 SSE 事件到对应的本机工具自动重同步维度。
    pub(super) fn for_sse_event(event: &str) -> Option<Self> {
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
            | "plugin.exclusive_switched" => Some(Self::all()),
            _ => None,
        }
    }

    /// 映射 `Command::Hub` 请求到对应的本机工具自动重同步维度。
    pub(super) fn for_hub_request(request: &crate::hub::Request) -> Option<Self> {
        use crate::hub::Request;
        match request {
            Request::AddPoolKey { .. }
            | Request::UpdatePoolKey { .. }
            | Request::ProviderFinish { .. }
            | Request::SaveProviderStdInstance { .. }
            | Request::DeleteProviderStdInstance { .. }
            | Request::SaveRouterSettings(_) => Some(Self::models()),
            Request::McpConfirm(_)
            | Request::McpAddManual(_)
            | Request::McpImportBatch(_)
            | Request::McpUpdateServer { .. }
            | Request::McpDeleteServer { .. } => Some(Self::mcp()),
            Request::SkillsConfirm { .. } => Some(Self::skills()),
            _ => None,
        }
    }
}

/// 单个待自动重同步的本机 Agent 候选条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AutoResyncCandidate {
    pub(super) plugin_id: String,
    pub(super) plugin_name: String,
    pub(super) policy: AgentSyncPolicy,
}

/// 一次自动重同步的结果汇总。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct AutoResyncReport {
    pub(super) synced_names: Vec<String>,
    pub(super) failed_count: usize,
}

/// 供前台命令与异步后台任务共享的本机 Agent 自动重同步上下文。
#[derive(Clone)]
pub(super) struct AutoResyncContext {
    pub(super) admin: AdminClient,
    pub(super) host: Arc<LocalHost>,
    pub(super) config_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) inference_url: String,
    pub(super) lock: Arc<Mutex<()>>,
    pub(super) tx: UnboundedSender<Update>,
}

fn policy_matches_scope(policy: &AgentSyncPolicy, scope: AutoResyncScope) -> bool {
    (scope.models && policy.sync_models)
        || (scope.mcp && policy.sync_mcp)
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

/// 纯函数：从已装本机插件中筛选本次需要自动重同步的已接入 AI 工具列表。
pub(super) fn select_auto_resync_candidates(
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
        .filter(|p| synced_plugin_ids.contains(&p.id))
        .filter(|p| only_plugin_id.is_none_or(|want| want == p.id))
        .filter(|p| only_targets.is_none_or(|targets| target_matches_plugin(targets, &p.id)))
        .filter_map(|p| {
            let policy = policies.get(&p.id).cloned().unwrap_or_default();
            if policy.mode == AgentOwnershipMode::Private || !policy_matches_scope(&policy, scope) {
                return None;
            }
            Some(AutoResyncCandidate {
                plugin_id: p.id.clone(),
                plugin_name: p.name.clone(),
                policy,
            })
        })
        .collect()
}

/// 串行执行本机已接入 AI 工具的幂等自动重同步（空 diff 零落盘、不覆盖手动漂移、自动同步 Zed 钥匙串）。
pub(super) async fn auto_resync_local_agents(
    ctx: &AutoResyncContext,
    scope: AutoResyncScope,
    only_plugin_id: Option<&str>,
    only_targets: Option<&zenpie_decl::Targets>,
) -> AutoResyncReport {
    if scope.is_empty() {
        return AutoResyncReport::default();
    }
    let _guard = ctx.lock.lock().await;
    let states = ctx.host.agent_sync_states();
    let synced_ids: BTreeSet<String> = states.keys().cloned().collect();
    if synced_ids.is_empty() {
        return AutoResyncReport::default();
    }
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

    let mut report = AutoResyncReport::default();
    for candidate in candidates {
        match crate::agent_sync::plan_agent_sync_with_policy(
            &ctx.admin,
            &ctx.host,
            &ctx.config_dir,
            &ctx.data_dir,
            &ctx.inference_url,
            &candidate.plugin_id,
            &candidate.policy,
        )
        .await
        {
            Ok(preview) => {
                if preview.is_empty() {
                    continue;
                }
                match ctx.host.apply(&preview, &preview.digest) {
                    Ok(_) => {
                        report.synced_names.push(candidate.plugin_name);
                        if let Some(action) = crate::agent_sync::zed_credential_sync_for_preview(
                            &candidate.plugin_id,
                            &preview,
                            &ctx.inference_url,
                        ) {
                            match action {
                                crate::agent_sync::ZedCredentialSync::Write { api_url } => {
                                    let store = crate::agent_sync::AgentKeyStore::in_data_dir(
                                        &ctx.data_dir,
                                    );
                                    if let Ok(key) = crate::agent_sync::ensure_agent_api_key(
                                        &ctx.admin, &store, "zed",
                                    )
                                    .await
                                    {
                                        let _ = ctx.tx.send(Update::ZedCredentials(
                                            ZedCredentialUpdate {
                                                api_url,
                                                api_key: Some(key),
                                            },
                                        ));
                                    }
                                }
                                crate::agent_sync::ZedCredentialSync::Delete { api_url } => {
                                    let _ =
                                        ctx.tx.send(Update::ZedCredentials(ZedCredentialUpdate {
                                            api_url,
                                            api_key: None,
                                        }));
                                }
                            }
                        }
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
        let _ = ctx.tx.send(Update::Agents(live_agent_rows(
            &ctx.host,
            &ctx.config_dir,
            &ctx.data_dir,
        )));
    }
    report
}

/// 在后台异步触发本机已接入 AI 工具自动重同步（串行锁保护，不阻塞主命令循环）。
pub(super) fn spawn_auto_resync_local_agents(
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
