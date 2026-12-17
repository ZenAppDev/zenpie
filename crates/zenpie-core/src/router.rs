#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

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
            auto_discovered: false,
            decision: None,
            reasoning_efforts: Vec::new(),
            candidates: Vec::new(),
        }
    }
}

impl RouteGroupConfig {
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
}

impl RouterConfig {
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
            && self.aliases.is_empty()
            && self.default_route.is_none()
            && self.disabled_direct_models.is_empty()
    }

    pub fn is_direct_model_disabled(&self, id: &str) -> bool {
        let trimmed = id.trim();
        !trimmed.is_empty() && self.disabled_direct_models.contains(trimmed)
    }

    pub fn has_route(&self, name: &str) -> bool {
        self.routes.iter().any(|r| r.name == name)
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
                    .filter_map(|r| RouteGroupConfig::deserialize(r).ok())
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
        Self {
            routes,
            aliases,
            default_route,
            disabled_direct_models,
        }
    }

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
        if !self.disabled_direct_models.is_empty() {
            obj.insert(
                "disabled_direct_models".into(),
                serde_json::to_value(&self.disabled_direct_models).unwrap_or_else(|_| json!([])),
            );
        }
        Value::Object(obj)
    }

    pub(super) fn find_route(&self, name: &str) -> Option<&RouteGroupConfig> {
        self.routes.iter().find(|r| r.enabled && r.name == name)
    }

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
                if self.is_direct_model_disabled(target) {
                    return None;
                }
                return Some(RouteGroupConfig {
                    enabled: true,
                    name: model.to_string(),
                    display_name: None,
                    max_context_tokens: None,
                    strategy: default_strategy(),
                    allow_protocol_translation: true,
                    auto_discovered: false,
                    decision: None,
                    reasoning_efforts: Vec::new(),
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
            if self.is_direct_model_disabled(model) {
                return None;
            }
            let mut matched = Vec::new();
            let mut seen = Vec::new();
            for r in self.routes.iter().filter(|r| r.enabled) {
                for c in &r.candidates {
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
                        if !seen.contains(&key) {
                            seen.push(key);
                            matched.push(c.clone());
                        }
                    }
                }
            }
            if !matched.is_empty() {
                return Some(RouteGroupConfig {
                    enabled: true,
                    name: model.to_string(),
                    display_name: None,
                    max_context_tokens: None,
                    strategy: default_strategy(),
                    allow_protocol_translation: true,
                    auto_discovered: false,
                    decision: None,
                    reasoning_efforts: Vec::new(),
                    candidates: matched,
                });
            }
        }
        None
    }

    pub fn resolve_route(&self, model: &str) -> Option<RouteGroupConfig> {
        if let Some(r) = self.resolve_route_exact(model) {
            return Some(r);
        }
        let default_name = self.default_route.as_deref()?;
        self.find_route(default_name).cloned()
    }
}
