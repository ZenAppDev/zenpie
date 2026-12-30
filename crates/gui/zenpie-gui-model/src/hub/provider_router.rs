pub use zenpie_api::{
    CustomProviderPreset, CustomProviderPresetsMeta, normalize_std_protocol,
    parse_custom_provider_presets,
};
use zenpie_x::json::{Map, Value, json};

use crate::i18n::{HostKey, host_t};

pub fn describe_supports_custom_instances(desc: &zenpie_api::PluginUiDescribe) -> bool {
    desc.actions.iter().any(|a| a.id == "list_presets")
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

fn val_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn val_trimmed(v: &Value, key: &str) -> Option<String> {
    val_str(v, key)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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

fn host_from_url(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if let Some(rest_v6) = host_port.strip_prefix('[') {
        rest_v6.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    let clean = host.trim().to_ascii_lowercase();
    (!clean.is_empty()).then_some(clean)
}

fn std_instance_entry(label: &str, protocol: &str, base_url: &str) -> Value {
    json!({
        "label": label,
        "kind": protocol,
        "base_url": base_url,
    })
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
    let mut map = Map::new();
    for b in builtins {
        map.insert(
            b.id.clone(),
            std_instance_entry(&b.label, &normalize_std_protocol(&b.kind), &b.base_url),
        );
    }
    for inst in provider_std_instances(settings) {
        map.insert(
            inst.id,
            std_instance_entry(&inst.label, &inst.protocol, &inst.base_url),
        );
    }
    if let Some(obj) = next.as_object_mut() {
        obj.remove("instances");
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
        return Err(host_t(HostKey::HubInvalidEndpointId).into());
    }
    let base_url = base_url.trim();
    let host = host_from_url(base_url)
        .ok_or_else(|| host_t(HostKey::HubInvalidEndpointUrl).to_string())?;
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
