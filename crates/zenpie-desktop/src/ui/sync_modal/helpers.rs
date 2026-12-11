//! `SyncDiffModal` 的纯数据派生、文案格式化与路径去重辅助函数。

use std::collections::HashMap;

use gpui_kit::component::diff::DiffFile;
use gpui_kit::{AnyElement, BoxShadow, IntoElement, TestSupportExt};

use crate::agent_sync::AgentOwnershipMode;
use crate::demo::PendingChangeKind;
use crate::diff_util::{FileChangeKind, FileDiff, to_unified_patch};
use crate::ui::components::StatusTone;
use crate::ui::state::{DesktopModel, SyncDiffSession};

/// Proof Sheet 顶部语义变更摘要的单条记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticChangeRow {
    /// 对象或配置项名称（如 `"接管模式"`、`"默认模型"`、`"postgres-ro"`）。
    pub label: String,
    /// 面向用户的语义变更描述（如 `"合并接管"`、`"claude-opus-4-6"`、`"新增能力"`、`"移除能力"`）。
    pub detail: String,
    /// `detail` 是否使用等宽技术标识字体（如模型 ID）。
    pub detail_is_mono: bool,
    /// 语义状态色调（驱动前置 5px 状态圆点与可读文字色）。
    pub tone: StatusTone,
}

/// 返回同步确认按钮的正式中文文案（按 `DESIGN.md` Copy 规范使用“动词 + 对象”）。
pub const fn sync_confirm_button_label(is_unsync: bool, applying: bool) -> &'static str {
    if applying {
        "正在写入…"
    } else if is_unsync {
        "确认解绑还原"
    } else {
        "确认写入"
    }
}

/// 返回接管模式的规范中文短标签（与工作台严格统一，绝不将写入型模式误标为只读）。
pub const fn ownership_mode_display_label(mode: AgentOwnershipMode) -> &'static str {
    match mode {
        AgentOwnershipMode::FullTakeover => "完全接管",
        AgentOwnershipMode::Merge => "合并接管",
        AgentOwnershipMode::Private => "不接管",
    }
}

/// 返回单个文件变更形态的中文短标签。
pub const fn file_change_kind_label(kind: FileChangeKind) -> &'static str {
    match kind {
        FileChangeKind::Added => "新增",
        FileChangeKind::Modified => "修改",
        FileChangeKind::Deleted => "删除",
        FileChangeKind::Unchanged => "无变更",
    }
}

/// 生成 Diff 汇总文案（`N 个文件变更，+A / -D 行`）。
pub fn format_diff_summary(
    files_changed: usize,
    lines_added: usize,
    lines_removed: usize,
) -> String {
    format!("{files_changed} 个文件变更，+{lines_added} / -{lines_removed} 行")
}

/// 按目标文件扩展名推断折叠栏左侧格式标签（多种格式混合时返回 `"多格式"`，无边框纯等宽文本）。
pub fn detect_diff_format_label(files: &[FileDiff]) -> &'static str {
    fn single_file_format(path: &str) -> &'static str {
        let lower = path.trim().to_ascii_lowercase();
        if lower.ends_with(".json") || lower.ends_with(".jsonc") {
            "JSON"
        } else if lower.ends_with(".toml") {
            "TOML"
        } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
            "YAML"
        } else if lower.ends_with(".md") {
            "Markdown"
        } else {
            "DIFF"
        }
    }

    let mut labels = files.iter().map(|f| single_file_format(&f.path));
    let Some(first) = labels.next() else {
        return "DIFF";
    };
    if labels.all(|label| label == first) {
        first
    } else {
        "多格式"
    }
}

/// 提取单个文件页签展示用的紧凑路径尾段（保留最多两级目录，便于区分同名 `SKILL.md`）。
pub fn short_file_label(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return "未命名文件".to_string();
    }
    let parts: Vec<&str> = trimmed
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    match parts.len() {
        0 => trimmed.to_string(),
        1 => parts[0].to_string(),
        n => format!("{}/{}", parts[n - 2], parts[n - 1]),
    }
}

/// 对同级文件页签路径做上下文去重：
/// 1. 剥离全部文件共享的公共前导目录前缀；
/// 2. 若全部文件共享相同的尾部文件名（如全部为 `SKILL.md`）且各自存在父目录，剥离该重复尾文件名，
///    直接展示具区分度的父目录名；
/// 3. 对剩余路径取能唯一区分同级项的最短尾段，避免冗余路径挤占页签栏空间。
pub fn deduplicate_file_tab_labels(paths: &[&str]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    if paths.len() == 1 {
        return vec![short_file_label(paths[0])];
    }

    let mut segments: Vec<Vec<&str>> = paths
        .iter()
        .map(|p| {
            p.trim()
                .split(['/', '\\'])
                .filter(|s| !s.is_empty())
                .collect()
        })
        .collect();

    let min_len = segments.iter().map(Vec::len).min().unwrap_or(0);
    if min_len == 0 {
        return paths.iter().map(|p| short_file_label(p)).collect();
    }

    // 1. 剥离全部同级文件共享的前导目录前缀（至少为每个文件保留 1 段）
    let mut common_prefix = 0usize;
    while common_prefix + 1 < min_len {
        let candidate = segments[0][common_prefix];
        if segments.iter().all(|s| s[common_prefix] == candidate) {
            common_prefix += 1;
        } else {
            break;
        }
    }
    if common_prefix > 0 {
        for seg in &mut segments {
            seg.drain(..common_prefix);
        }
    }

    // 2. 若全部文件共享相同尾部文件名且均有父目录，则去掉重复尾文件名（如多个 `SKILL.md`）
    if let Some(last_name) = segments[0].last().copied()
        && segments
            .iter()
            .all(|s| s.len() >= 2 && s.last().copied() == Some(last_name))
    {
        for seg in &mut segments {
            seg.pop();
        }
    }

    // 3. 按最短可区分尾段生成标签，遇到重名冲突时逐级补足父目录段
    let mut take = vec![1usize; segments.len()];
    loop {
        let mut counts: HashMap<Vec<&str>, usize> = HashMap::with_capacity(segments.len());
        for (ix, seg) in segments.iter().enumerate() {
            let start = seg.len().saturating_sub(take[ix]);
            *counts.entry(seg[start..].to_vec()).or_insert(0) += 1;
        }
        let mut expanded = false;
        for (ix, seg) in segments.iter().enumerate() {
            let start = seg.len().saturating_sub(take[ix]);
            let key = &seg[start..];
            if counts.get(key).copied().unwrap_or(0) > 1 && take[ix] < seg.len() {
                take[ix] += 1;
                expanded = true;
            }
        }
        if !expanded {
            break;
        }
    }

    segments
        .iter()
        .enumerate()
        .map(|(ix, seg)| {
            if seg.is_empty() {
                "未命名文件".to_string()
            } else {
                let start = seg.len().saturating_sub(take[ix]);
                seg[start..].join("/")
            }
        })
        .collect()
}

/// 基于真实 [`DesktopModel`] 与 [`SyncDiffSession`] 派生 Proof Sheet 顶部的语义变更摘要列表。
pub fn build_semantic_changes(
    model: &DesktopModel,
    session: &SyncDiffSession,
) -> Vec<SemanticChangeRow> {
    let mut rows = Vec::new();
    let agent = model
        .find_agent(&session.plugin_id)
        .or_else(|| model.find_agent(&session.agent_id));

    if session.is_unsync {
        rows.push(SemanticChangeRow {
            label: "接管模式".to_string(),
            detail: "解除接管，移除 ZenPie 写入的配置".to_string(),
            detail_is_mono: false,
            tone: StatusTone::Err,
        });
        if let Some(diff) = session.diff.as_ref()
            && !diff.files.is_empty()
        {
            rows.push(SemanticChangeRow {
                label: "受影响文件".to_string(),
                detail: format!("{} 个配置文件", diff.files.len()),
                detail_is_mono: false,
                tone: StatusTone::Warn,
            });
        }
        return rows;
    }

    if let Some(agent) = agent {
        let synced_policy = model.synced_agent_policy(&agent.agent_id);
        let mode_changed = synced_policy.is_some_and(|synced| synced.mode != agent.policy.mode);
        let model_changed =
            synced_policy.is_some_and(|synced| synced.default_model != agent.policy.default_model);

        rows.push(SemanticChangeRow {
            label: "接管模式".to_string(),
            detail: ownership_mode_display_label(agent.policy.mode).to_string(),
            detail_is_mono: false,
            tone: if mode_changed {
                StatusTone::Warn
            } else {
                StatusTone::Neutral
            },
        });

        let active_model = agent
            .policy
            .default_model
            .as_deref()
            .or(model.router_config().default_route.as_deref());
        if let Some(model_slug) = active_model {
            rows.push(SemanticChangeRow {
                label: "默认模型".to_string(),
                detail: model_slug.to_string(),
                detail_is_mono: true,
                tone: if model_changed {
                    StatusTone::Warn
                } else {
                    StatusTone::Neutral
                },
            });
        }

        if agent.private_state.has_any_private() {
            let mut private_items: Vec<String> = Vec::new();
            private_items.extend(agent.private_state.private_mcp_names.iter().cloned());
            private_items.extend(agent.private_state.private_skill_names.iter().cloned());
            if agent.private_state.has_private_rules {
                private_items.push("AGENTS.md".to_string());
            }
            if !private_items.is_empty() {
                let joined = private_items.join("、");
                let (detail, tone) = match agent.policy.mode {
                    AgentOwnershipMode::FullTakeover => (
                        format!("完全接管覆盖（{joined}，写入前自动备份）"),
                        StatusTone::Warn,
                    ),
                    AgentOwnershipMode::Merge | AgentOwnershipMode::Private => {
                        (format!("保留不动（{joined}）"), StatusTone::Neutral)
                    }
                };
                rows.push(SemanticChangeRow {
                    label: "本机既有配置".to_string(),
                    detail,
                    detail_is_mono: false,
                    tone,
                });
            }
        }
    }

    for change in model
        .pending_assignments()
        .iter()
        .filter(|p| p.agent_id == session.agent_id)
    {
        let label = model
            .find_matrix_row_by_id(&change.tool_id)
            .map(|r| r.assignment.label.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(change.tool_id.as_str())
            .to_string();
        let (detail, tone) = match change.kind {
            PendingChangeKind::Write => ("新增能力", StatusTone::Live),
            PendingChangeKind::Remove => ("移除能力", StatusTone::Err),
        };
        rows.push(SemanticChangeRow {
            label,
            detail: detail.to_string(),
            detail_is_mono: false,
            tone,
        });
    }

    if rows.is_empty()
        && let Some(diff) = session.diff.as_ref()
        && diff.summary.files_changed > 0
    {
        rows.push(SemanticChangeRow {
            label: "配置文件".to_string(),
            detail: format!("{} 个文件变更", diff.summary.files_changed),
            detail_is_mono: false,
            tone: StatusTone::Neutral,
        });
    }

    rows
}

/// 将当前会话（及可选单文件筛选）转换为 `gpui_kit::component::diff::DiffFile` 列表。
pub(super) fn build_diff_files(
    session: &SyncDiffSession,
    selected_path: Option<&str>,
) -> Vec<DiffFile> {
    let Some(diff) = session.diff.as_ref() else {
        return Vec::new();
    };
    let visible_files: Vec<&FileDiff> = match selected_path {
        Some(target) => {
            let matched: Vec<&FileDiff> = diff.files.iter().filter(|f| f.path == target).collect();
            if matched.is_empty() {
                diff.files.iter().collect()
            } else {
                matched
            }
        }
        None => diff.files.iter().collect(),
    };

    let mut out = Vec::with_capacity(visible_files.len());
    for file in visible_files {
        let patch = session
            .preview
            .as_ref()
            .and_then(|preview| preview.changes.iter().find(|c| c.path == file.path))
            .map(|change| {
                to_unified_patch(
                    &change.path,
                    change.before.as_deref().unwrap_or(""),
                    change.after.as_deref().unwrap_or(""),
                )
            })
            .unwrap_or_else(|| file.to_unified_string());
        if patch.trim().is_empty() {
            continue;
        }
        if let Ok(parsed) = DiffFile::parse(&patch) {
            out.extend(parsed);
        }
    }
    out
}

#[inline]
pub(super) fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
    let factor = strength.clamp(0.0, 1.0);
    shadows
        .iter()
        .cloned()
        .map(|mut s| {
            s.color.a *= factor;
            s
        })
        .collect()
}

#[inline]
pub(super) fn maybe_test_target<E: TestSupportExt + IntoElement>(
    el: E,
    enabled: bool,
) -> AnyElement {
    if enabled {
        el.test_support().into_any_element()
    } else {
        el.into_any_element()
    }
}
