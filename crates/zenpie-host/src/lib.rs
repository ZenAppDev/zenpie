//! `plugin.toml` 清单的类型与校验（03-plugin-abi.md §6.3）。
//!
//! 这是 Stage 0/1 的全部输入：宿主只读这份清单，**绝不执行插件代码**。
//! 因此这里的校验必须足够严——它是权限模型的第一道也是唯一一道静态关口。

#![forbid(unsafe_code)]

mod error;
mod gate;
mod manifest;
mod scan;
mod slot;

pub use error::{ManifestError, ScanError};
pub use gate::{
    Candidate, CapabilityDelta, GateEntry, GateOutcome, GateRejection, GateReport, InvalidVersion,
    PendingReason, TrustLedger, TrustRecord, Version, gate,
};
pub use manifest::{
    Activation, Capabilities, HostPolicy, Limits, Manifest, ModuleDecl, NavSlot, PluginKind, Ui,
};
pub use scan::{PluginDir, ScanReport, combine_sha256, digest_dir, scan_dir, scan_root};
pub use slot::{Cardinality, Slot};

/// 当前支持的清单格式版本（§6.3：固定为 `1`）。
pub const SCHEMA_VERSION: u32 = 1;

/// 当前宿主兼容的 ABI 主次版本。
pub const ABI_VERSION: &str = "0.1";

/// 当前宿主支持的声明式 UI 协议版本。
pub const DECL_VERSION: &str = "0.1";
