//! `provider-std` custom endpoints and `router-core` route/alias draft transforms.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// Extract lowercase hostname from an `http(s)://` URL for `granted_hosts` permission sync.
pub(crate) fn host_from_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = if let Some(v6) = host_port.strip_prefix('[') {
        v6.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    let host = host.trim().to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Built-in endpoints seeded when `provider-std` writes its first custom `instances` object.
///
/// Once `instances` is non-empty, `provider-std` reads exclusively from `instances`; seeding
/// these built-in entries on initial write ensures official endpoints stay active alongside
/// user-defined custom endpoints.
pub(super) const PROVIDER_STD_BUILTINS: [(&str, &str, &str); 3] = [
    ("openai", "openai", "https://api.openai.com"),
    ("anthropic", "anthropic", "https://api.anthropic.com"),
    (
        "gemini",
        "gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai",
    ),
];

/// Display and edit model for a `provider-std` endpoint entry in `default` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderStdInstance {
    pub(crate) id: String,
    pub(crate) label: String,
    /// Protocol `kind` in plugin settings: `openai` / `anthropic` / `gemini`.
    pub(crate) protocol: String,
    pub(crate) base_url: String,
}

impl ProviderStdInstance {
    /// Whether this entry matches one of the seeded built-in defaults (excluded from custom endpoint lists).
    pub(crate) fn is_builtin_default(&self) -> bool {
        PROVIDER_STD_BUILTINS.iter().any(|(id, kind, base)| {
            self.id == *id && self.protocol == *kind && self.base_url == *base
        })
    }
}

fn normalize_std_protocol(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "anthropic",
        "gemini" => "gemini",
        _ => "openai",
    }
}

fn std_instance_entry(label: &str, protocol: &str, base_url: &str) -> Value {
    json!({"kind": protocol, "base_url": base_url, "label": label})
}

/// Read configured `provider-std` endpoints from its `instances` object (or array fixture).
pub(crate) fn provider_std_instances(settings: &Value) -> Vec<ProviderStdInstance> {
    let text = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let build = |id: &str, v: &Value, proto_key: &str| -> Option<ProviderStdInstance> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        let label = text(v, "label");
        Some(ProviderStdInstance {
            id: id.to_string(),
            label: if label.is_empty() {
                id.to_string()
            } else {
                label
            },
            protocol: normalize_std_protocol(&text(v, proto_key)).to_string(),
            base_url: text(v, "base_url"),
        })
    };
    match settings.get("instances") {
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(id, v)| build(id, v, "kind"))
            .collect(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| {
                let proto_key = if v.get("kind").is_some() {
                    "kind"
                } else {
                    "protocol"
                };
                build(&text(v, "id"), v, proto_key)
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn seed_provider_std_builtins(map: &mut Map<String, Value>) {
    for (id, kind, base) in PROVIDER_STD_BUILTINS {
        map.insert(id.to_string(), std_instance_entry(id, kind, base));
    }
}

/// Extract the `instances` object map; seeds built-in defaults when `instances` is absent or empty.
fn provider_std_instance_map(settings: &Value) -> (Value, Map<String, Value>) {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let mut map = match next.get_mut("instances").map(Value::take) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if map.is_empty() {
        seed_provider_std_builtins(&mut map);
    }
    (next, map)
}

/// Insert or update a custom endpoint in `provider-std` settings, returning `(next_settings, host_to_grant)`.
pub(crate) fn upsert_provider_std_instance(
    settings: &Value,
    id: &str,
    label: &str,
    protocol: &str,
    base_url: &str,
) -> Result<(Value, Option<String>), String> {
    let id = id.trim().to_ascii_lowercase();
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("接口标识不能为空，且仅允许小写字母、数字、`-` 与 `_`".into());
    }
    let base_url = base_url.trim();
    let host = host_from_url(base_url)
        .ok_or_else(|| "接口地址必须以 https:// 或 http:// 开头".to_string())?;
    let label = if label.trim().is_empty() {
        id.clone()
    } else {
        label.trim().to_string()
    };
    let protocol = normalize_std_protocol(protocol);

    let (mut next, mut map) = provider_std_instance_map(settings);
    map.insert(id, std_instance_entry(&label, protocol, base_url));
    next["instances"] = Value::Object(map);
    Ok((next, Some(host)))
}

/// Remove a custom endpoint from `provider-std` settings.
pub(crate) fn remove_provider_std_instance(settings: &Value, id: &str) -> Value {
    let (mut next, mut map) = provider_std_instance_map(settings);
    map.remove(id);
    next["instances"] = Value::Object(map);
    next
}

/// Draft model for a candidate in a `router-core` model route (local provider or remote server).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RouterCandidateDraft {
    pub(crate) id: Option<String>,
    pub(crate) description: Option<String>,
    /// Preserved verbatim when explicitly set in settings.
    pub(crate) supports_images: Option<bool>,
    /// `false` = local provider plugin, `true` = remote server (`peer`).
    pub(crate) is_peer: bool,
    pub(crate) plugin: String,
    pub(crate) provider: String,
    pub(crate) pool: String,
    pub(crate) peer_id: String,
    pub(crate) model: String,
    /// Protocol identifiers (e.g. `openai` / `anthropic` / `gemini`).
    pub(crate) protocols: Vec<String>,
}

/// Draft model for a single `router-core` model route.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RouterRouteDraft {
    pub(crate) name: String,
    pub(crate) strategy: String,
    pub(crate) allow_cross_zone_fallback: bool,
    pub(crate) auto_discovered: bool,
    pub(crate) decision: Option<Value>,
    pub(crate) candidates: Vec<RouterCandidateDraft>,
}

/// Parse model route drafts from `router-core` `default` settings.
pub(crate) fn router_routes_from_settings(settings: &Value) -> Vec<RouterRouteDraft> {
    settings
        .get("routes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    let name = r.get("name")?.as_str()?.trim().to_string();
                    if name.is_empty() {
                        return None;
                    }
                    let strategy = r
                        .get("strategy")
                        .and_then(Value::as_str)
                        .unwrap_or("failover")
                        .to_string();
                    let allow_cross_zone_fallback = r
                        .get("allow_cross_zone_fallback")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let auto_discovered = r
                        .get("auto_discovered")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let candidates = r
                        .get("candidates")
                        .and_then(Value::as_array)
                        .map(|cands| {
                            cands
                                .iter()
                                .map(|c| {
                                    let is_peer = c.get("target").and_then(Value::as_str)
                                        == Some("peer")
                                        || c.get("plugin").and_then(Value::as_str) == Some("peer");
                                    let mut protocols = Vec::new();
                                    if let Some(ps) = c.get("protocols").and_then(Value::as_array) {
                                        for p in ps {
                                            if let Some(s) = p.as_str() {
                                                protocols.push(s.to_string());
                                            }
                                        }
                                    } else if let Some(p) =
                                        c.get("protocol").and_then(Value::as_str)
                                    {
                                        protocols.push(p.to_string());
                                    }
                                    RouterCandidateDraft {
                                        id: c.get("id").and_then(Value::as_str).map(str::to_string),
                                        description: c
                                            .get("description")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                        supports_images: c
                                            .get("supports_images")
                                            .and_then(Value::as_bool),
                                        is_peer,
                                        plugin: c
                                            .get("plugin")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        provider: c
                                            .get("provider")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        pool: c
                                            .get("pool")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        peer_id: c
                                            .get("peer_id")
                                            .and_then(Value::as_str)
                                            .or_else(|| {
                                                is_peer
                                                    .then(|| {
                                                        c.get("provider").and_then(Value::as_str)
                                                    })
                                                    .flatten()
                                            })
                                            .unwrap_or_default()
                                            .to_string(),
                                        model: c
                                            .get("model")
                                            .and_then(Value::as_str)
                                            .unwrap_or_default()
                                            .to_string(),
                                        protocols,
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let decision = r.get("decision").filter(|v| !v.is_null()).cloned();
                    Some(RouterRouteDraft {
                        name,
                        strategy,
                        allow_cross_zone_fallback,
                        auto_discovered,
                        decision,
                        candidates,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parse model alias map from `router-core` `default` settings.
pub(crate) fn router_aliases_from_settings(settings: &Value) -> BTreeMap<String, String> {
    settings
        .get("aliases")
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// Write model routes, default route, and aliases back into `router-core` settings (preserving unknown fields).
pub(crate) fn apply_router_settings(
    settings: &Value,
    routes: &[RouterRouteDraft],
    default_route: Option<&str>,
    aliases: &BTreeMap<String, String>,
) -> Value {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let routes_json: Vec<Value> = routes
        .iter()
        .map(|r| {
            let cands: Vec<Value> = r
                .candidates
                .iter()
                .map(|c| {
                    let mut obj = Map::new();
                    if let Some(id) = &c.id {
                        obj.insert("id".into(), json!(id));
                    }
                    if let Some(desc) = &c.description {
                        obj.insert("description".into(), json!(desc));
                    }
                    if let Some(images) = c.supports_images {
                        obj.insert("supports_images".into(), json!(images));
                    }
                    if c.is_peer {
                        obj.insert("target".into(), json!("peer"));
                        obj.insert("peer_id".into(), json!(c.peer_id.trim()));
                        if !c.model.trim().is_empty() {
                            obj.insert("model".into(), json!(c.model.trim()));
                        }
                    } else {
                        obj.insert("plugin".into(), json!(c.plugin.trim()));
                        obj.insert("provider".into(), json!(c.provider.trim()));
                        if !c.pool.trim().is_empty() && c.pool.trim() != c.provider.trim() {
                            obj.insert("pool".into(), json!(c.pool.trim()));
                        }
                        if !c.model.trim().is_empty() {
                            obj.insert("model".into(), json!(c.model.trim()));
                        }
                        if c.protocols.len() == 1 {
                            obj.insert("protocol".into(), json!(c.protocols[0]));
                        } else if c.protocols.len() > 1 {
                            obj.insert("protocols".into(), json!(c.protocols));
                        }
                    }
                    Value::Object(obj)
                })
                .collect();
            let mut obj = Map::new();
            obj.insert("name".into(), json!(r.name.trim()));
            obj.insert(
                "strategy".into(),
                json!(if r.strategy == "round_robin" {
                    "round_robin"
                } else {
                    "failover"
                }),
            );
            if r.allow_cross_zone_fallback {
                obj.insert("allow_cross_zone_fallback".into(), json!(true));
            }
            if r.auto_discovered {
                obj.insert("auto_discovered".into(), json!(true));
            }
            if let Some(decision) = &r.decision {
                obj.insert("decision".into(), decision.clone());
            }
            obj.insert("candidates".into(), Value::Array(cands));
            Value::Object(obj)
        })
        .collect();
    let aliases_map: Map<String, Value> = aliases
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
        .map(|(k, v)| (k.trim().to_string(), json!(v.trim())))
        .collect();
    if let Some(obj) = next.as_object_mut() {
        obj.insert("routes".into(), Value::Array(routes_json));
        obj.insert("aliases".into(), Value::Object(aliases_map));
        match default_route.map(str::trim).filter(|s| !s.is_empty()) {
            Some(def) => {
                obj.insert("default_route".into(), json!(def));
            }
            None => {
                obj.remove("default_route");
            }
        }
    }
    next
}
