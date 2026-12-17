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

pub const DECL_VERSION: &str = "1.0";

pub const DECL_SCHEMA_VERSION: &str = "1.1";
