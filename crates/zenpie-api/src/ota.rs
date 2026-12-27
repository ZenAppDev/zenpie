use deser::{Deserialize, Serialize};
use zenpie_abi::json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
pub enum OtaChannelDto {
    #[default]
    Stable,
    Prerelease,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[deser(default)]
pub struct OtaPreferencesDto {
    pub channel: OtaChannelDto,
    pub auto_check: bool,
    pub auto_download: bool,
    pub auto_apply: bool,
    pub auto_update_plugins: bool,
    pub auto_update_skills: bool,
}

impl Default for OtaPreferencesDto {
    fn default() -> Self {
        Self {
            channel: OtaChannelDto::Stable,
            auto_check: true,
            auto_download: true,
            auto_apply: true,
            auto_update_plugins: true,
            auto_update_skills: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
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
#[deser(default)]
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
    #[deser(default)]
    pub relaunch_mode: Option<String>,
}
