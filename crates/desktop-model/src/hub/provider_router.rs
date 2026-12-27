use std::collections::BTreeMap;

use deser::{Deserialize, Serialize};
use zenpie_x::json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomProviderProtocolOption {
    #[deser(default)]
    pub id: String,
    #[deser(default)]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomProviderPreset {
    #[deser(default)]
    pub id: String,
    #[deser(default)]
    pub label: String,
    #[deser(default)]
    pub kind: String,
    #[deser(default)]
    pub protocols: Vec<String>,
    #[deser(default)]
    pub base_url: String,
    #[deser(default)]
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomProviderPresetsMeta {
    #[deser(default)]
    pub builtins: Vec<CustomProviderPreset>,
    #[deser(default)]
    pub templates: Vec<CustomProviderPreset>,
    #[deser(default)]
    pub presets: Vec<CustomProviderPreset>,
    #[deser(default)]
    pub protocols: Vec<CustomProviderProtocolOption>,
}

pub fn describe_supports_custom_instances(desc: &zenpie_api::PluginUiDescribe) -> bool {
    desc.actions.iter().any(|a| a.id == "list_presets")
}

pub fn parse_custom_provider_presets(value: &Value) -> CustomProviderPresetsMeta {
    let root = value.get("data").unwrap_or(value);
    let mut meta: CustomProviderPresetsMeta =
        zenpie_x::json::from_value(root.clone()).unwrap_or_default();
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
        opt.label = if opt.label.trim().is_empty() {
            opt.id.clone()
        } else {
            opt.label.trim().to_string()
        };
    }
    meta
}

pub fn host_from_url(raw: &str) -> Option<String> {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderStdInstance {
    pub id: String,
    pub label: String,
    pub protocol: String,
    pub base_url: String,
}

impl ProviderStdInstance {
    pub fn is_builtin_default(&self, builtins: &[CustomProviderPreset]) -> bool {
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

fn val_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn val_trimmed(v: &Value, key: &str) -> Option<String> {
    val_str(v, key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn val_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

pub fn provider_std_instances(settings: &Value) -> Vec<ProviderStdInstance> {
    let build = |id: &str, v: &Value, proto_key: &str| -> Option<ProviderStdInstance> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        Some(ProviderStdInstance {
            id: id.to_string(),
            label: val_trimmed(v, "label").unwrap_or_else(|| id.to_string()),
            protocol: normalize_std_protocol(val_str(v, proto_key).unwrap_or_default()),
            base_url: val_str(v, "base_url")
                .map(str::trim)
                .unwrap_or_default()
                .to_string(),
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
                let pk = if v.get("kind").is_some() {
                    "kind"
                } else {
                    "protocol"
                };
                build(val_str(v, "id").unwrap_or_default(), v, pk)
            })
            .collect(),
        _ => Vec::new(),
    }
}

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
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| Some((val_trimmed(&item, "id")?, item)))
            .collect(),
        _ => Map::new(),
    };
    if map.is_empty() {
        for b in builtins.iter().filter(|b| !b.id.trim().is_empty()) {
            map.insert(
                b.id.clone(),
                std_instance_entry(&b.label, &b.kind, &b.base_url),
            );
        }
    }
    (next, map)
}

pub fn upsert_provider_std_instance(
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
    let (mut next, mut map) = provider_std_instance_map(settings, builtins);
    map.insert(
        id,
        std_instance_entry(&label, &normalize_std_protocol(protocol), base_url),
    );
    next["instances"] = Value::Object(map);
    Ok((next, Some(host)))
}

pub fn remove_provider_std_instance(
    settings: &Value,
    builtins: &[CustomProviderPreset],
    id: &str,
) -> Value {
    let (mut next, mut map) = provider_std_instance_map(settings, builtins);
    map.remove(id);
    next["instances"] = Value::Object(map);
    next
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterCandidateDraft {
    pub enabled: bool,
    pub id: Option<String>,
    pub description: Option<String>,
    pub supports_images: Option<bool>,
    pub is_peer: bool,
    pub plugin: String,
    pub provider: String,
    pub pool: String,
    pub peer_id: String,
    pub model: String,
    pub protocols: Vec<String>,
    pub allow_protocol_translation: Option<bool>,
    pub allow_cross_zone_fallback: Option<bool>,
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
            allow_protocol_translation: None,
            allow_cross_zone_fallback: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterRouteDraft {
    pub enabled: bool,
    pub name: String,
    pub display_name: Option<String>,
    pub max_context_tokens: Option<u64>,
    pub strategy: String,
    pub allow_protocol_translation: bool,
    pub allow_cross_zone_fallback: bool,
    pub auto_discovered: bool,
    pub decision: Option<Value>,
    pub reasoning_efforts: Vec<String>,
    pub candidates: Vec<RouterCandidateDraft>,
}

impl Default for RouterRouteDraft {
    fn default() -> Self {
        Self {
            enabled: true,
            name: String::new(),
            display_name: None,
            max_context_tokens: None,
            strategy: String::new(),
            allow_protocol_translation: true,
            allow_cross_zone_fallback: false,
            auto_discovered: false,
            decision: None,
            reasoning_efforts: Vec::new(),
            candidates: Vec::new(),
        }
    }
}

fn parse_candidate(c: &Value) -> RouterCandidateDraft {
    let is_peer = val_str(c, "target") == Some("peer") || val_str(c, "plugin") == Some("peer");
    let protocols = match c.get("protocols").and_then(Value::as_array) {
        Some(ps) => ps
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        None => val_str(c, "protocol")
            .map(|p| vec![p.to_string()])
            .unwrap_or_default(),
    };
    let s = |k: &str| val_str(c, k).unwrap_or_default().to_string();
    RouterCandidateDraft {
        enabled: val_bool(c, "enabled").unwrap_or(true),
        id: val_str(c, "id").map(str::to_string),
        description: val_str(c, "description").map(str::to_string),
        supports_images: val_bool(c, "supports_images"),
        is_peer,
        plugin: s("plugin"),
        provider: s("provider"),
        pool: s("pool"),
        peer_id: val_str(c, "peer_id")
            .or_else(|| is_peer.then(|| val_str(c, "provider")).flatten())
            .unwrap_or_default()
            .to_string(),
        model: s("model"),
        protocols,
        allow_protocol_translation: val_bool(c, "allow_protocol_translation"),
        allow_cross_zone_fallback: val_bool(c, "allow_cross_zone_fallback"),
    }
}

fn serialize_candidate(c: &RouterCandidateDraft) -> Value {
    let mut obj = Map::new();
    if !c.enabled {
        obj.insert("enabled".into(), json!(false));
    }
    macro_rules! put_opt {
        ($($k:expr => $v:expr),* $(,)?) => {
            $(if let Some(val) = &$v { obj.insert($k.into(), json!(val)); })*
        };
    }
    put_opt!(
        "id" => c.id,
        "description" => c.description,
        "supports_images" => c.supports_images,
        "allow_protocol_translation" => c.allow_protocol_translation,
        "allow_cross_zone_fallback" => c.allow_cross_zone_fallback,
    );
    if c.is_peer {
        obj.insert("target".into(), json!("peer"));
        obj.insert("peer_id".into(), json!(c.peer_id.trim()));
    } else {
        obj.insert("plugin".into(), json!(c.plugin.trim()));
        obj.insert("provider".into(), json!(c.provider.trim()));
        if !c.pool.trim().is_empty() && c.pool.trim() != c.provider.trim() {
            obj.insert("pool".into(), json!(c.pool.trim()));
        }
    }
    if !c.model.trim().is_empty() {
        obj.insert("model".into(), json!(c.model.trim()));
    }
    if c.protocols.len() == 1 {
        obj.insert("protocol".into(), json!(c.protocols[0]));
    } else if c.protocols.len() > 1 {
        obj.insert("protocols".into(), json!(c.protocols));
    }
    Value::Object(obj)
}

pub fn router_routes_from_settings(settings: &Value) -> Vec<RouterRouteDraft> {
    settings
        .get("routes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    let name = val_trimmed(r, "name")?;
                    let raw_efforts: Vec<String> = r
                        .get("reasoning_efforts")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    Some(RouterRouteDraft {
                        enabled: val_bool(r, "enabled").unwrap_or(true),
                        name,
                        display_name: val_trimmed(r, "display_name"),
                        max_context_tokens: r
                            .get("max_context_tokens")
                            .and_then(Value::as_u64)
                            .filter(|&v| v > 0),
                        strategy: val_str(r, "strategy").unwrap_or("failover").to_string(),
                        allow_protocol_translation: val_bool(r, "allow_protocol_translation")
                            .unwrap_or(true),
                        allow_cross_zone_fallback: val_bool(r, "allow_cross_zone_fallback")
                            .unwrap_or(false),
                        auto_discovered: val_bool(r, "auto_discovered").unwrap_or(false),
                        decision: r.get("decision").filter(|v| !v.is_null()).cloned(),
                        reasoning_efforts: zenpie_api::normalize_effort_list(&raw_efforts),
                        candidates: r
                            .get("candidates")
                            .and_then(Value::as_array)
                            .map(|cs| cs.iter().map(parse_candidate).collect())
                            .unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn router_aliases_from_settings(settings: &Value) -> BTreeMap<String, String> {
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

pub fn apply_router_settings(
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
            let strategy = match r.strategy.trim() {
                "round_robin" => "round_robin",
                "random" => "random",
                _ => "failover",
            };
            obj.insert("strategy".into(), json!(strategy));
            if !r.allow_protocol_translation {
                obj.insert("allow_protocol_translation".into(), json!(false));
            }
            if r.allow_cross_zone_fallback {
                obj.insert("allow_cross_zone_fallback".into(), json!(true));
            }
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
            obj.insert(
                "candidates".into(),
                Value::Array(r.candidates.iter().map(serialize_candidate).collect()),
            );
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
            Some(def) => obj.insert("default_route".into(), json!(def)),
            None => obj.remove("default_route"),
        };
    }
    next
}
