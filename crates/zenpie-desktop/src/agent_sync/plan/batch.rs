//! Shared gateway & disk snapshot for multi-agent sync batches.
//!
//! Fetches gateway metadata, global rules, and the reference-based skills catalog once so syncing
//! multiple agents in `auto_resync_local_agents` avoids redundant HTTP calls, Wasm invocations,
//! and filesystem scans.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use zenpie_agent::LocalHost;
use zenpie_api::{
    McpServerInfo, ModelPolicyDto, PeerInfo, PluginState, PoolStatus, ProviderModelsResponse,
    ReflectedToolInfo,
};

use crate::client::AdminClient;

use super::progressive::build_agent_mcp_description;
use super::skills::SharedSkillsCatalog;
use super::{AgentSyncPolicy, load_router_settings};
use crate::agent_sync::inspect::default_os_config_dir;
use crate::agent_sync::read_global_rules;

/// Pre-fetched gateway, global rules, and reference-based skills snapshot shared across a batch
/// of local agent syncs.
#[derive(Debug, Clone)]
pub struct SharedAgentSyncContext {
    pub(super) active_provider_plugins: Option<BTreeSet<String>>,
    pub(super) router_settings: Option<Value>,
    pub(super) provider_models: Option<ProviderModelsResponse>,
    pub(super) keypools: Option<Vec<PoolStatus>>,
    pub(super) model_policy: Option<ModelPolicyDto>,
    pub(super) mcp_hub_id: Option<String>,
    pub(super) mcp_settings: Value,
    pub(super) mcp_servers: Vec<McpServerInfo>,
    pub(super) peers: Vec<PeerInfo>,
    pub(super) reflected_tools: Vec<ReflectedToolInfo>,
    pub(super) global_rules: Option<String>,
    pub(super) skills_catalog: SharedSkillsCatalog,
    pub(super) config_dir: PathBuf,
    pub(super) user_home: Option<PathBuf>,
    pub(super) os_config_dir: Option<PathBuf>,
}

impl SharedAgentSyncContext {
    /// Load only the dimensions needed by `policies` once for the entire batch.
    pub async fn load_for_policies(
        admin: &AdminClient,
        host: &LocalHost,
        config_dir: &Path,
        policies: &[AgentSyncPolicy],
        user_home: Option<PathBuf>,
        os_config_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        let need_models = policies.iter().any(|p| p.sync_models);
        let need_mcp = policies.iter().any(|p| p.sync_mcp);
        let need_rules = policies.iter().any(|p| p.sync_rules);
        let need_skills = policies.iter().any(|p| p.sync_skills);

        let plugins = if need_models || need_mcp {
            admin.plugins().await.ok()
        } else {
            None
        };

        let active_provider_plugins = plugins.as_deref().map(|list| {
            list.iter()
                .filter(|p| {
                    matches!(p.state, PluginState::Active { .. })
                        && p.slots.iter().any(|s| s.slot == "provider")
                })
                .map(|p| p.id.clone())
                .collect()
        });

        let mcp_hub_id = if need_mcp {
            plugins.as_deref().and_then(|list| {
                list.iter()
                    .find(|p| {
                        matches!(p.state, PluginState::Active { .. })
                            && p.slots.iter().any(|s| s.slot == "mcp")
                    })
                    .map(|p| p.id.clone())
            })
        } else {
            None
        };

        let models_fut = async {
            if !need_models {
                return (None, None, None, None);
            }
            let (router_settings, provider_models, keypools, model_policy) = tokio::join!(
                load_router_settings(admin, plugins.as_deref()),
                admin.provider_models(),
                admin.keypools(),
                admin.model_policy(),
            );
            (
                router_settings,
                provider_models.ok(),
                keypools.ok(),
                model_policy.ok(),
            )
        };

        let mcp_fut = async {
            let Some(hub_id) = mcp_hub_id.as_deref() else {
                return (Value::Null, Vec::new(), Vec::new(), Vec::new());
            };
            let (settings_res, servers_res, peers_res, tools_res) = tokio::join!(
                admin.settings(hub_id, "default"),
                admin.mcp_servers(),
                admin.peers(),
                admin.mcp_tools(),
            );
            (
                settings_res.unwrap_or(Value::Null),
                servers_res.unwrap_or_default(),
                peers_res.unwrap_or_default(),
                tools_res.map(|r| r.tools).unwrap_or_default(),
            )
        };

        let (
            (router_settings, provider_models, keypools, model_policy),
            (mcp_settings, mcp_servers, peers, reflected_tools),
        ) = tokio::join!(models_fut, mcp_fut);

        let global_rules = if need_rules {
            read_global_rules(config_dir)?
        } else {
            None
        };

        let skills_catalog = if need_skills {
            SharedSkillsCatalog::load(host)
        } else {
            SharedSkillsCatalog::disabled()
        };

        Ok(Self {
            active_provider_plugins,
            router_settings,
            provider_models,
            keypools,
            model_policy,
            mcp_hub_id,
            mcp_settings,
            mcp_servers,
            peers,
            reflected_tools,
            global_rules,
            skills_catalog,
            config_dir: config_dir.to_path_buf(),
            user_home,
            os_config_dir,
        })
    }

    /// Load a shared batch context for the current OS user directories.
    pub async fn load_for_current_user(
        admin: &AdminClient,
        host: &LocalHost,
        config_dir: &Path,
        policies: &[AgentSyncPolicy],
    ) -> Result<Self, String> {
        let user_home = zenpie_x::dirs::home_dir();
        let os_config_dir = user_home.as_deref().map(default_os_config_dir);
        Self::load_for_policies(admin, host, config_dir, policies, user_home, os_config_dir).await
    }

    pub(super) fn mcp_description_for(&self, agent_id: &str) -> Option<String> {
        let hub_id = self.mcp_hub_id.as_deref()?;
        build_agent_mcp_description(
            agent_id,
            hub_id,
            &self.mcp_settings,
            &self.mcp_servers,
            &self.peers,
            &self.reflected_tools,
        )
    }
}
