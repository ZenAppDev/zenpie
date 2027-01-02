use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zenpie_x::json::Value;

pub use zenpie_x::protocol::{
    CHAT_PROTOCOLS, PASSTHROUGH_PROTOCOLS, STANDARD_PROTOCOLS, is_chat_protocol,
    is_passthrough_only_protocol, normalize_protocol,
};

fn yes() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

pub(super) fn is_false(v: &bool) -> bool {
    !*v
}

fn default_strategy() -> String {
    "failover".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteCandidateConfig {
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_id: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_protocol_translation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_cross_zone_fallback: Option<bool>,
}

impl Default for RouteCandidateConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            id: None,
            description: None,
            supports_images: None,
            target: None,
            plugin: None,
            provider: None,
            pool: None,
            peer_id: None,
            model: String::new(),
            protocol: None,
            protocols: Vec::new(),
            allow_protocol_translation: None,
            allow_cross_zone_fallback: None,
        }
    }
}

impl RouteCandidateConfig {
    pub fn is_peer(&self) -> bool {
        self.target.as_deref() == Some("peer")
    }

    pub fn resolved_peer_id(&self) -> Option<&str> {
        self.peer_id.as_deref().filter(|s| !s.trim().is_empty())
    }

    /// Lossless, idempotent structural normalization for candidate routing fields.
    ///
    /// Trims whitespace and migrates legacy `provider: "peer:<id>"` payloads into
    /// canonical `target: Some("peer")` + `peer_id: Some("<id>")` (stripping the
    /// `<id>/` prefix from `model` once during that structural transition).
    /// Canonical `model` values are never prefix-stripped here so upstream IDs
    /// sharing a prefix with `provider` or `peer_id` (e.g. `openrouter/free`)
    /// remain intact across repeated loads and saves.
    pub fn normalize(&mut self) {
        let trim_opt = |opt: &Option<String>| -> Option<String> {
            opt.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        self.model = self.model.trim().to_string();
        self.target = trim_opt(&self.target);
        self.plugin = trim_opt(&self.plugin);
        self.provider = trim_opt(&self.provider);
        self.pool = trim_opt(&self.pool);
        self.peer_id = trim_opt(&self.peer_id);

        if let Some(peer_from_provider) = self
            .provider
            .as_deref()
            .and_then(|p| p.strip_prefix("peer:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
        {
            self.target = Some("peer".to_string());
            if self.peer_id.is_none() {
                self.peer_id = Some(peer_from_provider);
            }
            self.provider = None;
            self.plugin = None;
            self.pool = None;
            // Safe one-shot legacy migration: `provider` is cleared above, so
            // subsequent `normalize()` calls will never strip again.
            if let Some(peer_id) = self.peer_id.as_deref() {
                let prefix = format!("{peer_id}/");
                if let Some(stripped) = self.model.strip_prefix(&prefix) {
                    let trimmed = stripped.trim();
                    if !trimmed.is_empty() {
                        self.model = trimmed.to_string();
                    }
                }
            }
        } else if self.target.as_deref() == Some("peer") || self.plugin.as_deref() == Some("peer") {
            self.target = Some("peer".to_string());
            if self.peer_id.is_none()
                && let Some(prov) = self.provider.as_deref()
            {
                let pid = prov.strip_prefix("peer:").unwrap_or(prov).trim();
                if !pid.is_empty() {
                    self.peer_id = Some(pid.to_string());
                }
            }
            self.provider = None;
            self.plugin = None;
            self.pool = None;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteGroupConfig {
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub enabled: bool,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    #[serde(default = "default_strategy")]
    pub strategy: String,
    #[serde(default = "yes")]
    pub allow_protocol_translation: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_cross_zone_fallback: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_discovered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default)]
    pub candidates: Vec<RouteCandidateConfig>,
}

impl Default for RouteGroupConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            name: String::new(),
            display_name: None,
            max_context_tokens: None,
            strategy: default_strategy(),
            allow_protocol_translation: true,
            allow_cross_zone_fallback: false,
            auto_discovered: false,
            decision: None,
            reasoning_efforts: Vec::new(),
            candidates: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RouterConfig {
    #[serde(default)]
    pub routes: Vec<RouteGroupConfig>,
    #[serde(default)]
    pub aliases: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_route: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_direct_models: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_group_models: bool,
}

impl RouterConfig {
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
            && self.aliases.is_empty()
            && self.default_route.is_none()
            && self.disabled_direct_models.is_empty()
            && !self.auto_group_models
    }

    pub fn is_direct_model_disabled(&self, id: &str) -> bool {
        let trimmed = id.trim();
        !trimmed.is_empty() && self.disabled_direct_models.contains(trimmed)
    }

    pub fn has_route(&self, name: &str) -> bool {
        self.routes.iter().any(|r| r.name == name)
    }

    /// Normalize all route candidates in place (including healing legacy peer/prefix fields).
    pub fn normalize(&mut self) {
        for route in &mut self.routes {
            for cand in &mut route.candidates {
                cand.normalize();
            }
        }
    }

    pub fn from_legacy_value(value: &Value) -> Self {
        let Some(obj) = value.as_object() else {
            return Self::default();
        };
        let routes = obj
            .get("routes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| zenpie_x::json::from_value::<RouteGroupConfig>(r.clone()).ok())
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
        let disabled_direct_models = obj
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
        let auto_group_models = obj
            .get("auto_group_models")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut out = Self {
            routes,
            aliases,
            default_route,
            disabled_direct_models,
            auto_group_models,
        };
        out.normalize();
        out
    }

    pub fn to_legacy_value(&self) -> Value {
        let mut obj = zenpie_x::json::Map::new();
        obj.insert(
            "routes".into(),
            zenpie_x::json::to_value(&self.routes).unwrap_or_else(|_| zenpie_x::json::json!([])),
        );
        obj.insert(
            "aliases".into(),
            zenpie_x::json::to_value(&self.aliases).unwrap_or_else(|_| zenpie_x::json::json!({})),
        );
        if let Some(def) = &self.default_route {
            obj.insert("default_route".into(), zenpie_x::json::json!(def));
        }
        if !self.disabled_direct_models.is_empty() {
            obj.insert(
                "disabled_direct_models".into(),
                zenpie_x::json::to_value(&self.disabled_direct_models)
                    .unwrap_or_else(|_| zenpie_x::json::json!([])),
            );
        }
        if self.auto_group_models {
            obj.insert("auto_group_models".into(), zenpie_x::json::json!(true));
        }
        Value::Object(obj)
    }

    pub(super) fn find_route(&self, name: &str) -> Option<&RouteGroupConfig> {
        self.routes.iter().find(|r| r.enabled && r.name == name)
    }

    fn match_local_direct_candidates(&self, qualified: &str) -> Option<Vec<RouteCandidateConfig>> {
        let (provider_prefix, upstream_model) = qualified.split_once('/')?;
        if provider_prefix.is_empty()
            || upstream_model.is_empty()
            || self.is_direct_model_disabled(qualified)
        {
            return None;
        }
        let mut matched = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for r in self.routes.iter().filter(|r| r.enabled) {
            for c in r.candidates.iter().filter(|c| c.enabled) {
                if !c.is_peer()
                    && c.provider.as_deref() == Some(provider_prefix)
                    && c.model == upstream_model
                {
                    let key = (
                        c.plugin.as_deref(),
                        c.provider.as_deref(),
                        c.pool.as_deref(),
                        c.model.as_str(),
                    );
                    if seen.insert(key) {
                        matched.push(c.clone());
                    }
                }
            }
        }
        (!matched.is_empty()).then_some(matched)
    }

    pub fn resolve_route_exact(
        &self,
        model: &str,
    ) -> Option<std::borrow::Cow<'_, RouteGroupConfig>> {
        if let Some(r) = self.find_route(model) {
            return Some(std::borrow::Cow::Borrowed(r));
        }
        if let Some(target) = self.aliases.get(model) {
            if let Some(r) = self.find_route(target) {
                let mut cloned = r.clone();
                cloned.name = model.to_string();
                return Some(std::borrow::Cow::Owned(cloned));
            }
            if let Some(matched) = self.match_local_direct_candidates(target) {
                return Some(std::borrow::Cow::Owned(RouteGroupConfig {
                    name: model.to_string(),
                    candidates: matched,
                    ..Default::default()
                }));
            }
            if let Some((peer, remote)) = target.split_once('/')
                && !peer.is_empty()
                && !remote.is_empty()
            {
                if self.is_direct_model_disabled(target) {
                    return None;
                }
                return Some(std::borrow::Cow::Owned(RouteGroupConfig {
                    name: model.to_string(),
                    candidates: vec![RouteCandidateConfig {
                        target: Some("peer".to_string()),
                        peer_id: Some(peer.to_string()),
                        model: remote.to_string(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }));
            }
        }
        if let Some(matched) = self.match_local_direct_candidates(model) {
            return Some(std::borrow::Cow::Owned(RouteGroupConfig {
                name: model.to_string(),
                candidates: matched,
                ..Default::default()
            }));
        }
        None
    }

    pub fn resolve_route(&self, model: &str) -> Option<std::borrow::Cow<'_, RouteGroupConfig>> {
        if let Some(r) = self.resolve_route_exact(model) {
            return Some(r);
        }
        let default_name = self.default_route.as_deref()?;
        self.find_route(default_name)
            .map(std::borrow::Cow::Borrowed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_heals_legacy_peer_provider_and_preserves_same_prefix_model_ids() {
        let mut cfg = RouterConfig {
            routes: vec![RouteGroupConfig {
                name: "same-prefix-and-peer".into(),
                candidates: vec![
                    RouteCandidateConfig {
                        provider: Some("openrouter".into()),
                        model: "openrouter/free".into(),
                        ..Default::default()
                    },
                    RouteCandidateConfig {
                        provider: Some("openrouter".into()),
                        model: "openrouter/openrouter/free".into(),
                        ..Default::default()
                    },
                    RouteCandidateConfig {
                        provider: Some("peer:vm-us-0-5".into()),
                        model: "vm-us-0-5/codex/gpt-6.3-astra".into(),
                        ..Default::default()
                    },
                    RouteCandidateConfig {
                        provider: Some("peer:alpha".into()),
                        model: "alpha/alpha/foo".into(),
                        ..Default::default()
                    },
                    RouteCandidateConfig {
                        target: Some("peer".into()),
                        peer_id: Some("alpha".into()),
                        model: "alpha/foo".into(),
                        ..Default::default()
                    },
                    RouteCandidateConfig {
                        provider: Some("openrouter".into()),
                        model: "anthropic/claude-sonnet-4".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };

        cfg.normalize();
        let cands = &cfg.routes[0].candidates;

        assert!(!cands[0].is_peer());
        assert_eq!(cands[0].provider.as_deref(), Some("openrouter"));
        assert_eq!(cands[0].model, "openrouter/free");

        assert!(!cands[1].is_peer());
        assert_eq!(cands[1].provider.as_deref(), Some("openrouter"));
        assert_eq!(cands[1].model, "openrouter/openrouter/free");

        assert!(cands[2].is_peer());
        assert_eq!(cands[2].target.as_deref(), Some("peer"));
        assert_eq!(cands[2].peer_id.as_deref(), Some("vm-us-0-5"));
        assert_eq!(cands[2].provider, None);
        assert_eq!(cands[2].plugin, None);
        assert_eq!(cands[2].model, "codex/gpt-6.3-astra");

        assert!(cands[3].is_peer());
        assert_eq!(cands[3].peer_id.as_deref(), Some("alpha"));
        assert_eq!(cands[3].model, "alpha/foo");

        assert!(cands[4].is_peer());
        assert_eq!(cands[4].peer_id.as_deref(), Some("alpha"));
        assert_eq!(cands[4].model, "alpha/foo");

        assert!(!cands[5].is_peer());
        assert_eq!(cands[5].provider.as_deref(), Some("openrouter"));
        assert_eq!(cands[5].model, "anthropic/claude-sonnet-4");

        // Normalization must be strictly idempotent for all inputs, including
        // models sharing a prefix with their provider or peer_id.
        let snapshot = cfg.clone();
        cfg.normalize();
        cfg.normalize();
        assert_eq!(cfg, snapshot);
    }
}
