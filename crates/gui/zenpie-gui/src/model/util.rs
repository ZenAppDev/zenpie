pub use zenpie_api::{format_repo_slug, parse_repo_slug};
pub use zenpie_x::dirs::home_dir;
pub use zenpie_x::icon::validate_icon_svg;
pub use zenpie_x::local_time::{civil_local_from_unix_secs, parse_iso8601_unix_secs};
pub use zenpie_x::ota::{
    ExternalPackageManager, OtaPhase, OtaStatus, ReleaseOffer, UpdateChannel, UpdatePreferences,
    UpdateState,
};
pub use zenpie_x::process::open_external_url;
pub use zenpie_x::{now_unix_ms, now_unix_secs};

pub fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
