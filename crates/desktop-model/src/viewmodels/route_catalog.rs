use std::collections::{BTreeSet, HashMap};

use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, PeerInfo, PoolStatus, ProviderCapabilityInfo,
    ProviderModelsEntry, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
};
use zenpie_x::json::Value;

use super::agents_model_picker::extract_disabled_direct_models;
use super::models_catalog::effective_extra_pools;
use crate::format::effort_display_label;
use crate::hub::{
    RouterCandidateDraft, RouterRouteDraft, apply_router_settings, router_aliases_from_settings,
    router_routes_from_settings,
};

pub const ROUTE_CONTEXT_PRESETS: &[(Option<u64>, &str)] = &[
    (None, "自动"),
    (Some(128_000), "128K"),
    (Some(200_000), "200K"),
    (Some(256_000), "256K"),
    (Some(512_000), "512K"),
    (Some(1_000_000), "1M"),
];

pub fn is_peer_candidate(cand: &RouterCandidateDto) -> bool {
    cand.target.as_deref() == Some("peer")
        || cand
            .peer_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

pub fn set_candidate_protocols(cand: &mut RouterCandidateDto, protos: Vec<String>) {
    cand.protocol = (protos.len() == 1).then(|| protos[0].clone());
    cand.protocols = if protos.len() > 1 { protos } else { Vec::new() };
}

pub fn is_empty_router_config(cfg: &RouterConfigDto) -> bool {
    cfg.routes.is_empty()
        && cfg.aliases.is_empty()
        && cfg.default_route.is_none()
        && cfg.disabled_direct_models.is_empty()
        && !cfg.auto_group_models
}

pub fn rewrite_route_references(cfg: &mut RouterConfigDto, from: &str, to: &str) {
    if cfg.default_route.as_deref() == Some(from) {
        cfg.default_route = Some(to.to_string());
    }
    if from != to {
        for target in cfg.aliases.values_mut() {
            if target == from {
                *target = to.to_string();
            }
        }
    }
}

pub fn has_both_off_and_none(efforts: &[String]) -> bool {
    efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteModelOption {
    pub id: String,
    pub display_name: Option<String>,
    pub protocols: Vec<String>,
    pub reasoning_efforts: Vec<String>,
    pub context_window: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteProviderOption {
    pub plugin_id: String,
    pub provider_id: String,
    pub name: String,
    pub default_pool: String,
    pub pools: Vec<String>,
    pub default_protocols: Vec<String>,
    pub models: Vec<RouteModelOption>,
    pub has_keys: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePeerOption {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub model_count: usize,
    pub models: Vec<RouteModelOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectModelSource {
    Provider,
    Server,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectModelEntry {
    pub id: String,
    pub bare_model_id: String,
    pub display_name: Option<String>,
    pub source: DirectModelSource,
    pub group_id: String,
    pub group_label: String,
    pub candidate: RouterCandidateDto,
    pub context_window: Option<u64>,
    pub reasoning_efforts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteCatalog {
    pub providers: Vec<RouteProviderOption>,
    pub peers: Vec<RoutePeerOption>,
}

impl RouteCatalog {
    pub fn default_candidate_dto(&self) -> RouterCandidateDto {
        if let Some(opt) = self.providers.first() {
            let first_model = opt.models.first();
            let protocols = first_model
                .filter(|m| !m.protocols.is_empty())
                .map(|m| m.protocols.clone())
                .unwrap_or_else(|| opt.default_protocols.clone());
            let mut cand = RouterCandidateDto {
                target: Some("provider".to_string()),
                plugin: Some(opt.plugin_id.clone()),
                provider: Some(opt.provider_id.clone()),
                pool: (opt.default_pool != opt.provider_id).then(|| opt.default_pool.clone()),
                model: first_model.map(|m| m.id.clone()).unwrap_or_default(),
                ..RouterCandidateDto::default()
            };
            set_candidate_protocols(&mut cand, protocols);
            cand
        } else if let Some(peer) = self.peers.first() {
            RouterCandidateDto {
                target: Some("peer".to_string()),
                peer_id: Some(peer.id.clone()),
                model: peer
                    .models
                    .first()
                    .map(|m| m.id.clone())
                    .unwrap_or_default(),
                ..RouterCandidateDto::default()
            }
        } else {
            RouterCandidateDto::default()
        }
    }

    pub fn find_candidate_model(&self, cand: &RouterCandidateDto) -> Option<&RouteModelOption> {
        let model_id = cand.model.trim();
        if model_id.is_empty() {
            return None;
        }
        if is_peer_candidate(cand) {
            let pid = cand.peer_id.as_deref().map(str::trim).unwrap_or_default();
            return self
                .peers
                .iter()
                .find(|pr| pr.id == pid)
                .and_then(|pr| pr.models.iter().find(|m| m.id == model_id));
        }
        let plugin = cand.plugin.as_deref().map(str::trim).unwrap_or_default();
        let provider = cand.provider.as_deref().map(str::trim).unwrap_or_default();
        if provider.is_empty() {
            return None;
        }
        self.providers
            .iter()
            .find(|opt| {
                !plugin.is_empty() && opt.plugin_id == plugin && opt.provider_id == provider
            })
            .or_else(|| {
                self.providers
                    .iter()
                    .find(|opt| opt.provider_id == provider)
            })
            .and_then(|opt| opt.models.iter().find(|m| m.id == model_id))
    }

    pub fn candidate_reasoning_efforts(&self, cand: &RouterCandidateDto) -> Vec<String> {
        self.find_candidate_model(cand)
            .map(|m| m.reasoning_efforts.clone())
            .unwrap_or_default()
    }

    pub fn candidate_context_window(&self, cand: &RouterCandidateDto) -> Option<u64> {
        self.find_candidate_model(cand)
            .and_then(|m| m.context_window)
            .filter(|&v| v > 0)
    }

    pub fn derive_route_context_window(&self, candidates: &[RouterCandidateDto]) -> Option<u64> {
        candidates
            .iter()
            .filter(|c| c.enabled)
            .filter_map(|c| self.candidate_context_window(c))
            .min()
    }

    pub fn derive_route_reasoning_efforts(&self, candidates: &[RouterCandidateDto]) -> Vec<String> {
        let merged: Vec<String> = candidates
            .iter()
            .filter(|c| c.enabled)
            .flat_map(|c| self.candidate_reasoning_efforts(c))
            .collect();
        zenpie_api::normalize_effort_list(&merged)
    }
}

pub fn format_efforts_compact(efforts: &[String]) -> String {
    let has_both = has_both_off_and_none(efforts);
    match efforts {
        [] => String::new(),
        [only] => effort_display_label(only, has_both),
        [first, .., last] => format!(
            "{}–{}",
            effort_display_label(first, has_both),
            effort_display_label(last, has_both),
        ),
    }
}

pub fn format_efforts_summary(efforts: &[String]) -> String {
    let has_both = has_both_off_and_none(efforts);
    efforts
        .iter()
        .map(|lv| effort_display_label(lv, has_both))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn positive_ctx(limit: Option<&zenpie_api::ProviderModelLimit>) -> Option<u64> {
    limit.and_then(|l| l.context).filter(|&v| v > 0)
}

pub fn build_peer_model_options(
    peer: &PeerInfo,
    detailed_models: &[InferenceModelItem],
) -> Vec<RouteModelOption> {
    let prefix = format!("{}/", peer.id);
    let expected_owner = format!("peer:{}", peer.id);
    let belongs =
        |item: &InferenceModelItem| item.owned_by == expected_owner || item.id.starts_with(&prefix);
    fn strip_prefix<'a>(raw: &'a str, prefix: &str) -> &'a str {
        let t = raw.trim();
        t.strip_prefix(prefix).unwrap_or(t)
    }
    let mut seen = BTreeSet::new();
    if !peer.models.is_empty() {
        let mut detail_by_id: HashMap<&str, &InferenceModelItem> = HashMap::new();
        for item in detailed_models {
            if belongs(item) {
                detail_by_id
                    .entry(strip_prefix(&item.id, &prefix))
                    .or_insert(item);
            }
        }
        return peer
            .models
            .iter()
            .filter_map(|m| {
                let model_id = strip_prefix(&m.id, &prefix).to_string();
                if model_id.is_empty() || !seen.insert(model_id.clone()) {
                    return None;
                }
                let detail = detail_by_id.get(model_id.as_str()).copied();
                let from_peer = zenpie_api::normalize_effort_list(&m.reasoning_efforts);
                let reasoning_efforts = if from_peer.is_empty() {
                    detail
                        .map(|item| zenpie_api::normalize_effort_list(&item.reasoning_efforts))
                        .unwrap_or_default()
                } else {
                    from_peer
                };
                Some(RouteModelOption {
                    id: model_id,
                    display_name: None,
                    protocols: m.protocols.clone(),
                    reasoning_efforts,
                    context_window: positive_ctx(m.limit.as_ref())
                        .or_else(|| detail.and_then(|i| positive_ctx(i.limit.as_ref()))),
                })
            })
            .collect();
    }
    detailed_models
        .iter()
        .filter_map(|item| {
            if !belongs(item) {
                return None;
            }
            let model_id = strip_prefix(&item.id, &prefix).to_string();
            if model_id.is_empty() || !seen.insert(model_id.clone()) {
                return None;
            }
            Some(RouteModelOption {
                id: model_id,
                display_name: None,
                protocols: item.protocols.clone(),
                reasoning_efforts: zenpie_api::normalize_effort_list(&item.reasoning_efforts),
                context_window: positive_ctx(item.limit.as_ref()),
            })
        })
        .collect()
}

pub fn build_route_catalog(
    caps: &[ProviderCapabilityInfo],
    keypools: &[PoolStatus],
    provider_models: &[ProviderModelsEntry],
    peers: &[PeerInfo],
    detailed_models: &[InferenceModelItem],
) -> RouteCatalog {
    let pm_by_key: HashMap<(&str, &str), &ProviderModelsEntry> = provider_models
        .iter()
        .map(|e| ((e.plugin_id.as_str(), e.provider_id.as_str()), e))
        .collect();
    let mut pools_by_plugin: HashMap<&str, Vec<&PoolStatus>> = HashMap::new();
    let mut non_empty_pools: HashMap<(&str, &str), bool> = HashMap::new();
    for kp in keypools {
        pools_by_plugin
            .entry(kp.plugin.as_str())
            .or_default()
            .push(kp);
        if !kp.keys.is_empty() {
            non_empty_pools.insert((kp.plugin.as_str(), kp.pool.as_str()), true);
        }
    }
    let mut detail_ctx_by_id: HashMap<&str, u64> = HashMap::with_capacity(detailed_models.len());
    for item in detailed_models {
        if let Some(ctx) = positive_ctx(item.limit.as_ref()) {
            detail_ctx_by_id.entry(item.id.as_str()).or_insert(ctx);
        }
    }
    let mut caps_by_plugin: HashMap<&str, Vec<&ProviderCapabilityInfo>> = HashMap::new();
    for cap in caps {
        caps_by_plugin
            .entry(cap.plugin_id.as_str())
            .or_default()
            .push(cap);
    }

    let mut provider_opts = Vec::with_capacity(caps.len());
    for cap in caps {
        let models_entry = pm_by_key
            .get(&(cap.plugin_id.as_str(), cap.provider_id.as_str()))
            .copied();
        let default_pool = models_entry
            .map(|e| e.pool.trim())
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| cap.provider_id.clone());
        let excluded_pools: BTreeSet<String> = caps_by_plugin
            .get(cap.plugin_id.as_str())
            .into_iter()
            .flat_map(|list| list.iter())
            .flat_map(|other| {
                let mut v = Vec::new();
                if other.provider_id != cap.provider_id {
                    v.push(other.provider_id.clone());
                }
                v.extend(effective_extra_pools(other).into_iter().map(|ep| ep.pool));
                v
            })
            .collect();
        let mut pools = vec![default_pool.clone()];
        if let Some(plugin_pools) = pools_by_plugin.get(cap.plugin_id.as_str()) {
            for kp in plugin_pools {
                if !excluded_pools.contains(&kp.pool) && !pools.contains(&kp.pool) {
                    pools.push(kp.pool.clone());
                }
            }
        }
        let has_keys = pools.iter().any(|pool_name| {
            non_empty_pools
                .get(&(cap.plugin_id.as_str(), pool_name.as_str()))
                .copied()
                .unwrap_or(false)
        });
        let default_protocols = models_entry
            .map(|e| e.protocols.clone())
            .filter(|ps| !ps.is_empty())
            .or_else(|| (!cap.protocols.is_empty()).then(|| cap.protocols.clone()))
            .unwrap_or_else(|| vec!["openai".to_string()]);
        let models = models_entry
            .map(|e| {
                e.models
                    .iter()
                    .filter(|m| m.enabled)
                    .map(|m| {
                        let context_window = positive_ctx(m.limit.as_ref())
                            .or_else(|| detail_ctx_by_id.get(m.id.as_str()).copied())
                            .or_else(|| {
                                let prefixed = format!("{}/{}", cap.provider_id, m.id);
                                detail_ctx_by_id.get(prefixed.as_str()).copied()
                            });
                        let trimmed = m.name.trim();
                        let display_name = (!trimmed.is_empty() && trimmed != m.id.trim())
                            .then(|| trimmed.to_string());
                        RouteModelOption {
                            id: m.id.clone(),
                            display_name,
                            protocols: if m.protocols.is_empty() {
                                default_protocols.clone()
                            } else {
                                m.protocols.clone()
                            },
                            reasoning_efforts: zenpie_api::normalize_effort_list(
                                &m.reasoning_efforts,
                            ),
                            context_window,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        provider_opts.push(RouteProviderOption {
            plugin_id: cap.plugin_id.clone(),
            provider_id: cap.provider_id.clone(),
            name: if cap.name.trim().is_empty() {
                cap.provider_id.clone()
            } else {
                cap.name.clone()
            },
            default_pool,
            pools,
            default_protocols,
            models,
            has_keys,
        });
    }
    provider_opts.sort_by_key(|opt| !opt.has_keys);
    let peer_opts = peers
        .iter()
        .map(|pr| {
            let models = build_peer_model_options(pr, detailed_models);
            RoutePeerOption {
                id: pr.id.clone(),
                name: pr.name.clone(),
                enabled: pr.enabled,
                model_count: pr.model_count.max(models.len()),
                models,
            }
        })
        .collect();
    RouteCatalog {
        providers: provider_opts,
        peers: peer_opts,
    }
}

pub fn build_direct_models(catalog: &RouteCatalog) -> Vec<DirectModelEntry> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for opt in catalog.providers.iter().filter(|opt| opt.has_keys) {
        for m in &opt.models {
            let bare = m.id.trim();
            if bare.is_empty() {
                continue;
            }
            let id = format!("{}/{bare}", opt.provider_id);
            if !seen.insert(id.clone()) {
                continue;
            }
            let protos = if m.protocols.is_empty() {
                opt.default_protocols.clone()
            } else {
                m.protocols.clone()
            };
            let mut candidate = RouterCandidateDto {
                enabled: true,
                target: Some("provider".to_string()),
                plugin: Some(opt.plugin_id.clone()),
                provider: Some(opt.provider_id.clone()),
                pool: (opt.default_pool != opt.provider_id).then(|| opt.default_pool.clone()),
                model: bare.to_string(),
                ..RouterCandidateDto::default()
            };
            set_candidate_protocols(&mut candidate, protos);
            out.push(DirectModelEntry {
                id,
                bare_model_id: bare.to_string(),
                display_name: m.display_name.clone(),
                source: DirectModelSource::Provider,
                group_id: opt.provider_id.clone(),
                group_label: opt.name.clone(),
                candidate,
                context_window: m.context_window,
                reasoning_efforts: m.reasoning_efforts.clone(),
            });
        }
    }
    for peer in catalog.peers.iter().filter(|pr| pr.enabled) {
        let peer_label = if peer.name.trim().is_empty() {
            peer.id.clone()
        } else {
            peer.name.clone()
        };
        for m in &peer.models {
            let bare = m.id.trim();
            if bare.is_empty() {
                continue;
            }
            let id = format!("{}/{bare}", peer.id);
            if !seen.insert(id.clone()) {
                continue;
            }
            out.push(DirectModelEntry {
                id,
                bare_model_id: bare.to_string(),
                display_name: m.display_name.clone(),
                source: DirectModelSource::Server,
                group_id: peer.id.clone(),
                group_label: peer_label.clone(),
                candidate: RouterCandidateDto {
                    enabled: true,
                    target: Some("peer".to_string()),
                    peer_id: Some(peer.id.clone()),
                    model: bare.to_string(),
                    ..RouterCandidateDto::default()
                },
                context_window: m.context_window,
                reasoning_efforts: m.reasoning_efforts.clone(),
            });
        }
    }
    out
}

pub fn is_legacy_router_only(router_config: &RouterConfigDto, router_settings: &Value) -> bool {
    is_empty_router_config(router_config)
        && (!router_routes_from_settings(router_settings).is_empty()
            || !router_aliases_from_settings(router_settings).is_empty()
            || router_settings
                .get("default_route")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            || router_settings
                .get("disabled_direct_models")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty())
            || router_settings
                .get("auto_group_models")
                .and_then(Value::as_bool)
                .unwrap_or(false))
}

pub fn router_config_to_legacy_settings(base_settings: &Value, cfg: &RouterConfigDto) -> Value {
    let existing = router_routes_from_settings(base_settings);
    let routes: Vec<RouterRouteDraft> = cfg
        .routes
        .iter()
        .map(|r| {
            let prev_route = existing.iter().find(|old| old.name == r.name);
            RouterRouteDraft {
                enabled: r.enabled,
                name: r.name.clone(),
                display_name: r.display_name.clone(),
                max_context_tokens: r.max_context_tokens.filter(|&v| v > 0),
                strategy: r.strategy.clone(),
                allow_protocol_translation: r.allow_protocol_translation,
                allow_cross_zone_fallback: prev_route
                    .is_some_and(|old| old.allow_cross_zone_fallback),
                auto_discovered: r.auto_discovered,
                decision: r.decision.clone(),
                reasoning_efforts: zenpie_api::normalize_effort_list(&r.reasoning_efforts),
                candidates: r
                    .candidates
                    .iter()
                    .map(|c| {
                        let is_peer = is_peer_candidate(c);
                        let protocols = if !c.protocols.is_empty() {
                            c.protocols.clone()
                        } else {
                            c.protocol.clone().into_iter().collect()
                        };
                        let plugin = c.plugin.clone().unwrap_or_default();
                        let provider = c.provider.clone().unwrap_or_default();
                        let peer_id = c.peer_id.clone().unwrap_or_default();
                        let prev_cz = prev_route.and_then(|old| {
                            old.candidates
                                .iter()
                                .find(|oc| {
                                    oc.is_peer == is_peer
                                        && oc.plugin == plugin
                                        && oc.provider == provider
                                        && oc.peer_id == peer_id
                                        && oc.model == c.model
                                })
                                .and_then(|oc| oc.allow_cross_zone_fallback)
                        });
                        RouterCandidateDraft {
                            enabled: c.enabled,
                            id: c.id.clone(),
                            description: c.description.clone(),
                            supports_images: c.supports_images,
                            is_peer,
                            plugin,
                            provider,
                            pool: c.pool.clone().unwrap_or_default(),
                            peer_id,
                            model: c.model.clone(),
                            protocols,
                            allow_protocol_translation: c.allow_protocol_translation,
                            allow_cross_zone_fallback: prev_cz,
                        }
                    })
                    .collect(),
            }
        })
        .collect();
    let mut val = apply_router_settings(
        base_settings,
        &routes,
        cfg.default_route.as_deref(),
        &cfg.aliases,
    );
    if let Some(obj) = val.as_object_mut() {
        if cfg.disabled_direct_models.is_empty() {
            obj.remove("disabled_direct_models");
        } else {
            obj.insert(
                "disabled_direct_models".into(),
                zenpie_x::json::to_value(&cfg.disabled_direct_models)
                    .unwrap_or_else(|_| zenpie_x::json::json!([])),
            );
        }
        if cfg.auto_group_models {
            obj.insert("auto_group_models".into(), zenpie_x::json::json!(true));
        } else {
            obj.remove("auto_group_models");
        }
    }
    val
}

pub fn effective_router_settings_value(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> Value {
    if !is_empty_router_config(router_config) {
        router_config_to_legacy_settings(router_settings, router_config)
    } else {
        router_settings.clone()
    }
}

pub fn effective_router_config(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> RouterConfigDto {
    if !is_empty_router_config(router_config) {
        return router_config.clone();
    }
    let routes = router_routes_from_settings(router_settings)
        .into_iter()
        .map(|r| RouterRouteDto {
            enabled: r.enabled,
            name: r.name,
            display_name: r.display_name,
            max_context_tokens: r.max_context_tokens.filter(|&v| v > 0),
            strategy: r.strategy,
            allow_protocol_translation: r.allow_protocol_translation,
            auto_discovered: r.auto_discovered,
            decision: r.decision,
            reasoning_efforts: zenpie_api::normalize_effort_list(&r.reasoning_efforts),
            candidates: r
                .candidates
                .into_iter()
                .map(|c| {
                    let mut dto = RouterCandidateDto {
                        enabled: c.enabled,
                        id: c.id,
                        description: c.description,
                        supports_images: c.supports_images,
                        target: Some(if c.is_peer { "peer" } else { "provider" }.into()),
                        plugin: (!c.is_peer && !c.plugin.is_empty()).then_some(c.plugin),
                        provider: (!c.is_peer && !c.provider.is_empty()).then_some(c.provider),
                        pool: (!c.is_peer && !c.pool.is_empty()).then_some(c.pool),
                        peer_id: (c.is_peer && !c.peer_id.is_empty()).then_some(c.peer_id),
                        model: c.model,
                        allow_protocol_translation: c.allow_protocol_translation,
                        ..RouterCandidateDto::default()
                    };
                    set_candidate_protocols(&mut dto, c.protocols);
                    dto
                })
                .collect(),
        })
        .collect();
    RouterConfigDto {
        routes,
        aliases: router_aliases_from_settings(router_settings),
        default_route: router_settings
            .get("default_route")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        disabled_direct_models: extract_disabled_direct_models(router_settings),
        auto_group_models: router_settings
            .get("auto_group_models")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

#[derive(Clone, PartialEq)]
pub struct ProviderNameEntry {
    pub plugin_id: String,
    pub provider_id: String,
    pub name: String,
}

pub fn resolve_provider_display_name(
    caps: &[ProviderNameEntry],
    plugin: Option<&str>,
    provider: Option<&str>,
) -> String {
    let display = |f: &ProviderNameEntry| {
        if f.name.trim().is_empty() {
            f.provider_id.clone()
        } else {
            f.name.clone()
        }
    };
    if let (Some(pl), Some(pr)) = (plugin, provider)
        && let Some(found) = caps
            .iter()
            .find(|c| c.plugin_id == pl && c.provider_id == pr)
    {
        return display(found);
    }
    if let Some(pr) = provider
        && let Some(found) = caps.iter().find(|c| c.provider_id == pr)
    {
        return display(found);
    }
    provider
        .or(plugin)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("供应商")
        .to_string()
}

pub fn partition_router_routes(
    routes: &[RouterRouteDto],
) -> (Vec<&RouterRouteDto>, Vec<&RouterRouteDto>) {
    routes.iter().partition(|r| !r.auto_discovered)
}

pub fn matches_context_preset(current: Option<u64>, preset: Option<u64>) -> bool {
    crate::context_presets::matches_context_cap_preset(current, preset)
}

pub fn parse_context_tokens_input(raw: &str) -> Result<Option<u64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "0"
        || trimmed == "不限制"
        || trimmed.eq_ignore_ascii_case("none")
    {
        return Ok(None);
    }
    let lower: String = trimmed
        .chars()
        .filter(|ch| *ch != ',' && *ch != '_' && !ch.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    let (num_str, mult) = if let Some(s) = lower.strip_suffix('k') {
        (s, 1_000u64)
    } else if let Some(s) = lower.strip_suffix('m') {
        (s, 1_000_000u64)
    } else {
        (lower.as_str(), 1u64)
    };
    let base = num_str
        .parse::<u64>()
        .map_err(|_| "请输入正整数，例如 200000、200K 或 1M".to_string())?;
    if base == 0 {
        return Ok(None);
    }
    let tokens = base
        .checked_mul(mult)
        .ok_or_else(|| "输入的上下文长度超出有效范围".to_string())?;
    if tokens < 1_024 {
        return Err("上下文上限不能小于 1024".to_string());
    }
    Ok(Some(tokens))
}

pub fn normalize_policy_dto(dto: &ModelPolicyDto) -> ModelPolicyDto {
    let norm_map = |m: &std::collections::BTreeMap<String, String>| {
        m.iter()
            .filter_map(|(k, v)| {
                let (key, val) = (k.trim(), v.trim().to_ascii_lowercase());
                (!key.is_empty() && !val.is_empty()).then(|| (key.to_string(), val))
            })
            .collect()
    };
    ModelPolicyDto {
        global_max_context_tokens: dto.global_max_context_tokens.filter(|&v| v > 0),
        per_agent_max_context_tokens: dto
            .per_agent_max_context_tokens
            .iter()
            .filter_map(|(k, &v)| {
                let key = k.trim();
                (!key.is_empty() && v > 0).then(|| (key.to_string(), v))
            })
            .collect(),
        per_agent_reasoning_effort: norm_map(&dto.per_agent_reasoning_effort),
    }
}
