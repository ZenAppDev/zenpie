//! 核心加载器与能力槽位总线（03-plugin-abi.md 的「槽位与跨插件调用」与「加载器的七个阶段」两节；清单规则以 `manifest.rs` 为准）。
//!
//! 已落地：
//!
//! - **Stage 0/1**：`plugin.toml` 解析与静态校验、目录扫描、确定性联合 SHA-256
//!   （[`scan_root`]、[`digest_dir`]）；
//! - **Stage 2**：同 id 冲突、宿主版本、独占槽位冲突与信任账本比对（[`gate()`]）；
//! - **能力槽位总线**：`use_slots` 授权、防环与跳数上限、超时预算透传、独占槽位原子切流与排空、
//!   single-flight 懒加载、多例实体 id 冲突守门（[`bus`]）；
//! - **Stage 3–5（Track A）**：纯 Rust `wasmi` Core Wasm 运行时——常驻字节码、Stage 4 静态校验、
//!   实例池、`call_resumable` 异步桥接、fuel 分片 + 墙钟超时、宿主导入与运行期能力守门（[`wasm`]）；
//! - **Stage 3–6 编排**：按 `(id, sha256)` 缓存编译结果、`lazy` 待命与 single-flight 实例化、
//!   旁路构建新一代后原子切流并排空退役（[`loader`]）；
//! - **Stage 7**：单插件初始化崩溃探针隔离与 3 次 / 60 秒全局安全模式（[`probe`]）。
//!
//! Track B（`rust-dylib`）加载器尚未落地，见 [`loader`] 模块说明。
//! Stage 0–2 全程**不执行任何插件代码**。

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
    FileStat, PluginDir, ScanIndex, ScanIndexEntry, ScanReport, combine_sha256, digest_dir,
    digest_dir_cached, scan_dir, scan_root,
};
pub use slot::{Cardinality, Slot};

/// 当前支持的清单格式版本（固定为 `1`）。
pub const SCHEMA_VERSION: u32 = 1;

/// 当前宿主实现的 ABI 主次版本（新 SDK 产出的插件声明这个值）。
pub const ABI_VERSION: &str = zenpie_abi::core::ABI_VERSION;

/// 宿主同时接受的全部 `abi_version`：当前代（`1.1`）在前，其后为仍兼容的 `1.0` 次版本代（ADR-0010 / ADR-0011）。
pub const SUPPORTED_ABI_VERSIONS: &[&str] = &["1.1", "1.0"];

/// 当前宿主支持的声明式 UI 协议版本。
pub const DECL_VERSION: &str = "1.0";

/// 宿主同时接受的全部 `decl_version`（仅支持 `1.x` 契约）。
pub const SUPPORTED_DECL_VERSIONS: &[&str] = &[DECL_VERSION];
