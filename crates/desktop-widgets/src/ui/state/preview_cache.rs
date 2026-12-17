use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use zenpie_agent::{
    ChangeGroup, ChangeKind, DYNAMIC_SKILLS_ROUTER_NAME, FileChange, LoadedFileDiff, Preview,
};
use super::helpers::{DiffKind, DiffLine, format_bytes, unified_diff_lines};
use crate::session::AgentPreviewIntent;

pub type SkillBundleKey = (String, bool);


pub const DIFF_PREVIEW_COLLAPSED_LINES: usize = 80;


pub const DIFF_PREVIEW_EXPANDED_MAX_LINES: usize = 2_000;


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFileDiff {
    pub lines: Vec<DiffLine>,
    pub is_binary: bool,
    pub truncated: bool,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub added_count: usize,
    pub removed_count: usize,
}

impl CachedFileDiff {
    pub fn from_texts(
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

    pub fn binary(before_bytes: u64, after_bytes: u64) -> Self {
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


#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FileDiffLoadState {
    #[default]
    NotLoaded,
    Loading,
    Ready(CachedFileDiff),
    Error(String),
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPreviewItem {
    pub change_index: usize,
    pub path: String,
    pub kind: ChangeKind,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub diff: FileDiffLoadState,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFilePreviewItem {
    pub change_index: usize,
    pub path: String,
    pub rel_path: String,
    pub kind: ChangeKind,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub is_binary: bool,
    pub has_inline_diff: bool,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillBundlePreviewItem {
    pub key: SkillBundleKey,
    pub skill: String,
    pub dynamic: bool,
    pub kind: ChangeKind,
    pub file_count: usize,
    pub total_before_bytes: u64,
    pub total_after_bytes: u64,
    pub files: Vec<SkillFilePreviewItem>,
}


#[derive(Debug, Clone)]
pub struct AgentPreviewState {
    pub plugin_id: String,
    pub intent: AgentPreviewIntent,
    pub reloading: bool,
    pub preview: Arc<Preview>,
    pub config_items: Vec<ConfigPreviewItem>,
    pub skill_bundles: Vec<SkillBundlePreviewItem>,
    pub expanded_skills: BTreeSet<SkillBundleKey>,
    pub expanded_files: BTreeSet<String>,
    pub full_diff_paths: BTreeSet<String>,
    pub skill_file_diffs: BTreeMap<String, FileDiffLoadState>,
}

impl AgentPreviewState {
    
    pub fn new(plugin_id: String, preview: Preview) -> Self {
        Self::with_intent(plugin_id, preview, AgentPreviewIntent::default())
    }

    
    pub fn with_intent(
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

    pub fn is_empty(&self) -> bool {
        self.preview.is_empty()
    }

    pub fn total_skill_file_count(&self) -> usize {
        self.skill_bundles.iter().map(|b| b.file_count).sum()
    }

    pub fn any_skill_expanded(&self) -> bool {
        !self.expanded_skills.is_empty()
    }

    pub fn toggle_skill(&mut self, key: &SkillBundleKey) {
        if !self.expanded_skills.remove(key) {
            self.expanded_skills.insert(key.clone());
        }
    }

    pub fn set_all_skills_expanded(&mut self, expanded: bool) {
        if expanded {
            for b in &self.skill_bundles {
                self.expanded_skills.insert(b.key.clone());
            }
        } else {
            self.expanded_skills.clear();
        }
    }

    
    
    
    pub fn toggle_skill_file(&mut self, path: &str) -> Option<(String, FileChange)> {
        if self.expanded_files.remove(path) {
            return None;
        }
        self.expanded_files.insert(path.to_string());
        self.ensure_skill_file_diff(path, false)
    }

    
    pub fn retry_file_diff(&mut self, path: &str) -> Option<(String, FileChange)> {
        if let Some(cfg) = self.config_items.iter_mut().find(|c| c.path == path) {
            let ch = self.preview.changes.get(cfg.change_index)?.clone();
            cfg.diff = FileDiffLoadState::Loading;
            return Some((self.preview.digest.clone(), ch));
        }
        self.expanded_files.insert(path.to_string());
        self.ensure_skill_file_diff(path, true)
    }

    
    pub fn request_config_file_diff(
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

    pub fn ensure_skill_file_diff(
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

    
    pub fn toggle_full_diff(&mut self, path: &str) {
        if !self.full_diff_paths.remove(path) {
            self.full_diff_paths.insert(path.to_string());
        }
    }

    
    pub fn apply_loaded_file_diff(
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

    pub fn diff_state_for_skill_file(
        &self,
        path: &str,
    ) -> Option<&FileDiffLoadState> {
        self.skill_file_diffs.get(path)
    }
}


pub fn format_change_size_summary(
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
