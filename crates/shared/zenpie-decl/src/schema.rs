use deser::{Deserialize, Serialize};
use zenpie_abi::json::Value;

use crate::{DeclNode, PageLayout};

pub const MAX_CONFIG_FIELDS: usize = 64;

pub const MAX_ACTIONS: usize = 32;

pub const MAX_STATUS_ITEMS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SelectOption {
    pub value: String,
    #[deser(default)]
    pub label: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[deser(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum FieldKind {
    #[default]
    Text,
    MultilineText,
    Bool,
    Integer {
        #[deser(default, skip_serializing_if = Option::is_none)]
        min: Option<i64>,
        #[deser(default, skip_serializing_if = Option::is_none)]
        max: Option<i64>,
    },
    Number {
        #[deser(default, skip_serializing_if = Option::is_none)]
        min: Option<f64>,
        #[deser(default, skip_serializing_if = Option::is_none)]
        max: Option<f64>,
    },
    Select {
        #[deser(default)]
        options: Vec<SelectOption>,
    },
    MultiSelect {
        #[deser(default)]
        options: Vec<SelectOption>,
    },
    Secret {
        #[deser(default)]
        pool: String,
    },
    AllowHosts,
    StringList,
    JsonObject,
    #[deser(other)]
    Unknown,
}

impl FieldKind {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct VisibleWhen {
    pub field: String,
    #[deser(default)]
    pub equals: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FieldSpec {
    pub key: String,
    #[deser(default)]
    pub label: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub description: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub group: Option<String>,
    #[deser(default)]
    pub kind: FieldKind,
    #[deser(default)]
    pub required: bool,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub default: Option<Value>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub placeholder: Option<String>,
    #[deser(default)]
    pub advanced: bool,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub visible_when: Option<VisibleWhen>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ActionStyle {
    #[default]
    Default,
    Primary,
    Danger,
    #[deser(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ActionSpec {
    pub id: String,
    #[deser(default)]
    pub label: String,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub description: Option<String>,
    #[deser(default)]
    pub style: ActionStyle,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub confirm: Option<String>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub inputs: Vec<FieldSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ConfigSchema {
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub title: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub description: Option<String>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub module: Option<String>,
    #[deser(default)]
    pub fields: Vec<FieldSpec>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub actions: Vec<ActionSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StatusTone {
    Ok,
    Warn,
    Error,
    #[default]
    Neutral,
    #[deser(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StatusItem {
    pub label: String,
    #[deser(default)]
    pub value: String,
    #[deser(default)]
    pub tone: StatusTone,
    #[deser(default)]
    pub mono: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StatusView {
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub summary: Option<String>,
    #[deser(default)]
    pub tone: StatusTone,
    #[deser(default)]
    pub items: Vec<StatusItem>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PluginUiDescribe {
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub layout: Option<PageLayout>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub nodes: Vec<DeclNode>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub config_schema: Option<ConfigSchema>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub actions: Vec<ActionSpec>,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub status: Option<StatusView>,
}
