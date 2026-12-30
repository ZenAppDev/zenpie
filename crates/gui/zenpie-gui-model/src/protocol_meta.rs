use deser::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProtocolCatalogItem {
    pub id: String,
    #[deser(default)]
    pub category: String,
    #[deser(default)]
    pub label: String,
    #[deser(default)]
    pub short_label: String,
    #[deser(default)]
    pub method: String,
    #[deser(default)]
    pub endpoint_path: Option<String>,
    #[deser(default)]
    pub method_path: String,
    #[deser(default)]
    pub typical_clients: String,
    #[deser(default)]
    pub usage_note: String,
    #[deser(default)]
    pub full_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct ProtocolCatalogMeta {
    #[deser(default)]
    pub base_url: String,
    #[deser(default)]
    pub protocols: Vec<ProtocolCatalogItem>,
    #[deser(default)]
    pub supports_strict: bool,
    #[deser(default)]
    pub matrix_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProtocolSnippetItem {
    pub protocol_id: String,
    #[deser(default)]
    pub label: String,
    #[deser(default)]
    pub short_label: String,
    #[deser(default)]
    pub curl: String,
    #[deser(default)]
    pub python_sdk: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct ProtocolSnippetsMeta {
    #[deser(default)]
    pub base_url: String,
    #[deser(default)]
    pub snippets: Vec<ProtocolSnippetItem>,
}

pub fn parse_protocol_catalog_meta(value: &zenpie_x::json::Value) -> Option<ProtocolCatalogMeta> {
    if value.get("ok").and_then(zenpie_x::json::Value::as_bool) == Some(false) {
        return None;
    }
    let root = value.get("data").unwrap_or(value);
    let mut cat: ProtocolCatalogMeta = zenpie_x::json::from_value(root.clone()).ok()?;
    cat.protocols.retain(|p| !p.id.trim().is_empty());
    if cat.protocols.is_empty() {
        return None;
    }
    Some(cat)
}

pub fn parse_protocol_snippets_meta(value: &zenpie_x::json::Value) -> Option<ProtocolSnippetsMeta> {
    if value.get("ok").and_then(zenpie_x::json::Value::as_bool) == Some(false) {
        return None;
    }
    let root = value.get("data").unwrap_or(value);
    let mut meta: ProtocolSnippetsMeta = zenpie_x::json::from_value(root.clone()).ok()?;
    meta.snippets.retain(|s| !s.protocol_id.trim().is_empty());
    if meta.snippets.is_empty() {
        return None;
    }
    Some(meta)
}
