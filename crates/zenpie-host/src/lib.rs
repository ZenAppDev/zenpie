//! 核心加载器与能力槽位总线（03-plugin-abi.md §2、§6.3、§7）。
//!
//! 已落地：
//!
//! - **Stage 0/1**：`plugin.toml` 解析与静态校验、目录扫描、确定性联合 SHA-256
//!   （[`scan_root`]、[`digest_dir`]）；
//! - **Stage 2**：同 id 冲突、宿主版本、独占槽位冲突与信任账本比对（[`gate()`]）；
//! - **能力槽位总线**：`use_slots` 授权、防环与跳数上限、超时预算透传、独占槽位原子切流与排空、
//!   single-flight 懒加载、多例实体 id 冲突守门（[`bus`]）。
//!
//! - **Stage 3–5（Track A）**：纯 Rust `wasmi` Core Wasm 运行时——常驻字节码、Stage 4 静态校验、
//!   实例池、`call_resumable` 异步桥接、fuel 分片 + 墙钟超时、宿主导入与运行期能力守门（[`wasm`]）。
//!
//! Stage 0–2 全程**不执行任何插件代码**。

#![forbid(unsafe_code)]

pub mod bus;
mod error;
mod gate;
mod manifest;
mod scan;
mod slot;
pub mod wasm;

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
