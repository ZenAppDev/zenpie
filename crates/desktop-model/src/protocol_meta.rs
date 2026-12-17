use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProtocolCatalogItem {
    pub id: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub short_label: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub endpoint_path: Option<String>,
    #[serde(default)]
    pub stream_endpoint_path: Option<String>,
    #[serde(default)]
    pub method_path: String,
    #[serde(default)]
    pub typical_clients: String,
    #[serde(default)]
    pub usage_note: String,
    #[serde(default)]
    pub full_url: Option<String>,
}


#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct ProtocolCatalogMeta {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub protocols: Vec<ProtocolCatalogItem>,
    #[serde(default)]
    pub supports_strict: bool,
    #[serde(default)]
    pub matrix_summary: String,
    #[serde(default)]
    pub matrix_note: String,
    #[serde(default)]
    pub strict_note: String,
}


#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProtocolSnippetItem {
    pub protocol_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub short_label: String,
    #[serde(default)]
    pub curl: String,
    #[serde(default)]
    pub python_sdk: String,
}


#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct ProtocolSnippetsMeta {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub snippets: Vec<ProtocolSnippetItem>,
}


pub fn parse_protocol_catalog_meta(
    value: &serde_json::Value,
) -> Option<ProtocolCatalogMeta> {
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return None;
    }
    let root = value.get("data").unwrap_or(value);
    let mut cat: ProtocolCatalogMeta = serde_json::from_value(root.clone()).ok()?;
    cat.protocols.retain(|p| !p.id.trim().is_empty());
    if cat.protocols.is_empty() {
        return None;
    }
    Some(cat)
}


pub fn parse_protocol_snippets_meta(
    value: &serde_json::Value,
) -> Option<ProtocolSnippetsMeta> {
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return None;
    }
    let root = value.get("data").unwrap_or(value);
    let mut meta: ProtocolSnippetsMeta = serde_json::from_value(root.clone()).ok()?;
    meta.snippets.retain(|s| !s.protocol_id.trim().is_empty());
    if meta.snippets.is_empty() {
        return None;
    }
    Some(meta)
}
