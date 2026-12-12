use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::Mutex;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, LocalPlugin, LocalState, Preview};

use super::types::{Update, ZedCredentialUpdate};
use super::views::live_agent_rows;
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy, ZedCredentialSync};
use crate::client::AdminClient;
use crate::matrix::canonical_agent_id;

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

    pub(super) fn for_sse_event(event: &str) -> Option<Self> {
        match event {
            "provider.models_updated"
            | "keypool.changed"
            | "router.changed"
            | "models.policy_updated"
            | "peer.state_changed"
            | "peer.catalog_changed" => Some(Self::models()),
            "mcp.changed" => Some(Self::mcp()),
            "skills.changed" | "skills.updated" => Some(Self::skills()),
            "agent_rules.updated" => Some(Self::rules()),
            "hello"
            | "resync"
            | "config.changed"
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

    pub(super) fn for_hub_request(request: &crate::hub::Request) -> Option<Self> {
        use crate::hub::Request;
        match request {
            Request::AddPoolKey { .. }
            | Request::UpdatePoolKey { .. }
            | Request::ProviderFinish { .. }
            | Request::SaveProviderStdInstance { .. }
            | Request::DeleteProviderStdInstance { .. } => Some(Self::models()),
            Request::McpConfirm(_)
            | Request::McpAddManual(_)
            | Request::McpImportBatch(_)
            | Request::McpUpdateServer { .. } => Some(Self::mcp()),
            Request::SkillsConfirm { .. } | Request::SkillsAdoptExternal { .. } => {
                Some(Self::skills())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AutoResyncCandidate {
    pub(super) plugin_id: String,
    pub(super) policy: AgentSyncPolicy,
}

#[derive(Clone)]
pub(super) struct AutoResyncContext {
    pub(super) admin: AdminClient,
    pub(super) host: Arc<LocalHost>,
    pub(super) config_dir: PathBuf,
    pub(super) data_dir: PathBuf,
    pub(super) inference_url: String,
    pub(super) lock: Arc<Mutex<()>>,
    pub(super) enabled: Arc<AtomicBool>,
    pub(super) epoch: Arc<AtomicU64>,
    pub(super) tx: UnboundedSender<Update>,
}

impl AutoResyncContext {
    pub(super) fn is_valid(&self, expected_epoch: u64) -> bool {
        self.enabled.load(Ordering::Acquire) && self.epoch.load(Ordering::Acquire) == expected_epoch
    }
}

fn policy_matches_scope(policy: &AgentSyncPolicy, scope: AutoResyncScope) -> bool {
    (scope.models && policy.sync_models)
        || (scope.mcp && policy.sync_mcp)
        || (scope.skills && policy.sync_skills)
        || (scope.rules && policy.sync_rules)
}

pub(super) fn select_auto_resync_candidates(
    plugins: &[LocalPlugin],
    detections: &BTreeMap<String, (bool, Option<String>)>,
    synced_plugin_ids: &BTreeSet<String>,
    policies: &BTreeMap<String, AgentSyncPolicy>,
    scope: AutoResyncScope,
    only_plugin_id: Option<&str>,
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
        .filter_map(|p| {
            let policy = policies
                .get(&p.id)
                .cloned()
                .unwrap_or_else(AgentSyncPolicy::default_private);
            if policy.mode == AgentOwnershipMode::Private || !policy_matches_scope(&policy, scope) {
                return None;
            }
            Some(AutoResyncCandidate {
                plugin_id: p.id.clone(),
                policy,
            })
        })
        .collect()
}

pub(super) fn has_managed_file_drift(
    preview: &Preview,
    managed_files_sha256: &BTreeMap<String, String>,
) -> bool {
    for change in &preview.changes {
        let Some(recorded) = managed_files_sha256.get(&change.path) else {
            continue;
        };
        let current = zenpie_x::crypto::sha256_file(&change.real).ok();
        if current.as_deref() != Some(recorded.as_str()) {
            return true;
        }
    }
    false
}

pub(super) async fn sync_zed_credentials_for_preview(
    admin: &AdminClient,
    data_dir: &std::path::Path,
    plugin_id: &str,
    preview: &Preview,
    inference_url: &str,
    allow_mint: bool,
    tx: &UnboundedSender<Update>,
) -> Option<Result<ZedCredentialSync, String>> {
    let action =
        crate::agent_sync::zed_credential_sync_for_preview(plugin_id, preview, inference_url)?;
    match &action {
        ZedCredentialSync::Write { api_url } => {
            let store = crate::agent_sync::AgentKeyStore::in_data_dir(data_dir);
            let key_res = if allow_mint {
                crate::agent_sync::ensure_agent_api_key(admin, &store, "zed").await
            } else {
                crate::agent_sync::existing_agent_api_key(admin, &store, "zed")
                    .await
                    .and_then(|opt| opt.ok_or_else(|| "Zed 推理密钥已失效".to_string()))
            };
            match key_res {
                Ok(key) => {
                    let _ = tx.send(Update::ZedCredentials(ZedCredentialUpdate {
                        api_url: api_url.clone(),
                        api_key: Some(key),
                    }));
                    Some(Ok(action))
                }
                Err(err) => Some(Err(err)),
            }
        }
        ZedCredentialSync::Delete { api_url } => {
            let _ = tx.send(Update::ZedCredentials(ZedCredentialUpdate {
                api_url: api_url.clone(),
                api_key: None,
            }));
            Some(Ok(action))
        }
    }
}

pub(super) async fn auto_resync_local_agents(
    ctx: &AutoResyncContext,
    scope: AutoResyncScope,
    only_plugin_id: Option<&str>,
    expected_epoch: u64,
) {
    if scope.is_empty() || !ctx.is_valid(expected_epoch) {
        return;
    }
    let _guard = ctx.lock.lock().await;
    if !ctx.is_valid(expected_epoch) {
        return;
    }
    let states = ctx.host.agent_sync_states();
    let synced_ids: BTreeSet<String> = states.keys().cloned().collect();
    if synced_ids.is_empty() {
        return;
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
    );
    if candidates.is_empty() {
        return;
    }

    let key_store = crate::agent_sync::AgentKeyStore::in_data_dir(&ctx.data_dir);
    let mut any_synced = false;
    for candidate in candidates {
        if !ctx.is_valid(expected_epoch) {
            break;
        }
        let agent_id = canonical_agent_id(&candidate.plugin_id);
        if candidate.policy.sync_models || candidate.policy.sync_mcp {
            let has_valid_key =
                crate::agent_sync::existing_agent_api_key(&ctx.admin, &key_store, &agent_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some();
            if !has_valid_key {
                continue;
            }
        }
        let Ok(preview) = crate::agent_sync::plan_agent_sync_with_policy(
            &ctx.admin,
            &ctx.host,
            &ctx.config_dir,
            &ctx.data_dir,
            &ctx.inference_url,
            &candidate.plugin_id,
            &candidate.policy,
        )
        .await
        else {
            continue;
        };
        if preview.is_empty() || !ctx.is_valid(expected_epoch) {
            continue;
        }
        if let Some(record) = states.get(&candidate.plugin_id)
            && has_managed_file_drift(&preview, &record.managed_files_sha256)
        {
            continue;
        }
        let Ok(snapshot_id) = ctx.host.apply(&preview, &preview.digest) else {
            continue;
        };
        any_synced = true;
        let _ = sync_zed_credentials_for_preview(
            &ctx.admin,
            &ctx.data_dir,
            &candidate.plugin_id,
            &preview,
            &ctx.inference_url,
            false,
            &ctx.tx,
        )
        .await;
        let _ = ctx.tx.send(Update::AgentAutoSynced {
            agent_id,
            last_snapshot: Some(snapshot_id),
        });
    }

    if any_synced {
        let _ = ctx.tx.send(Update::Agents(live_agent_rows(
            &ctx.host,
            &ctx.config_dir,
            &ctx.data_dir,
        )));
    }
}

pub(super) fn spawn_auto_resync_local_agents(
    ctx: AutoResyncContext,
    scope: AutoResyncScope,
    only_plugin_id: Option<String>,
) {
    if scope.is_empty() {
        return;
    }
    let expected_epoch = ctx.epoch.load(Ordering::Acquire);
    if !ctx.is_valid(expected_epoch) {
        return;
    }
    tokio::spawn(async move {
        auto_resync_local_agents(&ctx, scope, only_plugin_id.as_deref(), expected_epoch).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenpie_agent::FileChange;

    fn agent_plugin(id: &str, active: bool) -> LocalPlugin {
        LocalPlugin {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            version: "1.0.0".into(),
            kind: "declarative".into(),
            slots: vec!["agent".into()],
            enabled: active,
            state: if active {
                LocalState::Active
            } else {
                LocalState::Inactive
            },
            source: "official".into(),
            sha256: None,
            can_rollback: false,
            capabilities: serde_json::Value::Null,
        }
    }

    #[test]
    fn select_auto_resync_respects_private_mode_synced_state_and_scope() {
        let plugins = vec![
            agent_plugin("agent-claude", true),
            agent_plugin("agent-codex", true),
            agent_plugin("agent-pi", true),
            agent_plugin("agent-zed", false),
        ];
        let detections = BTreeMap::from([
            ("agent-claude".into(), (true, Some("/bin/claude".into()))),
            ("agent-codex".into(), (true, Some("/bin/codex".into()))),
            ("agent-pi".into(), (true, Some("/bin/pi".into()))),
            ("agent-zed".into(), (true, Some("/bin/zed".into()))),
        ]);
        let synced = BTreeSet::from([
            "agent-claude".into(),
            "agent-codex".into(),
            "agent-zed".into(),
        ]);
        let policies = BTreeMap::from([
            (
                "agent-claude".into(),
                AgentSyncPolicy {
                    mode: AgentOwnershipMode::Merge,
                    sync_models: true,
                    sync_mcp: false,
                    sync_skills: true,
                    sync_rules: true,
                    ..AgentSyncPolicy::default()
                },
            ),
            (
                "agent-codex".into(),
                AgentSyncPolicy {
                    mode: AgentOwnershipMode::Private,
                    ..AgentSyncPolicy::default()
                },
            ),
        ]);

        let model_cands = select_auto_resync_candidates(
            &plugins,
            &detections,
            &synced,
            &policies,
            AutoResyncScope::models(),
            None,
        );
        assert_eq!(model_cands.len(), 1);
        assert_eq!(model_cands[0].plugin_id, "agent-claude");

        let mcp_cands = select_auto_resync_candidates(
            &plugins,
            &detections,
            &synced,
            &policies,
            AutoResyncScope::mcp(),
            None,
        );
        assert!(mcp_cands.is_empty());

        assert_eq!(
            AutoResyncScope::for_sse_event("agent_rules.updated"),
            Some(AutoResyncScope::rules())
        );
        assert_eq!(
            AutoResyncScope::for_sse_event("skills.updated"),
            Some(AutoResyncScope::skills())
        );
        assert_eq!(
            AutoResyncScope::for_sse_event("hello"),
            Some(AutoResyncScope::all())
        );
        assert_eq!(
            AutoResyncScope::for_sse_event("resync"),
            Some(AutoResyncScope::all())
        );
    }

    #[test]
    fn managed_file_drift_detects_manual_edit_before_auto_apply() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("settings.json");
        std::fs::write(&file, b"{\"model\":\"original\"}").expect("write");
        let recorded = zenpie_x::crypto::sha256_file(&file).expect("hash");

        let preview = Preview {
            agent: "agent-pi".into(),
            digest: "d".into(),
            changes: vec![FileChange {
                path: "~/.pi/settings.json".into(),
                real: file.clone(),
                before: None,
                after: Some("{}".into()),
            }],
        };
        let hashes = BTreeMap::from([("~/.pi/settings.json".into(), recorded)]);
        assert!(!has_managed_file_drift(&preview, &hashes));

        std::fs::write(&file, b"{\"model\":\"hand-edited\"}").expect("edit");
        assert!(has_managed_file_drift(&preview, &hashes));
    }
}
