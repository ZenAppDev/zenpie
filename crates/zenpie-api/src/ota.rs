use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OtaChannelDto {
    #[default]
    Stable,
    Prerelease,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OtaPreferencesDto {
    pub channel: OtaChannelDto,
    pub auto_check: bool,
    pub auto_download: bool,
    pub auto_apply: bool,
    pub auto_update_plugins: bool,
}

impl Default for OtaPreferencesDto {
    fn default() -> Self {
        Self {
            channel: OtaChannelDto::Stable,
            auto_check: true,
            auto_download: false,
            auto_apply: true,
            auto_update_plugins: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OtaReleaseOfferDto {
    pub version: String,
    pub channel: OtaChannelDto,
    pub published_at: Option<String>,
    pub release_url: Option<String>,
    pub notes: Option<String>,
    pub asset_name: String,
    pub download_url: String,
    pub sha256_url: Option<String>,
    pub expected_sha256: Option<String>,
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OtaSnapshotDto {
    pub prefs: OtaPreferencesDto,
    pub state: Value,
    pub status: Value,
    pub topbar_hint: Option<String>,
    pub auto_disabled: bool,
    pub external_manager: Option<String>,
    pub download_progress: Option<(u64, Option<u64>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OtaCheckResponse {
    pub snapshot: OtaSnapshotDto,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OtaDownloadRequest {
    pub offer: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct OtaApplyRequest {
    #[serde(default)]
    pub relaunch_mode: Option<String>,
}
