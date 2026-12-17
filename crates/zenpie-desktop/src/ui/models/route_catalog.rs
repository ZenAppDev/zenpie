//! Pure routing catalog and legacy `router-core` settings compatibility helpers for `路由与转发`.

use std::collections::BTreeSet;

use serde_json::Value;
use zenpie_api::{
    InferenceModelItem, ModelPolicyDto, PeerInfo, PoolStatus, ProviderCapabilityInfo,
    ProviderModelsEntry, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
};

use crate::hub::{
    RouterCandidateDraft, RouterRouteDraft, apply_router_settings, router_aliases_from_settings,
    router_routes_from_settings,
};
use crate::ui::key_sheet::effective_extra_pools;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RouteModelOption {
    pub(super) id: String,
    pub(super) display_name: Option<String>,
    pub(super) protocols: Vec<String>,
    pub(super) reasoning_efforts: Vec<String>,
    pub(super) context_window: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RouteProviderOption {
    pub(super) plugin_id: String,
    pub(super) provider_id: String,
    pub(super) name: String,
    pub(super) default_pool: String,
    pub(super) pools: Vec<String>,
    pub(super) default_protocols: Vec<String>,
    pub(super) models: Vec<RouteModelOption>,
    pub(super) has_keys: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RoutePeerOption {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) enabled: bool,
    pub(super) model_count: usize,
    pub(super) models: Vec<RouteModelOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectModelSource {
    Provider,
    Server,
}

/// Pure non-aggregated direct model/route exposed by a configured provider or enabled remote server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DirectModelEntry {
    /// Prefixed ID: `{provider_id}/{model_id}` or `{peer_id}/{remote_model_id}`.
    pub(super) id: String,
    /// Unprefixed upstream model or remote route ID.
    pub(super) bare_model_id: String,
    /// Optional human-readable display name.
    pub(super) display_name: Option<String>,
    /// Source category (`Provider` or `Server`).
    pub(super) source: DirectModelSource,
    /// Group key (`provider_id` or `peer_id`).
    pub(super) group_id: String,
    /// Group title (provider display name or remote server display name).
    pub(super) group_label: String,
    /// Single direct candidate targeting this provider or remote server.
    pub(super) candidate: RouterCandidateDto,
    /// Context window capacity if known.
    pub(super) context_window: Option<u64>,
    /// Canonical reasoning effort levels if known.
    pub(super) reasoning_efforts: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RouteCatalog {
    pub(super) providers: Vec<RouteProviderOption>,
    pub(super) peers: Vec<RoutePeerOption>,
}

impl RouteCatalog {
    pub(super) fn default_candidate_dto(&self) -> RouterCandidateDto {
        if let Some(opt) = self.providers.first() {
            let first_model = opt.models.first();
            let protocols = first_model
                .filter(|m| !m.protocols.is_empty())
                .map(|m| m.protocols.clone())
                .unwrap_or_else(|| opt.default_protocols.clone());
            RouterCandidateDto {
                target: Some("provider".to_string()),
                plugin: Some(opt.plugin_id.clone()),
                provider: Some(opt.provider_id.clone()),
                pool: (opt.default_pool != opt.provider_id).then(|| opt.default_pool.clone()),
                model: first_model.map(|m| m.id.clone()).unwrap_or_default(),
                protocol: (protocols.len() == 1).then(|| protocols[0].clone()),
                protocols: if protocols.len() > 1 {
                    protocols
                } else {
                    Vec::new()
                },
                ..RouterCandidateDto::default()
            }
        } else if let Some(peer) = self.peers.first() {
            let first_model = peer.models.first();
            RouterCandidateDto {
                target: Some("peer".to_string()),
                peer_id: Some(peer.id.clone()),
                model: first_model.map(|m| m.id.clone()).unwrap_or_default(),
                protocol: None,
                protocols: Vec::new(),
                ..RouterCandidateDto::default()
            }
        } else {
            RouterCandidateDto::default()
        }
    }

    fn find_candidate_model(&self, cand: &RouterCandidateDto) -> Option<&RouteModelOption> {
        let model_id = cand.model.trim();
        if model_id.is_empty() {
            return None;
        }
        let is_peer = cand.target.as_deref() == Some("peer")
            || cand
                .peer_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if is_peer {
            let pid = cand.peer_id.as_deref().map(str::trim).unwrap_or_default();
            return self
                .peers
                .iter()
                .find(|pr| pr.id == pid)
                .and_then(|pr| pr.models.iter().find(|m| m.id == model_id));
        }
        let plugin = cand.plugin.as_deref().map(str::trim).unwrap_or_default();
        let provider = cand.provider.as_deref().map(str::trim).unwrap_or_default();
        let matched_provider = if !plugin.is_empty() && !provider.is_empty() {
            self.providers
                .iter()
                .find(|opt| opt.plugin_id == plugin && opt.provider_id == provider)
                .or_else(|| {
                    self.providers
                        .iter()
                        .find(|opt| opt.provider_id == provider)
                })
        } else if !provider.is_empty() {
            self.providers
                .iter()
                .find(|opt| opt.provider_id == provider)
        } else {
            None
        };
        matched_provider.and_then(|opt| opt.models.iter().find(|m| m.id == model_id))
    }

    /// Look up the supported canonical reasoning effort levels for a single route candidate
    /// from the local provider or remote peer catalog.
    pub(super) fn candidate_reasoning_efforts(&self, cand: &RouterCandidateDto) -> Vec<String> {
        self.find_candidate_model(cand)
            .map(|m| m.reasoning_efforts.clone())
            .unwrap_or_default()
    }

    /// Look up the context window capacity (in tokens) for a single route candidate.
    pub(super) fn candidate_context_window(&self, cand: &RouterCandidateDto) -> Option<u64> {
        self.find_candidate_model(cand)
            .and_then(|m| m.context_window)
            .filter(|&v| v > 0)
    }

    /// Auto-derive the default context window capacity across enabled `candidates` (minimum positive
    /// context across enabled candidates with known context window).
    pub(super) fn derive_route_context_window(
        &self,
        candidates: &[RouterCandidateDto],
    ) -> Option<u64> {
        candidates
            .iter()
            .filter(|c| c.enabled)
            .filter_map(|c| self.candidate_context_window(c))
            .min()
    }

    /// Auto-derive the union of canonical reasoning effort levels supported across enabled `candidates`.
    pub(super) fn derive_route_reasoning_efforts(
        &self,
        candidates: &[RouterCandidateDto],
    ) -> Vec<String> {
        let mut merged = Vec::new();
        for cand in candidates.iter().filter(|c| c.enabled) {
            merged.extend(self.candidate_reasoning_efforts(cand));
        }
        zenpie_api::normalize_effort_list(&merged)
    }

    /// Resolve a route's effective reasoning effort range, returning `(efforts, is_custom)`.
    #[cfg(test)]
    pub(super) fn effective_route_reasoning_efforts(
        &self,
        route: &RouterRouteDto,
    ) -> (Vec<String>, bool) {
        let explicit = zenpie_api::normalize_effort_list(&route.reasoning_efforts);
        if !explicit.is_empty() {
            (explicit, true)
        } else {
            (
                self.derive_route_reasoning_efforts(&route.candidates),
                false,
            )
        }
    }
}

/// Format a normalized effort list compactly as a range (e.g. `low–high`) for node rows.
pub(super) fn format_efforts_compact(efforts: &[String]) -> String {
    let has_both = efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"));
    match efforts {
        [] => String::new(),
        [only] => crate::ui::agents::effort_display_label(only, has_both),
        [first, .., last] => format!(
            "{}–{}",
            crate::ui::agents::effort_display_label(first, has_both),
            crate::ui::agents::effort_display_label(last, has_both),
        ),
    }
}

/// Format a normalized effort list compactly using the same display labels as `agents.rs`.
pub(super) fn format_efforts_summary(efforts: &[String]) -> String {
    let has_both = efforts.iter().any(|e| e.eq_ignore_ascii_case("off"))
        && efforts.iter().any(|e| e.eq_ignore_ascii_case("none"));
    efforts
        .iter()
        .map(|lv| crate::ui::agents::effort_display_label(lv, has_both))
        .collect::<Vec<_>>()
        .join(" / ")
}

fn build_peer_model_options(
    peer: &PeerInfo,
    detailed_models: &[InferenceModelItem],
) -> Vec<RouteModelOption> {
    let prefix = format!("{}/", peer.id);
    let expected_owner = format!("peer:{}", peer.id);
    let detailed_match = |model_id: &str| -> Option<&InferenceModelItem> {
        detailed_models.iter().find(|item| {
            let belongs = item.owned_by == expected_owner || item.id.starts_with(&prefix);
            if !belongs {
                return false;
            }
            let raw = item.id.trim();
            raw.strip_prefix(&prefix).unwrap_or(raw) == model_id
        })
    };
    let mut seen = BTreeSet::new();
    if !peer.models.is_empty() {
        return peer
            .models
            .iter()
            .filter_map(|m| {
                let raw = m.id.trim();
                let model_id = raw.strip_prefix(&prefix).unwrap_or(raw).to_string();
                if model_id.is_empty() || !seen.insert(model_id.clone()) {
                    return None;
                }
                let matched_detail = detailed_match(&model_id);
                let from_peer = zenpie_api::normalize_effort_list(&m.reasoning_efforts);
                let reasoning_efforts = if from_peer.is_empty() {
                    matched_detail
                        .map(|item| zenpie_api::normalize_effort_list(&item.reasoning_efforts))
                        .unwrap_or_default()
                } else {
                    from_peer
                };
                let context_window = m
                    .limit
                    .as_ref()
                    .and_then(|l| l.context)
                    .filter(|&v| v > 0)
                    .or_else(|| {
                        matched_detail
                            .and_then(|item| item.limit.as_ref())
                            .and_then(|l| l.context)
                            .filter(|&v| v > 0)
                    });
                Some(RouteModelOption {
                    id: model_id,
                    display_name: None,
                    protocols: m.protocols.clone(),
                    reasoning_efforts,
                    context_window,
                })
            })
            .collect();
    }

    detailed_models
        .iter()
        .filter_map(|item| {
            let belongs = item.owned_by == expected_owner || item.id.starts_with(&prefix);
            if !belongs {
                return None;
            }
            let raw = item.id.trim();
            let model_id = raw.strip_prefix(&prefix).unwrap_or(raw).to_string();
            if model_id.is_empty() || !seen.insert(model_id.clone()) {
                return None;
            }
            Some(RouteModelOption {
                id: model_id,
                display_name: None,
                protocols: item.protocols.clone(),
                reasoning_efforts: zenpie_api::normalize_effort_list(&item.reasoning_efforts),
                context_window: item
                    .limit
                    .as_ref()
                    .and_then(|l| l.context)
                    .filter(|&v| v > 0),
            })
        })
        .collect()
}

pub(super) fn build_route_catalog(
    caps: &[ProviderCapabilityInfo],
    keypools: &[PoolStatus],
    provider_models: &[ProviderModelsEntry],
    peers: &[PeerInfo],
    detailed_models: &[InferenceModelItem],
) -> RouteCatalog {
    let mut provider_opts = Vec::new();
    for cap in caps {
        let models_entry = provider_models
            .iter()
            .find(|e| e.plugin_id == cap.plugin_id && e.provider_id == cap.provider_id);
        let default_pool = models_entry
            .map(|e| e.pool.trim())
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| cap.provider_id.clone());

        let excluded_pools: BTreeSet<String> = caps
            .iter()
            .filter(|other| other.plugin_id == cap.plugin_id)
            .flat_map(|other| {
                let mut v = Vec::new();
                if other.provider_id != cap.provider_id {
                    v.push(other.provider_id.clone());
                }
                for ep in effective_extra_pools(other) {
                    v.push(ep.pool);
                }
                v
            })
            .collect();

        let mut pools = vec![default_pool.clone()];
        for kp in keypools {
            if kp.plugin == cap.plugin_id
                && !excluded_pools.contains(&kp.pool)
                && !pools.iter().any(|p| p == &kp.pool)
            {
                pools.push(kp.pool.clone());
            }
        }

        let has_keys = pools.iter().any(|pool_name| {
            keypools.iter().any(|kp| {
                kp.plugin == cap.plugin_id && kp.pool == *pool_name && !kp.keys.is_empty()
            })
        });
        let default_protocols = models_entry
            .map(|e| e.protocols.clone())
            .filter(|ps| !ps.is_empty())
            .or_else(|| (!cap.protocols.is_empty()).then(|| cap.protocols.clone()))
            .unwrap_or_else(|| vec!["openai".to_string()]);
        let models = models_entry
            .map(|e| {
                let prov_prefix = format!("{}/", cap.provider_id);
                e.models
                    .iter()
                    .filter(|m| m.enabled)
                    .map(|m| {
                        let context_window = m
                            .limit
                            .as_ref()
                            .and_then(|l| l.context)
                            .filter(|&v| v > 0)
                            .or_else(|| {
                                detailed_models
                                    .iter()
                                    .find(|item| {
                                        item.id == m.id
                                            || item.id.strip_prefix(&prov_prefix)
                                                == Some(m.id.as_str())
                                    })
                                    .and_then(|item| item.limit.as_ref())
                                    .and_then(|l| l.context)
                                    .filter(|&v| v > 0)
                            });
                        let display_name = {
                            let trimmed = m.name.trim();
                            (!trimmed.is_empty() && trimmed != m.id.trim())
                                .then(|| trimmed.to_string())
                        };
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
            let model_count = pr.model_count.max(models.len());
            RoutePeerOption {
                id: pr.id.clone(),
                name: pr.name.clone(),
                enabled: pr.enabled,
                model_count,
                models,
            }
        })
        .collect();

    RouteCatalog {
        providers: provider_opts,
        peers: peer_opts,
    }
}

/// Build the pure non-aggregated list of direct models/routes from configured providers
/// (`{provider_id}/{model_id}`) and enabled remote servers (`{peer_id}/{remote_model_id}`).
pub(super) fn build_direct_models(catalog: &RouteCatalog) -> Vec<DirectModelEntry> {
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
            out.push(DirectModelEntry {
                id,
                bare_model_id: bare.to_string(),
                display_name: m.display_name.clone(),
                source: DirectModelSource::Provider,
                group_id: opt.provider_id.clone(),
                group_label: opt.name.clone(),
                candidate: RouterCandidateDto {
                    enabled: true,
                    target: Some("provider".to_string()),
                    plugin: Some(opt.plugin_id.clone()),
                    provider: Some(opt.provider_id.clone()),
                    pool: (opt.default_pool != opt.provider_id).then(|| opt.default_pool.clone()),
                    model: bare.to_string(),
                    protocol: (protos.len() == 1).then(|| protos[0].clone()),
                    protocols: if protos.len() > 1 { protos } else { Vec::new() },
                    ..RouterCandidateDto::default()
                },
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

pub(super) fn is_legacy_router_only(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> bool {
    router_config.routes.is_empty()
        && router_config.aliases.is_empty()
        && router_config.default_route.is_none()
        && router_config.disabled_direct_models.is_empty()
        && (!router_routes_from_settings(router_settings).is_empty()
            || !router_aliases_from_settings(router_settings).is_empty()
            || router_settings
                .get("default_route")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
            || router_settings
                .get("disabled_direct_models")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty()))
}

pub(super) fn router_config_to_legacy_settings(
    base_settings: &Value,
    cfg: &RouterConfigDto,
) -> Value {
    let routes: Vec<RouterRouteDraft> = cfg
        .routes
        .iter()
        .map(|r| RouterRouteDraft {
            enabled: r.enabled,
            name: r.name.clone(),
            display_name: r.display_name.clone(),
            max_context_tokens: r.max_context_tokens.filter(|&v| v > 0),
            strategy: r.strategy.clone(),
            auto_discovered: r.auto_discovered,
            decision: r.decision.clone(),
            reasoning_efforts: zenpie_api::normalize_effort_list(&r.reasoning_efforts),
            candidates: r
                .candidates
                .iter()
                .map(|c| {
                    let is_peer = c.target.as_deref() == Some("peer")
                        || c.peer_id.as_deref().is_some_and(|s| !s.is_empty());
                    let protocols = if !c.protocols.is_empty() {
                        c.protocols.clone()
                    } else if let Some(p) = &c.protocol {
                        vec![p.clone()]
                    } else {
                        Vec::new()
                    };
                    RouterCandidateDraft {
                        enabled: c.enabled,
                        id: c.id.clone(),
                        description: c.description.clone(),
                        supports_images: c.supports_images,
                        is_peer,
                        plugin: c.plugin.clone().unwrap_or_default(),
                        provider: c.provider.clone().unwrap_or_default(),
                        pool: c.pool.clone().unwrap_or_default(),
                        peer_id: c.peer_id.clone().unwrap_or_default(),
                        model: c.model.clone(),
                        protocols,
                    }
                })
                .collect(),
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
                serde_json::to_value(&cfg.disabled_direct_models)
                    .unwrap_or_else(|_| serde_json::json!([])),
            );
        }
    }
    val
}

pub(in crate::ui) fn effective_router_settings_value(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> Value {
    if !router_config.routes.is_empty()
        || !router_config.aliases.is_empty()
        || router_config.default_route.is_some()
        || !router_config.disabled_direct_models.is_empty()
    {
        router_config_to_legacy_settings(router_settings, router_config)
    } else {
        router_settings.clone()
    }
}

pub(super) fn effective_router_config(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> RouterConfigDto {
    if !router_config.routes.is_empty()
        || !router_config.aliases.is_empty()
        || router_config.default_route.is_some()
        || !router_config.disabled_direct_models.is_empty()
    {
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
            allow_protocol_translation: true,
            auto_discovered: r.auto_discovered,
            decision: r.decision,
            reasoning_efforts: zenpie_api::normalize_effort_list(&r.reasoning_efforts),
            candidates: r
                .candidates
                .into_iter()
                .map(|c| RouterCandidateDto {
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
                    protocol: (c.protocols.len() == 1).then(|| c.protocols[0].clone()),
                    protocols: if c.protocols.len() > 1 {
                        c.protocols
                    } else {
                        Vec::new()
                    },
                    allow_protocol_translation: None,
                })
                .collect(),
        })
        .collect();
    let aliases = router_aliases_from_settings(router_settings);
    let default_route = router_settings
        .get("default_route")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let disabled_direct_models = router_settings
        .get("disabled_direct_models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    RouterConfigDto {
        routes,
        aliases,
        default_route,
        disabled_direct_models,
    }
}

pub(super) fn resolve_provider_display_name(
    caps: &[ProviderCapabilityInfo],
    plugin: Option<&str>,
    provider: Option<&str>,
) -> String {
    if let (Some(pl), Some(pr)) = (plugin, provider)
        && let Some(found) = caps
            .iter()
            .find(|c| c.plugin_id == pl && c.provider_id == pr)
    {
        return if found.name.trim().is_empty() {
            found.provider_id.clone()
        } else {
            found.name.clone()
        };
    }
    if let Some(pr) = provider
        && let Some(found) = caps.iter().find(|c| c.provider_id == pr)
    {
        return if found.name.trim().is_empty() {
            found.provider_id.clone()
        } else {
            found.name.clone()
        };
    }
    provider
        .or(plugin)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("供应商")
        .to_string()
}

pub(super) fn partition_router_routes(
    routes: &[RouterRouteDto],
) -> (Vec<&RouterRouteDto>, Vec<&RouterRouteDto>) {
    let mut custom = Vec::new();
    let mut auto = Vec::new();
    for route in routes {
        if route.auto_discovered {
            auto.push(route);
        } else {
            custom.push(route);
        }
    }
    (custom, auto)
}

pub(in crate::ui) fn matches_context_preset(current: Option<u64>, preset: Option<u64>) -> bool {
    crate::tray::matches_context_cap_preset(current, preset)
}

pub(in crate::ui) fn format_context_input_value(cap: Option<u64>) -> String {
    cap.map(|v| v.to_string()).unwrap_or_default()
}

/// Parse a user-entered context limit (supports raw integers like `512000`, `200K`, `1M`, or empty/0 for unlimited).
pub(in crate::ui) fn parse_context_tokens_input(raw: &str) -> Result<Option<u64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "0"
        || trimmed == "不限制"
        || trimmed.eq_ignore_ascii_case("none")
    {
        return Ok(None);
    }
    let clean: String = trimmed
        .chars()
        .filter(|ch| *ch != ',' && *ch != '_' && !ch.is_whitespace())
        .collect();
    let lower = clean.to_ascii_lowercase();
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

pub(in crate::ui) fn normalize_policy_dto(dto: &ModelPolicyDto) -> ModelPolicyDto {
    let global_max_context_tokens = dto.global_max_context_tokens.filter(|&v| v > 0);
    let per_agent_max_context_tokens = dto
        .per_agent_max_context_tokens
        .iter()
        .filter_map(|(k, &v)| {
            let key = k.trim();
            (!key.is_empty() && v > 0).then(|| (key.to_string(), v))
        })
        .collect();
    let per_agent_reasoning_effort = dto
        .per_agent_reasoning_effort
        .iter()
        .filter_map(|(k, v)| {
            let key = k.trim();
            let val = v.trim().to_ascii_lowercase();
            (!key.is_empty() && !val.is_empty()).then(|| (key.to_string(), val))
        })
        .collect();
    ModelPolicyDto {
        global_max_context_tokens,
        per_agent_max_context_tokens,
        per_agent_reasoning_effort,
    }
}
