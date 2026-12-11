//! Built-in pure-Rust inference router engine (Route B).
//!
//! Replaces the external `router-core.wasm` dependency so ZenPie routes models out-of-the-box
//! while preserving full compatibility with `router-core` settings (`routes`, `aliases`,
//! `default_route`, `failover` / `round_robin` / `random`, 3-failure circuit breaker, and
//! two-tier same-protocol-first + translatable-protocol fallback).

mod engine;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use engine::{RouteOutcome, RoutedModel, RoutedModelOrigin, RouterEngine, SelectedCandidate};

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

fn yes() -> bool {
    true
}

pub(super) fn is_false(v: &bool) -> bool {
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
    /// Local provider plugin ID (e.g., `"provider-std"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Provider ID inside the plugin.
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
        self.target.as_deref() == Some("peer")
    }

    /// Effective peer ID when `target == "peer"`.
    pub fn resolved_peer_id(&self) -> Option<&str> {
        self.peer_id.as_deref().filter(|s| !s.trim().is_empty())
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

    /// Parse `router-core` plugin settings JSON (`routes[]`, `aliases{}`, `default_route`).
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

    /// Serialize into the `router-core` JSON layout for synchronized readers.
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

    pub(super) fn find_route(&self, name: &str) -> Option<&RouteGroupConfig> {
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

    pub(super) fn resolve_route(&self, model: &str) -> Option<RouteGroupConfig> {
        if let Some(r) = self.resolve_route_exact(model) {
            return Some(r);
        }
        let default_name = self.default_route.as_deref()?;
        self.find_route(default_name).cloned()
    }
}
