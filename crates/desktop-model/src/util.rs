pub use zenpie_x::dirs::home_dir;
pub use zenpie_x::icon::{MAX_PLUGIN_ICON_BYTES, validate_icon_svg};
pub use zenpie_x::is_valid_allow_host;
pub use zenpie_x::local_time::{
    civil_local_from_unix_secs, local_day_start_unix_secs, parse_iso8601_unix_secs,
};
pub use zenpie_x::ota::{
    DEFAULT_IDLE_AUTO_UPDATE_SECS, ExternalPackageManager, OtaPhase, OtaStatus, ReleaseOffer,
    UpdateChannel, UpdatePreferences, UpdateState,
};
pub use zenpie_x::process::open_external_url;
pub use zenpie_x::sync::{format_repo_slug, parse_repo_slug};
pub use zenpie_x::system_font::has_exact_system_font;
pub use zenpie_x::{now_unix_ms, now_unix_secs, percent_encode};

pub fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn json_to_string_pretty<T: serde::Serialize + ?Sized>(value: &T) -> Result<String, String> {
    zenpie_x::json::to_string_pretty(value).map_err(|e| e.to_string())
}

pub fn json_from_str<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, String> {
    zenpie_x::json::from_str(raw).map_err(|e| e.to_string())
}

pub fn json_from_value<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
) -> Result<T, String> {
    zenpie_x::json::from_value(value).map_err(|e| e.to_string())
}

pub fn json_to_value<T: serde::Serialize>(value: T) -> Result<serde_json::Value, String> {
    zenpie_x::json::to_value(value).map_err(|e| e.to_string())
}
