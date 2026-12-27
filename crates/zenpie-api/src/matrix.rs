use std::collections::BTreeMap;

use deser::{Deserialize, Serialize};
use zenpie_decl::Assignment;

use crate::ReflectedToolInfo;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[deser(rename_all = "snake_case")]
pub enum MatrixCapability {
    Mcp,
    Skills,
}

impl MatrixCapability {
    pub fn slot(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Skills => "skills",
        }
    }

    pub fn page_title(self) -> &'static str {
        match self {
            Self::Mcp => "MCPs",
            Self::Skills => "技能库",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mcp" => Some(Self::Mcp),
            "skills" => Some(Self::Skills),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixRowDto {
    pub capability: MatrixCapability,
    pub plugin_id: String,
    pub assignment: Assignment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CapabilityPluginDto {
    pub id: String,
    pub name: String,
    pub slot: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(tag = "kind", rename_all = "snake_case")]
pub enum SkillOriginKind {
    Remote {
        source_label: Option<String>,
        repository: String,
        commit_sha: String,
    },
    #[default]
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct SkillOriginMeta {
    pub origin: SkillOriginKind,
    pub display_path: String,
    pub summary: String,
}

impl SkillOriginMeta {
    pub fn is_remote(&self) -> bool {
        matches!(self.origin, SkillOriginKind::Remote { .. })
    }

    pub fn source_chip_label(&self) -> &str {
        match &self.origin {
            SkillOriginKind::Remote {
                source_label: Some(label),
                ..
            } if !label.trim().is_empty() => label.trim(),
            SkillOriginKind::Remote { .. } => "Git 锁定",
            SkillOriginKind::Local => "本地",
        }
    }

    pub fn commit_short(&self) -> Option<String> {
        match &self.origin {
            SkillOriginKind::Remote { commit_sha, .. } if !commit_sha.is_empty() => {
                Some(commit_sha.chars().take(7).collect())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[deser(default)]
pub struct MatrixSnapshotDto {
    pub capabilities: Vec<CapabilityPluginDto>,
    pub rows: Vec<MatrixRowDto>,
    pub agents: Vec<String>,
    pub reflected_tools: Vec<ReflectedToolInfo>,
    pub skill_meta: BTreeMap<String, SkillOriginMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SaveMatrixBatchRequest {
    pub rows: Vec<MatrixRowDto>,
}
