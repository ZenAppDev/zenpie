//! Provider authorization extensions carried by the existing `provider#authorize/finish` JSON API.
//! These types do not change the frozen Core Wasm ABI.

use serde::{Deserialize, Serialize};

/// Host-generated PKCE request. The gateway generates `state` and `code_verifier` with its CSPRNG,
/// injects `state`, `code_challenge`, `code_challenge_method` and `redirect_uri` into
/// `authorization_url`, and returns the verifier only to the native desktop login sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HostPkceSpec {
    /// Provider authorization endpoint, optionally with fixed provider query parameters.
    pub authorization_url: String,
    /// Loopback HTTP origin. The gateway must keep the existing localhost callback checks.
    pub redirect_uri: String,
}

/// A same-directory JSON companion file whose name is derived from a field in the primary JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportCompanion {
    /// Primary JSON field, for example `clientIdHash`.
    pub field: String,
    /// Filename suffix, normally `.json`.
    pub suffix: String,
    /// Exact `local_import_paths` entry containing `{field}` as its only variable component.
    pub manifest_path: String,
}

/// Read selected keys from one SQLite table. Table, columns and keys are constrained by the
/// descriptor; the database path itself must still be present in `allowed_paths`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportSqliteKv {
    pub table: String,
    pub key_column: String,
    pub value_column: String,
    pub keys: Vec<String>,
}

/// One user-selectable local credential source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportSource {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    /// `json_file` or `sqlite_kv`.
    pub kind: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_from_field: Option<LocalImportCompanion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sqlite: Option<LocalImportSqliteKv>,
}

/// Plugin-proposed local import sources plus the gateway-injected trusted path allowlist.
/// `allowed_paths` comes from `plugin.toml [capabilities].local_import_paths`; plugin output can
/// never expand it. A path that does not exist is skipped, not treated as an authorization error.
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

/// Additive fields accepted in a provider `authorize` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderAuthorizeExtensions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_import: Option<LocalImportSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_pkce: Option<HostPkceSpec>,
    /// Accepted loopback request paths. The native callback listener ignores every other path.
    #[serde(default)]
    pub callback_paths: Vec<String>,
}
