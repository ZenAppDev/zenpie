use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    BREAKER_THRESHOLD, RouteCandidateConfig, RouteGroupConfig, RouterConfig, STANDARD_PROTOCOLS,
    is_false, is_passthrough_only_protocol, normalize_protocol,
};

/// Ordered candidate returned by [`RouterEngine::select_candidates`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedCandidate {
    /// `"provider"` or `"peer"`.
    pub target: String,
    /// Provider plugin ID (when `target == "provider"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Provider ID (when `target == "provider"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// KeyPool name (when `target == "provider"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Peer alias ID (when `target == "peer"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    /// Upstream model ID.
    pub model: String,
    /// Selected canonical upstream protocol (e.g., `"openai_chat"`, `"anthropic"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// Whether this candidate allows cross-zone fallback.
    #[serde(default)]
    pub allow_cross_zone_fallback: bool,
    /// Whether dispatching to this candidate requires cross-protocol translation (`protocol != inbound`).
    #[serde(default)]
    pub translated: bool,
}

/// Provider origin metadata for a routed logical model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutedModelOrigin {
    /// Owning provider plugin ID (e.g., `"provider-std"`).
    pub plugin: String,
    /// Provider instance ID (e.g., `"anthropic"`).
    pub provider: String,
    /// Upstream model ID on that provider.
    pub model: String,
}

/// Model directory entry produced by [`RouterEngine::list_models`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutedModel {
    /// Logical model ID (route name or alias).
    pub id: String,
    /// Canonical protocols natively supported by at least one candidate.
    pub protocols: Vec<String>,
    /// Whether this route allows cross-protocol translation.
    pub allow_protocol_translation: bool,
    /// Local provider origins backing this logical model (empty for peer-only aliases).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<RoutedModelOrigin>,
    /// Whether this logical model includes at least one federated peer candidate.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_peer_candidates: bool,
}

/// Execution outcome fed back to [`RouterEngine::record_outcome`] to drive circuit breakers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteOutcome {
    /// `"provider"` or `"peer"`.
    pub target: String,
    /// Provider plugin ID (for `target == "provider"`).
    pub plugin: Option<String>,
    /// Provider ID (for `target == "provider"`).
    pub provider: Option<String>,
    /// Peer ID (for `target == "peer"`).
    pub peer_id: Option<String>,
    /// Upstream model ID.
    pub model: String,
    /// Whether the upstream attempt succeeded.
    pub ok: bool,
}

impl RouteOutcome {
    fn breaker_key(&self) -> String {
        if self.target == "peer" {
            let peer = self.peer_id.as_deref().unwrap_or_default();
            format!("peer:{peer}/{}", self.model)
        } else {
            format!(
                "{}/{}/{}",
                self.plugin.as_deref().unwrap_or_default(),
                self.provider.as_deref().unwrap_or_default(),
                self.model
            )
        }
    }
}

/// Stateful in-memory built-in router (round-robin cursors + 3-failure circuit breaker).
#[derive(Debug, Clone, Default)]
pub struct RouterEngine {
    cursor: BTreeMap<String, u64>,
    failures: BTreeMap<String, u64>,
}

impl RouterEngine {
    /// Create a fresh router engine with zero cursors and clean breaker state.
    pub fn new() -> Self {
        Self::default()
    }

    /// List all configured logical models (routes + aliases) with their native canonical protocols
    /// and local provider origins.
    pub fn list_models(config: &RouterConfig) -> Vec<RoutedModel> {
        let origins_for = |r: &RouteGroupConfig| -> (Vec<RoutedModelOrigin>, bool) {
            let mut origins = Vec::new();
            let mut has_peer = false;
            for c in &r.candidates {
                if c.is_peer() {
                    has_peer = true;
                    continue;
                }
                let plugin = c.plugin.as_deref().unwrap_or_default().trim();
                let provider = c.provider.as_deref().unwrap_or_default().trim();
                let model = if c.model.trim().is_empty() {
                    r.name.trim()
                } else {
                    c.model.trim()
                };
                if !provider.is_empty() {
                    let origin = RoutedModelOrigin {
                        plugin: plugin.to_string(),
                        provider: provider.to_string(),
                        model: model.to_string(),
                    };
                    if !origins.contains(&origin) {
                        origins.push(origin);
                    }
                }
            }
            (origins, has_peer)
        };
        let route_protocols = |r: &RouteGroupConfig| -> (Vec<String>, bool) {
            let protocols = r.native_protocols();
            let allow_translation = r.allow_protocol_translation
                && (protocols.is_empty()
                    || protocols.iter().any(|p| !is_passthrough_only_protocol(p)));
            (protocols, allow_translation)
        };

        let mut items = Vec::new();
        let mut seen = Vec::new();
        for r in &config.routes {
            if r.name.trim().is_empty() {
                continue;
            }
            seen.push(r.name.clone());
            let (origins, has_peer_candidates) = origins_for(r);
            let (protocols, allow_protocol_translation) = route_protocols(r);
            items.push(RoutedModel {
                id: r.name.clone(),
                protocols,
                allow_protocol_translation,
                origins,
                has_peer_candidates,
            });
        }
        for (alias, target) in &config.aliases {
            if seen.contains(alias) {
                continue;
            }
            seen.push(alias.clone());
            let (protocols, allow_translation, origins, has_peer_candidates) =
                if let Some(r) = config.find_route(target) {
                    let (origins, has_peer) = origins_for(r);
                    let (protocols, allow_translation) = route_protocols(r);
                    (protocols, allow_translation, origins, has_peer)
                } else if let Some((peer, remote)) = target.split_once('/')
                    && !peer.is_empty()
                    && !remote.is_empty()
                {
                    (
                        STANDARD_PROTOCOLS
                            .iter()
                            .map(|s| (*s).to_string())
                            .collect(),
                        true,
                        Vec::new(),
                        true,
                    )
                } else {
                    (Vec::new(), true, Vec::new(), false)
                };
            items.push(RoutedModel {
                id: alias.clone(),
                protocols,
                allow_protocol_translation: allow_translation,
                origins,
                has_peer_candidates,
            });
        }
        items
    }

    /// Select ordered candidates for `model` and `inbound_protocol`, including `default_route` fallback.
    pub fn select_candidates(
        &mut self,
        config: &RouterConfig,
        model: &str,
        inbound_protocol: &str,
        translatable_protocols: &[String],
    ) -> Vec<SelectedCandidate> {
        let Some(route) = config.resolve_route(model) else {
            return Vec::new();
        };
        self.select_from_route(&route, inbound_protocol, translatable_protocols)
    }

    /// Select ordered candidates matching `model` strictly (exact route, alias, or provider-qualified
    /// `{provider_id}/{model_id}`), WITHOUT falling back to `default_route`.
    pub fn select_candidates_exact(
        &mut self,
        config: &RouterConfig,
        model: &str,
        inbound_protocol: &str,
        translatable_protocols: &[String],
    ) -> Vec<SelectedCandidate> {
        let Some(route) = config.resolve_route_exact(model) else {
            return Vec::new();
        };
        self.select_from_route(&route, inbound_protocol, translatable_protocols)
    }

    /// Select ordered candidates from `config.default_route` (used only after exact, provider-qualified,
    /// and peer-qualified routing all find no match).
    pub fn select_default_candidates(
        &mut self,
        config: &RouterConfig,
        inbound_protocol: &str,
        translatable_protocols: &[String],
    ) -> Vec<SelectedCandidate> {
        let Some(default_name) = config.default_route.as_deref() else {
            return Vec::new();
        };
        let Some(route) = config.find_route(default_name).cloned() else {
            return Vec::new();
        };
        self.select_from_route(&route, inbound_protocol, translatable_protocols)
    }

    fn select_from_route(
        &mut self,
        route: &RouteGroupConfig,
        inbound_protocol: &str,
        translatable_protocols: &[String],
    ) -> Vec<SelectedCandidate> {
        let inbound = normalize_protocol(inbound_protocol);
        let passthrough_inbound = is_passthrough_only_protocol(&inbound);
        let translatable: Vec<String> = if passthrough_inbound {
            Vec::new()
        } else {
            translatable_protocols
                .iter()
                .map(|p| normalize_protocol(p))
                .filter(|p| !p.is_empty() && *p != inbound && !is_passthrough_only_protocol(p))
                .collect()
        };

        let mut tier1: Vec<(&RouteCandidateConfig, String)> = Vec::new();
        let mut tier2: Vec<(&RouteCandidateConfig, String)> = Vec::new();

        for c in &route.candidates {
            if c.is_peer() && c.resolved_peer_id().is_none() {
                continue;
            }
            let protos = c.effective_protocols();
            if protos.iter().any(|p| p == &inbound) {
                tier1.push((c, inbound.clone()));
            } else if !passthrough_inbound
                && protos.iter().any(|p| !is_passthrough_only_protocol(p))
            {
                let allow_trans = c
                    .allow_protocol_translation
                    .unwrap_or(route.allow_protocol_translation);
                if allow_trans
                    && let Some(target_proto) = translatable
                        .iter()
                        .find(|tp| protos.iter().any(|cp| cp == *tp))
                {
                    tier2.push((c, target_proto.clone()));
                }
            }
        }

        if tier1.is_empty() && tier2.is_empty() {
            return Vec::new();
        }

        self.order_tier(&route.name, &route.strategy, &mut tier1);
        if !tier2.is_empty() {
            let t2_key = format!("{}::translated", route.name);
            self.order_tier(&t2_key, &route.strategy, &mut tier2);
        }

        let mut out = Vec::with_capacity(tier1.len() + tier2.len());
        for (c, proto) in tier1 {
            out.push(emit_candidate(c, route, proto, false));
        }
        for (c, proto) in tier2 {
            out.push(emit_candidate(c, route, proto, true));
        }
        out
    }

    fn order_tier(
        &mut self,
        cursor_key: &str,
        strategy: &str,
        tier: &mut [(&RouteCandidateConfig, String)],
    ) {
        if tier.len() <= 1 {
            return;
        }
        let tick = self.cursor.get(cursor_key).copied().unwrap_or(0);
        match strategy {
            "round_robin" => {
                let n = tier.len();
                tier.rotate_left((tick as usize) % n);
                self.cursor.insert(cursor_key.to_string(), tick + 1);
            }
            "random" => {
                let mut x = tick
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                for i in (1..tier.len()).rev() {
                    x ^= x >> 33;
                    x = x.wrapping_mul(0xff51afd7ed558ccd);
                    tier.swap(i, (x % (i as u64 + 1)) as usize);
                }
                self.cursor.insert(cursor_key.to_string(), tick + 1);
            }
            _ => {}
        }
        tier.sort_by_key(|(c, _)| {
            self.failures.get(&c.breaker_key()).copied().unwrap_or(0) >= BREAKER_THRESHOLD
        });
    }

    /// Record candidate success or failure for the 3-failure circuit breaker.
    pub fn record_outcome(&mut self, outcome: &RouteOutcome) {
        let key = outcome.breaker_key();
        if outcome.ok {
            self.failures.remove(&key);
        } else {
            let next = self.failures.get(&key).copied().unwrap_or(0) + 1;
            self.failures.insert(key, next);
        }
    }

    /// Current consecutive failure count for a breaker key (diagnostics/tests).
    pub fn failure_count(&self, key: &str) -> u64 {
        self.failures.get(key).copied().unwrap_or(0)
    }
}

fn emit_candidate(
    c: &RouteCandidateConfig,
    route: &RouteGroupConfig,
    protocol: String,
    translated: bool,
) -> SelectedCandidate {
    let allow_cross_zone = c
        .allow_cross_zone_fallback
        .unwrap_or(route.allow_cross_zone_fallback);
    if c.is_peer() {
        SelectedCandidate {
            target: "peer".to_string(),
            plugin: None,
            provider: None,
            pool: None,
            peer_id: c.resolved_peer_id().map(str::to_string),
            model: c.model.clone(),
            protocol: Some(protocol),
            allow_cross_zone_fallback: allow_cross_zone,
            translated,
        }
    } else {
        SelectedCandidate {
            target: "provider".to_string(),
            plugin: c.plugin.clone(),
            provider: c.provider.clone(),
            pool: c.pool.clone().or_else(|| c.provider.clone()),
            peer_id: None,
            model: c.model.clone(),
            protocol: Some(protocol),
            allow_cross_zone_fallback: allow_cross_zone,
            translated,
        }
    }
}
