//! Typed declarative config, action, and status primitives (`zenpie-decl` 1.1 additive contract).
//!
//! Instead of exposing a heavy arbitrary UI layout engine to third-party plugins, Core owns all
//! chrome, themes, navigation, and top-level workspaces while plugins declare:
//! - [`ConfigSchema`]: typed settings fields (including encrypted [`FieldKind::Secret`] KeyPool
//!   references and [`FieldKind::AllowHosts`] runtime host grants);
//! - [`ActionSpec`]: safe named actions executed via `ui-decl#invoke-action`;
//! - [`StatusView`]: compact read-only runtime status items returned via `ui-decl#render-view`.
//!
//! All structs implement [`Default`] and use `#[serde(default)]` on optional fields so 1.x minor
//! additions remain 100% backward- and forward-compatible with 1.0 JSON payloads.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{DeclNode, PageLayout};

/// Maximum number of fields allowed in a single [`ConfigSchema`] or [`ActionSpec::inputs`].
pub const MAX_CONFIG_FIELDS: usize = 64;

/// Maximum number of actions allowed in a single plugin description.
pub const MAX_ACTIONS: usize = 32;

/// Maximum number of status items allowed in a single [`StatusView`].
pub const MAX_STATUS_ITEMS: usize = 64;

/// Selectable option for [`FieldKind::Select`] and [`FieldKind::MultiSelect`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SelectOption {
    /// Wire value stored in plugin settings.
    pub value: String,
    /// Human-readable label shown by Core (falls back to `value` when empty).
    #[serde(default)]
    pub label: String,
    /// Optional helper description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Typed field kind for plugin configuration forms.
///
/// Unknown future variants deserialize into [`FieldKind::Unknown`] so older hosts render a safe
/// fallback without failing the whole form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum FieldKind {
    /// Single-line text input.
    #[default]
    Text,
    /// Multi-line text area.
    MultilineText,
    /// Boolean switch.
    Bool,
    /// Signed 64-bit integer with optional inclusive bounds.
    Integer {
        /// Minimum allowed value (inclusive).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        /// Maximum allowed value (inclusive).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
    },
    /// Floating-point number with optional inclusive bounds.
    Number {
        /// Minimum allowed value (inclusive).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        /// Maximum allowed value (inclusive).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
    },
    /// Single-choice dropdown or segmented selector.
    Select {
        /// Allowed choices.
        #[serde(default)]
        options: Vec<SelectOption>,
    },
    /// Multi-choice checkbox/tag selector.
    MultiSelect {
        /// Allowed choices.
        #[serde(default)]
        options: Vec<SelectOption>,
    },
    /// Encrypted credential pool managed natively by Core's `KeyPoolEditor`.
    ///
    /// Secrets are NEVER stored in plaintext inside `plugin_settings`; Core encrypts them under
    /// `<plugin_id>/<pool>` in `GatewayConfig::keypools`.
    Secret {
        /// Target KeyPool name inside this plugin's isolated namespace.
        #[serde(default)]
        pool: String,
    },
    /// Runtime outbound HTTPS host allowlist managed natively by Core (`granted-hosts`).
    AllowHosts,
    /// Ordered list of strings (e.g., headers, model filters, patterns).
    StringList,
    /// Escape hatch for arbitrary structured JSON object settings.
    JsonObject,
    /// Forward-compatibility fallback for field kinds added in newer `zenpie-decl` 1.x releases.
    #[serde(other)]
    Unknown,
}

impl FieldKind {
    /// Stable wire tag string for diagnostics and validation.
    pub fn kind_str(&self) -> &'static str {
        match self {
            FieldKind::Text => "text",
            FieldKind::MultilineText => "multiline_text",
            FieldKind::Bool => "bool",
            FieldKind::Integer { .. } => "integer",
            FieldKind::Number { .. } => "number",
            FieldKind::Select { .. } => "select",
            FieldKind::MultiSelect { .. } => "multi_select",
            FieldKind::Secret { .. } => "secret",
            FieldKind::AllowHosts => "allow_hosts",
            FieldKind::StringList => "string_list",
            FieldKind::JsonObject => "json_object",
            FieldKind::Unknown => "unknown",
        }
    }
}

/// Simple declarative visibility predicate: show a field only when `field == equals`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct VisibleWhen {
    /// Sibling field key to check.
    pub field: String,
    /// Expected JSON value.
    #[serde(default)]
    pub equals: Value,
}

/// Declarative specification of a single configuration field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FieldSpec {
    /// Settings object key (e.g., `"base_url"`, `"retry_count"`).
    pub key: String,
    /// Human-readable label shown by Core.
    #[serde(default)]
    pub label: String,
    /// Optional helper text displayed underneath the input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional section group name for visual grouping in Core's inspector sheet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Field input type and constraints.
    #[serde(default)]
    pub kind: FieldKind,
    /// Whether Core should require a non-empty value before saving.
    #[serde(default)]
    pub required: bool,
    /// Optional default value prefilled by Core when absent from settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// Optional placeholder hint inside text inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// When `true`, Core collapses this field inside an "Advanced" disclosure by default.
    #[serde(default)]
    pub advanced: bool,
    /// Optional conditional visibility predicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_when: Option<VisibleWhen>,
}

/// Visual emphasis of a plugin action button rendered by Core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ActionStyle {
    /// Standard neutral outline button.
    #[default]
    Default,
    /// Accent primary button (Core caps primary buttons per sheet).
    Primary,
    /// Destructive red-tinted button.
    Danger,
    /// Forward-compatibility fallback.
    #[serde(other)]
    Unknown,
}

/// Declarative plugin action executed through `ui-decl#invoke-action`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ActionSpec {
    /// Stable action identifier sent as `{"action": "<id>", ...}` to `invoke-action`.
    pub id: String,
    /// Button label shown by Core.
    #[serde(default)]
    pub label: String,
    /// Optional helper description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Visual emphasis.
    #[serde(default)]
    pub style: ActionStyle,
    /// Optional confirmation message; when present, Core shows a native confirmation dialog first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    /// Optional typed input fields collected in a Core modal before invoking the action.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<FieldSpec>,
}

/// Declarative configuration schema for a plugin module.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ConfigSchema {
    /// Optional heading for the configuration section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional summary description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Target settings module id (`None` implies `"default"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// Ordered typed configuration fields.
    #[serde(default)]
    pub fields: Vec<FieldSpec>,
    /// Optional actions exposed alongside this configuration schema.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ActionSpec>,
}

/// Semantic status tone mapped to Core's palette tokens (`status.ok` / `warn` / `error`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StatusTone {
    /// Healthy / online / active.
    Ok,
    /// Degraded / cooling down / needs attention.
    Warn,
    /// Error / offline / unauthorized.
    Error,
    /// Neutral informational text.
    #[default]
    Neutral,
    /// Forward-compatibility fallback.
    #[serde(other)]
    Unknown,
}

/// Single read-only status line rendered natively by Core inside cards, sheets, or tray rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StatusItem {
    /// Left-hand label.
    pub label: String,
    /// Right-hand value.
    #[serde(default)]
    pub value: String,
    /// Semantic status tone.
    #[serde(default)]
    pub tone: StatusTone,
    /// When `true`, Core renders `value` using the monospace font token.
    #[serde(default)]
    pub mono: bool,
}

/// Compact read-only runtime status snapshot returned by `ui-decl#render-view`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StatusView {
    /// Optional single-line headline summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Overall status tone.
    #[serde(default)]
    pub tone: StatusTone,
    /// Ordered status rows.
    #[serde(default)]
    pub items: Vec<StatusItem>,
    /// Optional human-readable alerts or hints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
}

/// Backward-compatible envelope for `ui-decl#describe` payloads spanning `1.0` and `1.1`.
///
/// Existing 1.0 plugins return `{"layout": "...", "nodes": [...]}`; 1.1 plugins may additionally
/// include `config_schema`, `actions`, and `status` without breaking 1.0 deserializers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PluginUiDescribe {
    /// Optional `1.0` page template hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<PageLayout>,
    /// Optional `1.0` read-only declarative nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<DeclNode>,
    /// Optional `1.1` typed configuration schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<ConfigSchema>,
    /// Optional `1.1` top-level actions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<ActionSpec>,
    /// Optional `1.1` compact read-only status view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusView>,
}
