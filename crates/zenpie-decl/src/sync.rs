use std::collections::BTreeMap;

use deser::{Deserialize, Serialize};
use zenpie_abi::json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(rename_all = "snake_case")]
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
    #[deser(default)]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[deser(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncOp {
    EditStructured {
        path: String,
        #[deser(default)]
        format: StructuredFormat,
        #[deser(default)]
        edits: Vec<KeyEdit>,
    },
    EditManagedMarkdown {
        path: String,
        #[deser(default)]
        body: Option<String>,
    },
    SyncSkill {
        name: String,
        #[deser(default)]
        target: String,
        #[deser(default)]
        files: BTreeMap<String, String>,
    },
    SyncSkillRef {
        name: String,
        #[deser(default)]
        target: String,
        #[deser(default, skip_serializing_if = Option::is_none)]
        source: Option<String>,
        #[deser(default, skip_serializing_if = BTreeMap::is_empty)]
        mounts: BTreeMap<String, String>,
        #[deser(default, skip_serializing_if = BTreeMap::is_empty)]
        files: BTreeMap<String, String>,
    },
    ManageOwnedFile {
        path: String,
        #[deser(default)]
        content: Option<String>,
    },
    Keychain {
        service: String,
        #[deser(default)]
        account: String,
        #[deser(default, skip_serializing_if = Option::is_none)]
        env_key: Option<String>,
        #[deser(default, skip_serializing_if = Option::is_none)]
        value: Option<String>,
        #[deser(default, skip_serializing_if = Vec::is_empty)]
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
