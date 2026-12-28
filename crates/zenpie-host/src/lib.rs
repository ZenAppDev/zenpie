#![forbid(unsafe_code)]

pub mod bus;
pub mod discovery;
mod error;
mod gate;
pub mod icon;
pub mod loader;
mod manifest;
pub mod package;
pub mod probe;
mod scan;
mod slot;
pub mod wasm;

pub use error::{ManifestError, ScanError};
pub use gate::{
    Candidate, CapabilityDelta, GateEntry, GateOutcome, GateRejection, GateReport, InvalidVersion,
    PendingReason, TrustLedger, TrustRecord, Version, gate,
};
pub use icon::{
    MAX_PLUGIN_ICON_BYTES, is_safe_icon_rel_path, read_icon_svg_at, read_plugin_icon_svg,
    validate_icon_svg,
};
pub use manifest::{
    Activation, Capabilities, HostPolicy, Limits, Manifest, ModuleDecl, NavSlot, PluginKind, Ui,
    valid_allow_host, version_supported,
};
pub use scan::{
    FileStat, PluginDir, ScanIndex, ScanIndexEntry, ScanReport, digest_dir, digest_dir_cached,
    scan_dir, scan_root,
};
pub use slot::{Cardinality, Slot};

pub const SCHEMA_VERSION: u32 = 1;

pub const ABI_VERSION: &str = zenpie_abi::core::ABI_VERSION;

pub const SUPPORTED_ABI_VERSIONS: &[&str] = &[ABI_VERSION];

pub const DECL_VERSION: &str = "1.0";

pub const SUPPORTED_DECL_VERSIONS: &[&str] = &[DECL_VERSION];

pub fn plugin_host_version() -> Version {
    env!("CARGO_PKG_VERSION")
        .parse()
        .unwrap_or(Version::new(0, 0, 0))
}
