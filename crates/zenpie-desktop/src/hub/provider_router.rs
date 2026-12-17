//! Custom endpoint and `Slot::Router` route/alias draft transforms.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Protocol wire-format selector advertised by a custom-instance provider via `list_presets`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct CustomProviderProtocolOption {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) label: String,
}

/// Built-in or quick-fill template endpoint returned dynamically by a custom-instance provider's
/// `list_presets` action.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct CustomProviderPreset {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) protocols: Vec<String>,
    #[serde(default)]
    pub(crate) base_url: String,
    #[serde(default)]
    pub(crate) builtin: bool,
}

/// Dynamic preset catalog fetched from the active custom-instance provider's `list_presets` action.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct CustomProviderPresetsMeta {
    #[serde(default)]
    pub(crate) builtins: Vec<CustomProviderPreset>,
    #[serde(default)]
    pub(crate) templates: Vec<CustomProviderPreset>,
    #[serde(default)]
    pub(crate) presets: Vec<CustomProviderPreset>,
    #[serde(default)]
    pub(crate) protocols: Vec<CustomProviderProtocolOption>,
}

/// Whether a plugin's `ui-decl#describe` payload advertises the custom-instance provider
/// contract (`list_presets` action, ADR-0024).
pub(crate) fn describe_supports_custom_instances(desc: &zenpie_api::PluginUiDescribe) -> bool {
    desc.actions.iter().any(|a| a.id == "list_presets")
}

/// Parse the JSON reply of a custom-instance provider plugin's `list_presets` action.
pub(crate) fn parse_custom_provider_presets(value: &Value) -> CustomProviderPresetsMeta {
    let root = value.get("data").unwrap_or(value);
    let mut meta: CustomProviderPresetsMeta =
        serde_json::from_value(root.clone()).unwrap_or_default();
    let clean_list = |items: &mut Vec<CustomProviderPreset>| {
        items.retain(|p| !p.id.trim().is_empty());
        for p in items {
            p.id = p.id.trim().to_string();
            p.label = if p.label.trim().is_empty() {
                p.id.clone()
            } else {
                p.label.trim().to_string()
            };
            p.kind = normalize_std_protocol(&p.kind);
            p.base_url = p.base_url.trim().to_string();
        }
    };
    clean_list(&mut meta.builtins);
    clean_list(&mut meta.templates);
    clean_list(&mut meta.presets);
    if meta.builtins.is_empty() && !meta.presets.is_empty() {
        meta.builtins = meta.presets.iter().filter(|p| p.builtin).cloned().collect();
    }
    if meta.templates.is_empty() && !meta.presets.is_empty() {
        meta.templates = meta
            .presets
            .iter()
            .filter(|p| !p.builtin)
            .cloned()
            .collect();
    }
    meta.protocols.retain(|opt| !opt.id.trim().is_empty());
    for opt in &mut meta.protocols {
        opt.id = opt.id.trim().to_ascii_lowercase();
        if opt.label.trim().is_empty() {
            opt.label = opt.id.clone();
        } else {
            opt.label = opt.label.trim().to_string();
        }
    }
    meta
}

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

/// Display and edit model for a custom-instance provider endpoint entry in `default` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderStdInstance {
    pub(crate) id: String,
    pub(crate) label: String,
    /// Protocol `kind` in plugin settings (e.g. `openai` / `anthropic` / `gemini`).
    pub(crate) protocol: String,
    pub(crate) base_url: String,
}

impl ProviderStdInstance {
    /// Whether this entry matches one of the plugin-declared built-in defaults
    /// (excluded from custom endpoint lists).
    pub(crate) fn is_builtin_default(&self, builtins: &[CustomProviderPreset]) -> bool {
        builtins
            .iter()
            .any(|b| self.id == b.id && self.protocol == b.kind && self.base_url == b.base_url)
    }
}

fn normalize_std_protocol(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        "openai".into()
    } else {
        lower
    }
}

fn std_instance_entry(label: &str, protocol: &str, base_url: &str) -> Value {
    json!({"kind": protocol, "base_url": base_url, "label": label})
}

/// Read configured custom-instance endpoints from `instances` object (or array fixture).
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
            protocol: normalize_std_protocol(&text(v, proto_key)),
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

fn seed_provider_std_builtins(map: &mut Map<String, Value>, builtins: &[CustomProviderPreset]) {
    for b in builtins {
        if !b.id.trim().is_empty() {
            map.insert(
                b.id.clone(),
                std_instance_entry(&b.label, &b.kind, &b.base_url),
            );
        }
    }
}

/// Extract the `instances` object map; seeds built-in defaults (when provided by plugin metadata)
/// if `instances` is absent or empty.
fn provider_std_instance_map(
    settings: &Value,
    builtins: &[CustomProviderPreset],
) -> (Value, Map<String, Value>) {
    let mut next = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let mut map = match next.get_mut("instances").map(Value::take) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if map.is_empty() && !builtins.is_empty() {
        seed_provider_std_builtins(&mut map, builtins);
    }
    (next, map)
}

/// Insert or update a custom endpoint in custom-instance provider settings, returning `(next_settings, host_to_grant)`.
pub(crate) fn upsert_provider_std_instance(
    settings: &Value,
    builtins: &[CustomProviderPreset],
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

    let (mut next, mut map) = provider_std_instance_map(settings, builtins);
    map.insert(id, std_instance_entry(&label, &protocol, base_url));
    next["instances"] = Value::Object(map);
    Ok((next, Some(host)))
}

/// Remove a custom endpoint from custom-instance provider settings.
pub(crate) fn remove_provider_std_instance(
    settings: &Value,
    builtins: &[CustomProviderPreset],
    id: &str,
) -> Value {
    let (mut next, mut map) = provider_std_instance_map(settings, builtins);
    map.remove(id);
    next["instances"] = Value::Object(map);
    next
}

/// Draft model for a candidate in a `router-core` model route (local provider or remote server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RouterCandidateDraft {
    pub(crate) enabled: bool,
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

impl Default for RouterCandidateDraft {
    fn default() -> Self {
        Self {
            enabled: true,
            id: None,
            description: None,
            supports_images: None,
            is_peer: false,
            plugin: String::new(),
            provider: String::new(),
            pool: String::new(),
            peer_id: String::new(),
            model: String::new(),
            protocols: Vec::new(),
        }
    }
}

/// Draft model for a single `router-core` model route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RouterRouteDraft {
    pub(crate) enabled: bool,
    pub(crate) name: String,
    pub(crate) display_name: Option<String>,
    pub(crate) max_context_tokens: Option<u64>,
    pub(crate) strategy: String,
    pub(crate) auto_discovered: bool,
    pub(crate) decision: Option<Value>,
    pub(crate) reasoning_efforts: Vec<String>,
    pub(crate) candidates: Vec<RouterCandidateDraft>,
}

impl Default for RouterRouteDraft {
    fn default() -> Self {
        Self {
            enabled: true,
            name: String::new(),
            display_name: None,
            max_context_tokens: None,
            strategy: String::new(),
            auto_discovered: false,
            decision: None,
            reasoning_efforts: Vec::new(),
            candidates: Vec::new(),
        }
    }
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
                    let enabled = r.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    let display_name = r
                        .get("display_name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let max_context_tokens = r
                        .get("max_context_tokens")
                        .and_then(Value::as_u64)
                        .filter(|&v| v > 0);
                    let strategy = r
                        .get("strategy")
                        .and_then(Value::as_str)
                        .unwrap_or("failover")
                        .to_string();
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
                                        enabled: c
                                            .get("enabled")
                                            .and_then(Value::as_bool)
                                            .unwrap_or(true),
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
                    let raw_efforts: Vec<String> = r
                        .get("reasoning_efforts")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    let reasoning_efforts = zenpie_api::normalize_effort_list(&raw_efforts);
                    Some(RouterRouteDraft {
                        enabled,
                        name,
                        display_name,
                        max_context_tokens,
                        strategy,
                        auto_discovered,
                        decision,
                        reasoning_efforts,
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
                    if !c.enabled {
                        obj.insert("enabled".into(), json!(false));
                    }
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
            if !r.enabled {
                obj.insert("enabled".into(), json!(false));
            }
            obj.insert("name".into(), json!(r.name.trim()));
            if let Some(dn) = r
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("display_name".into(), json!(dn));
            }
            if let Some(ctx) = r.max_context_tokens.filter(|&v| v > 0) {
                obj.insert("max_context_tokens".into(), json!(ctx));
            }
            obj.insert(
                "strategy".into(),
                json!(if r.strategy == "round_robin" {
                    "round_robin"
                } else {
                    "failover"
                }),
            );
            if r.auto_discovered {
                obj.insert("auto_discovered".into(), json!(true));
            }
            if let Some(decision) = &r.decision {
                obj.insert("decision".into(), decision.clone());
            }
            let norm_efforts = zenpie_api::normalize_effort_list(&r.reasoning_efforts);
            if !norm_efforts.is_empty() {
                obj.insert("reasoning_efforts".into(), json!(norm_efforts));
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
