use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HostPkceSpec {
    pub authorization_url: String,
    pub redirect_uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportCompanion {
    pub field: String,
    pub suffix: String,
    pub manifest_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportSqliteKv {
    pub table: String,
    pub key_column: String,
    pub value_column: String,
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportSource {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    pub kind: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_from_field: Option<LocalImportCompanion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sqlite: Option<LocalImportSqliteKv>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportSpec {
    #[serde(default = "default_true")]
    pub allow_manual_paste: bool,
    pub sources: Vec<LocalImportSource>,
    #[serde(default, skip_deserializing)]
    pub allowed_paths: Vec<String>,
}

const fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderAuthorizeExtensions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_import: Option<LocalImportSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_pkce: Option<HostPkceSpec>,
    #[serde(default)]
    pub callback_paths: Vec<String>,
}
