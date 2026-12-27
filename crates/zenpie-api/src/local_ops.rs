use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{ProviderFinishRequest, redacted};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionFieldSpec {
    pub field: String,
    pub suffix: String,
    pub manifest_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocalSourceKind {
    JsonFile {
        companion_from_field: Option<CompanionFieldSpec>,
    },
    SqliteKv {
        table: String,
        key_column: String,
        value_column: String,
        keys: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedLocalSource {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub kind: LocalSourceKind,
    pub declared_path: String,
    pub allowed_paths: Vec<String>,
    pub detected_path: Option<PathBuf>,
    pub fallback_display_path: Option<String>,
}

impl ProbedLocalSource {
    pub fn is_detected(&self) -> bool {
        self.detected_path.is_some()
    }

    pub fn display_path(&self) -> String {
        self.detected_path
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| self.fallback_display_path.clone())
            .unwrap_or_else(|| "未配置本机路径".into())
    }

    pub fn read_scope_hint(&self) -> String {
        match &self.kind {
            LocalSourceKind::JsonFile {
                companion_from_field: Some(c),
            } => format!(
                "仅读取该 JSON 文件及同目录下按 `{}` 关联的 `*{}` 注册文件",
                c.field, c.suffix
            ),
            LocalSourceKind::JsonFile {
                companion_from_field: None,
            } => "仅读取该 JSON 文件，不会扫描目录或读取其他应用数据".into(),
            LocalSourceKind::SqliteKv { keys, .. } => {
                format!("仅以只读模式读取指定的 {} 个键", keys.len())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProbedLocalImport {
    pub sources: Vec<ProbedLocalSource>,
    #[serde(default)]
    pub allow_manual_paste: bool,
}

impl ProbedLocalImport {
    pub fn first_detected_index(&self) -> Option<usize> {
        self.sources.iter().position(ProbedLocalSource::is_detected)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalImportProbeRequest {
    pub authorize_response: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderFinishLocalImportRequest {
    pub req: ProviderFinishRequest,
    pub source: ProbedLocalSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OAuthLoopbackStartRequest {
    pub use_localhost: bool,
    pub port: u16,
    pub path: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OAuthLoopbackStartResponse {
    pub session_id: String,
    pub bound_port: u16,
    pub origin: String,
    pub redirect_uri: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OAuthLoopbackStatus {
    #[default]
    Pending,
    Received,
    Timeout,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OAuthLoopbackPollResponse {
    pub status: OAuthLoopbackStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, Default)]
pub struct PreparedMcpSecretDto {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub bearer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing_pool: Option<String>,
    #[serde(default)]
    pub has_existing_secret: bool,
}

impl fmt::Debug for PreparedMcpSecretDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedMcpSecretDto")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("bearer", &self.bearer)
            .field("secret", &redacted(&self.secret))
            .field("existing_pool", &self.existing_pool)
            .field("has_existing_secret", &self.has_existing_secret)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMcpPrepareAddRequest {
    pub plugin_id: String,
    pub values: Map<String, Value>,
    #[serde(default)]
    pub secrets: Vec<PreparedMcpSecretDto>,
    #[serde(default)]
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMcpPrepareUpdateRequest {
    pub plugin_id: String,
    pub server_id: String,
    pub values: Map<String, Value>,
    #[serde(default)]
    pub secrets: Vec<PreparedMcpSecretDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubProviderStdSaveRequest {
    pub plugin_id: String,
    pub id: String,
    pub label: String,
    pub protocol: String,
    pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubProviderStdDeleteRequest {
    pub plugin_id: String,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubRouterSaveRequest {
    pub plugin_id: String,
    pub validate_call: Value,
    pub next: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CliInstallStatusDto {
    Installed,
    NeedsUpdate,
    #[default]
    NotInstalled,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CliInstallInfoDto {
    pub status: CliInstallStatusDto,
    pub executable_path: Option<PathBuf>,
    pub install_path: Option<PathBuf>,
    pub existing_target: Option<PathBuf>,
    pub dir_in_path: bool,
    pub can_uninstall: bool,
    pub requires_elevation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SystemInfoDto {
    pub os: String,
    pub arch: String,
    pub headless: bool,
    pub local_host_enabled: bool,
    pub autostart: bool,
    pub cli_install: CliInstallInfoDto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SetAutostartRequest {
    pub enabled: bool,
}
