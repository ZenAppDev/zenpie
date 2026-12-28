use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zenpie_x::crypto::sha256_hex;

use super::keychain::KeychainChange;
use super::shell_wrapper::LauncherPlanOp;

pub const SKILL_MANIFEST: &str = ".zenpie-managed.json";

pub const DYNAMIC_SKILLS_ROUTER_NAME: &str = "zenpie-skills";

#[derive(Debug)]
#[non_exhaustive]
pub enum SyncError {
    Denied(String),
    Edit { path: String, reason: String },
    Drift(String),
    ConfirmMismatch,
    Stale(String),
    Snapshot(String),
    Unsupported(String),
    Io(String),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(v0) => write!(f, "路径被拒绝：{v0}"),
            Self::Edit { path, reason } => write!(f, "{path}：{reason}"),
            Self::Drift(v0) => write!(f, "{v0} 已被手动修改，已暂停自动覆盖"),
            Self::ConfirmMismatch => f.write_str("确认的摘要与预览不一致，请重新预览"),
            Self::Stale(v0) => write!(f, "{v0} 在预览后被修改，请重新预览"),
            Self::Snapshot(v0) => write!(f, "快照 {v0} 不存在或已损坏"),
            Self::Unsupported(v0) => write!(f, "不支持的操作：{v0}"),
            Self::Io(v0) => write!(f, "IO 失败：{v0}"),
        }
    }
}

impl std::error::Error for SyncError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Create,
    #[default]
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "tier", rename_all = "snake_case")]
pub enum ChangeGroup {
    #[default]
    Config,
    Skill {
        skill: String,
        rel_path: String,
        #[serde(default)]
        dynamic: bool,
        #[serde(default)]
        is_manifest: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub real: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sha256: Option<String>,
    #[serde(default)]
    pub before_bytes: u64,
    #[serde(default)]
    pub after_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_real: Option<PathBuf>,
    #[serde(default)]
    pub group: ChangeGroup,
    #[serde(default)]
    pub is_binary: bool,
}

impl FileChange {
    pub fn inline(
        path: impl Into<String>,
        real: impl Into<PathBuf>,
        before: Option<String>,
        after: Option<String>,
    ) -> Self {
        let before_sha256 = before.as_deref().map(|s| sha256_hex(s.as_bytes()));
        let after_sha256 = after.as_deref().map(|s| sha256_hex(s.as_bytes()));
        let before_bytes = before.as_deref().map_or(0, |s| s.len() as u64);
        let after_bytes = after.as_deref().map_or(0, |s| s.len() as u64);
        Self {
            path: path.into(),
            real: real.into(),
            before,
            after,
            before_sha256,
            after_sha256,
            before_bytes,
            after_bytes,
            source_real: None,
            group: ChangeGroup::Config,
            is_binary: false,
        }
    }

    pub fn reversed(self) -> Self {
        Self {
            before: self.after,
            after: self.before,
            before_sha256: self.after_sha256,
            after_sha256: self.before_sha256,
            before_bytes: self.after_bytes,
            after_bytes: self.before_bytes,
            ..self
        }
    }

    pub fn existed_before(&self) -> bool {
        self.before.is_some() || self.before_sha256.is_some()
    }

    pub fn exists_after(&self) -> bool {
        self.after.is_some() || self.after_sha256.is_some()
    }

    pub fn kind(&self) -> ChangeKind {
        match (self.existed_before(), self.exists_after()) {
            (false, true) => ChangeKind::Create,
            (true, false) => ChangeKind::Delete,
            _ => ChangeKind::Update,
        }
    }

    pub fn effective_before_sha256(&self) -> Option<String> {
        self.before
            .as_deref()
            .map(|s| sha256_hex(s.as_bytes()))
            .or_else(|| self.before_sha256.clone())
    }

    pub fn effective_after_sha256(&self) -> Option<String> {
        self.after
            .as_deref()
            .map(|s| sha256_hex(s.as_bytes()))
            .or_else(|| self.after_sha256.clone())
    }

    pub fn effective_before_bytes(&self) -> u64 {
        self.before
            .as_deref()
            .map_or(self.before_bytes, |s| s.len() as u64)
    }

    pub fn effective_after_bytes(&self) -> u64 {
        self.after
            .as_deref()
            .map_or(self.after_bytes, |s| s.len() as u64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub agent: String,
    pub changes: Vec<FileChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keychain: Vec<KeychainChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<LauncherPlanOp>,
    pub digest: String,
    #[serde(skip)]
    pub applied_fields: BTreeMap<String, Option<String>>,
}

impl Preview {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.keychain.is_empty() && self.launcher.is_none()
    }

    #[must_use]
    pub fn with_computed_digest(mut self) -> Self {
        self.digest = digest_of(&self.changes, &self.keychain, self.launcher.as_ref());
        self
    }

    #[must_use]
    pub fn without_keychain(mut self) -> Self {
        self.keychain.clear();
        self.digest = digest_of(&self.changes, &self.keychain, self.launcher.as_ref());
        self
    }
}

#[derive(Serialize)]
struct DigestEntry<'a> {
    path: &'a str,
    real: &'a Path,
    before_sha256: Option<String>,
    after_sha256: Option<String>,
    before_bytes: u64,
    after_bytes: u64,
    source_real: Option<&'a Path>,
    is_binary: bool,
}

pub(super) fn digest_of(
    changes: &[FileChange],
    keychain: &[KeychainChange],
    launcher: Option<&LauncherPlanOp>,
) -> String {
    let entries: Vec<DigestEntry<'_>> = changes
        .iter()
        .map(|c| DigestEntry {
            path: &c.path,
            real: &c.real,
            before_sha256: c.effective_before_sha256(),
            after_sha256: c.effective_after_sha256(),
            before_bytes: c.effective_before_bytes(),
            after_bytes: c.effective_after_bytes(),
            source_real: c.source_real.as_deref(),
            is_binary: c.is_binary,
        })
        .collect();
    let bytes = match (keychain.is_empty(), launcher) {
        (true, None) => zenpie_x::json::to_vec(&entries),
        (false, None) => zenpie_x::json::to_vec(&(&entries, keychain)),
        (_, Some(op)) => zenpie_x::json::to_vec(&(&entries, keychain, op)),
    };
    sha256_hex(&bytes.unwrap_or_default())
}
