//! 同步配置行级 Diff 确认面板（Sync Proof Sheet，`SyncDiffModal`）。
//!
//! 遵循 `DESIGN.md` Overlays / Diff / Last-Resort Truncation / Fixed Position 规范与
//! `crates/desktop/AGENTS.md` 最小侵入落盘约束：
//! - 采用 468px 右侧滑出式 Proof Sheet，叠在 `scrim` 遮罩层之上（浅色 `0.28` / 深色 `0.45`），
//!   内置 `240ms ease-drawer` 入场动画并严格遵循系统 `reduce_motion` 设置；
//! - 使用 `gpui_kit::base::FocusTrapElement` 原生焦点陷阱约束 Tab 焦点环，并保留 `Esc` 关闭
//!   与关闭后焦点归还（写入进行中锁定不可关闭）；
//! - 顶部先展示人类可读的语义变更摘要（接管模式、默认模型、能力新增/移除变更），
//!   下方提供可折叠的虚拟化统一 Diff（由 `gpui_kit::component::diff::Diff` + `DiffState` 驱动，
//!   `DiffMode::Unified` + `DiffChangeIndicator::Bars` 语义色竖条，原生支持文本选择与复制）；
//! - 多文件页签采用单行横向滚动条 + 按需边缘渐变渐隐遮罩 + 溢出翻页箭头，并按同级路径去重
//!   共享父目录与重复尾文件名；
//! - 内凹 `bench` 底栏提供「还原接入前快照」幽灵按钮（存在快照时直连 `store.rollback_agent_sync`）、
//!   「取消」与固定宽度「确认写入」主按钮；
//! - 严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{
    FocusTrapElement as _, InteractiveElementExt as _, Presence, ScrollableMask, Transition,
    transition,
};
use gpui_kit::component::diff::{
    Diff, DiffChangeIndicator, DiffFile, DiffHunkSeparator, DiffMode, DiffState,
};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, BoxShadow, ClickEvent, ElementId, Entity, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div, linear_color_stop,
    linear_gradient, point, px, svg,
};

use crate::agent_sync::AgentOwnershipMode;
use crate::demo::PendingChangeKind;
use crate::diff_util::{
    DEFAULT_CONTEXT_LINES, FileChangeKind, FileDiff, PreviewDiff, to_unified_patch,
};
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, StatusTone, ZpButton, opacity_leads_motion};
use crate::ui::state::{DesktopModel, DesktopStore, DirtyAgentSummary, SyncDiffSession};

type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// 文件页签横向翻页按钮每次点击的滚动步长（像素）。
const FILE_TABS_SCROLL_STEP_PX: f32 = 148.0;

/// 顶部语义变更摘要在原文 Diff 展开时的最大高度（避免多条能力变更挤占 Diff 视口）。
const SEMANTIC_SUMMARY_MAX_HEIGHT_PX: f32 = 200.0;

/// 多文件页签的横向滚动与首帧探测状态（按模态 ID 持久缓存）。
struct FileTabsScrollState {
    handle: ScrollHandle,
    primed_key: SharedString,
}

#[inline]
fn maybe_test_target<E: gpui_kit::TestSupportExt + IntoElement>(
    el: E,
    enabled: bool,
) -> AnyElement {
    if enabled {
        el.test_support().into_any_element()
    } else {
        el.into_any_element()
    }
}

/// 模态按帧复用的内部状态句柄集合（避免渲染辅助方法参数膨胀）。
struct SyncModalViewHandles {
    selected_file: Entity<Option<String>>,
    raw_expanded: Entity<bool>,
    tabs_scroll: Entity<FileTabsScrollState>,
    diff_state: Entity<DiffState>,
}

/// 关闭退场期（`Presence::Exiting`）保留的末帧内容快照，确保滑出期间展示真实内容而非空白方框。
#[derive(Clone)]
struct SyncModalRenderSnapshot {
    session: SyncDiffSession,
    semantic_rows: Vec<SemanticChangeRow>,
    agent_config_path: Option<String>,
    has_snapshot: bool,
    dirty_agents: Vec<DirtyAgentSummary>,
}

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

/// 按主目标文件扩展名推断折叠栏左侧格式标签（无边框纯等宽文本）。
pub fn detect_diff_format_label(files: &[FileDiff]) -> &'static str {
    let Some(first) = files.first() else {
        return "DIFF";
    };
    let lower = first.path.trim().to_ascii_lowercase();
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
fn build_diff_files(session: &SyncDiffSession, selected_path: Option<&str>) -> Vec<DiffFile> {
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
fn scale_shadows(shadows: &[BoxShadow], strength: f32) -> Vec<BoxShadow> {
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

/// 渲染 `gpui_kit::component::diff::Diff` 的单文件标题栏（与抽屉 24px 右边距对齐）。
fn render_diff_file_header(
    modal_id: &ElementId,
    file: &DiffFile,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let full_path = file.path().clone();
    h_flex()
        .w_full()
        .min_w_0()
        .pr(tokens.spacing.md)
        .py(tokens.spacing.xxs)
        .items_center()
        .justify_between()
        .gap(tokens.spacing.sm)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(tokens.spacing.xs)
                .child(
                    Icon::new(IconName::FileText)
                        .size(px_to_rems(12.0))
                        .text_color(c.ink_3),
                )
                .child(
                    OverflowTooltipText::new(
                        (
                            modal_id.clone(),
                            SharedString::from(format!("diff-path:{}", full_path)),
                        ),
                        full_path,
                    )
                    .role(tokens.typography.mono)
                    .color(c.ink_2)
                    .flex_1(),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(tokens.spacing.xs)
                .whitespace_nowrap()
                .zp_text(tokens.typography.mono, &fonts)
                .zp_tabular_nums()
                .child(
                    div()
                        .text_color(c.diff_add_fg)
                        .child(format!("+{}", file.additions())),
                )
                .child(div().text_color(c.ink_4).child("/"))
                .child(
                    div()
                        .text_color(c.diff_del_fg)
                        .child(format!("-{}", file.deletions())),
                ),
        )
}

/// 同步配置 Proof Sheet 确认面板（当 `store.model().sync_diff_modal` 为 `Some` 时自右侧滑出并叠于 `scrim` 之上）。
#[derive(IntoElement)]
pub struct SyncDiffModal {
    id: ElementId,
    store: Entity<DesktopStore>,
    on_dismiss: Option<DismissCallback>,
}

impl SyncDiffModal {
    /// 创建绑定至 [`DesktopStore`] 的同步 Diff Proof Sheet。
    pub fn new(store: &Entity<DesktopStore>) -> Self {
        Self {
            id: ElementId::from("sync-diff-modal"),
            store: store.clone(),
            on_dismiss: None,
        }
    }

    /// 覆盖默认稳定 `ElementId`。
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// 注册面板关闭后的额外回调（如由父视图将焦点归还触发控件）。
    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }

    fn dismiss(
        store: &Entity<DesktopStore>,
        on_dismiss: &Option<DismissCallback>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let is_applying = store
            .read(cx)
            .model()
            .sync_diff_modal
            .as_ref()
            .is_some_and(|s| s.applying);
        if is_applying {
            return;
        }
        store.update(cx, |s, cx| {
            s.reset_sync_drift_decisions(cx);
            s.close_sync_diff_modal(cx);
        });
        if let Some(cb) = on_dismiss {
            cb(window, cx);
        }
    }

    fn render_semantic_summary(
        modal_id: &ElementId,
        rows: &[SemanticChangeRow],
        cap_height: bool,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let list = v_flex()
            .w_full()
            .bg(c.slab)
            .children(rows.iter().enumerate().map(|(ix, row)| {
                let (dot_color, detail_color) = match row.tone {
                    StatusTone::Live => (c.live, c.live_fg),
                    StatusTone::Warn => (c.warn, c.ink_2),
                    StatusTone::Err => (c.err, c.err_fg),
                    StatusTone::Neutral => (c.ink_3, c.ink_2),
                };
                let detail_role = if row.detail_is_mono {
                    tokens.typography.mono
                } else {
                    tokens.typography.control
                };

                h_flex()
                    .id((modal_id.clone(), SharedString::from(format!("sem-{ix}"))))
                    .w_full()
                    .min_h(tokens.height.dense_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .flex_shrink_0()
                                    .rounded(tokens.radius.full)
                                    .bg(dot_color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child(row.label.clone()),
                            ),
                    )
                    .child(
                        OverflowTooltipText::new(
                            (
                                modal_id.clone(),
                                SharedString::from(format!("sem-detail-{ix}")),
                            ),
                            row.detail.clone(),
                        )
                        .role(detail_role)
                        .color(detail_color)
                        .tabular_nums(true)
                        .max_w(px_to_rems(220.0))
                        .flex_shrink_0(),
                    )
            }));

        div()
            .id((modal_id.clone(), "semantic-summary"))
            .test_support()
            .w_full()
            .flex_shrink_0()
            .bg(c.slab)
            .child(if cap_height && rows.len() > 4 {
                list.max_h(px_to_rems(SEMANTIC_SUMMARY_MAX_HEIGHT_PX))
                    .overflow_y_scrollbar()
                    .id((modal_id.clone(), "semantic-summary-scroll"))
                    .into_any_element()
            } else {
                list.into_any_element()
            })
    }

    fn render_file_tabs(
        modal_id: &ElementId,
        session_key: &SharedString,
        files: &[FileDiff],
        selected_path: &Option<String>,
        handles: &SyncModalViewHandles,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let reduced_motion = cx.reduce_motion();
        let view_id = window.current_view();
        let selected_state = handles.selected_file.clone();
        let tabs_scroll = &handles.tabs_scroll;

        let (handle, needs_prime) = {
            let s = tabs_scroll.read(cx);
            (s.handle.clone(), s.primed_key != *session_key)
        };
        if needs_prime {
            handle.set_offset(point(px(0.0), px(0.0)));
            tabs_scroll.update(cx, |s, _| {
                s.primed_key = session_key.clone();
            });
            window.on_next_frame(move |_, cx| cx.notify(view_id));
        }

        let max_x = handle.max_offset().x;
        let offset_x = handle.offset().x;
        let overflowing = max_x > px(1.0);
        let has_left = overflowing && offset_x < px(-1.0);
        let has_right = overflowing && offset_x > px(1.0) - max_x;

        let fade_duration = if reduced_motion {
            Duration::ZERO
        } else {
            tokens.motion.hover
        };
        let left_fade = transition(
            (modal_id.clone(), "file-tabs-fade-left"),
            if has_left { 1.0_f32 } else { 0.0_f32 },
            Transition::new(fade_duration).easing(tokens.motion.gpui_ease_out()),
            window,
            cx,
        );
        let right_fade = transition(
            (modal_id.clone(), "file-tabs-fade-right"),
            if has_right { 1.0_f32 } else { 0.0_f32 },
            Transition::new(fade_duration).easing(tokens.motion.gpui_ease_out()),
            window,
            cx,
        );

        let all_paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let dedup_labels = deduplicate_file_tab_labels(&all_paths);

        let all_active = selected_path.is_none();
        let all_state = selected_state.clone();
        let all_tab = div()
            .id((modal_id.clone(), "tab-all"))
            .test_support()
            .relative()
            .flex_shrink_0()
            .h(tokens.height.control)
            .px(tokens.spacing.xs)
            .flex()
            .items_center()
            .gap(tokens.spacing.xs)
            .whitespace_nowrap()
            .text_color(if all_active { c.ink } else { c.ink_3 })
            .zp_text(tokens.typography.control, &fonts)
            .hover(move |s| s.text_color(if all_active { c.ink } else { c.ink_2 }))
            .on_click(move |_, _, cx| {
                all_state.update(cx, |slot, cx| {
                    if slot.is_some() {
                        *slot = None;
                        cx.notify();
                    }
                });
            })
            .child("全部文件")
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(files.len().to_string()),
            )
            .when(all_active, |this| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(tokens.layout.underline_height)
                        .bg(c.ink),
                )
            });

        let scroll_row = h_flex()
            .id((modal_id.clone(), "file-tabs-strip"))
            .w_full()
            .min_w_0()
            .gap(tokens.spacing.md)
            .items_center()
            .overflow_x_scroll()
            .lock_scroll_axis()
            .track_scroll(&handle)
            .on_scroll(move |_, _, cx| cx.notify(view_id))
            .child(all_tab)
            .children(files.iter().zip(dedup_labels).map(|(file, tab_label)| {
                let path_key = file.path.clone();
                let is_active = selected_path.as_deref() == Some(file.path.as_str());
                let state_handle = selected_state.clone();
                let full_tip = SharedString::from(file.path.clone());

                let tab_group = SharedString::from(format!("sync-tab:{}", file.path));

                div()
                    .id((
                        modal_id.clone(),
                        SharedString::from(format!("tab:{}", file.path)),
                    ))
                    .group(tab_group.clone())
                    .test_support()
                    .relative()
                    .flex_shrink_0()
                    .max_w(px_to_rems(184.0))
                    .h(tokens.height.control)
                    .px(tokens.spacing.xs)
                    .flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .whitespace_nowrap()
                    .on_click(move |_, _, cx| {
                        state_handle.update(cx, |slot, cx| {
                            *slot = Some(path_key.clone());
                            cx.notify();
                        });
                    })
                    .child(
                        OverflowTooltipText::new(
                            (
                                modal_id.clone(),
                                SharedString::from(format!("tab-label:{}", file.path)),
                            ),
                            tab_label,
                        )
                        .full_text(full_tip)
                        .role(tokens.typography.mono)
                        .color(if is_active { c.ink } else { c.ink_3 })
                        .group_hover_color(tab_group, if is_active { c.ink } else { c.ink_2 }),
                    )
                    .when(is_active, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(tokens.layout.underline_height)
                                .bg(c.ink),
                        )
                    })
            }));

        // 边缘渐变渐隐遮罩：仅在仍有更多页签的一侧显现（DESIGN.md Last-Resort Truncation Rule）
        let edge_fade = |leading: bool, opacity: f32| {
            let (from, to) = if leading {
                (c.bench, c.bench.opacity(0.0))
            } else {
                (c.bench.opacity(0.0), c.bench)
            };
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .when(leading, |this| this.left_0())
                .when(!leading, |this| this.right_0())
                .w(px_to_rems(24.0))
                .opacity(opacity)
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(from, 0.0),
                    linear_color_stop(to, 1.0),
                ))
        };

        let scroll_viewport = div()
            .relative()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(scroll_row)
            .child(
                ScrollableMask::vertical_wheel(&handle).id((modal_id.clone(), "file-tabs-wheel")),
            )
            .when(left_fade > 0.0, |this| {
                this.child(edge_fade(true, left_fade))
            })
            .when(right_fade > 0.0, |this| {
                this.child(edge_fade(false, right_fade))
            });

        let prev_handle = handle.clone();
        let next_handle = handle;
        let arrow_btn = |slot_name: &'static str,
                         icon: IconName,
                         enabled: bool,
                         scroll_handle: ScrollHandle,
                         delta_x: f32| {
            div()
                .id((modal_id.clone(), slot_name))
                .test_support()
                .size(tokens.height.small_control)
                .flex_shrink_0()
                .rounded(tokens.radius.md)
                .flex()
                .items_center()
                .justify_center()
                .text_color(if enabled { c.ink_2 } else { c.ink_4 })
                .when(!enabled, |this| this.opacity(0.45))
                .when(enabled, |this| {
                    this.hover(move |s| s.bg(c.hover_on(c.bench)).text_color(c.ink))
                        .on_click(move |_, _, cx| {
                            let cur = scroll_handle.offset().x;
                            let min_x = -scroll_handle.max_offset().x;
                            let next = (cur + px(delta_x)).clamp(min_x, px(0.0));
                            scroll_handle.set_offset(point(next, px(0.0)));
                            cx.notify(view_id);
                        })
                })
                .child(Icon::new(icon).size(px_to_rems(13.0)))
        };

        h_flex()
            .id((modal_id.clone(), "file-tabs"))
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.xs)
            .gap(tokens.spacing.xs)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .when(overflowing, |this| {
                this.child(arrow_btn(
                    "file-tabs-prev",
                    IconName::ChevronLeft,
                    has_left,
                    prev_handle,
                    FILE_TABS_SCROLL_STEP_PX,
                ))
            })
            .child(scroll_viewport)
            .when(overflowing, |this| {
                this.child(arrow_btn(
                    "file-tabs-next",
                    IconName::ChevronRight,
                    has_right,
                    next_handle,
                    -FILE_TABS_SCROLL_STEP_PX,
                ))
            })
    }

    fn render_raw_diff_toggle(
        modal_id: &ElementId,
        diff: &PreviewDiff,
        expanded: bool,
        expanded_state: Entity<bool>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let format_label = detect_diff_format_label(&diff.files);
        let s = diff.summary;
        let toggle_label = if expanded {
            "收起原文变更"
        } else {
            "查看原文变更"
        };

        h_flex()
            .id((modal_id.clone(), "raw-diff-toggle"))
            .test_support()
            .w_full()
            .h(tokens.height.dense_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .hover(move |s| s.bg(c.hover_on(c.slab)))
            .on_click(move |_, _, cx| {
                expanded_state.update(cx, |v, cx| {
                    *v = !*v;
                    cx.notify();
                });
            })
            .child(
                div()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .child(format_label),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.control, &fonts)
                            .child(toggle_label),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xxs)
                            .whitespace_nowrap()
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(
                                div()
                                    .text_color(c.diff_add_fg)
                                    .child(format!("+{}", s.lines_added)),
                            )
                            .child(div().text_color(c.ink_4).child("/"))
                            .child(
                                div()
                                    .text_color(c.diff_del_fg)
                                    .child(format!("-{} 行", s.lines_removed)),
                            ),
                    )
                    .child(
                        Icon::new(if expanded {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px_to_rems(13.0))
                        .text_color(c.ink_3),
                    ),
            )
    }

    fn render_drift_banner(
        modal_id: &ElementId,
        drift_path: &str,
        busy: bool,
        store: &Entity<DesktopStore>,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let skip_store = store.clone();
        let overwrite_store = store.clone();
        let skip_path = drift_path.to_string();
        let overwrite_path = drift_path.to_string();

        v_flex()
            .id((modal_id.clone(), "drift-banner"))
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .gap(tokens.spacing.sm)
            .bg(c.warn_soft)
            .border_b_1()
            .border_color(c.warn_line)
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .size(px_to_rems(14.0))
                            .text_color(c.warn_fg)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.name, &fonts)
                            .child("检测到受管文件已被本机手动修改，已暂停自动覆盖"),
                    ),
            )
            .child(
                OverflowTooltipText::new((modal_id.clone(), "drift-path"), drift_path.to_string())
                    .role(tokens.typography.mono)
                    .color(c.warn_fg)
                    .w_full(),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .id((modal_id.clone(), "drift-skip-slot"))
                            .test_support()
                            .flex_shrink_0()
                            .child(
                                ZpButton::new((modal_id.clone(), "drift-skip"))
                                    .secondary()
                                    .label("保留本机手改（跳过此文件）")
                                    .disabled(busy)
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let target = skip_path.clone();
                                        skip_store.update(cx, |s, cx| {
                                            s.skip_drifted_sync_file(&target, cx);
                                        });
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id((modal_id.clone(), "drift-overwrite-slot"))
                            .test_support()
                            .flex_shrink_0()
                            .child(
                                ZpButton::new((modal_id.clone(), "drift-overwrite"))
                                    .ghost()
                                    .label("仍用 ZenPie 覆盖此文件")
                                    .disabled(busy)
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let target = overwrite_path.clone();
                                        overwrite_store.update(cx, |s, cx| {
                                            s.overwrite_drifted_sync_file(&target, cx);
                                        });
                                    }),
                            ),
                    ),
            )
    }

    fn render_sheet_body(
        modal_id: &ElementId,
        session_key: &SharedString,
        session: &SyncDiffSession,
        semantic_rows: &[SemanticChangeRow],
        handles: &SyncModalViewHandles,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let raw_expanded = *handles.raw_expanded.read(cx);
        let selected_path = handles.selected_file.read(cx).clone();

        let mut body = v_flex()
            .id((modal_id.clone(), "diff-body-shell"))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(c.slab);

        if !semantic_rows.is_empty() {
            body = body.child(Self::render_semantic_summary(
                modal_id,
                semantic_rows,
                raw_expanded,
                cx,
            ));
        }

        if session.loading {
            return body.child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xxl)
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.body, &fonts)
                            .child("正在生成变更预览…"),
                    ),
            );
        }

        let Some(diff) = session.diff.as_ref() else {
            let empty_copy = if session.drift_path.is_some() {
                "请选择保留本机手改或覆盖此文件后重新生成变更预览。"
            } else {
                "暂无变更预览"
            };
            return body.child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xxl)
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.body, &fonts)
                            .child(empty_copy),
                    ),
            );
        };

        if diff.files.is_empty() {
            return body.child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xxl)
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.body, &fonts)
                            .child("本地配置已与当前设置一致，无需写入。"),
                    ),
            );
        }

        body = body.child(Self::render_raw_diff_toggle(
            modal_id,
            diff,
            raw_expanded,
            handles.raw_expanded.clone(),
            cx,
        ));

        if !raw_expanded {
            return body;
        }

        body = body.child(Self::render_file_tabs(
            modal_id,
            session_key,
            &diff.files,
            &selected_path,
            handles,
            window,
            cx,
        ));

        let has_diff_files = !handles.diff_state.read(cx).files().is_empty();
        if !has_diff_files {
            let selected_file_path = selected_path
                .or_else(|| (diff.files.len() == 1).then(|| diff.files[0].path.clone()));
            return body.child(
                v_flex()
                    .id((modal_id.clone(), "diff-empty-notice"))
                    .test_support()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .bg(c.slab)
                    .when_some(selected_file_path, |this, path| {
                        this.child(
                            h_flex()
                                .w_full()
                                .flex_shrink_0()
                                .px(tokens.spacing.xl)
                                .py(tokens.spacing.sm)
                                .bg(c.bench)
                                .border_b_1()
                                .border_color(c.line)
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    Icon::new(IconName::FileText)
                                        .size(px_to_rems(12.0))
                                        .text_color(c.ink_3),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(path),
                                ),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .py(tokens.spacing.md)
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.body, &fonts)
                            .child("内容无变更"),
                    ),
            );
        }

        let header_modal_id = modal_id.clone();
        body.child(
            v_flex()
                .id((modal_id.clone(), "diff-viewer"))
                .test_support()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .bg(c.slab)
                .child(
                    Diff::new(&handles.diff_state)
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .border_0()
                        .bg(c.slab)
                        .text_color(c.ink_2)
                        .change_indicator(DiffChangeIndicator::Bars)
                        .hunk_separator(DiffHunkSeparator::Metadata)
                        .line_number(true)
                        .syntax_highlight(true)
                        .change_background(true)
                        .header_visible(true)
                        .sticky_header(true)
                        // 关闭 soft_wrap：gpui-component 0.13.0 仅在确定行高下才不会把 Bars 的 h_full 塌缩为 0px，同时启用横向滚动
                        .soft_wrap(false)
                        .render_header(move |file, _window, cx| {
                            render_diff_file_header(&header_modal_id, file, cx)
                        }),
                ),
        )
    }
}

impl RenderOnce for SyncDiffModal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let m = tokens.motion;
        let reduced_motion = cx.reduce_motion();
        let modal_id = self.id.clone();

        let open_data = {
            let store_read = self.store.read(cx);
            let model = store_read.model();
            model.sync_diff_modal.clone().map(|session| {
                let semantic_rows = build_semantic_changes(model, &session);
                let agent = model
                    .find_agent(&session.plugin_id)
                    .or_else(|| model.find_agent(&session.agent_id));
                let agent_config_path = agent.and_then(|a| a.config_path.clone());
                let has_snapshot = agent.is_some_and(|a| a.last_snapshot.is_some());
                let dirty_agents = model.dirty_agents_summary();
                SyncModalRenderSnapshot {
                    session,
                    semantic_rows,
                    agent_config_path,
                    has_snapshot,
                    dirty_agents,
                }
            })
        };

        let is_open = open_data.is_some();
        let presence_dur = if reduced_motion {
            Duration::ZERO
        } else if is_open {
            m.drawer_enter
        } else {
            m.drawer_exit
        };
        let presence = Presence::new((modal_id.clone(), "presence"), is_open)
            .transition(Transition::new(presence_dur).easing(m.gpui_ease_drawer()))
            .sample(window, cx);
        let p = presence.progress.clamp(0.0, 1.0);
        let drawer_shadows = tokens.shadow.drawer_shadows();
        let enter_slide_travel = px(20.0);
        let exit_slide_travel = px(48.0);

        let last_focused_session =
            window.use_keyed_state((modal_id.clone(), "focused-session"), cx, |_, _| {
                SharedString::from("")
            });
        let last_snapshot = window
            .use_keyed_state((modal_id.clone(), "last-snapshot"), cx, |_, _| {
                Rc::new(RefCell::new(None::<SyncModalRenderSnapshot>))
            })
            .read(cx)
            .clone();

        let (closing, snapshot) = if let Some(live_snap) = open_data {
            *last_snapshot.borrow_mut() = Some(live_snap.clone());
            (false, live_snap)
        } else {
            if !last_focused_session.read(cx).is_empty() {
                last_focused_session.update(cx, |slot, _| {
                    *slot = SharedString::from("");
                });
            }
            if !presence.should_render() {
                *last_snapshot.borrow_mut() = None;
                return div().into_any_element();
            }
            let Some(cached_snap) = last_snapshot.borrow().clone() else {
                return div().into_any_element();
            };
            (true, cached_snap)
        };

        let SyncModalRenderSnapshot {
            session,
            semantic_rows,
            agent_config_path,
            has_snapshot,
            dirty_agents,
        } = snapshot;
        let render_modal_id = if closing {
            ElementId::from("sync-diff-modal-exiting")
        } else {
            modal_id.clone()
        };

        let store = self.store.clone();
        let on_dismiss = self.on_dismiss.clone();

        // 按会话键保存文件页签选中项与原文展开状态
        let session_key = SharedString::from(format!(
            "sync-diff-tab:{}:{}:{}",
            session.plugin_id,
            session.is_unsync,
            session
                .diff
                .as_ref()
                .map_or("loading", |d| d.digest.as_str())
        ));
        let selected_file_state =
            window.use_keyed_state(session_key.clone(), cx, |_, _| None::<String>);

        let raw_expanded_state = window.use_keyed_state(
            (
                modal_id.clone(),
                SharedString::from(format!("raw-expanded:{session_key}")),
            ),
            cx,
            |_, _| true,
        );

        let tabs_scroll =
            window.use_keyed_state((modal_id.clone(), "file-tabs-scroll"), cx, |_, _| {
                FileTabsScrollState {
                    handle: ScrollHandle::new(),
                    primed_key: SharedString::new_static(""),
                }
            });

        // 持久缓存 `DiffState`（按会话版本 + 选中文件同步更新，避免逐帧重建）
        let diff_state = window.use_keyed_state((modal_id.clone(), "diff-state"), cx, |_, cx| {
            DiffState::new(Vec::<DiffFile>::new(), cx)
                .with_mode(DiffMode::Unified)
                .with_context_lines(Some(DEFAULT_CONTEXT_LINES))
        });
        let diff_cache_key =
            window.use_keyed_state((modal_id.clone(), "diff-cache-key"), cx, |_, _| {
                SharedString::new_static("")
            });
        let selected_path_snapshot = selected_file_state.read(cx).clone();
        let desired_diff_key = {
            let (digest, file_count, added, removed) =
                session.diff.as_ref().map_or(("none", 0, 0, 0), |d| {
                    (
                        d.digest.as_str(),
                        d.files.len(),
                        d.summary.lines_added,
                        d.summary.lines_removed,
                    )
                });
            SharedString::from(format!(
                "{}:{}:{}:{}:{}:{}:{}",
                session.plugin_id,
                session.is_unsync,
                digest,
                selected_path_snapshot.as_deref().unwrap_or("*"),
                file_count,
                added,
                removed
            ))
        };
        if *diff_cache_key.read(cx) != desired_diff_key {
            let parsed_files = build_diff_files(&session, selected_path_snapshot.as_deref());
            diff_state.update(cx, |state, cx| {
                state.set_files(parsed_files, cx);
            });
            diff_cache_key.update(cx, |slot, _| {
                *slot = desired_diff_key;
            });
        }

        // 模态专属 FocusHandle + 自动捕获焦点与 `FocusTrapElement` 原生焦点环陷阱
        let sheet_focus = window
            .use_keyed_state((modal_id.clone(), "sheet-focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let open_session_id =
            SharedString::from(format!("{}:{}", session.plugin_id, session.is_unsync));
        if !closing && *last_focused_session.read(cx) != open_session_id {
            last_focused_session.update(cx, |slot, _| {
                *slot = open_session_id.clone();
            });
            if !sheet_focus.contains_focused(window, cx) {
                window.focus(&sheet_focus, cx);
            }
        }

        let primary_path = session
            .diff
            .as_ref()
            .and_then(|d| d.files.first())
            .map(|f| f.path.clone())
            .or(agent_config_path);
        let file_count = session.diff.as_ref().map_or(0, |d| d.files.len());
        let title_text = if session.is_unsync {
            format!("解除接管 {}", session.agent_name)
        } else {
            session.agent_name.clone()
        };

        let scrim_store = store.clone();
        let scrim_dismiss = on_dismiss.clone();
        let close_store = store.clone();
        let close_dismiss = on_dismiss.clone();
        let cancel_store = store.clone();
        let cancel_dismiss = on_dismiss.clone();
        let apply_store = store.clone();
        let rollback_store = store.clone();
        let rollback_dismiss = on_dismiss.clone();
        let rollback_plugin_id = session.plugin_id.clone();
        let key_store = store.clone();
        let key_dismiss = on_dismiss.clone();

        let applying = session.applying;
        let can_apply = session.is_ready_to_apply() && session.drift_path.is_none();
        let confirm_label = sync_confirm_button_label(session.is_unsync, applying);

        let apply_btn_width = px_to_rems(112.0).to_pixels(window.rem_size());
        let close_btn = maybe_test_target(
            div()
                .id((render_modal_id.clone(), "close-slot"))
                .flex_shrink_0()
                .child(
                    ZpButton::new((render_modal_id.clone(), "close"))
                        .icon_only()
                        .icon(IconName::Close)
                        .disabled(applying || closing)
                        .tooltip("关闭预览（Esc）")
                        .on_click(move |_: &ClickEvent, window, cx| {
                            Self::dismiss(&close_store, &close_dismiss, window, cx);
                        }),
                ),
            !closing,
        );

        let cancel_btn = maybe_test_target(
            div()
                .id((render_modal_id.clone(), "cancel-slot"))
                .flex_shrink_0()
                .child(
                    ZpButton::new((render_modal_id.clone(), "cancel"))
                        .ghost()
                        .label("取消")
                        .disabled(applying || closing)
                        .on_click(move |_: &ClickEvent, window, cx| {
                            Self::dismiss(&cancel_store, &cancel_dismiss, window, cx);
                        }),
                ),
            !closing,
        );

        let apply_btn = maybe_test_target(
            div()
                .id((render_modal_id.clone(), "apply-slot"))
                .flex_shrink_0()
                .child(
                    ZpButton::new((render_modal_id.clone(), "apply"))
                        .primary()
                        .fixed_width(apply_btn_width)
                        .label(confirm_label)
                        .disabled(!can_apply || closing)
                        .on_click(move |_: &ClickEvent, _, cx| {
                            apply_store.update(cx, |s, cx| {
                                if s.apply_sync_diff(cx) && s.model().is_demo() {
                                    s.reset_sync_drift_decisions(cx);
                                }
                            });
                        }),
                ),
            !closing,
        );

        let rollback_control = if has_snapshot {
            maybe_test_target(
                div()
                    .id((render_modal_id.clone(), "rollback-slot"))
                    .flex_shrink_0()
                    .child(
                        ZpButton::new((render_modal_id.clone(), "rollback"))
                            .ghost()
                            .label("还原接入前快照")
                            .disabled(applying || closing)
                            .on_click(move |_: &ClickEvent, window, cx| {
                                let rolled_back = rollback_store.update(cx, |s, cx| {
                                    s.rollback_agent_sync(&rollback_plugin_id, None, cx)
                                });
                                if rolled_back {
                                    Self::dismiss(&rollback_store, &rollback_dismiss, window, cx);
                                }
                            }),
                    ),
                !closing,
            )
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("写入前自动备份快照")
                .into_any_element()
        };

        let (sheet_offset, sheet_opacity) = if reduced_motion {
            (px(0.0), 1.0)
        } else if closing {
            (exit_slide_travel * (1.0 - p), p)
        } else {
            // 透明先于位移落定，Proof Sheet 保持 ease-drawer 零回弹且首帧不将右侧控件推出视口
            (
                enter_slide_travel * (1.0 - p),
                0.12 + 0.88 * opacity_leads_motion(p),
            )
        };
        let mut scrim_bg = c.scrim;
        if !reduced_motion {
            scrim_bg.a *= p;
        }

        let drift_banner = session.drift_path.as_deref().map(|drift_path| {
            Self::render_drift_banner(
                &render_modal_id,
                drift_path,
                session.loading || applying || closing,
                &store,
                cx,
            )
        });
        let view_handles = SyncModalViewHandles {
            selected_file: selected_file_state,
            raw_expanded: raw_expanded_state,
            tabs_scroll,
            diff_state,
        };
        let body_el = Self::render_sheet_body(
            &render_modal_id,
            &session_key,
            &session,
            &semantic_rows,
            &view_handles,
            window,
            cx,
        );

        let sheet = v_flex()
            .id(render_modal_id.clone())
            .relative()
            .w(tokens.layout.drawer_width)
            .max_w_full()
            .h_full()
            .bg(c.slab)
            .border_l_1()
            .border_color(c.line_strong)
            .overflow_hidden()
            .when(!closing, |this| {
                this.on_mouse_down(MouseButton::Left, |_, _, cx| {
                    // 阻止点击面板内部冒泡到遮罩关闭
                    cx.stop_propagation();
                })
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                .on_key_down(move |ev, window, cx| {
                    if ev.keystroke.key == "escape" {
                        if !applying {
                            Self::dismiss(&key_store, &key_dismiss, window, cx);
                        }
                        cx.stop_propagation();
                    }
                })
            })
            // 1. 顶栏：Agent 单色品牌图标 + 标题/主配置路径 + 关闭按钮（min_h 56px，左右 24px）
            .child(
                h_flex()
                    .w_full()
                    .min_h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .bg(c.slab)
                    .border_b_1()
                    .border_color(c.line)
                    .items_start()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xs)
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        svg()
                                            .path(agent_icon_path(&session.plugin_id))
                                            .size(px_to_rems(15.0))
                                            .text_color(c.ink)
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.headline, &fonts)
                                            .child(title_text),
                                    ),
                            )
                            .when_some(primary_path, |this, path| {
                                this.child(
                                    h_flex()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            OverflowTooltipText::new(
                                                (render_modal_id.clone(), "header-path"),
                                                path,
                                            )
                                            .role(tokens.typography.mono)
                                            .color(c.ink_3)
                                            .flex_1(),
                                        )
                                        .when(file_count > 1, |row| {
                                            row.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .whitespace_nowrap()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .zp_tabular_nums()
                                                    .child(format!("共 {file_count} 个文件")),
                                            )
                                        }),
                                )
                            }),
                    )
                    .child(close_btn),
            )
            // 1b. 多脏 Agent 切换栏（存在 2 个及以上待写入 Agent 时显式平铺，支持单模态连续审阅）
            .when(dirty_agents.len() > 1, |this| {
                let switch_store = store.clone();
                let current_agent_id = session.agent_id.clone();
                let switch_modal_id = render_modal_id.clone();
                let fonts_dirty = fonts.clone();
                this.child({
                    let bar = h_flex()
                        .id((render_modal_id.clone(), "dirty-agents-bar"))
                        .w_full()
                        .h(px_to_rems(36.0))
                        .flex_shrink_0()
                        .px(tokens.spacing.xl)
                        .gap(tokens.spacing.md)
                        .bg(c.bench)
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .overflow_hidden()
                        .children(dirty_agents.into_iter().map(move |dirty| {
                            let is_current = dirty.agent_id == current_agent_id;
                            let target_id = dirty.agent_id.clone();
                            let st = switch_store.clone();
                            let btn_id = (
                                switch_modal_id.clone(),
                                SharedString::from(format!("dirty-agent:{}", dirty.agent_id)),
                            );
                            let tab_el = h_flex()
                                .id(btn_id)
                                .relative()
                                .h_full()
                                .px(tokens.spacing.xs)
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .flex_shrink_0()
                                .text_color(if is_current { c.ink } else { c.ink_3 })
                                .zp_text(tokens.typography.control, &fonts_dirty)
                                .when(!is_current && !applying && !closing, |el| {
                                    el.hover(move |s| s.text_color(c.ink_2)).on_click(
                                        move |_, _, cx| {
                                            let id = target_id.clone();
                                            st.update(cx, |s, cx| {
                                                let _ = s.open_pending_sync_diff(Some(&id), cx);
                                            });
                                        },
                                    )
                                })
                                .child(
                                    svg()
                                        .path(agent_icon_path(&dirty.plugin_id))
                                        .size(px_to_rems(12.0))
                                        .text_color(if is_current { c.ink } else { c.ink_3 })
                                        .flex_shrink_0(),
                                )
                                .child(div().whitespace_nowrap().child(dirty.name))
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(if dirty.has_drift {
                                            c.warn_fg
                                        } else {
                                            c.ink_3
                                        })
                                        .zp_text(tokens.typography.mono, &fonts_dirty)
                                        .zp_tabular_nums()
                                        .child(dirty.change_count.to_string()),
                                )
                                .when(is_current, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .left_0()
                                            .right_0()
                                            .bottom_0()
                                            .h(tokens.layout.underline_height)
                                            .bg(c.ink),
                                    )
                                });
                            if closing {
                                tab_el.into_any_element()
                            } else {
                                tab_el.test_support().into_any_element()
                            }
                        }));
                    if closing {
                        bar.into_any_element()
                    } else {
                        bar.test_support().into_any_element()
                    }
                })
            })
            // 2a. 外部手改漂移（Drift）逐文件决议横幅（克制 warn 色调，提供保留手改 / 确认覆盖两项显式按钮）
            .when_some(drift_banner, |this, banner| this.child(banner))
            // 2b. 可选事实错误横幅（非漂移冲突时使用 AA 对比度 err_fg）
            .when_some(
                session
                    .drift_path
                    .is_none()
                    .then(|| session.error.clone())
                    .flatten(),
                |this, err_msg| {
                    this.child(
                        h_flex()
                            .id((render_modal_id.clone(), "error-banner"))
                            .w_full()
                            .flex_shrink_0()
                            .px(tokens.spacing.xl)
                            .py(tokens.spacing.sm)
                            .gap(tokens.spacing.sm)
                            .bg(c.err_soft)
                            .border_b_1()
                            .border_color(c.err_line)
                            .items_center()
                            .child(
                                Icon::new(IconName::CircleAlert)
                                    .size(px_to_rems(14.0))
                                    .text_color(c.err_fg),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.body, &fonts)
                                    .child(err_msg),
                            ),
                    )
                },
            )
            // 3. 语义变更摘要 + 可折叠虚拟化原文统一 Diff
            .child(body_el)
            // 4. 内凹 bench 底栏：还原接入前快照 + 取消 + 确认写入
            .child(
                h_flex()
                    .w_full()
                    .min_h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .bg(c.bench)
                    .border_t_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(rollback_control)
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(cancel_btn)
                            .child(apply_btn),
                    ),
            )
            .left(sheet_offset)
            .opacity(sheet_opacity)
            .shadow(scale_shadows(&drawer_shadows, sheet_opacity.powi(3)));

        let sheet_el = if closing {
            sheet.into_any_element()
        } else {
            sheet
                .test_support()
                .focus_trap(modal_id.clone(), &sheet_focus)
                .into_any_element()
        };

        // scrim 遮罩 + 468px 右侧滑出式 Proof Sheet（退场期保持真实内容与非交互态，零白框）
        maybe_test_target(
            div()
                .id((render_modal_id, "scrim"))
                .absolute()
                .inset_0()
                .bg(scrim_bg)
                .flex()
                .justify_end()
                .items_stretch()
                .when(!closing, |this| {
                    this.on_click(move |_, window, cx| {
                        Self::dismiss(&scrim_store, &scrim_dismiss, window, cx);
                    })
                })
                .child(sheet_el),
            !closing,
        )
        .into_any_element()
    }
}

impl fmt::Debug for SyncDiffModal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncDiffModal")
            .field("id", &self.id)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Bounds, Context, Render, TestAppContext, Window, WindowBounds,
        WindowOptions, px, size,
    };

    use super::*;
    use crate::demo::DemoMode;
    use crate::matrix::Capability;
    use crate::theme::{apply_theme, register_fonts};
    use crate::tokens::ThemeMode;
    use crate::ui::shell::NavTab;

    struct ModalTestHost {
        store: Entity<DesktopStore>,
        _sub: gpui_kit::Subscription,
    }

    impl ModalTestHost {
        fn new(store: Entity<DesktopStore>, cx: &mut Context<Self>) -> Self {
            let _sub = cx.observe(&store, |_, _, cx| cx.notify());
            Self { store, _sub }
        }
    }

    impl Render for ModalTestHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(SyncDiffModal::new(&self.store))
        }
    }

    #[test]
    fn pure_helpers_format_labels_summary_and_semantic_changes() {
        assert_eq!(sync_confirm_button_label(false, false), "确认写入");
        assert_eq!(sync_confirm_button_label(true, false), "确认解绑还原");
        assert_eq!(sync_confirm_button_label(false, true), "正在写入…");
        assert_eq!(sync_confirm_button_label(true, true), "正在写入…");

        assert_eq!(
            ownership_mode_display_label(AgentOwnershipMode::FullTakeover),
            "完全接管"
        );
        assert_eq!(
            ownership_mode_display_label(AgentOwnershipMode::Merge),
            "合并接管"
        );
        assert_eq!(
            ownership_mode_display_label(AgentOwnershipMode::Private),
            "不接管"
        );

        assert_eq!(file_change_kind_label(FileChangeKind::Added), "新增");
        assert_eq!(file_change_kind_label(FileChangeKind::Modified), "修改");
        assert_eq!(file_change_kind_label(FileChangeKind::Deleted), "删除");
        assert_eq!(file_change_kind_label(FileChangeKind::Unchanged), "无变更");

        assert_eq!(format_diff_summary(2, 14, 3), "2 个文件变更，+14 / -3 行");
        assert_eq!(
            short_file_label("~/.claude/skills/verify-test/SKILL.md"),
            "verify-test/SKILL.md"
        );
        assert_eq!(short_file_label("~/.claude.json"), "~/.claude.json");

        // 同级文件标签去重：全为 SKILL.md 时去除重复尾文件名与公共父目录
        assert_eq!(
            deduplicate_file_tab_labels(&[
                "~/.claude/skills/verify-test/SKILL.md",
                "~/.claude/skills/docstrata/SKILL.md",
                "~/.claude/skills/humanizer/SKILL.md",
            ]),
            vec!["verify-test", "docstrata", "humanizer"]
        );
        // 混合文件类型：去除共享父目录，仅重名文件保留父目录区分
        assert_eq!(
            deduplicate_file_tab_labels(&[
                "~/.claude/settings.json",
                "~/.claude/skills/verify-test/SKILL.md",
                "~/.claude/skills/docstrata/SKILL.md",
            ]),
            vec![
                "settings.json",
                "verify-test/SKILL.md",
                "docstrata/SKILL.md",
            ]
        );
        // 全部同级唯一文件名：仅展示文件名本身
        assert_eq!(
            deduplicate_file_tab_labels(&[
                "~/.claude/settings.json",
                "~/.claude/CLAUDE.md",
                "~/.claude/mcp.json",
            ]),
            vec!["settings.json", "CLAUDE.md", "mcp.json"]
        );

        // 验证语义变更摘要派生：在平静健康 Normal 基线下通过真实分配切换产生待写入/待移除变更
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        assert_eq!(model.agent_pending_count("claude"), 0);
        let _ = model.toggle_tool_assignment("claude", Capability::Skills, "docstrata");
        let _ = model.begin_plan_agent_sync("claude", false);
        let session = model
            .sync_diff_modal
            .clone()
            .expect("claude sync session created");
        let rows = build_semantic_changes(&model, &session);
        assert!(
            rows.iter().any(|r| r.label == "接管模式"
                && r.detail == "完全接管"
                && r.tone == StatusTone::Neutral),
            "仅工具变更时未修改的接管模式应保持 Neutral: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.label == "默认模型"
                && r.detail == "claude-opus-4-6"
                && r.detail_is_mono
                && r.tone == StatusTone::Neutral),
            "仅工具变更时未修改的默认模型应保持 Neutral: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.detail == "新增能力" && r.tone == StatusTone::Live),
            "语义摘要应含待写入能力变更: {rows:?}"
        );

        // OpenCode 默认处于 Merge 模式，切换已分配的 fetch 产生待移除变更
        let _ = model.toggle_tool_assignment("opencode", Capability::Mcp, "fetch");
        let _ = model.begin_plan_agent_sync("opencode", false);
        let oc_session = model
            .sync_diff_modal
            .clone()
            .expect("opencode sync session created");
        let oc_rows = build_semantic_changes(&model, &oc_session);
        assert!(
            oc_rows.iter().any(|r| r.label == "接管模式"
                && r.detail == "合并接管"
                && r.tone == StatusTone::Neutral),
            "Merge 模式未改动接管方式时应为 Neutral「合并接管」: {oc_rows:?}"
        );
        assert!(
            oc_rows
                .iter()
                .any(|r| r.detail == "移除能力" && r.tone == StatusTone::Err),
            "待移除能力应以 Err 色标明「移除能力」: {oc_rows:?}"
        );

        // 真实修改接管模式与默认模型后，仅改动字段标为 Warn
        let mut next_policy = model
            .find_agent("opencode")
            .expect("opencode exists")
            .policy
            .clone();
        next_policy.mode = AgentOwnershipMode::FullTakeover;
        assert!(model.save_agent_sync_policy("opencode", next_policy.clone()));
        let _ = model.begin_plan_agent_sync("opencode", false);
        let mode_changed_session = model
            .sync_diff_modal
            .clone()
            .expect("opencode mode change session");
        let mode_changed_rows = build_semantic_changes(&model, &mode_changed_session);
        assert!(
            mode_changed_rows.iter().any(|r| r.label == "接管模式"
                && r.detail == "完全接管"
                && r.tone == StatusTone::Warn),
            "接管模式发生变更时应标为 Warn: {mode_changed_rows:?}"
        );
        assert!(
            mode_changed_rows
                .iter()
                .any(|r| r.label == "默认模型" && r.tone == StatusTone::Neutral),
            "未修改默认模型时应继续保持 Neutral: {mode_changed_rows:?}"
        );
        next_policy.default_model = Some("gpt-5.4".to_string());
        assert!(model.save_agent_sync_policy("opencode", next_policy));
        let _ = model.begin_plan_agent_sync("opencode", false);
        let model_changed_session = model
            .sync_diff_modal
            .clone()
            .expect("opencode model change session");
        let model_changed_rows = build_semantic_changes(&model, &model_changed_session);
        assert!(
            model_changed_rows.iter().any(|r| r.label == "默认模型"
                && r.detail == "gpt-5.4"
                && r.tone == StatusTone::Warn),
            "默认模型发生变更时应标为 Warn: {model_changed_rows:?}"
        );

        // 解绑模式语义摘要使用正式清晰文案
        let _ = model.begin_plan_agent_sync("claude", true);
        let unsync_session = model
            .sync_diff_modal
            .clone()
            .expect("unsync session created");
        let unsync_rows = build_semantic_changes(&model, &unsync_session);
        assert!(
            unsync_rows
                .iter()
                .any(|r| r.label == "接管模式" && r.detail == "解除接管，移除 ZenPie 写入的配置"),
            "解绑语义摘要文案应清晰无黑话: {unsync_rows:?}"
        );
    }

    #[gpui_kit::test]
    async fn sync_proof_sheet_renders_468px_right_drawer_toggles_diff_and_applies(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                // 平静基线初始无待同步项，主动切换一项能力分配制造真实待写入 Diff
                s.toggle_tool_assignment("claude", Capability::Skills, "docstrata", cx);
                s.plan_agent_sync("claude", cx);
            });
        });

        let (handle, _host) = cx
            .update(|cx| {
                let store_for_win = store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| cx.new(|cx| ModalTestHost::new(store_for_win, cx)),
                )
            })
            .await
            .expect("open sync proof sheet test window");

        let pending_before = cx.read_entity(&store, |s, _| s.model().agent_pending_count("claude"));
        assert!(pending_before > 0);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 验证 468px 右侧 Proof Sheet 几何、语义摘要区与原生 FocusTrap 注册
            let sheet_bounds = window.find("sync-diff-modal").bounds();
            assert!((f32::from(sheet_bounds.size.width) - 468.0).abs() < 1.5);
            assert!((f32::from(sheet_bounds.size.height) - 640.0).abs() < 1.5);
            assert!(gpui_kit::base::active_focus_trap(window, cx).is_some());
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "semantic-summary"))
                    .is_some()
            );

            // 验证 gpui-component Diff 已挂载且获得有效视口高度
            let diff_bounds = window
                .find((ElementId::from("sync-diff-modal"), "diff-viewer"))
                .bounds();
            assert!(f32::from(diff_bounds.size.height) > 80.0);

            // 折叠再展开原文 Diff
            window.click((ElementId::from("sync-diff-modal"), "raw-diff-toggle"), cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "tab-all"))
                    .is_none()
            );
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "diff-viewer"))
                    .is_none()
            );
            window.click((ElementId::from("sync-diff-modal"), "raw-diff-toggle"), cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "tab-all"))
                    .is_some()
            );
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "diff-viewer"))
                    .is_some()
            );

            // 暗色主题 + reduced_motion 同样可完整渲染
            cx.set_reduce_motion(true);
            apply_theme(ThemeMode::Dark, cx);
            window.render_frame(cx);

            // 点击确认写入按钮后应写入并关闭 Proof Sheet、清空待同步计数
            window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
        })
        .expect("interact with sync proof sheet");

        cx.update(|cx| {
            let model = store.read(cx).model();
            assert!(model.sync_diff_modal.is_none());
            assert_eq!(model.agent_pending_count("claude"), 0);
        });
    }

    #[gpui_kit::test]
    async fn sync_proof_sheet_rollback_button_restores_snapshot(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        // 先为 pi 勾选工具、预览并写入以生成真实回滚快照，再重新打开 Proof Sheet 执行底栏回滚
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.toggle_tool_assignment("pi", Capability::Mcp, "github", cx);
                s.plan_agent_sync("pi", cx);
                s.apply_sync_diff(cx);
            });
            assert_eq!(store.read(cx).model().agent_pending_count("pi"), 0);
            store.update(cx, |s, cx| s.plan_agent_sync("pi", cx));
        });

        let (handle, _host) = cx
            .update(|cx| {
                let store_for_win = store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| cx.new(|cx| ModalTestHost::new(store_for_win, cx)),
                )
            })
            .await
            .expect("open rollback proof sheet window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "rollback-slot"))
                    .is_some()
            );
            window.click((ElementId::from("sync-diff-modal"), "rollback-slot"), cx);
            window.render_frame(cx);
        })
        .expect("trigger rollback from proof sheet footer");

        cx.update(|cx| {
            let model = store.read(cx).model();
            assert!(model.sync_diff_modal.is_none());
            assert_eq!(model.agent_pending_count("pi"), 1);
        });
    }

    #[gpui_kit::test]
    async fn sync_diff_modal_cancel_and_unsync_mode_behave_cleanly(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        cx.update(|cx| {
            store.update(cx, |s, cx| s.plan_agent_unsync("claude", cx));
        });

        let (handle, _host) = cx
            .update(|cx| {
                let store_for_win = store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| cx.new(|cx| ModalTestHost::new(store_for_win, cx)),
                )
            })
            .await
            .expect("open unsync modal test window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("sync-diff-modal").is_some());
            window.click((ElementId::from("sync-diff-modal"), "cancel-slot"), cx);
            window.render_frame(cx);
            assert!(window.try_find("sync-diff-modal").is_none());
        })
        .expect("cancel unsync modal");

        cx.update(|cx| {
            let model = store.read(cx).model();
            assert!(model.sync_diff_modal.is_none());
            // 取消不写入，Claude 仍保持接管态
            assert!(
                model
                    .find_agent("claude")
                    .is_some_and(crate::demo::DemoAgent::is_managed)
            );
        });
    }

    #[gpui_kit::test]
    async fn sync_diff_modal_supports_file_tab_filtering_and_blocks_dismiss_while_applying(
        cx: &mut TestAppContext,
    ) {
        use tokio::sync::mpsc::unbounded_channel;
        use zenpie_agent::{FileChange, Preview};

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        // 1. 多文件预览下验证单行横向页签切换、“全部文件”恢复及不折行高度约束
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                s.toggle_tool_assignment("claude", Capability::Skills, "docstrata", cx);
                s.plan_agent_sync("claude", cx);
            });
        });

        let first_path = cx.read_entity(&store, |s, _| {
            s.model()
                .sync_diff_modal
                .as_ref()
                .and_then(|m| m.diff.as_ref())
                .and_then(|d| d.files.first())
                .map(|f| f.path.clone())
                .expect("preview should contain at least one file")
        });

        let (handle, _host) = cx
            .update(|cx| {
                let s = store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
                )
            })
            .await
            .expect("open multi-file modal window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // 页签栏必须保持单行高度（不超过 44px），绝不折行吞噬 Diff 高度
            let tabs_bounds = window
                .find((ElementId::from("sync-diff-modal"), "file-tabs"))
                .bounds();
            assert!(
                f32::from(tabs_bounds.size.height) <= 44.0,
                "文件页签栏应为单行，实测高度 {:?}",
                tabs_bounds.size.height
            );

            let tab_id = (
                ElementId::from("sync-diff-modal"),
                SharedString::from(format!("tab:{first_path}")),
            );
            window.click(tab_id, cx);
            window.render_frame(cx);
            window.click((ElementId::from("sync-diff-modal"), "tab-all"), cx);
            window.render_frame(cx);
        })
        .expect("switch file tabs");

        // 2. Live 模式下多文件溢出时页签仍保持单行且出现横向翻页箭头，写入进行中锁定不可关闭
        let (cmd_tx, mut cmd_rx) = unbounded_channel();
        let (upd_tx, upd_rx) = unbounded_channel();
        let live_store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
        let preview = Preview {
            agent: "agent-claude".into(),
            digest: "live-digest-01".into(),
            changes: vec![
                FileChange {
                    path: "~/.claude/skills/verify-test-workflow/SKILL.md".into(),
                    real: std::path::PathBuf::from("/tmp/1.md"),
                    before: None,
                    after: Some("# verify-test\n".into()),
                },
                FileChange {
                    path: "~/.claude/skills/docstrata-architecture/SKILL.md".into(),
                    real: std::path::PathBuf::from("/tmp/2.md"),
                    before: None,
                    after: Some("# docstrata\n".into()),
                },
                FileChange {
                    path: "~/.claude/skills/humanizer-editorial/SKILL.md".into(),
                    real: std::path::PathBuf::from("/tmp/3.md"),
                    before: None,
                    after: Some("# humanizer\n".into()),
                },
                FileChange {
                    path: "~/.claude/skills/simplify-refactor/SKILL.md".into(),
                    real: std::path::PathBuf::from("/tmp/4.md"),
                    before: None,
                    after: Some("# simplify\n".into()),
                },
                FileChange {
                    path: "~/.claude/skills/impeccable-design/SKILL.md".into(),
                    real: std::path::PathBuf::from("/tmp/5.md"),
                    before: None,
                    after: Some("# impeccable\n".into()),
                },
            ],
        };
        let _ = upd_tx.send(crate::session::Update::AgentPreview {
            plugin_id: "agent-claude".into(),
            preview,
        });
        cx.run_until_parked();

        let (live_handle, _live_host) = cx
            .update(|cx| {
                let s = live_store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
                )
            })
            .await
            .expect("open live modal window");

        cx.update_window(live_handle, |_, window, cx| {
            // 首帧布局后触发次帧读取 max_offset，验证溢出箭头渲染与单行高度
            window.render_frame(cx);
            window.render_frame(cx);
            let tabs_bounds = window
                .find((ElementId::from("sync-diff-modal"), "file-tabs"))
                .bounds();
            assert!(
                f32::from(tabs_bounds.size.height) <= 44.0,
                "5 个长技能页签溢出时仍须保持单行，实测高度 {:?}",
                tabs_bounds.size.height
            );
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "file-tabs-next"))
                    .is_some(),
                "页签溢出时应呈现横向翻页箭头"
            );
            window.click((ElementId::from("sync-diff-modal"), "file-tabs-next"), cx);
            window.render_frame(cx);

            window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
            window.render_frame(cx);
            assert!(
                live_store
                    .read(cx)
                    .model()
                    .sync_diff_modal
                    .as_ref()
                    .is_some_and(|m| m.applying)
            );
            // 写入进行中点击取消/关闭按钮不得误关模态
            window.click((ElementId::from("sync-diff-modal"), "cancel-slot"), cx);
            window.click((ElementId::from("sync-diff-modal"), "close-slot"), cx);
            window.render_frame(cx);
            assert!(live_store.read(cx).model().sync_diff_modal.is_some());
        })
        .expect("verify multi-file overflow tabs and applying lock");

        // 确认后端收到了 ApplyAgentSync 命令
        let cmd = cmd_rx.try_recv().expect("ApplyAgentSync command sent");
        assert!(matches!(
            cmd,
            crate::session::Command::ApplyAgentSync { plugin_id, .. } if plugin_id == "agent-claude"
        ));
    }

    #[gpui_kit::test]
    async fn sync_diff_modal_drift_banner_supports_skip_and_overwrite_replan(
        cx: &mut TestAppContext,
    ) {
        use tokio::sync::mpsc::unbounded_channel;

        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        // 1. Live 模式：收到 AgentSyncDrift 后渲染冲突横幅，分别验证「跳过」与「覆盖」立即重算预览
        let (cmd_tx, mut cmd_rx) = unbounded_channel();
        let (upd_tx, upd_rx) = unbounded_channel();
        let live_store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        let _ = upd_tx.send(crate::session::Update::AgentSyncDrift {
            plugin_id: "agent-claude".into(),
            path: "~/.claude/CLAUDE.md".into(),
            message: "~/.claude/CLAUDE.md 已被手动修改，已暂停自动覆盖".into(),
        });
        cx.run_until_parked();

        let (live_handle, _live_host) = cx
            .update(|cx| {
                let s = live_store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
                )
            })
            .await
            .expect("open live drift modal window");

        cx.update_window(live_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "drift-banner"))
                    .is_some(),
                "漂移暂停时应展示冲突决议横幅"
            );
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "drift-skip-slot"))
                    .is_some()
            );
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "drift-overwrite-slot"))
                    .is_some()
            );

            // 点击「保留本机手改（跳过此文件）」立即记录并重算
            window.click((ElementId::from("sync-diff-modal"), "drift-skip-slot"), cx);
            window.render_frame(cx);
        })
        .expect("click drift skip");

        cx.update(|cx| {
            let model = live_store.read(cx).model();
            assert!(
                model
                    .sync_drift_skip_paths()
                    .contains("~/.claude/CLAUDE.md")
            );
            assert!(model.sync_drift_path().is_none());
        });
        let skip_cmd = cmd_rx
            .try_recv()
            .expect("PlanAgentSyncWithDrift command sent after skip");
        assert!(matches!(
            skip_cmd,
            crate::session::Command::PlanAgentSyncWithDrift {
                ref plugin_id,
                ref skip_paths,
                ref overwrite_paths,
                ..
            } if plugin_id == "agent-claude"
                && skip_paths.contains("~/.claude/CLAUDE.md")
                && overwrite_paths.is_empty()
        ));

        // 后端回报第二个文件的漂移，点击「仍用 ZenPie 覆盖此文件」
        let _ = upd_tx.send(crate::session::Update::AgentSyncDrift {
            plugin_id: "agent-claude".into(),
            path: "~/.claude/skills/docstrata/SKILL.md".into(),
            message: "~/.claude/skills/docstrata/SKILL.md 已被手动修改，已暂停自动覆盖".into(),
        });
        cx.run_until_parked();

        cx.update_window(live_handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(
                (ElementId::from("sync-diff-modal"), "drift-overwrite-slot"),
                cx,
            );
            window.render_frame(cx);
        })
        .expect("click drift overwrite");

        let overwrite_cmd = cmd_rx
            .try_recv()
            .expect("PlanAgentSyncWithDrift command sent after overwrite");
        assert!(matches!(
            overwrite_cmd,
            crate::session::Command::PlanAgentSyncWithDrift {
                ref plugin_id,
                ref skip_paths,
                ref overwrite_paths,
                ..
            } if plugin_id == "agent-claude"
                && skip_paths.contains("~/.claude/CLAUDE.md")
                && overwrite_paths.contains("~/.claude/skills/docstrata/SKILL.md")
        ));

        // 2. Demo 模式：触发漂移后选择覆盖，立即展示精确覆盖 Diff 供用户核对后点击确认写入
        let demo_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        cx.update(|cx| {
            demo_store.update(cx, |s, cx| {
                assert!(s.trigger_demo_sync_drift("claude", cx));
            });
        });

        let (demo_handle, _demo_host) = cx
            .update(|cx| {
                let s = demo_store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_window, cx| cx.new(|cx| ModalTestHost::new(s, cx)),
                )
            })
            .await
            .expect("open demo drift modal window");

        cx.update_window(demo_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "drift-banner"))
                    .is_some()
            );
            window.click(
                (ElementId::from("sync-diff-modal"), "drift-overwrite-slot"),
                cx,
            );
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "drift-banner"))
                    .is_none(),
                "决议后冲突横幅应关闭并切换为可审阅的覆盖 Diff"
            );
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "diff-viewer"))
                    .is_some(),
                "覆盖决议后应立即可见精确原文 Diff"
            );
        })
        .expect("demo drift overwrite shows diff");

        cx.update(|cx| {
            let model = demo_store.read(cx).model();
            let modal = model.sync_diff_modal.as_ref().expect("ready modal");
            assert!(modal.is_ready_to_apply());
            assert!(modal.drift_path.is_none());
            assert!(
                modal
                    .diff
                    .as_ref()
                    .is_some_and(|d| d.files.iter().any(|f| f.path == "~/.claude/CLAUDE.md"))
            );
        });
    }
}
