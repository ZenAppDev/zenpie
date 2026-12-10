//! Built-in pure-Rust inference router engine (Route B).
//!
//! Replaces the external `router-core.wasm` dependency so ZenPie routes models out-of-the-box
//! while preserving full compatibility with legacy `router-core` settings (`routes`, `aliases`,
//! `default_route`, `failover` / `round_robin` / `random`, 3-failure circuit breaker, and
//! two-tier same-protocol-first + translatable-protocol fallback).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Consecutive failures before a candidate is demoted to the tail of its tier.
pub const BREAKER_THRESHOLD: u64 = 3;

/// Canonical chat/generation inference protocols eligible for cross-protocol translation via `Slot::Protocol`.
pub const CHAT_PROTOCOLS: &[&str] = &["openai_chat", "openai_responses", "anthropic", "gemini"];

/// Canonical non-chat inference protocols restricted strictly to same-protocol passthrough.
pub const PASSTHROUGH_PROTOCOLS: &[&str] = &["embeddings", "rerank", "systemone"];

/// All canonical inference protocols supported natively by the gateway (`CHAT_PROTOCOLS` + `PASSTHROUGH_PROTOCOLS`).
pub const STANDARD_PROTOCOLS: &[&str] = &[
    "openai_chat",
    "openai_responses",
    "anthropic",
    "gemini",
    "embeddings",
    "rerank",
    "systemone",
];

/// Normalize protocol names into canonical IDs (trimmed, case-insensitive).
pub fn normalize_protocol(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "openai" | "openai_chat" | "openai-chat" | "chat" => "openai_chat".to_string(),
        "responses" | "openai_responses" | "openai-responses" => "openai_responses".to_string(),
        "anthropic" | "claude" => "anthropic".to_string(),
        "gemini" | "google" => "gemini".to_string(),
        "embeddings" | "embedding" | "openai_embeddings" | "openai-embeddings" => {
            "embeddings".to_string()
        }
        "rerank" | "reranking" | "openai_rerank" | "cohere_rerank" => "rerank".to_string(),
        "systemone" | "system_one" | "system-one" | "decisions" | "decision" | "jev" => {
            "systemone".to_string()
        }
        _ => lower,
    }
}

/// Whether `raw` normalizes to a non-chat passthrough-only protocol (`embeddings`, `rerank`, `systemone`).
pub fn is_passthrough_only_protocol(raw: &str) -> bool {
    PASSTHROUGH_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

/// Whether `raw` normalizes to one of the 4 chat/generation protocols (`CHAT_PROTOCOLS`).
pub fn is_chat_protocol(raw: &str) -> bool {
    CHAT_PROTOCOLS.contains(&normalize_protocol(raw).as_str())
}

/// Convert canonical protocol ID to legacy short protocol label (`openai_chat` -> `openai`) when needed.
pub fn legacy_protocol_alias(canonical: &str) -> &str {
    match canonical {
        "openai_chat" => "openai",
        other => other,
    }
}

fn yes() -> bool {
    true
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn default_strategy() -> String {
    "failover".to_string()
}

/// Single candidate entry in a route group (either a local `provider` or a single-hop `peer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RouteCandidateConfig {
    /// Optional stable candidate ID (preserved verbatim for external router plugins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Optional candidate description (preserved verbatim for external router plugins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional image-input capability flag (preserved verbatim for external router plugins).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
    /// Target kind: `"provider"` (default) or `"peer"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Local provider plugin ID (e.g., `"provider-std"`). Legacy `"peer"` value is also accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Provider ID inside the plugin (or legacy peer ID when `plugin == "peer"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// KeyPool name inside the provider plugin (defaults to `provider`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Federated peer alias ID when `target == "peer"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    /// Upstream model ID.
    #[serde(default)]
    pub model: String,
    /// Single protocol hint (e.g. `"openai"`, `"openai_chat"`, `"openai_responses"`, `"anthropic"`, `"gemini"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// Multi-protocol hint list (takes precedence over `protocol` when non-empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    /// Optional per-candidate override for cross-zone fallback (defaults to route group setting).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_cross_zone_fallback: Option<bool>,
    /// Optional per-candidate override for cross-protocol translation (defaults to route group setting).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_protocol_translation: Option<bool>,
}

impl RouteCandidateConfig {
    /// Whether this candidate targets a federated peer rather than a local provider plugin.
    pub fn is_peer(&self) -> bool {
        self.target.as_deref() == Some("peer") || self.plugin.as_deref() == Some("peer")
    }

    /// Effective peer ID (supporting both `peer_id` and legacy `plugin = "peer"` + `provider`).
    pub fn resolved_peer_id(&self) -> Option<&str> {
        self.peer_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                (self.plugin.as_deref() == Some("peer"))
                    .then(|| self.provider.as_deref().filter(|s| !s.trim().is_empty()))
                    .flatten()
            })
    }

    /// Declared canonical protocols (empty if none explicitly declared).
    pub fn declared_protocols(&self) -> Vec<String> {
        let mut out = Vec::new();
        for item in &self.protocols {
            let norm = normalize_protocol(item);
            if !norm.is_empty() && !out.contains(&norm) {
                out.push(norm);
            }
        }
        if out.is_empty()
            && let Some(p) = self.protocol.as_deref()
        {
            let norm = normalize_protocol(p);
            if !norm.is_empty() {
                out.push(norm);
            }
        }
        out
    }

    /// Effective supported canonical protocols for this candidate.
    pub fn effective_protocols(&self) -> Vec<String> {
        let declared = self.declared_protocols();
        if !declared.is_empty() {
            return declared;
        }
        if self.is_peer() {
            STANDARD_PROTOCOLS
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        } else {
            vec!["openai_chat".to_string()]
        }
    }

    /// Stable circuit-breaker key (`plugin/provider/model` or `peer:<peer_id>/model`).
    pub fn breaker_key(&self) -> String {
        if self.is_peer() {
            format!(
                "peer:{}/{}",
                self.resolved_peer_id().unwrap_or_default(),
                self.model
            )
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

/// Named logical model route group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteGroupConfig {
    /// Logical model name requested by clients/agents.
    pub name: String,
    /// Scheduling strategy: `"failover"` (default), `"round_robin"`, or `"random"`.
    #[serde(default = "default_strategy")]
    pub strategy: String,
    /// Allow fallback across security zones (default `false` — fail-closed).
    #[serde(default)]
    pub allow_cross_zone_fallback: bool,
    /// Allow cross-protocol translation when no same-protocol candidate succeeds (default `true`).
    #[serde(default = "yes")]
    pub allow_protocol_translation: bool,
    /// Whether this route group was automatically generated by provider model discovery.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_discovered: bool,
    /// Opaque per-route decision configuration (preserved verbatim without host parsing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
    /// Ordered candidate chain.
    #[serde(default)]
    pub candidates: Vec<RouteCandidateConfig>,
}

impl Default for RouteGroupConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            strategy: default_strategy(),
            allow_cross_zone_fallback: false,
            allow_protocol_translation: true,
            auto_discovered: false,
            decision: None,
            candidates: Vec::new(),
        }
    }
}

impl RouteGroupConfig {
    /// Aggregated canonical protocols natively supported across all candidates in this route group.
    pub fn native_protocols(&self) -> Vec<String> {
        let mut collected = Vec::new();
        for c in &self.candidates {
            for p in c.effective_protocols() {
                if !collected.contains(&p) {
                    collected.push(p);
                }
            }
        }
        let mut ordered = Vec::with_capacity(collected.len());
        for std_p in STANDARD_PROTOCOLS {
            if collected.iter().any(|p| p == std_p) {
                ordered.push((*std_p).to_string());
            }
        }
        for p in collected {
            if !ordered.contains(&p) {
                ordered.push(p);
            }
        }
        ordered
    }
}

/// First-class built-in router configuration stored in `GatewayConfig::router`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RouterConfig {
    /// Logical model route groups.
    #[serde(default)]
    pub routes: Vec<RouteGroupConfig>,
    /// Logical aliases (`alias -> route_name` or `alias -> <peer_id>/<remote_model>`).
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    /// Optional fallback route group name when requested model matches neither a route nor an alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_route: Option<String>,
}

impl RouterConfig {
    /// Whether this router config contains no routes, aliases, or default route.
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty() && self.aliases.is_empty() && self.default_route.is_none()
    }

    /// Parse legacy `router-core` plugin settings JSON (`routes[]`, `aliases{}`, `default_route`).
    pub fn from_legacy_value(value: &Value) -> Self {
        let Some(obj) = value.as_object() else {
            return Self::default();
        };
        let routes = obj
            .get("routes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| serde_json::from_value::<RouteGroupConfig>(r.clone()).ok())
                    .filter(|r| !r.name.trim().is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let aliases = obj
            .get("aliases")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| {
                        let k = k.trim();
                        let target = v.as_str()?.trim();
                        (!k.is_empty() && !target.is_empty())
                            .then(|| (k.to_string(), target.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let default_route = obj
            .get("default_route")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Self {
            routes,
            aliases,
            default_route,
        }
    }

    /// Serialize into the legacy `router-core` JSON layout for backward-compatible readers.
    pub fn to_legacy_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert(
            "routes".into(),
            serde_json::to_value(&self.routes).unwrap_or_else(|_| json!([])),
        );
        obj.insert(
            "aliases".into(),
            serde_json::to_value(&self.aliases).unwrap_or_else(|_| json!({})),
        );
        if let Some(def) = &self.default_route {
            obj.insert("default_route".into(), json!(def));
        }
        Value::Object(obj)
    }

    fn find_route(&self, name: &str) -> Option<&RouteGroupConfig> {
        self.routes.iter().find(|r| r.name == name)
    }

    /// Resolve a route without falling back to `default_route`:
    /// 1. Exact route name
    /// 2. Exact alias (to route or peer)
    /// 3. Provider-qualified `{provider_id}/{model_id}` matching any configured provider candidate
    pub fn resolve_route_exact(&self, model: &str) -> Option<RouteGroupConfig> {
        if let Some(r) = self.find_route(model) {
            return Some(r.clone());
        }
        if let Some(target) = self.aliases.get(model) {
            if let Some(r) = self.find_route(target) {
                let mut cloned = r.clone();
                cloned.name = model.to_string();
                return Some(cloned);
            }
            if let Some((peer, remote)) = target.split_once('/')
                && !peer.is_empty()
                && !remote.is_empty()
            {
                return Some(RouteGroupConfig {
                    name: model.to_string(),
                    strategy: default_strategy(),
                    allow_cross_zone_fallback: false,
                    allow_protocol_translation: true,
                    auto_discovered: false,
                    decision: None,
                    candidates: vec![RouteCandidateConfig {
                        target: Some("peer".to_string()),
                        peer_id: Some(peer.to_string()),
                        model: remote.to_string(),
                        ..Default::default()
                    }],
                });
            }
        }
        if let Some((provider_prefix, upstream_model)) = model.split_once('/')
            && !provider_prefix.is_empty()
            && !upstream_model.is_empty()
        {
            let mut matched = Vec::new();
            let mut seen = Vec::new();
            for r in &self.routes {
                for c in &r.candidates {
                    if !c.is_peer()
                        && c.provider.as_deref() == Some(provider_prefix)
                        && c.model == upstream_model
                    {
                        let key = (
                            c.plugin.clone(),
                            c.provider.clone(),
                            c.pool.clone(),
                            c.model.clone(),
                        );
                        if !seen.contains(&key) {
                            seen.push(key);
                            matched.push(c.clone());
                        }
                    }
                }
            }
            if !matched.is_empty() {
                return Some(RouteGroupConfig {
                    name: model.to_string(),
                    strategy: default_strategy(),
                    allow_cross_zone_fallback: false,
                    allow_protocol_translation: true,
                    auto_discovered: false,
                    decision: None,
                    candidates: matched,
                });
            }
        }
        None
    }

    fn resolve_route(&self, model: &str) -> Option<RouteGroupConfig> {
        if let Some(r) = self.resolve_route_exact(model) {
            return Some(r);
        }
        let default_name = self.default_route.as_deref()?;
        self.find_route(default_name).cloned()
    }
}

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
        if self.target == "peer" || self.plugin.as_deref() == Some("peer") {
            let peer = self
                .peer_id
                .as_deref()
                .or(self.provider.as_deref())
                .unwrap_or_default();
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
        let mut items = Vec::new();
        let mut seen = Vec::new();
        for r in &config.routes {
            if r.name.trim().is_empty() {
                continue;
            }
            seen.push(r.name.clone());
            let (origins, has_peer_candidates) = origins_for(r);
            let protocols = r.native_protocols();
            let allow_protocol_translation = r.allow_protocol_translation
                && (protocols.is_empty()
                    || protocols.iter().any(|p| !is_passthrough_only_protocol(p)));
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
                    let protocols = r.native_protocols();
                    let allow_translation = r.allow_protocol_translation
                        && (protocols.is_empty()
                            || protocols.iter().any(|p| !is_passthrough_only_protocol(p)));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config() -> RouterConfig {
        RouterConfig::from_legacy_value(&json!({
            "routes": [
                {
                    "name": "gpt-4o",
                    "strategy": "round_robin",
                    "candidates": [
                        {"plugin": "provider-std", "provider": "openai", "model": "gpt-4o", "protocol": "openai"},
                        {"plugin": "provider-std", "provider": "deepseek", "model": "deepseek-chat", "protocol": "openai"},
                        {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4", "protocol": "anthropic"}
                    ]
                },
                {
                    "name": "strict-anthropic",
                    "strategy": "failover",
                    "allow_protocol_translation": false,
                    "candidates": [
                        {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4", "protocol": "anthropic"}
                    ]
                }
            ],
            "aliases": {
                "smart": "gpt-4o",
                "remote-code": "corp-gpu/deepseek-r1"
            },
            "default_route": "gpt-4o"
        }))
    }

    #[test]
    fn resolves_routes_aliases_default_and_two_tier_translation() {
        let cfg = sample_config();
        let mut engine = RouterEngine::new();
        let trans = vec![
            "anthropic".into(),
            "gemini".into(),
            "openai_responses".into(),
        ];

        // Round-robin rotates Tier 1 same-protocol candidates while keeping Tier 2 translated candidate last.
        let r1 = engine.select_candidates(&cfg, "gpt-4o", "openai", &trans);
        assert_eq!(r1.len(), 3);
        assert_eq!(r1[0].provider.as_deref(), Some("openai"));
        assert!(!r1[0].translated);
        assert_eq!(r1[1].provider.as_deref(), Some("deepseek"));
        assert!(!r1[1].translated);
        assert_eq!(r1[2].provider.as_deref(), Some("anthropic"));
        assert!(r1[2].translated);
        assert_eq!(r1[2].protocol.as_deref(), Some("anthropic"));

        let r2 = engine.select_candidates(&cfg, "gpt-4o", "openai_chat", &trans);
        assert_eq!(r2[0].provider.as_deref(), Some("deepseek"));
        assert_eq!(r2[1].provider.as_deref(), Some("openai"));
        assert_eq!(r2[2].provider.as_deref(), Some("anthropic"));

        // Alias to peer synthesizes a peer candidate.
        let peer = engine.select_candidates(&cfg, "remote-code", "anthropic", &[]);
        assert_eq!(peer.len(), 1);
        assert_eq!(peer[0].target, "peer");
        assert_eq!(peer[0].peer_id.as_deref(), Some("corp-gpu"));
        assert_eq!(peer[0].model, "deepseek-r1");

        // Route with allow_protocol_translation = false refuses cross-protocol fallback.
        let strict = engine.select_candidates(&cfg, "strict-anthropic", "openai_chat", &trans);
        assert!(strict.is_empty());

        // Unknown model falls back to default_route.
        let fallback = engine.select_candidates(&cfg, "nonexistent", "openai", &[]);
        assert_eq!(fallback.len(), 2);
    }

    #[test]
    fn circuit_breaker_demotes_after_three_failures_and_recovers_on_success() {
        let cfg = RouterConfig::from_legacy_value(&json!({
            "routes": [{
                "name": "m",
                "strategy": "failover",
                "candidates": [
                    {"plugin": "p", "provider": "a", "model": "m1", "protocol": "openai"},
                    {"plugin": "p", "provider": "b", "model": "m2", "protocol": "openai"}
                ]
            }]
        }));
        let mut engine = RouterEngine::new();
        let fail_a = RouteOutcome {
            target: "provider".into(),
            plugin: Some("p".into()),
            provider: Some("a".into()),
            peer_id: None,
            model: "m1".into(),
            ok: false,
        };
        engine.record_outcome(&fail_a);
        engine.record_outcome(&fail_a);
        assert_eq!(
            engine.select_candidates(&cfg, "m", "openai", &[])[0]
                .provider
                .as_deref(),
            Some("a")
        );

        engine.record_outcome(&fail_a);
        let after_trip = engine.select_candidates(&cfg, "m", "openai", &[]);
        assert_eq!(after_trip[0].provider.as_deref(), Some("b"));
        assert_eq!(after_trip[1].provider.as_deref(), Some("a"));

        engine.record_outcome(&RouteOutcome { ok: true, ..fail_a });
        let recovered = engine.select_candidates(&cfg, "m", "openai", &[]);
        assert_eq!(recovered[0].provider.as_deref(), Some("a"));
    }

    #[test]
    fn random_strategy_is_deterministic_and_list_models_aggregates_protocols() {
        let cfg = RouterConfig::from_legacy_value(&json!({
            "routes": [{
                "name": "rand-m",
                "strategy": "random",
                "candidates": [
                    {"plugin": "p", "provider": "a", "model": "m1", "protocols": ["openai", "openai_responses"]},
                    {"plugin": "p", "provider": "b", "model": "m2", "protocol": "gemini"}
                ]
            }],
            "aliases": {"r": "rand-m"}
        }));
        let models = RouterEngine::list_models(&cfg);
        assert_eq!(models.len(), 2);
        assert_eq!(
            models[0].protocols,
            vec!["openai_chat", "openai_responses", "gemini"]
        );
        assert_eq!(models[1].id, "r");

        let mut engine = RouterEngine::new();
        let got = engine.select_candidates(&cfg, "rand-m", "openai_chat", &["gemini".to_string()]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].provider.as_deref(), Some("a"));
        assert_eq!(got[1].provider.as_deref(), Some("b"));
        assert!(got[1].translated);
    }

    #[test]
    fn provider_qualified_model_resolution_targets_specific_provider_and_preserves_auto_discovered()
    {
        let cfg = RouterConfig::from_legacy_value(&json!({
            "routes": [
                {
                    "name": "claude-sonnet-4",
                    "strategy": "failover",
                    "auto_discovered": true,
                    "candidates": [
                        {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4", "protocol": "anthropic"},
                        {"plugin": "provider-copilot", "provider": "copilot", "model": "claude-sonnet-4", "protocol": "openai"}
                    ]
                },
                {
                    "name": "anthropic/claude-sonnet-4",
                    "strategy": "failover",
                    "auto_discovered": true,
                    "candidates": [
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "anthropic/claude-sonnet-4", "protocol": "anthropic"}
                    ]
                }
            ],
            "default_route": "claude-sonnet-4"
        }));
        assert!(cfg.routes[0].auto_discovered);
        let legacy = cfg.to_legacy_value();
        assert_eq!(legacy["routes"][0]["auto_discovered"], true);

        let models = RouterEngine::list_models(&cfg);
        assert_eq!(models[0].origins.len(), 2);
        assert_eq!(models[0].origins[0].provider, "anthropic");
        assert_eq!(models[0].origins[1].provider, "copilot");

        let mut engine = RouterEngine::new();
        // Explicitly target copilot even though anthropic is first on bare claude-sonnet-4.
        let copilot =
            engine.select_candidates_exact(&cfg, "copilot/claude-sonnet-4", "openai", &[]);
        assert_eq!(copilot.len(), 1);
        assert_eq!(copilot[0].provider.as_deref(), Some("copilot"));
        assert_eq!(copilot[0].model, "claude-sonnet-4");

        // Explicitly target zenmux-builder whose upstream model ID itself contains '/'.
        let zenmux = engine.select_candidates_exact(
            &cfg,
            "zenmux-builder/anthropic/claude-sonnet-4",
            "anthropic",
            &[],
        );
        assert_eq!(zenmux.len(), 1);
        assert_eq!(zenmux[0].provider.as_deref(), Some("zenmux-builder"));
        assert_eq!(zenmux[0].model, "anthropic/claude-sonnet-4");

        // Unknown model returns empty for exact lookup, while default lookup still works.
        assert!(
            engine
                .select_candidates_exact(&cfg, "nonexistent", "anthropic", &[])
                .is_empty()
        );
        assert_eq!(
            engine
                .select_default_candidates(&cfg, "anthropic", &[])
                .len(),
            1
        );
    }

    #[test]
    fn legacy_roundtrip_preserves_decision_and_candidate_id_description() {
        let decision_cfg = json!({
            "enabled": true,
            "kind": "systemone",
            "base_url": "https://decision.example.com/v1",
            "model": "jev-latest",
            "pool": "jev-main",
            "timeout_ms": 800,
            "min_confidence": 0.6,
            "affinity_ttl_secs": 3600,
            "instructions": "pick carefully",
            "nested": { "weights": [1, 2, 3] }
        });
        let raw = json!({
            "routes": [
                {
                    "name": "smart-coding",
                    "strategy": "failover",
                    "decision": decision_cfg,
                    "candidates": [
                        {
                            "id": "sonnet-default",
                            "description": "Routine coding tasks",
                            "supports_images": false,
                            "plugin": "provider-std",
                            "provider": "anthropic",
                            "model": "claude-sonnet-4-5",
                            "protocol": "anthropic"
                        },
                        {
                            "plugin": "provider-std",
                            "provider": "openai",
                            "model": "gpt-4o",
                            "protocol": "openai"
                        }
                    ]
                },
                {
                    "name": "plain-route",
                    "strategy": "failover",
                    "candidates": [
                        {
                            "plugin": "provider-std",
                            "provider": "openai",
                            "model": "gpt-4o-mini",
                            "protocol": "openai"
                        }
                    ]
                }
            ],
            "aliases": { "smart": "smart-coding" },
            "default_route": "smart-coding"
        });

        let parsed = RouterConfig::from_legacy_value(&raw);
        assert_eq!(parsed.routes.len(), 2);
        assert_eq!(parsed.routes[0].decision.as_ref(), Some(&decision_cfg));
        assert_eq!(
            parsed.routes[0].candidates[0].id.as_deref(),
            Some("sonnet-default")
        );
        assert_eq!(
            parsed.routes[0].candidates[0].description.as_deref(),
            Some("Routine coding tasks")
        );
        assert_eq!(parsed.routes[0].candidates[0].supports_images, Some(false));
        assert_eq!(parsed.routes[0].candidates[1].id, None);
        assert_eq!(parsed.routes[0].candidates[1].description, None);
        assert_eq!(parsed.routes[0].candidates[1].supports_images, None);
        assert_eq!(parsed.routes[1].decision, None);

        let serialized = parsed.to_legacy_value();
        assert_eq!(serialized["routes"][0]["decision"], decision_cfg);
        assert_eq!(
            serialized["routes"][0]["candidates"][0]["id"],
            "sonnet-default"
        );
        assert_eq!(
            serialized["routes"][0]["candidates"][0]["description"],
            "Routine coding tasks"
        );
        assert_eq!(
            serialized["routes"][0]["candidates"][0]["supports_images"],
            false
        );
        assert!(serialized["routes"][0]["candidates"][1].get("id").is_none());
        assert!(
            serialized["routes"][0]["candidates"][1]
                .get("supports_images")
                .is_none()
        );
        assert!(
            serialized["routes"][0]["candidates"][1]
                .get("description")
                .is_none()
        );
        assert!(serialized["routes"][1].get("decision").is_none());

        let reparsed = RouterConfig::from_legacy_value(&serialized);
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn protocol_constants_and_normalization_aliases() {
        assert_eq!(
            CHAT_PROTOCOLS,
            &["openai_chat", "openai_responses", "anthropic", "gemini"]
        );
        assert_eq!(
            PASSTHROUGH_PROTOCOLS,
            &["embeddings", "rerank", "systemone"]
        );
        assert_eq!(
            STANDARD_PROTOCOLS,
            &[
                "openai_chat",
                "openai_responses",
                "anthropic",
                "gemini",
                "embeddings",
                "rerank",
                "systemone",
            ]
        );

        for alias in [
            "openai",
            "openai_chat",
            "openai-chat",
            "chat",
            "  OpenAI-Chat ",
        ] {
            assert_eq!(normalize_protocol(alias), "openai_chat");
            assert!(is_chat_protocol(alias));
            assert!(!is_passthrough_only_protocol(alias));
        }
        for alias in [
            "responses",
            "openai_responses",
            "openai-responses",
            " RESPONSES ",
        ] {
            assert_eq!(normalize_protocol(alias), "openai_responses");
            assert!(is_chat_protocol(alias));
            assert!(!is_passthrough_only_protocol(alias));
        }
        for alias in ["anthropic", "claude", " Claude "] {
            assert_eq!(normalize_protocol(alias), "anthropic");
            assert!(is_chat_protocol(alias));
            assert!(!is_passthrough_only_protocol(alias));
        }
        for alias in ["gemini", "google", " GOOGLE "] {
            assert_eq!(normalize_protocol(alias), "gemini");
            assert!(is_chat_protocol(alias));
            assert!(!is_passthrough_only_protocol(alias));
        }
        for alias in [
            "embeddings",
            "embedding",
            "openai_embeddings",
            "openai-embeddings",
            " OpenAI-Embeddings ",
        ] {
            assert_eq!(normalize_protocol(alias), "embeddings");
            assert!(is_passthrough_only_protocol(alias));
            assert!(!is_chat_protocol(alias));
        }
        for alias in [
            "rerank",
            "reranking",
            "openai_rerank",
            "cohere_rerank",
            " Cohere_Rerank ",
        ] {
            assert_eq!(normalize_protocol(alias), "rerank");
            assert!(is_passthrough_only_protocol(alias));
            assert!(!is_chat_protocol(alias));
        }
        for alias in [
            "systemone",
            "system_one",
            "system-one",
            "decisions",
            "decision",
            "jev",
            " JEV ",
        ] {
            assert_eq!(normalize_protocol(alias), "systemone");
            assert!(is_passthrough_only_protocol(alias));
            assert!(!is_chat_protocol(alias));
        }

        assert_eq!(normalize_protocol("  Custom_Proto  "), "custom_proto");
        assert!(!is_chat_protocol("Custom_Proto"));
        assert!(!is_passthrough_only_protocol("Custom_Proto"));
        assert_eq!(normalize_protocol("   "), "");
        assert!(!is_chat_protocol("   "));
        assert!(!is_passthrough_only_protocol("   "));
    }

    #[test]
    fn effective_protocols_provider_vs_peer_defaults() {
        let untagged_provider = RouteCandidateConfig {
            plugin: Some("provider-std".into()),
            provider: Some("openai".into()),
            model: "gpt-4o".into(),
            ..Default::default()
        };
        assert_eq!(
            untagged_provider.effective_protocols(),
            vec!["openai_chat".to_string()]
        );

        let tagged_provider = RouteCandidateConfig {
            plugin: Some("provider-std".into()),
            provider: Some("jina".into()),
            model: "jina-embeddings-v3".into(),
            protocols: vec!["openai-embeddings".into(), "embedding".into()],
            ..Default::default()
        };
        assert_eq!(
            tagged_provider.effective_protocols(),
            vec!["embeddings".to_string()]
        );

        let untagged_peer = RouteCandidateConfig {
            target: Some("peer".into()),
            peer_id: Some("corp-gpu".into()),
            model: "bge-m3".into(),
            ..Default::default()
        };
        let expected_standard: Vec<String> = STANDARD_PROTOCOLS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert_eq!(untagged_peer.effective_protocols(), expected_standard);
        assert_eq!(untagged_peer.effective_protocols().len(), 7);

        let legacy_peer = RouteCandidateConfig {
            plugin: Some("peer".into()),
            provider: Some("corp-gpu".into()),
            model: "bge-reranker-v2-m3".into(),
            ..Default::default()
        };
        assert_eq!(legacy_peer.effective_protocols(), expected_standard);

        let explicit_peer = RouteCandidateConfig {
            target: Some("peer".into()),
            peer_id: Some("corp-gpu".into()),
            model: "bge-m3".into(),
            protocols: vec!["embeddings".into()],
            ..Default::default()
        };
        assert_eq!(
            explicit_peer.effective_protocols(),
            vec!["embeddings".to_string()]
        );
    }

    #[test]
    fn passthrough_tier1_only_and_tier2_isolation() {
        let cfg = RouterConfig::from_legacy_value(&json!({
            "routes": [
                {
                    "name": "mixed-hub",
                    "strategy": "failover",
                    "allow_protocol_translation": true,
                    "candidates": [
                        {
                            "plugin": "provider-std",
                            "provider": "openai",
                            "model": "gpt-4o",
                            "protocol": "openai",
                            "allow_protocol_translation": true
                        },
                        {
                            "plugin": "provider-std",
                            "provider": "anthropic",
                            "model": "claude-sonnet-4",
                            "protocol": "anthropic",
                            "allow_protocol_translation": true
                        },
                        {
                            "plugin": "provider-std",
                            "provider": "openai-embed",
                            "model": "text-embedding-3-small",
                            "protocol": "openai-embeddings",
                            "allow_protocol_translation": true
                        },
                        {
                            "plugin": "provider-std",
                            "provider": "cohere",
                            "model": "rerank-v3.5",
                            "protocol": "cohere_rerank",
                            "allow_protocol_translation": true
                        },
                        {
                            "plugin": "provider-std",
                            "provider": "typesafe",
                            "model": "jev-latest",
                            "protocol": "jev",
                            "allow_protocol_translation": true
                        },
                        {
                            "plugin": "provider-zenmux",
                            "provider": "zenmux",
                            "model": "multi-cap",
                            "protocols": ["anthropic", "embeddings"],
                            "allow_protocol_translation": true
                        }
                    ]
                },
                {
                    "name": "pure-embed",
                    "strategy": "failover",
                    "allow_protocol_translation": true,
                    "candidates": [
                        {
                            "plugin": "provider-std",
                            "provider": "voyage",
                            "model": "voyage-code-3",
                            "protocol": "embeddings"
                        }
                    ]
                }
            ],
            "aliases": {
                "embed-alias": "pure-embed"
            }
        }));

        let all_protos: Vec<String> = STANDARD_PROTOCOLS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let mut engine = RouterEngine::new();

        // Passthrough inbound ignores `allow_protocol_translation` and `translatable_protocols`:
        // ONLY Tier-1 same-protocol candidates are emitted, never Tier-2.
        let emb = engine.select_candidates(&cfg, "mixed-hub", "embedding", &all_protos);
        assert_eq!(emb.len(), 2);
        assert_eq!(emb[0].provider.as_deref(), Some("openai-embed"));
        assert_eq!(emb[0].protocol.as_deref(), Some("embeddings"));
        assert!(!emb[0].translated);
        assert_eq!(emb[1].provider.as_deref(), Some("zenmux"));
        assert_eq!(emb[1].protocol.as_deref(), Some("embeddings"));
        assert!(!emb[1].translated);

        let rerank = engine.select_candidates(&cfg, "mixed-hub", "reranking", &all_protos);
        assert_eq!(rerank.len(), 1);
        assert_eq!(rerank[0].provider.as_deref(), Some("cohere"));
        assert_eq!(rerank[0].protocol.as_deref(), Some("rerank"));
        assert!(!rerank[0].translated);

        let s1 = engine.select_candidates(&cfg, "mixed-hub", "decisions", &all_protos);
        assert_eq!(s1.len(), 1);
        assert_eq!(s1[0].provider.as_deref(), Some("typesafe"));
        assert_eq!(s1[0].protocol.as_deref(), Some("systemone"));
        assert!(!s1[0].translated);

        // Chat inbound never selects pure passthrough candidates in Tier-2, even if caller
        // passes passthrough protocols in `translatable_protocols`. Multi-capability candidate
        // (`["anthropic", "embeddings"]`) may only be selected via its chat protocol (`anthropic`).
        let chat = engine.select_candidates(&cfg, "mixed-hub", "openai_chat", &all_protos);
        assert_eq!(chat.len(), 3);
        assert_eq!(chat[0].provider.as_deref(), Some("openai"));
        assert!(!chat[0].translated);
        assert_eq!(chat[1].provider.as_deref(), Some("anthropic"));
        assert_eq!(chat[1].protocol.as_deref(), Some("anthropic"));
        assert!(chat[1].translated);
        assert_eq!(chat[2].provider.as_deref(), Some("zenmux"));
        assert_eq!(chat[2].protocol.as_deref(), Some("anthropic"));
        assert!(chat[2].translated);

        // Pure passthrough route refuses all chat protocols and provider-qualified chat calls.
        for chat_proto in CHAT_PROTOCOLS {
            assert!(
                engine
                    .select_candidates(&cfg, "pure-embed", chat_proto, &all_protos)
                    .is_empty()
            );
            assert!(
                engine
                    .select_candidates_exact(&cfg, "voyage/voyage-code-3", chat_proto, &all_protos)
                    .is_empty()
            );
        }

        // `list_models` disables `allow_protocol_translation` for pure passthrough routes/aliases.
        let listed = RouterEngine::list_models(&cfg);
        let pure = listed
            .iter()
            .find(|m| m.id == "pure-embed")
            .expect("pure-embed");
        assert_eq!(pure.protocols, vec!["embeddings"]);
        assert!(!pure.allow_protocol_translation);
        let pure_alias = listed
            .iter()
            .find(|m| m.id == "embed-alias")
            .expect("embed-alias");
        assert_eq!(pure_alias.protocols, vec!["embeddings"]);
        assert!(!pure_alias.allow_protocol_translation);
    }

    #[test]
    fn default_route_anti_crosstalk_and_peer_passthrough_matching() {
        let all_protos: Vec<String> = STANDARD_PROTOCOLS
            .iter()
            .map(|s| (*s).to_string())
            .collect();

        // Legacy untagged default_route + explicit chat route must NEVER catch passthrough requests.
        let chat_default_cfg = RouterConfig::from_legacy_value(&json!({
            "routes": [
                {
                    "name": "legacy-chat",
                    "strategy": "failover",
                    "allow_protocol_translation": true,
                    "candidates": [
                        {"plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini"},
                        {"plugin": "provider-std", "provider": "anthropic", "model": "claude-haiku-4-5", "protocol": "anthropic"}
                    ]
                }
            ],
            "aliases": {
                "peer-embed": "node-b/bge-m3"
            },
            "default_route": "legacy-chat"
        }));
        let mut engine = RouterEngine::new();
        for passthrough in ["embeddings", "rerank", "systemone", "jev", "cohere_rerank"] {
            assert!(
                engine
                    .select_candidates(&chat_default_cfg, "legacy-chat", passthrough, &all_protos)
                    .is_empty()
            );
            assert!(
                engine
                    .select_candidates(
                        &chat_default_cfg,
                        "unregistered-model",
                        passthrough,
                        &all_protos,
                    )
                    .is_empty()
            );
            assert!(
                engine
                    .select_default_candidates(&chat_default_cfg, passthrough, &all_protos)
                    .is_empty()
            );
        }

        // Peer alias without explicit protocols matches all 7 standard protocols in Tier-1.
        for passthrough in PASSTHROUGH_PROTOCOLS {
            let peer_sel =
                engine.select_candidates_exact(&chat_default_cfg, "peer-embed", passthrough, &[]);
            assert_eq!(peer_sel.len(), 1);
            assert_eq!(peer_sel[0].target, "peer");
            assert_eq!(peer_sel[0].peer_id.as_deref(), Some("node-b"));
            assert_eq!(peer_sel[0].model, "bge-m3");
            assert_eq!(peer_sel[0].protocol.as_deref(), Some(*passthrough));
            assert!(!peer_sel[0].translated);
        }

        // Conversely, if default_route points to a pure passthrough route, chat requests never match it.
        let embed_default_cfg = RouterConfig::from_legacy_value(&json!({
            "routes": [
                {
                    "name": "only-embed",
                    "strategy": "failover",
                    "allow_protocol_translation": true,
                    "candidates": [
                        {"plugin": "provider-std", "provider": "openai", "model": "text-embedding-3-large", "protocols": ["embeddings"]}
                    ]
                }
            ],
            "default_route": "only-embed"
        }));
        for chat_proto in CHAT_PROTOCOLS {
            assert!(
                engine
                    .select_candidates(&embed_default_cfg, "unknown-chat", chat_proto, &all_protos)
                    .is_empty()
            );
            assert!(
                engine
                    .select_default_candidates(&embed_default_cfg, chat_proto, &all_protos)
                    .is_empty()
            );
        }
    }
}
