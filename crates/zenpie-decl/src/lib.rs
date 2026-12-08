//! 声明式界面契约：插件只声明「要什么」，不描述「长什么样」。
//!
//! 这里的类型是**跨仓库的公共契约**（§8 独立发版，社区插件直接依赖 crates.io 上的版本），
//! 因此遵守两条硬规则：
//!
//! 1. 所有枚举 `#[non_exhaustive]`，并为未知值提供降级变体（`Unknown`），
//!    让新插件能安全跑在旧版桌面端上（03-plugin-abi.md §8.1）。
//! 2. 线上形态是固定字符串，前端与插件都按这些字符串通信；改名字等于破坏 ABI。

#![forbid(unsafe_code)]

mod error;
mod layout;
mod node;
mod setting;
mod sync;
pub mod validate;

pub use error::UiDeclError;
pub use layout::PageLayout;
pub use node::{DeclNode, MAX_DEPTH, MAX_NODES};

/// 兼容别名：文档里统一写作 `Node`（02-layout.md §5 的映射表）。
pub use node::DeclNode as Node;
pub use setting::{Assignment, LoadMode, SettingType, Targets, assignments_of};
pub use sync::{KeyEdit, StructuredFormat, SyncOp, SyncPlan};
pub use validate::{validate_layout, validate_tree};

/// `zenpie-decl` 的协议版本，对应 `plugin.toml` 的 `decl_version`。
///
/// `0.x` 阶段允许次版本调整；`1.0` 定版后按 SemVer 演进。
pub const DECL_VERSION: &str = "0.1";
