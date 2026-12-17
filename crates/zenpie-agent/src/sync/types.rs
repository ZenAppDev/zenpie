//! Plan-Only 同步预览与按需 Diff 的核心数据结构与摘要计算。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_x::crypto::sha256_hex;

use super::keychain::KeychainChange;

/// 受管 Skill 目录里的跟踪清单。
pub const SKILL_MANIFEST: &str = ".zenpie-managed.json";

/// ZenPie 按需渐进加载技能时合成的保留路由技能目录名（`zenpie-skills/SKILL.md` + `.skills/<name>/*`）。
pub const DYNAMIC_SKILLS_ROUTER_NAME: &str = "zenpie-skills";

/// 默认按需 Diff 文本预览单侧上限（512 KiB，避免把巨型单文件全部灌入桌面端渲染层）。
pub const DEFAULT_DIFF_MAX_BYTES: usize = 512 * 1024;

/// 落盘失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SyncError {
    /// 路径不在白名单内或不合法。
    #[error("路径被拒绝：{0}")]
    Denied(String),
    /// 无法编辑。
    #[error("{path}：{reason}")]
    Edit {
        /// 虚拟路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 受管内容被手动修改，暂停自动覆盖。
    #[error("{0} 已被手动修改，已暂停自动覆盖")]
    Drift(String),
    /// 确认的摘要与预览不一致。
    #[error("确认的摘要与预览不一致，请重新预览")]
    ConfirmMismatch,
    /// 预览之后文件被改动。
    #[error("{0} 在预览后被修改，请重新预览")]
    Stale(String),
    /// 快照不存在或损坏。
    #[error("快照 {0} 不存在或已损坏")]
    Snapshot(String),
    /// 计划包含当前宿主不支持的操作。
    #[error("不支持的操作：{0}")]
    Unsupported(String),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

/// 变更类别（用于预览抽屉分层展示与摘要聚合）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// 新增文件或技能。
    Create,
    /// 更新已有文件或技能。
    #[default]
    Update,
    /// 删除文件或技能。
    Delete,
}

/// 变更文件所属分层分组（用于预览抽屉：核心配置默认展开，受管技能默认折叠为技能级摘要卡片）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "tier", rename_all = "snake_case")]
pub enum ChangeGroup {
    /// 核心配置、受管 Markdown、自有文件或动态路由索引（默认内联展开）。
    #[default]
    Config,
    /// 受管技能包内的文件（默认按 `skill` 聚合折叠；展开后可按需加载单文件逐行 Diff）。
    Skill {
        /// 技能展示名（静态技能为目录名；动态路由 `.skills/<name>/*` 为 `<name>`）。
        skill: String,
        /// 该技能内的相对路径（如 `"SKILL.md"`、`"scripts/run.sh"`）。
        rel_path: String,
        /// 是否属于按需动态技能路由（`zenpie-skills/.skills/<name>/*`）。
        #[serde(default)]
        dynamic: bool,
        /// 是否为内部跟踪清单 `.zenpie-managed.json`。
        #[serde(default)]
        is_manifest: bool,
    },
}

/// 一个文件的变更。
///
/// - 核心配置与小内联文件保留 `before` / `after` 原文，方便抽屉零 I/O 直接展示；
/// - 磁盘引用或受管技能文件仅保留轻量元数据、字节数、SHA-256 摘要与源路径 `source_real`，
///   正文的逐行 Diff 通过 [`super::SyncExecutor::load_file_diff`] 按需加载。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileChange {
    /// 虚拟路径（展示给用户）。
    pub path: String,
    /// 复核后的目标真实路径。
    pub real: PathBuf,
    /// 变更前内联文本（`None` 表示文件不存在或未内联，存在性以 `before_sha256` / `before` 为准）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// 变更后内联文本（`None` 表示删除文件或采用磁盘引用 `source_real`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// 变更前真实字节的 SHA-256（`None` 表示变更前文件不存在）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_sha256: Option<String>,
    /// 变更后真实字节的 SHA-256（`None` 表示删除目标文件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sha256: Option<String>,
    /// 变更前文件字节数（不存在为 0）。
    #[serde(default)]
    pub before_bytes: u64,
    /// 变更后文件字节数（删除为 0）。
    #[serde(default)]
    pub after_bytes: u64,
    /// 若变更后内容来自受管技能库磁盘文件（`<data>/skills/...`），记录经安全校验的源真实路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_real: Option<PathBuf>,
    /// 变更所属分组（核心配置 vs 技能包）。
    #[serde(default)]
    pub group: ChangeGroup,
    /// 是否为非 UTF-8 二进制文件。
    #[serde(default)]
    pub is_binary: bool,
}

impl FileChange {
    /// 便捷构造内联文本变更（自动填充 SHA-256 与字节数，默认归入 `ChangeGroup::Config`）。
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

    /// 变更前文件是否存在。
    pub fn existed_before(&self) -> bool {
        self.before.is_some() || self.before_sha256.is_some()
    }

    /// 变更后文件是否存在（`false` 表示删除）。
    pub fn exists_after(&self) -> bool {
        self.after.is_some() || self.after_sha256.is_some()
    }

    /// 变更类型：新建 / 更新 / 删除。
    pub fn kind(&self) -> ChangeKind {
        match (self.existed_before(), self.exists_after()) {
            (false, true) => ChangeKind::Create,
            (true, false) => ChangeKind::Delete,
            _ => ChangeKind::Update,
        }
    }

    /// 变更前真实字节的 SHA-256（内联文本优先现算以防结构体字段被篡改）。
    pub fn effective_before_sha256(&self) -> Option<String> {
        self.before
            .as_deref()
            .map(|s| sha256_hex(s.as_bytes()))
            .or_else(|| self.before_sha256.clone())
    }

    /// 变更后真实字节的 SHA-256（内联文本优先现算以防结构体字段被篡改）。
    pub fn effective_after_sha256(&self) -> Option<String> {
        self.after
            .as_deref()
            .map(|s| sha256_hex(s.as_bytes()))
            .or_else(|| self.after_sha256.clone())
    }

    /// 变更前字节大小。
    pub fn effective_before_bytes(&self) -> u64 {
        self.before
            .as_deref()
            .map_or(self.before_bytes, |s| s.len() as u64)
    }

    /// 变更后字节大小。
    pub fn effective_after_bytes(&self) -> u64 {
        self.after
            .as_deref()
            .map_or(self.after_bytes, |s| s.len() as u64)
    }

    /// 是否已完整携带内联前后文本（无需按需再读磁盘）。
    pub fn has_inline_diff(&self) -> bool {
        !self.is_binary
            && (!self.existed_before() || self.before.is_some())
            && (!self.exists_after() || self.after.is_some())
    }
}

/// 按技能聚合的变更摘要（供预览抽屉展示默认折叠的技能卡片）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillChangeSummary {
    /// 技能名称。
    pub skill: String,
    /// 是否为按需动态技能（位于 `zenpie-skills/.skills/<skill>/*`）。
    pub dynamic: bool,
    /// 整体变更类型：全部新建 → `Create`，全部删除 → `Delete`，其余 → `Update`。
    pub kind: ChangeKind,
    /// 变更文件数（不含 `.zenpie-managed.json`；若仅清单变动则记为 1）。
    pub file_count: usize,
    /// 变更前总字节数。
    pub total_before_bytes: u64,
    /// 变更后总字节数。
    pub total_after_bytes: u64,
    /// 该技能的内容文件在 `Preview::changes` 中的索引列表。
    pub change_indices: Vec<usize>,
    /// 该技能的 `.zenpie-managed.json` 在 `Preview::changes` 中的索引（若有）。
    pub manifest_change_index: Option<usize>,
}

/// 按需加载的单个变更文件前后内容（供预览抽屉展开某技能文件时计算逐行 Diff）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedFileDiff {
    /// 虚拟路径（与 `FileChange::path` 对应）。
    pub path: String,
    /// 变更前文本（`None` 表示文件不存在或为二进制）。
    pub before: Option<String>,
    /// 变更后文本（`None` 表示删除或为二进制）。
    pub after: Option<String>,
    /// 是否为非 UTF-8 二进制文件。
    pub is_binary: bool,
    /// 是否因单侧体积超过上限而截断。
    pub truncated: bool,
    /// 变更前原始字节数。
    pub before_bytes: u64,
    /// 变更后原始字节数。
    pub after_bytes: u64,
}

/// 确认框展示的预览。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// Agent 插件 id。
    pub agent: String,
    /// 有实际差异的文件（按写入顺序）。
    pub changes: Vec<FileChange>,
    /// 待写入或删除的系统钥匙串条目（落盘时先于文件执行）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keychain: Vec<KeychainChange>,
    /// 变更摘要：确认时必须原样回传。
    pub digest: String,
}

impl Preview {
    /// 无需落盘。
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.keychain.is_empty()
    }

    /// 使用规范化摘要算法重算并写入 `digest`（主要供测试与构造辅助使用）。
    #[must_use]
    pub fn with_computed_digest(mut self) -> Self {
        self.digest = digest_of(&self.changes, &self.keychain);
        self
    }

    /// 去掉钥匙串条目并重算摘要（无人值守的自动同步用：钥匙串写入可能弹授权框，只在用户手动同步时执行）。
    #[must_use]
    pub fn without_keychain(mut self) -> Self {
        self.keychain.clear();
        self.digest = digest_of(&self.changes, &self.keychain);
        self
    }

    /// 返回属于核心配置层（`ChangeGroup::Config`）的变更索引列表（按原顺序）。
    pub fn config_change_indices(&self) -> Vec<usize> {
        self.changes
            .iter()
            .enumerate()
            .filter_map(|(i, c)| matches!(c.group, ChangeGroup::Config).then_some(i))
            .collect()
    }

    /// 按技能聚合所有 `ChangeGroup::Skill` 条目，供抽屉展示默认折叠的技能摘要卡片（按首次出现顺序）。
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

    /// 估算本次同步变更后的总字节数。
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

/// 计算预览的规范化 SHA-256 确认摘要（覆盖每个文件的路径、真实字节哈希、字节数、源路径与钥匙串操作）。
pub(super) fn digest_of(changes: &[FileChange], keychain: &[KeychainChange]) -> String {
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
    let bytes = if keychain.is_empty() {
        serde_json::to_vec(&entries)
    } else {
        serde_json::to_vec(&(&entries, keychain))
    };
    sha256_hex(&bytes.unwrap_or_default())
}
