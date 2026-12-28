pub use zenpie_api::{
    CustomProviderPreset, CustomProviderPresetsMeta, normalize_std_protocol,
    parse_custom_provider_presets,
};
use zenpie_x::json::Value;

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
