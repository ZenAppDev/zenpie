use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_x::crypto::sha256_hex;

use super::keychain::KeychainChange;
use super::shell_wrapper::LauncherPlanOp;

pub const SKILL_MANIFEST: &str = ".zenpie-managed.json";

pub const DYNAMIC_SKILLS_ROUTER_NAME: &str = "zenpie-skills";

pub const DEFAULT_DIFF_MAX_BYTES: usize = 512 * 1024;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SyncError {
    #[error("路径被拒绝：{0}")]
    Denied(String),
    #[error("{path}：{reason}")]
    Edit { path: String, reason: String },
    #[error("{0} 已被手动修改，已暂停自动覆盖")]
    Drift(String),
    #[error("确认的摘要与预览不一致，请重新预览")]
    ConfirmMismatch,
    #[error("{0} 在预览后被修改，请重新预览")]
    Stale(String),
    #[error("快照 {0} 不存在或已损坏")]
    Snapshot(String),
    #[error("不支持的操作：{0}")]
    Unsupported(String),
    #[error("IO 失败：{0}")]
    Io(String),
}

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

    pub fn has_inline_diff(&self) -> bool {
        !self.is_binary
            && (!self.existed_before() || self.before.is_some())
            && (!self.exists_after() || self.after.is_some())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillChangeSummary {
    pub skill: String,
    pub dynamic: bool,
    pub kind: ChangeKind,
    pub file_count: usize,
    pub total_before_bytes: u64,
    pub total_after_bytes: u64,
    pub change_indices: Vec<usize>,
    pub manifest_change_index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedFileDiff {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub is_binary: bool,
    pub truncated: bool,
    pub before_bytes: u64,
    pub after_bytes: u64,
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

    pub fn config_change_indices(&self) -> Vec<usize> {
        self.changes
            .iter()
            .enumerate()
            .filter_map(|(i, c)| matches!(c.group, ChangeGroup::Config).then_some(i))
            .collect()
    }

    pub fn skill_summaries(&self) -> Vec<SkillChangeSummary> {
        let mut order: Vec<(String, bool)> = Vec::new();
        let mut buckets: BTreeMap<(String, bool), (Vec<usize>, Option<usize>)> = BTreeMap::new();

        for (idx, ch) in self.changes.iter().enumerate() {
            let ChangeGroup::Skill {
                skill,
                dynamic,
                is_manifest,
                ..
            } = &ch.group
            else {
                continue;
            };
            let key = (skill.clone(), *dynamic);
            if !buckets.contains_key(&key) {
                order.push(key.clone());
            }
            let entry = buckets.entry(key).or_default();
            if *is_manifest {
                entry.1 = Some(idx);
            } else {
                entry.0.push(idx);
            }
        }

        let mut out = Vec::with_capacity(order.len());
        for (skill, dynamic) in order {
            let Some((change_indices, manifest_change_index)) =
                buckets.remove(&(skill.clone(), dynamic))
            else {
                continue;
            };
            let mut has_create = false;
            let mut has_delete = false;
            let mut has_update = false;
            let mut total_before_bytes = 0u64;
            let mut total_after_bytes = 0u64;

            let inspect_indices: Vec<usize> = if !change_indices.is_empty() {
                change_indices.clone()
            } else {
                manifest_change_index.into_iter().collect()
            };

            for &i in &inspect_indices {
                let c = &self.changes[i];
                total_before_bytes = total_before_bytes.saturating_add(c.effective_before_bytes());
                total_after_bytes = total_after_bytes.saturating_add(c.effective_after_bytes());
                match c.kind() {
                    ChangeKind::Create => has_create = true,
                    ChangeKind::Delete => has_delete = true,
                    ChangeKind::Update => has_update = true,
                }
            }

            let kind = if has_create && !has_delete && !has_update {
                ChangeKind::Create
            } else if has_delete && !has_create && !has_update {
                ChangeKind::Delete
            } else {
                ChangeKind::Update
            };
            let file_count = if !change_indices.is_empty() {
                change_indices.len()
            } else {
                usize::from(manifest_change_index.is_some())
            };

            out.push(SkillChangeSummary {
                skill,
                dynamic,
                kind,
                file_count,
                total_before_bytes,
                total_after_bytes,
                change_indices,
                manifest_change_index,
            });
        }
        out
    }

    pub fn total_after_bytes(&self) -> u64 {
        self.changes
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.effective_after_bytes()))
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
        (true, None) => serde_json::to_vec(&entries),
        (false, None) => serde_json::to_vec(&(&entries, keychain)),
        (_, Some(op)) => serde_json::to_vec(&(&entries, keychain, op)),
    };
    sha256_hex(&bytes.unwrap_or_default())
}
