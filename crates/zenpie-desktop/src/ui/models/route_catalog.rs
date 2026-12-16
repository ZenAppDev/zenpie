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
    pub(super) protocols: Vec<String>,
    pub(super) reasoning_efforts: Vec<String>,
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
    pub(super) model_count: usize,
    pub(super) models: Vec<RouteModelOption>,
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

    /// Look up the supported canonical reasoning effort levels for a single route candidate
    /// from the local provider or remote peer catalog.
    pub(super) fn candidate_reasoning_efforts(&self, cand: &RouterCandidateDto) -> Vec<String> {
        let model_id = cand.model.trim();
        if model_id.is_empty() {
            return Vec::new();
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
                .and_then(|pr| pr.models.iter().find(|m| m.id == model_id))
                .map(|m| m.reasoning_efforts.clone())
                .unwrap_or_default();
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
        matched_provider
            .and_then(|opt| opt.models.iter().find(|m| m.id == model_id))
            .map(|m| m.reasoning_efforts.clone())
            .unwrap_or_default()
    }

    /// Auto-derive the union of canonical reasoning effort levels supported across `candidates`.
    pub(super) fn derive_route_reasoning_efforts(
        &self,
        candidates: &[RouterCandidateDto],
    ) -> Vec<String> {
        let mut merged = Vec::new();
        for cand in candidates {
            merged.extend(self.candidate_reasoning_efforts(cand));
        }
        zenpie_api::normalize_effort_list(&merged)
    }

    /// Resolve a route's effective reasoning effort range, returning `(efforts, is_custom)`.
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
    let detailed_efforts = |model_id: &str| -> Vec<String> {
        detailed_models
            .iter()
            .find(|item| {
                let belongs = item.owned_by == expected_owner || item.id.starts_with(&prefix);
                if !belongs {
                    return false;
                }
                let raw = item.id.trim();
                raw.strip_prefix(&prefix).unwrap_or(raw) == model_id
            })
            .map(|item| zenpie_api::normalize_effort_list(&item.reasoning_efforts))
            .unwrap_or_default()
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
                let from_peer = zenpie_api::normalize_effort_list(&m.reasoning_efforts);
                let reasoning_efforts = if from_peer.is_empty() {
                    detailed_efforts(&model_id)
                } else {
                    from_peer
                };
                Some(RouteModelOption {
                    id: model_id,
                    protocols: m.protocols.clone(),
                    reasoning_efforts,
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
                protocols: item.protocols.clone(),
                reasoning_efforts: zenpie_api::normalize_effort_list(&item.reasoning_efforts),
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
                e.models
                    .iter()
                    .filter(|m| m.enabled)
                    .map(|m| RouteModelOption {
                        id: m.id.clone(),
                        protocols: if m.protocols.is_empty() {
                            default_protocols.clone()
                        } else {
                            m.protocols.clone()
                        },
                        reasoning_efforts: zenpie_api::normalize_effort_list(&m.reasoning_efforts),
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

pub(super) fn is_legacy_router_only(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> bool {
    router_config.routes.is_empty()
        && router_config.aliases.is_empty()
        && router_config.default_route.is_none()
        && (!router_routes_from_settings(router_settings).is_empty()
            || !router_aliases_from_settings(router_settings).is_empty()
            || router_settings
                .get("default_route")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty()))
}

pub(super) fn router_config_to_legacy_settings(
    base_settings: &Value,
    cfg: &RouterConfigDto,
) -> Value {
    let routes: Vec<RouterRouteDraft> = cfg
        .routes
        .iter()
        .map(|r| RouterRouteDraft {
            name: r.name.clone(),
            strategy: r.strategy.clone(),
            allow_cross_zone_fallback: r.allow_cross_zone_fallback,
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
    apply_router_settings(
        base_settings,
        &routes,
        cfg.default_route.as_deref(),
        &cfg.aliases,
    )
}

pub(super) fn effective_router_config(
    router_config: &RouterConfigDto,
    router_settings: &Value,
) -> RouterConfigDto {
    if !router_config.routes.is_empty()
        || !router_config.aliases.is_empty()
        || router_config.default_route.is_some()
    {
        return router_config.clone();
    }
    let routes = router_routes_from_settings(router_settings)
        .into_iter()
        .map(|r| RouterRouteDto {
            name: r.name,
            strategy: r.strategy,
            allow_cross_zone_fallback: r.allow_cross_zone_fallback,
            allow_protocol_translation: true,
            auto_discovered: r.auto_discovered,
            decision: r.decision,
            reasoning_efforts: zenpie_api::normalize_effort_list(&r.reasoning_efforts),
            candidates: r
                .candidates
                .into_iter()
                .map(|c| RouterCandidateDto {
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
                    allow_cross_zone_fallback: None,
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
    RouterConfigDto {
        routes,
        aliases,
        default_route,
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
