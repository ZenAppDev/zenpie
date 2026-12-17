use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StructuredFormat {
    #[default]
    Toml,
    Jsonc,
    Yaml,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEdit {
    pub keys: Vec<String>,
    #[serde(default)]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncOp {
    EditStructured {
        path: String,
        #[serde(default)]
        format: StructuredFormat,
        #[serde(default)]
        edits: Vec<KeyEdit>,
    },
    EditManagedMarkdown {
        path: String,
        #[serde(default)]
        body: Option<String>,
    },
    SyncSkill {
        name: String,
        #[serde(default)]
        target: String,
        #[serde(default)]
        files: BTreeMap<String, String>,
    },
    SyncSkillRef {
        name: String,
        #[serde(default)]
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        mounts: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        files: BTreeMap<String, String>,
    },
    ManageOwnedFile {
        path: String,
        #[serde(default)]
        content: Option<String>,
    },
    Keychain {
        service: String,
        #[serde(default)]
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        trusted_apps: Vec<String>,
    },
}

impl SyncOp {
    pub fn kind_str(&self) -> &'static str {
        match self {
            SyncOp::EditStructured { .. } => "edit_structured",
            SyncOp::EditManagedMarkdown { .. } => "edit_managed_markdown",
            SyncOp::SyncSkill { .. } => "sync_skill",
            SyncOp::SyncSkillRef { .. } => "sync_skill_ref",
            SyncOp::ManageOwnedFile { .. } => "manage_owned_file",
            SyncOp::Keychain { .. } => "keychain",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPlan {
    pub agent: String,
    pub operations: Vec<SyncOp>,
}

impl SyncPlan {
    pub fn new(agent: impl Into<String>) -> Self {
        Self {
            agent: agent.into(),
            operations: Vec::new(),
        }
    }

    #[must_use]
    pub fn push(mut self, op: SyncOp) -> Self {
        self.operations.push(op);
        self
    }

    pub fn edit_structured(path: impl Into<String>) -> SyncOp {
        SyncOp::EditStructured {
            path: path.into(),
            format: StructuredFormat::Toml,
            edits: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }
}
