//! 声明式界面契约：插件只声明「要什么」，不描述「长什么样」。
//!
//! 这里的类型是**跨仓库的公共契约**（独立发版，见 01-architecture.md 的「两个仓库怎么分工」一节：社区插件直接依赖 crates.io 上的版本），
//! 因此遵守两条硬规则：
//!
//! 1. 所有枚举 `#[non_exhaustive]`，并为未知值提供降级变体（`Unknown`），
//!    让新插件能安全跑在旧版桌面端上（03-plugin-abi.md 的「ABI 版本」一节）。
//! 2. 线上形态是固定字符串，前端与插件都按这些字符串通信；改名字等于破坏 ABI。
//! 3. `1.x` 只给结构体追加带 `#[serde(default)]` 的字段。结构体都实现了 `Default`，
//!    下游构造时请写 `..Default::default()`，这样追加字段不会让你的代码编译失败。

#![forbid(unsafe_code)]

mod auth;
mod error;
mod launch;
mod layout;
mod node;
mod schema;
mod setting;
mod sync;
pub mod validate;

pub use auth::{
    HostPkceSpec, LocalImportCompanion, LocalImportSource, LocalImportSpec, LocalImportSqliteKv,
    ProviderAuthorizeExtensions,
};
pub use error::UiDeclError;
pub use launch::{
    AGENT_LAUNCHERS_FILE, ALLOWED_LAUNCH_PLACEHOLDERS, AgentLaunchSpec, AgentLauncherEntry,
    AgentLaunchersFile, LaunchSpecError, is_valid_env_key,
};
pub use layout::PageLayout;
pub use node::{DeclNode, MAX_DEPTH, MAX_NODES};

/// 兼容别名：文档里统一写作 `Node`。
pub use node::DeclNode as Node;
pub use schema::{
    ActionSpec, ActionStyle, ConfigSchema, FieldKind, FieldSpec, MAX_ACTIONS, MAX_CONFIG_FIELDS,
    MAX_STATUS_ITEMS, PluginUiDescribe, SelectOption, StatusItem, StatusTone, StatusView,
    VisibleWhen,
};
pub use setting::{Assignment, LoadMode, SettingType, Targets, assignments_of};
pub use sync::{KeyEdit, StructuredFormat, SyncOp, SyncPlan};
pub use validate::{
    is_safe_key, is_safe_pool_name, validate_actions, validate_config_schema, validate_fields,
    validate_layout, validate_status_view, validate_tree,
};

/// `zenpie-decl` 的协议版本，对应 `plugin.toml` 的 `decl_version`。
///
/// `1.0` 起按 SemVer 演进（03-plugin-abi.md 的「ABI 版本」一节）：次版本只新增枚举变体与结构体可选字段。
/// `1.1` 增量类型（`ConfigSchema` / `ActionSpec` / `StatusView` / `SyncOp::Keychain`）完全向后兼容 `1.0`。
pub const DECL_VERSION: &str = "1.0";

/// Additive declarative config/action/status schema revision (`1.1`, backward-compatible with `1.0`).
pub const DECL_SCHEMA_VERSION: &str = "1.1";
