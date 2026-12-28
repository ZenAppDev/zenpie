use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use zenpie_agent::LocalHost;
use zenpie_api::{
    McpServerInfo, ModelPolicyDto, PeerInfo, PluginInfo, PluginState, PoolStatus,
    ProviderModelsResponse, ReflectedToolInfo,
};
use zenpie_x::json::Value;

use super::progressive::build_agent_mcp_description;
use super::skills::SharedSkillsCatalog;
use super::{AgentSyncPolicy, load_router_settings};
use crate::gateway::Shared;
use crate::gateway::agents::sync::inspect::default_os_config_dir;
use crate::gateway::agents::sync::read_global_rules;

fn active_slot<'a>(plugins: &'a [PluginInfo], slot: &str) -> impl Iterator<Item = &'a PluginInfo> {
    plugins.iter().filter(move |p| {
        matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == slot)
    })
}

#[derive(Debug, Clone)]
pub struct SharedAgentSyncContext {
    pub active_provider_plugins: Option<BTreeSet<String>>,
    pub router_settings: Option<Value>,
    pub provider_models: Option<ProviderModelsResponse>,
    pub keypools: Option<Vec<PoolStatus>>,
    pub model_policy: Option<ModelPolicyDto>,
    pub mcp_hub_id: Option<String>,
    pub mcp_settings: Value,
    pub mcp_servers: Vec<McpServerInfo>,
    pub peers: Vec<PeerInfo>,
    pub reflected_tools: Vec<ReflectedToolInfo>,
    pub global_rules: Option<String>,
    pub skills_catalog: SharedSkillsCatalog,
    pub config_dir: PathBuf,
    pub user_home: Option<PathBuf>,
    pub os_config_dir: Option<PathBuf>,
}

impl SharedAgentSyncContext {
    pub async fn load_for_policies(
        shared: &Arc<Shared>,
        host: &LocalHost,
        config_dir: &Path,
        policies: &[AgentSyncPolicy],
        user_home: Option<PathBuf>,
        os_config_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        let (need_models, need_mcp) = (
            policies.iter().any(|p| p.sync_models),
            policies.iter().any(|p| p.sync_mcp),
        );
        let (need_rules, need_skills) = (
            policies.iter().any(|p| p.sync_rules),
            policies.iter().any(|p| p.sync_skills),
        );
        let plugins = (need_models || need_mcp).then(|| shared.plugin_infos());
        let active_provider_plugins = plugins
            .as_deref()
            .map(|l| active_slot(l, "provider").map(|p| p.id.clone()).collect());
        let mcp_hub_id = need_mcp
            .then(|| {
                plugins
                    .as_deref()
                    .and_then(|l| active_slot(l, "mcp").next().map(|p| p.id.clone()))
            })
            .flatten();
        let cfg = shared.config();
        let (router_settings, provider_models, keypools, model_policy) = if need_models {
            let active = crate::gateway::provider_models::active_provider_plugins(shared);
            let pm = shared.provider_models.snapshot_for_active_plugins(
                zenpie_x::now_unix_secs(),
                &cfg,
                &active,
            );
            let mut kp = Vec::new();
            for (plugin, pools) in &cfg.keypools {
                for (pool, spec) in pools {
                    let keys = spec
                        .keys
                        .iter()
                        .map(|k| zenpie_api::PoolKeyStatus {
                            id: k.id,
                            label: k.label.clone(),
                            masked: String::new(),
                            health: "healthy".into(),
                            cooldown_secs: None,
                            weight: k.weight,
                            priority: k.priority,
                        })
                        .collect();
                    kp.push(PoolStatus {
                        plugin: plugin.clone(),
                        pool: pool.clone(),
                        strategy: spec.strategy.as_str().to_string(),
                        keys,
                    });
                }
            }
            let mp = cfg.model_policy.clone();
            (
                load_router_settings(shared, plugins.as_deref()),
                Some(pm),
                Some(kp),
                Some(mp),
            )
        } else {
            (None, None, None, None)
        };
        let (mcp_settings, mcp_servers, peers, reflected_tools) =
            if let Some(hub) = mcp_hub_id.as_deref() {
                let settings = crate::gateway::state::synthesize_router_settings(
                    &cfg,
                    &shared.bus,
                    hub,
                    "default",
                );
                let servers = crate::gateway::mcp_servers::list_servers(State(Arc::clone(shared)))
                    .await
                    .map(|j| j.0)
                    .unwrap_or_default();
                let tools =
                    crate::gateway::tools_reflect::list_reflected_tools(State(Arc::clone(shared)))
                        .await
                        .0
                        .tools;
                (settings, servers, shared.list_peers(), tools)
            } else {
                (Value::Null, Vec::new(), Vec::new(), Vec::new())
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
            global_rules: if need_rules {
                read_global_rules(config_dir)?
            } else {
                None
            },
            skills_catalog: if need_skills {
                SharedSkillsCatalog::load(host)
            } else {
                SharedSkillsCatalog::disabled()
            },
            config_dir: config_dir.to_path_buf(),
            user_home,
            os_config_dir,
        })
    }

    pub async fn load_for_current_user(
        shared: &Arc<Shared>,
        host: &LocalHost,
        config_dir: &Path,
        policies: &[AgentSyncPolicy],
    ) -> Result<Self, String> {
        let home = zenpie_x::dirs::home_dir();
        let os_cfg = home.as_deref().map(default_os_config_dir);
        Self::load_for_policies(shared, host, config_dir, policies, home, os_cfg).await
    }

    pub fn mcp_description_for(&self, agent_id: &str) -> Option<String> {
        let hub = self.mcp_hub_id.as_deref()?;
        build_agent_mcp_description(
            agent_id,
            hub,
            &self.mcp_settings,
            &self.mcp_servers,
            &self.peers,
            &self.reflected_tools,
        )
    }
}
