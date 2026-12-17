use std::collections::BTreeMap;
use zenpie_api::{
    NetworkConfigDto, NetworkScopeRoutesDto, NetworkTestResultDto, ProxyProfileDto, ProxyTargetDto,
};
use super::network_routing::NetworkRoutingTab;
use super::DEFAULT_PROXY_TEST_URL;
use crate::agent_labels::{
    canonical_agent_key, resolve_agent_label, resolve_agent_label_with_fallback,
};
use crate::ui::state::LiveMatrix;
pub use crate::agent_labels::{
    is_raw_ascii_slug, split_trailing_paren, strip_prefix_ci, strip_suffix_ci,
};

#[derive(Default)]
pub struct ProxyTableActions {
    pub test_single_url: Option<String>,
}

pub struct PendingNetworkTest {
    pub config: NetworkConfigDto,
    pub test_url: Option<String>,
    pub target: Option<ProxyTargetDto>,
    pub proxy_url: Option<String>,
}

#[derive(Debug, Default)]
pub struct NetworkPageState {
    pub initialized: bool,
    pub saved_config: NetworkConfigDto,
    pub default_target: ProxyTargetDto,
    pub proxies: Vec<ProxyProfileDto>,
    pub scopes: NetworkScopeRoutesDto,
    pub provider_routes: BTreeMap<String, ProxyTargetDto>,
    pub agent_routes: BTreeMap<String, ProxyTargetDto>,
    pub no_proxy: String,
    pub new_proxy_name: String,
    pub new_proxy_url: String,
    pub new_proxy_no_proxy: String,
    pub routing_tab: NetworkRoutingTab,
    pub provider_search: String,
    pub provider_only_custom: bool,
    pub test_url: String,
    pub dirty: bool,
    pub seen_config_seq: u64,
    pub save_requested_at_seq: Option<u64>,
    pub testing: bool,
    pub test_result: Option<Result<NetworkTestResultDto, String>>,
}

impl NetworkPageState {
    
    pub fn sync_from_live(&mut self, live: &LiveMatrix) {
        if !self.initialized {
            self.initialized = true;
            self.saved_config = live.network_config.clone();
            self.load_fields_from_saved();
            self.test_url = DEFAULT_PROXY_TEST_URL.to_string();
            self.dirty = false;
            self.seen_config_seq = live.network_config_seq;
            self.save_requested_at_seq = None;
            self.testing = live.network_testing;
            self.test_result = live.network_test_result.clone();
            return;
        }

        self.testing = live.network_testing;
        self.test_result = live.network_test_result.clone();

        let confirmed_save = self
            .save_requested_at_seq
            .is_some_and(|req_seq| live.network_config_seq > req_seq);
        if confirmed_save {
            self.save_requested_at_seq = None;
            self.dirty = false;
            if self.saved_config != live.network_config {
                self.saved_config = live.network_config.clone();
                self.load_fields_from_saved();
            }
        } else if !self.dirty && self.saved_config != live.network_config {
            self.saved_config = live.network_config.clone();
            self.load_fields_from_saved();
        } else if self.saved_config.effective_source != live.network_config.effective_source
            || self.saved_config.effective_proxy != live.network_config.effective_proxy
        {
            self.saved_config.effective_source = live.network_config.effective_source.clone();
            self.saved_config.effective_proxy = live.network_config.effective_proxy.clone();
        }
        self.seen_config_seq = live.network_config_seq;
    }

    pub fn load_fields_from_saved(&mut self) {
        self.default_target = match &self.saved_config.default_target {
            ProxyTargetDto::Inherit => ProxyTargetDto::System,
            explicit => explicit.clone(),
        };
        self.proxies = self.saved_config.proxies.clone();
        self.scopes = self.saved_config.scopes.clone();
        self.provider_routes = self.saved_config.provider_routes.clone();
        self.agent_routes = self.saved_config.agent_routes.clone();
        self.no_proxy = self.saved_config.no_proxy.clone();
        if self
            .provider_routes
            .values()
            .all(ProxyTargetDto::is_inherit)
        {
            self.provider_only_custom = false;
        }
    }

    pub fn reset_to_saved(&mut self) {
        self.load_fields_from_saved();
        self.new_proxy_name.clear();
        self.new_proxy_url.clear();
        self.new_proxy_no_proxy.clear();
        if self
            .provider_routes
            .values()
            .all(ProxyTargetDto::is_inherit)
        {
            self.provider_only_custom = false;
        }
        self.dirty = false;
        self.save_requested_at_seq = None;
    }

    pub fn current_test_url(&self) -> Option<String> {
        let trimmed = self.test_url.trim();
        if trimmed.is_empty() {
            Some(DEFAULT_PROXY_TEST_URL.to_string())
        } else {
            Some(trimmed.to_string())
        }
    }

    pub fn build_draft_config(&self) -> NetworkConfigDto {
        let default_target = match &self.default_target {
            ProxyTargetDto::Inherit => ProxyTargetDto::System,
            explicit => explicit.clone(),
        };
        NetworkConfigDto {
            default_target,
            proxies: self.proxies.clone(),
            no_proxy: self.no_proxy.trim().to_string(),
            scopes: self.scopes.clone(),
            provider_routes: self.provider_routes.clone(),
            agent_routes: self.agent_routes.clone(),
            plugin_routes: self.saved_config.plugin_routes.clone(),
            effective_source: self.saved_config.effective_source.clone(),
            effective_proxy: self.saved_config.effective_proxy.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRouteRow {
    pub route_key: String,
    pub canonical_key: String,
    pub title: String,
    pub target: ProxyTargetDto,
}

pub fn next_proxy_profile_id(name: &str, existing: &[ProxyProfileDto]) -> String {
    let mut base = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !base.is_empty() {
            base.push('-');
            prev_dash = true;
        }
    }
    let trimmed = base.trim_matches('-');
    let stem = if trimmed.is_empty() {
        "gateway"
    } else {
        trimmed
    };
    if !existing.iter().any(|p| p.id.eq_ignore_ascii_case(stem)) {
        return stem.to_string();
    }
    for n in 2..=999 {
        let cand = format!("{stem}-{n}");
        if !existing.iter().any(|p| p.id.eq_ignore_ascii_case(&cand)) {
            return cand;
        }
    }
    format!("{stem}-{}", existing.len() + 1)
}

pub fn prune_deleted_profile(
    deleted_id: &str,
    default_target: &mut ProxyTargetDto,
    scopes: &mut NetworkScopeRoutesDto,
    provider_routes: &mut BTreeMap<String, ProxyTargetDto>,
    agent_routes: &mut BTreeMap<String, ProxyTargetDto>,
) {
    let is_deleted =
        |t: &ProxyTargetDto| matches!(t, ProxyTargetDto::Profile(id) if id == deleted_id);
    if is_deleted(default_target) {
        *default_target = ProxyTargetDto::System;
    }
    for slot in [
        &mut scopes.ota_update,
        &mut scopes.git_sync,
        &mut scopes.plugin_registry,
        &mut scopes.mcp_and_tools,
    ] {
        if is_deleted(slot) {
            *slot = ProxyTargetDto::Inherit;
        }
    }
    provider_routes.retain(|_, t| !is_deleted(t));
    agent_routes.retain(|_, t| !is_deleted(t));
}

pub fn build_agent_route_rows(
    live: &LiveMatrix,
    agent_routes: &BTreeMap<String, ProxyTargetDto>,
) -> Vec<AgentRouteRow> {
    let mut by_canonical: BTreeMap<String, AgentRouteRow> = BTreeMap::new();

    for row in live.agent_rows.iter().filter(|a| a.detected || a.active) {
        let canonical = canonical_agent_key(&row.plugin_id);
        if !canonical.is_empty() {
            let target = agent_routes
                .get(&canonical)
                .cloned()
                .unwrap_or(ProxyTargetDto::Inherit);
            let title = resolve_agent_label_with_fallback(&row.plugin_id, &row.name);
            by_canonical
                .entry(canonical.clone())
                .or_insert(AgentRouteRow {
                    route_key: canonical.clone(),
                    canonical_key: canonical,
                    title,
                    target,
                });
        }
    }

    let seen_traffic = live
        .agents
        .iter()
        .map(String::as_str)
        .chain(live.api_keys.iter().filter_map(|k| k.agent.as_deref()));
    for raw_agent in seen_traffic {
        let canonical = canonical_agent_key(raw_agent);
        if !canonical.is_empty() && !by_canonical.contains_key(&canonical) {
            let target = agent_routes
                .get(&canonical)
                .cloned()
                .unwrap_or(ProxyTargetDto::Inherit);
            by_canonical.insert(
                canonical.clone(),
                AgentRouteRow {
                    route_key: canonical.clone(),
                    canonical_key: canonical,
                    title: resolve_agent_label(raw_agent),
                    target,
                },
            );
        }
    }

    let mut extra_rows: Vec<AgentRouteRow> = Vec::new();
    for (existing_key, target) in agent_routes {
        if let Some(row) = by_canonical.get_mut(existing_key) {
            row.route_key = existing_key.clone();
            row.target = target.clone();
            continue;
        }
        let canonical = canonical_agent_key(existing_key);
        if !canonical.is_empty()
            && let Some(row) = by_canonical.get_mut(&canonical)
            && row.target.is_inherit()
        {
            row.route_key = existing_key.clone();
            row.target = target.clone();
            continue;
        }
        if !target.is_inherit() {
            let resolved = resolve_agent_label(existing_key);
            let title = if resolved.is_empty() {
                humanize_provider_slug(existing_key)
            } else {
                resolved
            };
            extra_rows.push(AgentRouteRow {
                route_key: existing_key.clone(),
                canonical_key: canonical,
                title,
                target: target.clone(),
            });
        }
    }

    let mut out: Vec<AgentRouteRow> = by_canonical.into_values().chain(extra_rows).collect();
    out.sort_by(|a, b| {
        a.target
            .is_inherit()
            .cmp(&b.target.is_inherit())
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.route_key.cmp(&b.route_key))
    });
    out
}

pub fn clean_brand_text(plugin_id: &str, raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty()
        || s.eq_ignore_ascii_case(plugin_id)
        || strip_prefix_ci(s, "provider-").is_some()
        || strip_prefix_ci(s, "provider_").is_some()
        || s.contains('/')
    {
        return None;
    }
    if let Some(rest) = strip_prefix_ci(s, "ZenPie ") {
        s = rest.trim();
    }
    for suffix in [" Provider", " Plugin", " 供应商", " 插件"] {
        if let Some(rest) = strip_suffix_ci(s, suffix) {
            s = rest.trim();
        }
    }
    (!s.is_empty() && !s.eq_ignore_ascii_case(plugin_id) && !is_raw_ascii_slug(s))
        .then(|| s.to_string())
}

pub fn humanize_provider_slug(raw: &str) -> String {
    let mut stem = raw.trim().split('/').next().unwrap_or("").trim();
    for prefix in ["provider-", "provider_", "agent-", "agent_"] {
        if let Some(rest) = strip_prefix_ci(stem, prefix) {
            stem = rest.trim();
            break;
        }
    }
    let words: Vec<String> = stem
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| match w.to_ascii_lowercase().as_str() {
            "openai" => "OpenAI".into(),
            "minimax" => "MiniMax".into(),
            "opendesign" => "OpenDesign".into(),
            "openrouter" => "OpenRouter".into(),
            "deepseek" => "DeepSeek".into(),
            "mimo" => "MiMo".into(),
            "aihubmix" => "AIHubMix".into(),
            "302ai" => "302.AI".into(),
            "siliconflow" => "SiliconFlow".into(),
            "moonshot" => "Moonshot".into(),
            "github" => "GitHub".into(),
            "ai" => "AI".into(),
            _ => {
                let mut chars = w.chars();
                chars.next().map_or_else(String::new, |f| {
                    format!("{}{}", f.to_uppercase(), chars.as_str())
                })
            }
        })
        .collect();
    if words.is_empty() {
        "未命名项目".into()
    } else {
        words.join(" ")
    }
}
