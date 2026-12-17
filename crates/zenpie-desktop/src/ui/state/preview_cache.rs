//! 缓存化的 AI 工具同步变更预览状态机：
//! - 核心配置层（`ChangeGroup::Config`）在预览就绪时预计算并缓存逐行 Diff，渲染帧零重复计算；
//! - 受管技能层（`ChangeGroup::Skill`）按技能聚合为默认折叠的摘要卡片，用户点击展开具体文件时
//!   按需计算内联 Diff 或触发后台 `LoadAgentPreviewFileDiff` 异步加载并缓存。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use zenpie_agent::{
    ChangeGroup, ChangeKind, DYNAMIC_SKILLS_ROUTER_NAME, FileChange, LoadedFileDiff, Preview,
};

use super::helpers::{DiffKind, DiffLine, format_bytes, unified_diff_lines};
use crate::session::AgentPreviewIntent;

/// 技能卡片的唯一键：`(skill_name, is_dynamic)`，避免同名静态与动态技能互相冲突。
pub(in crate::ui) type SkillBundleKey = (String, bool);

/// 逐行 Diff 默认折叠展示的最大行数。
pub(in crate::ui) const DIFF_PREVIEW_COLLAPSED_LINES: usize = 80;

/// 用户主动点选「展开更多」时的安全渲染上限，防止单文件数万行阻塞 60fps 帧率。
pub(in crate::ui) const DIFF_PREVIEW_EXPANDED_MAX_LINES: usize = 2_000;

/// 预计算并缓存的单文件逐行 Diff 数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct CachedFileDiff {
    pub(in crate::ui) lines: Vec<DiffLine>,
    pub(in crate::ui) is_binary: bool,
    pub(in crate::ui) truncated: bool,
    pub(in crate::ui) before_bytes: u64,
    pub(in crate::ui) after_bytes: u64,
    pub(in crate::ui) added_count: usize,
    pub(in crate::ui) removed_count: usize,
}

impl CachedFileDiff {
    pub(in crate::ui) fn from_texts(
        before: Option<&str>,
        after: Option<&str>,
        before_bytes: u64,
        after_bytes: u64,
        truncated: bool,
    ) -> Self {
        let lines = unified_diff_lines(before, after);
        let mut added_count = 0usize;
        let mut removed_count = 0usize;
        for line in &lines {
            match line.kind {
                DiffKind::Added => added_count += 1,
                DiffKind::Removed => removed_count += 1,
                DiffKind::Context => {}
            }
        }
        Self {
            lines,
            is_binary: false,
            truncated,
            before_bytes,
            after_bytes,
            added_count,
            removed_count,
        }
    }

    pub(in crate::ui) fn binary(before_bytes: u64, after_bytes: u64) -> Self {
        Self {
            lines: Vec::new(),
            is_binary: true,
            truncated: false,
            before_bytes,
            after_bytes,
            added_count: 0,
            removed_count: 0,
        }
    }
}

/// 单个文件的逐行 Diff 加载状态机。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in crate::ui) enum FileDiffLoadState {
    #[default]
    NotLoaded,
    Loading,
    Ready(CachedFileDiff),
    Error(String),
}

/// 核心配置层（默认展开）单文件预览项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct ConfigPreviewItem {
    pub(in crate::ui) change_index: usize,
    pub(in crate::ui) path: String,
    pub(in crate::ui) kind: ChangeKind,
    pub(in crate::ui) before_bytes: u64,
    pub(in crate::ui) after_bytes: u64,
    pub(in crate::ui) diff: FileDiffLoadState,
}

/// 受管技能包内的单个变更文件条目（展开技能卡片后展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct SkillFilePreviewItem {
    pub(in crate::ui) change_index: usize,
    pub(in crate::ui) path: String,
    pub(in crate::ui) rel_path: String,
    pub(in crate::ui) kind: ChangeKind,
    pub(in crate::ui) before_bytes: u64,
    pub(in crate::ui) after_bytes: u64,
    pub(in crate::ui) is_binary: bool,
    pub(in crate::ui) has_inline_diff: bool,
}

/// 按技能聚合的折叠摘要卡片数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct SkillBundlePreviewItem {
    pub(in crate::ui) key: SkillBundleKey,
    pub(in crate::ui) skill: String,
    pub(in crate::ui) dynamic: bool,
    pub(in crate::ui) kind: ChangeKind,
    pub(in crate::ui) file_count: usize,
    pub(in crate::ui) total_before_bytes: u64,
    pub(in crate::ui) total_after_bytes: u64,
    pub(in crate::ui) files: Vec<SkillFilePreviewItem>,
}

/// `AI 工具 · 预览变更` 抽屉的完整缓存状态。
#[derive(Debug, Clone)]
pub(in crate::ui) struct AgentPreviewState {
    pub(in crate::ui) plugin_id: String,
    pub(in crate::ui) intent: AgentPreviewIntent,
    pub(in crate::ui) reloading: bool,
    pub(in crate::ui) preview: Arc<Preview>,
    pub(in crate::ui) config_items: Vec<ConfigPreviewItem>,
    pub(in crate::ui) skill_bundles: Vec<SkillBundlePreviewItem>,
    pub(in crate::ui) expanded_skills: BTreeSet<SkillBundleKey>,
    pub(in crate::ui) expanded_files: BTreeSet<String>,
    pub(in crate::ui) full_diff_paths: BTreeSet<String>,
    pub(in crate::ui) skill_file_diffs: BTreeMap<String, FileDiffLoadState>,
}

impl AgentPreviewState {
    /// 从轻量 [`Preview`] 构建分层缓存视图：只为核心配置层预计算逐行 Diff，受管技能零计算开销。
    #[cfg(test)]
    pub(in crate::ui) fn new(plugin_id: String, preview: Preview) -> Self {
        Self::with_intent(plugin_id, preview, AgentPreviewIntent::default())
    }

    /// 携带显式预览意图（开始接管 / 常规同步 / 停止接管）构建分层缓存视图。
    pub(in crate::ui) fn with_intent(
        plugin_id: String,
        preview: Preview,
        intent: AgentPreviewIntent,
    ) -> Self {
        let mut config_items = Vec::new();
        for idx in preview.config_change_indices() {
            let ch = &preview.changes[idx];
            let before_bytes = ch.effective_before_bytes();
            let after_bytes = ch.effective_after_bytes();
            let diff = if ch.is_binary {
                FileDiffLoadState::Ready(CachedFileDiff::binary(before_bytes, after_bytes))
            } else if ch.has_inline_diff() {
                FileDiffLoadState::Ready(CachedFileDiff::from_texts(
                    ch.before.as_deref(),
                    ch.after.as_deref(),
                    before_bytes,
                    after_bytes,
                    false,
                ))
            } else {
                FileDiffLoadState::NotLoaded
            };
            config_items.push(ConfigPreviewItem {
                change_index: idx,
                path: ch.path.clone(),
                kind: ch.kind(),
                before_bytes,
                after_bytes,
                diff,
            });
        }

        let raw_summaries = preview.skill_summaries();
        let has_other_changes = !config_items.is_empty()
            || raw_summaries.iter().any(|s| {
                !(s.skill == DYNAMIC_SKILLS_ROUTER_NAME && s.dynamic && s.change_indices.is_empty())
            });

        let mut skill_bundles = Vec::with_capacity(raw_summaries.len());
        for summary in raw_summaries {
            // 动态技能路由自身的 `.zenpie-managed.json` 跟踪清单在存在其他实际变更时不单独占一张技能卡，
            // 避免「20 个技能」被展示成「21 个技能」；若整个预览仅该清单变动则保留展示。
            let is_router_manifest_only = summary.skill == DYNAMIC_SKILLS_ROUTER_NAME
                && summary.dynamic
                && summary.change_indices.is_empty();
            if is_router_manifest_only && has_other_changes {
                continue;
            }

            let file_indices: Vec<usize> = if !summary.change_indices.is_empty() {
                summary.change_indices.clone()
            } else {
                summary.manifest_change_index.into_iter().collect()
            };

            let mut files = Vec::with_capacity(file_indices.len());
            for idx in file_indices {
                let ch = &preview.changes[idx];
                let rel_path = match &ch.group {
                    ChangeGroup::Skill { rel_path, .. } if !rel_path.is_empty() => rel_path.clone(),
                    _ => ch.path.clone(),
                };
                files.push(SkillFilePreviewItem {
                    change_index: idx,
                    path: ch.path.clone(),
                    rel_path,
                    kind: ch.kind(),
                    before_bytes: ch.effective_before_bytes(),
                    after_bytes: ch.effective_after_bytes(),
                    is_binary: ch.is_binary,
                    has_inline_diff: ch.has_inline_diff(),
                });
            }

            skill_bundles.push(SkillBundlePreviewItem {
                key: (summary.skill.clone(), summary.dynamic),
                skill: summary.skill,
                dynamic: summary.dynamic,
                kind: summary.kind,
                file_count: summary.file_count,
                total_before_bytes: summary.total_before_bytes,
                total_after_bytes: summary.total_after_bytes,
                files,
            });
        }

        Self {
            plugin_id,
            intent,
            reloading: false,
            preview: Arc::new(preview),
            config_items,
            skill_bundles,
            expanded_skills: BTreeSet::new(),
            expanded_files: BTreeSet::new(),
            full_diff_paths: BTreeSet::new(),
            skill_file_diffs: BTreeMap::new(),
        }
    }

    pub(in crate::ui) fn is_empty(&self) -> bool {
        self.preview.is_empty()
    }

    pub(in crate::ui) fn total_skill_file_count(&self) -> usize {
        self.skill_bundles.iter().map(|b| b.file_count).sum()
    }

    pub(in crate::ui) fn any_skill_expanded(&self) -> bool {
        !self.expanded_skills.is_empty()
    }

    pub(in crate::ui) fn toggle_skill(&mut self, key: &SkillBundleKey) {
        if !self.expanded_skills.remove(key) {
            self.expanded_skills.insert(key.clone());
        }
    }

    pub(in crate::ui) fn set_all_skills_expanded(&mut self, expanded: bool) {
        if expanded {
            for b in &self.skill_bundles {
                self.expanded_skills.insert(b.key.clone());
            }
        } else {
            self.expanded_skills.clear();
        }
    }

    /// 切换某个技能文件的展开态。
    /// - 若展开且尚未缓存 Diff：内联/二进制文件当场计算并缓存；磁盘引用文件转为 `Loading` 并返回后台加载请求。
    /// - 收起时保留已缓存 Diff，二次展开零 I/O 瞬开。
    pub(in crate::ui) fn toggle_skill_file(&mut self, path: &str) -> Option<(String, FileChange)> {
        if self.expanded_files.remove(path) {
            return None;
        }
        self.expanded_files.insert(path.to_string());
        self.ensure_skill_file_diff(path, false)
    }

    /// 重试加载某个失败的技能文件或未内联配置文件 Diff。
    pub(in crate::ui) fn retry_file_diff(&mut self, path: &str) -> Option<(String, FileChange)> {
        if let Some(cfg) = self.config_items.iter_mut().find(|c| c.path == path) {
            let ch = self.preview.changes.get(cfg.change_index)?.clone();
            cfg.diff = FileDiffLoadState::Loading;
            return Some((self.preview.digest.clone(), ch));
        }
        self.expanded_files.insert(path.to_string());
        self.ensure_skill_file_diff(path, true)
    }

    /// 为未内联的核心配置项触发按需加载（防御性兜底）。
    pub(in crate::ui) fn request_config_file_diff(
        &mut self,
        path: &str,
    ) -> Option<(String, FileChange)> {
        let cfg = self.config_items.iter_mut().find(|c| c.path == path)?;
        if matches!(
            cfg.diff,
            FileDiffLoadState::Ready(_) | FileDiffLoadState::Loading
        ) {
            return None;
        }
        let ch = self.preview.changes.get(cfg.change_index)?.clone();
        cfg.diff = FileDiffLoadState::Loading;
        Some((self.preview.digest.clone(), ch))
    }

    fn ensure_skill_file_diff(
        &mut self,
        path: &str,
        force_retry: bool,
    ) -> Option<(String, FileChange)> {
        if !force_retry
            && matches!(
                self.skill_file_diffs.get(path),
                Some(FileDiffLoadState::Ready(_) | FileDiffLoadState::Loading)
            )
        {
            return None;
        }
        let ch = self.preview.changes.iter().find(|c| c.path == path)?;
        let before_bytes = ch.effective_before_bytes();
        let after_bytes = ch.effective_after_bytes();
        if ch.is_binary {
            self.skill_file_diffs.insert(
                path.to_string(),
                FileDiffLoadState::Ready(CachedFileDiff::binary(before_bytes, after_bytes)),
            );
            return None;
        }
        if ch.has_inline_diff() {
            let cached = CachedFileDiff::from_texts(
                ch.before.as_deref(),
                ch.after.as_deref(),
                before_bytes,
                after_bytes,
                false,
            );
            self.skill_file_diffs
                .insert(path.to_string(), FileDiffLoadState::Ready(cached));
            return None;
        }
        self.skill_file_diffs
            .insert(path.to_string(), FileDiffLoadState::Loading);
        Some((self.preview.digest.clone(), ch.clone()))
    }

    /// 切换单个文件是否展开前 80 行之后的其余内容。
    pub(in crate::ui) fn toggle_full_diff(&mut self, path: &str) {
        if !self.full_diff_paths.remove(path) {
            self.full_diff_paths.insert(path.to_string());
        }
    }

    /// 写入后台 `Update::AgentPreviewFileDiff` 返回结果（按 `digest` 过滤过期响应）。
    pub(in crate::ui) fn apply_loaded_file_diff(
        &mut self,
        digest: &str,
        path: &str,
        result: Result<LoadedFileDiff, String>,
    ) -> bool {
        if self.preview.digest != digest {
            return false;
        }
        let next_state = match result {
            Ok(loaded) => {
                if loaded.is_binary {
                    FileDiffLoadState::Ready(CachedFileDiff::binary(
                        loaded.before_bytes,
                        loaded.after_bytes,
                    ))
                } else {
                    FileDiffLoadState::Ready(CachedFileDiff::from_texts(
                        loaded.before.as_deref(),
                        loaded.after.as_deref(),
                        loaded.before_bytes,
                        loaded.after_bytes,
                        loaded.truncated,
                    ))
                }
            }
            Err(err) => FileDiffLoadState::Error(err),
        };
        if let Some(cfg) = self.config_items.iter_mut().find(|c| c.path == path) {
            cfg.diff = next_state.clone();
        }
        self.skill_file_diffs.insert(path.to_string(), next_state);
        true
    }

    pub(in crate::ui) fn diff_state_for_skill_file(
        &self,
        path: &str,
    ) -> Option<&FileDiffLoadState> {
        self.skill_file_diffs.get(path)
    }
}

/// 格式化文件或技能包的体积变化摘要（例如 `48.2 KiB`、`12.0 KiB → 18.4 KiB`、`释放 24.5 KiB`）。
pub(in crate::ui) fn format_change_size_summary(
    kind: ChangeKind,
    before_bytes: u64,
    after_bytes: u64,
) -> String {
    match kind {
        ChangeKind::Create => format_bytes(after_bytes),
        ChangeKind::Delete => format!("释放 {}", format_bytes(before_bytes)),
        ChangeKind::Update => {
            if before_bytes == after_bytes {
                format_bytes(after_bytes)
            } else {
                format!(
                    "{} → {}",
                    format_bytes(before_bytes),
                    format_bytes(after_bytes)
                )
            }
        }
    }
}
