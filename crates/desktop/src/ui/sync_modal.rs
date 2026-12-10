//! 同步配置行级 Diff 确认面板（Sync Proof Sheet，`SyncDiffModal`）。
//!
//! 遵循 `DESIGN.md` Overlays / Diff 规范与 `crates/desktop/AGENTS.md` 最小侵入落盘约束：
//! - 采用 468px 右侧滑出式 Proof Sheet，叠在 `scrim` 遮罩层之上（浅色 `0.28` / 深色 `0.45`），
//!   内置 `240ms ease-drawer` 入场动画并严格遵循系统 `reduce_motion` 设置；
//! - 自带 `FocusHandle`、焦点捕获与 `Esc` 关闭（写入进行中锁定不可关闭）；
//! - 顶部先展示人类可读的语义变更摘要（接管模式、默认模型、工具授权/移除变更），
//!   下方提供可折叠的原文统一 Diff（增删行左侧 `2px` 语义色竖条 + `28px` 行号槽 + 发丝线分隔，
//!   零冗余边框徽章）；
//! - 内凹 `bench` 底栏提供「还原接入前快照」幽灵按钮（存在快照时直连 `store.rollback_agent_sync`）、
//!   「取消」与固定宽度「确认写入」主按钮；
//! - 严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, App, BoxShadow, ClickEvent, ElementId, Entity,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div, px,
    svg,
};

use crate::agent_sync::AgentOwnershipMode;
use crate::demo::PendingChangeKind;
use crate::diff_util::{DiffHunk, DiffLine, DiffLineKind, FileChangeKind, FileDiff, PreviewDiff};
use crate::icons::agent_icon_path;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{StatusTone, ZpButton};
use crate::ui::state::{DesktopModel, DesktopStore, SyncDiffSession};

type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Proof Sheet 顶部语义变更摘要的单条记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticChangeRow {
    /// 对象或配置项名称（如 `"接管模式"`、`"默认模型"`、`"postgres-ro"`）。
    pub label: String,
    /// 面向用户的语义变更描述（如 `"合并接管"`、`"claude-opus-4-6"`、`"授权接入"`、`"移除授权"`）。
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

/// 生成 Diff 汇总文案（`N 个文件变更 · +A / -D 行`）。
pub fn format_diff_summary(
    files_changed: usize,
    lines_added: usize,
    lines_removed: usize,
) -> String {
    format!("{files_changed} 个文件变更 · +{lines_added} / -{lines_removed} 行")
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

/// 提取文件页签展示用的紧凑路径尾段（保留最多两级目录，便于区分同名 `SKILL.md`）。
pub fn short_file_label(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return "未命名文件".to_string();
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    match parts.len() {
        0 => trimmed.to_string(),
        1 => parts[0].to_string(),
        n => format!("{}/{}", parts[n - 2], parts[n - 1]),
    }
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
            detail: "解除接管并移除受管条目".to_string(),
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
        rows.push(SemanticChangeRow {
            label: "接管模式".to_string(),
            detail: ownership_mode_display_label(agent.policy.mode).to_string(),
            detail_is_mono: false,
            tone: StatusTone::Warn,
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
                tone: StatusTone::Warn,
            });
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
            PendingChangeKind::Write => ("授权接入", StatusTone::Live),
            PendingChangeKind::Remove => ("移除授权", StatusTone::Err),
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
        store.update(cx, |s, cx| s.close_sync_diff_modal(cx));
        if let Some(cb) = on_dismiss {
            cb(window, cx);
        }
    }

    fn render_semantic_summary(
        modal_id: &ElementId,
        rows: &[SemanticChangeRow],
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        v_flex()
            .id((modal_id.clone(), "semantic-summary"))
            .test_support()
            .w_full()
            .flex_shrink_0()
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
                let detail_tip = SharedString::from(row.detail.clone());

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
                        div()
                            .id((
                                modal_id.clone(),
                                SharedString::from(format!("sem-detail-{ix}")),
                            ))
                            .max_w(px_to_rems(220.0))
                            .flex_shrink_0()
                            .truncate()
                            .text_color(detail_color)
                            .zp_text(detail_role, &fonts)
                            .tooltip(move |window, cx| {
                                Tooltip::new(detail_tip.clone()).build(window, cx)
                            })
                            .child(row.detail.clone()),
                    )
            }))
    }

    fn render_file_tabs(
        modal_id: &ElementId,
        files: &[FileDiff],
        selected_path: &Option<String>,
        selected_state: Entity<Option<String>>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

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

        h_flex()
            .id((modal_id.clone(), "file-tabs"))
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.xs)
            .gap(tokens.spacing.md)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .child(all_tab)
            .children(files.iter().map(|file| {
                let path_key = file.path.clone();
                let is_active = selected_path.as_deref() == Some(file.path.as_str());
                let state_handle = selected_state.clone();
                let full_tip = SharedString::from(file.path.clone());
                let short_label = short_file_label(&file.path);

                div()
                    .id((
                        modal_id.clone(),
                        SharedString::from(format!("tab:{}", file.path)),
                    ))
                    .test_support()
                    .relative()
                    .flex_shrink_0()
                    .max_w(px_to_rems(200.0))
                    .h(tokens.height.control)
                    .px(tokens.spacing.xs)
                    .flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .text_color(if is_active { c.ink } else { c.ink_3 })
                    .zp_text(tokens.typography.mono, &fonts)
                    .hover(move |s| s.text_color(if is_active { c.ink } else { c.ink_2 }))
                    .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                    .on_click(move |_, _, cx| {
                        state_handle.update(cx, |slot, cx| {
                            *slot = Some(path_key.clone());
                            cx.notify();
                        });
                    })
                    .child(div().truncate().child(short_label))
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
            }))
    }

    fn render_file_section(modal_id: &ElementId, file: &FileDiff, cx: &App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let full_path_tip = SharedString::from(file.path.clone());
        let file_elem_id = (
            modal_id.clone(),
            SharedString::from(format!("file:{}", file.path)),
        );

        v_flex()
            .id(file_elem_id)
            .w_full()
            .flex_shrink_0()
            .border_b_1()
            .border_color(c.line)
            // 极简文件路径头（无边框胶囊徽章）
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .bg(c.bench)
                    .border_b_1()
                    .border_color(c.line)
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
                                div()
                                    .id((
                                        modal_id.clone(),
                                        SharedString::from(format!("path:{}", file.path)),
                                    ))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(full_path_tip.clone()).build(window, cx)
                                    })
                                    .child(file.path.clone()),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(
                                div()
                                    .text_color(c.diff_add_fg)
                                    .child(format!("+{}", file.lines_added)),
                            )
                            .child(div().text_color(c.ink_4).child("/"))
                            .child(
                                div()
                                    .text_color(c.diff_del_fg)
                                    .child(format!("-{}", file.lines_removed)),
                            ),
                    ),
            )
            .when(file.hunks.is_empty(), |this| {
                this.child(
                    div()
                        .w_full()
                        .flex_shrink_0()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.md)
                        .bg(c.slab)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("该文件内容无差异"),
                )
            })
            .children(file.hunks.iter().map(|hunk| Self::render_hunk(hunk, cx)))
    }

    fn render_hunk(hunk: &DiffHunk, cx: &App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        v_flex()
            .w_full()
            .flex_shrink_0()
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xs)
                    .bg(c.bench)
                    .border_b_1()
                    .border_color(c.line)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(hunk.header()),
            )
            .children(
                hunk.lines
                    .iter()
                    .map(|line| Self::render_diff_line(line, cx)),
            )
    }

    fn render_diff_line(line: &DiffLine, cx: &App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let (bar_color, row_bg, text_fg, prefix_fg) = match line.kind {
            DiffLineKind::Added => (c.live_fg, c.diff_add_bg, c.diff_add_fg, c.diff_add_fg),
            DiffLineKind::Removed => (c.err_fg, c.diff_del_bg, c.diff_del_fg, c.diff_del_fg),
            DiffLineKind::Context => (c.slab.opacity(0.0), c.slab, c.ink_2, c.ink_4),
        };
        let line_num = line
            .new_line
            .or(line.old_line)
            .map_or_else(String::new, |n| n.to_string());
        let prefix = line.kind.prefix().to_string();

        h_flex()
            .w_full()
            .flex_shrink_0()
            .items_start()
            .border_l_2()
            .border_color(bar_color)
            .pl(tokens.spacing.sm)
            .pr(tokens.spacing.lg)
            .py(tokens.spacing.xxs)
            .gap(tokens.spacing.sm)
            .bg(row_bg)
            .zp_text(tokens.typography.mono, &fonts)
            // 紧凑 28px 行号槽 + 发丝线分隔
            .child(
                div()
                    .w(px_to_rems(28.0))
                    .flex_shrink_0()
                    .pr(tokens.spacing.xs)
                    .border_r_1()
                    .border_color(c.line)
                    .text_right()
                    .text_color(c.ink_3)
                    .zp_tabular_nums()
                    .child(line_num),
            )
            // 统一前缀 (+ / - / 空格)
            .child(
                div()
                    .w(px_to_rems(12.0))
                    .flex_shrink_0()
                    .text_center()
                    .text_color(prefix_fg)
                    .child(prefix),
            )
            // 文本正文（允许超长行自然折行，绝不撑破 468px 抽屉宽度）
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_color(text_fg)
                    .child(if line.text.is_empty() {
                        " ".to_string()
                    } else {
                        line.text.clone()
                    }),
            )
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
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.control, &fonts)
                            .child(toggle_label),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xxs)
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

    fn render_sheet_body(
        modal_id: &ElementId,
        session: &SyncDiffSession,
        semantic_rows: &[SemanticChangeRow],
        raw_expanded_state: Entity<bool>,
        selected_file_state: Entity<Option<String>>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let raw_expanded = *raw_expanded_state.read(cx);
        let selected_path = selected_file_state.read(cx).clone();

        let mut body = v_flex()
            .id((modal_id.clone(), "diff-scroll"))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .bg(c.slab);

        if !semantic_rows.is_empty() {
            body = body.child(Self::render_semantic_summary(modal_id, semantic_rows, cx));
        }

        if session.loading {
            return body.child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xxl)
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.body, &fonts)
                            .child("正在生成本地配置文件 Diff 预览…"),
                    ),
            );
        }

        let Some(diff) = session.diff.as_ref() else {
            return body.child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xxl)
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.body, &fonts)
                            .child("尚未获取到配置差异预览。"),
                    ),
            );
        };

        if diff.files.is_empty() {
            return body.child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xxl)
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.body, &fonts)
                            .child("当前本地配置已与 ZenPie 目标状态一致，没有待写入的文件变更。"),
                    ),
            );
        }

        body = body.child(Self::render_raw_diff_toggle(
            modal_id,
            diff,
            raw_expanded,
            raw_expanded_state,
            cx,
        ));

        if !raw_expanded {
            return body;
        }

        if !diff.files.is_empty() {
            body = body.child(Self::render_file_tabs(
                modal_id,
                &diff.files,
                &selected_path,
                selected_file_state,
                cx,
            ));
        }

        let visible_files: Vec<&FileDiff> = match selected_path.as_deref() {
            Some(target) => {
                let matched: Vec<&FileDiff> =
                    diff.files.iter().filter(|f| f.path == target).collect();
                if matched.is_empty() {
                    diff.files.iter().collect()
                } else {
                    matched
                }
            }
            None => diff.files.iter().collect(),
        };

        body.children(
            visible_files
                .into_iter()
                .map(|file| Self::render_file_section(modal_id, file, cx)),
        )
    }
}

impl RenderOnce for SyncDiffModal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (session, semantic_rows, agent_config_path, has_snapshot) = {
            let store_read = self.store.read(cx);
            let model = store_read.model();
            let Some(session) = model.sync_diff_modal.clone() else {
                return div().into_any_element();
            };
            let semantic_rows = build_semantic_changes(model, &session);
            let agent = model
                .find_agent(&session.plugin_id)
                .or_else(|| model.find_agent(&session.agent_id));
            let agent_config_path = agent.and_then(|a| a.config_path.clone());
            let has_snapshot = agent.is_some_and(|a| a.last_snapshot.is_some());
            (session, semantic_rows, agent_config_path, has_snapshot)
        };

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let m = tokens.motion;
        let reduced_motion = cx.reduce_motion();

        let modal_id = self.id.clone();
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

        // 模态专属 FocusHandle + 自动捕获焦点与焦点环陷阱（F16）
        let sheet_focus = window
            .use_keyed_state((modal_id.clone(), "sheet-focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let last_focused_session =
            window.use_keyed_state((modal_id.clone(), "focused-session"), cx, |_, _| {
                SharedString::from("")
            });
        let open_session_id =
            SharedString::from(format!("{}:{}", session.plugin_id, session.is_unsync));
        if *last_focused_session.read(cx) != open_session_id {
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
        let trap_focus_handle = sheet_focus.clone();

        let applying = session.applying;
        let can_apply = session.is_ready_to_apply();
        let confirm_label = sync_confirm_button_label(session.is_unsync, applying);

        let close_btn = div()
            .id((modal_id.clone(), "close-slot"))
            .test_support()
            .flex_shrink_0()
            .child(
                ZpButton::new((modal_id.clone(), "close"))
                    .icon_only()
                    .icon(IconName::Close)
                    .disabled(applying)
                    .tooltip("关闭预览 (Esc)")
                    .on_click(move |_: &ClickEvent, window, cx| {
                        Self::dismiss(&close_store, &close_dismiss, window, cx);
                    }),
            );

        let cancel_btn = div()
            .id((modal_id.clone(), "cancel-slot"))
            .test_support()
            .flex_shrink_0()
            .child(
                ZpButton::new((modal_id.clone(), "cancel"))
                    .ghost()
                    .label("取消")
                    .disabled(applying)
                    .on_click(move |_: &ClickEvent, window, cx| {
                        Self::dismiss(&cancel_store, &cancel_dismiss, window, cx);
                    }),
            );

        let apply_btn = div()
            .id((modal_id.clone(), "apply-slot"))
            .test_support()
            .flex_shrink_0()
            .child(
                ZpButton::new((modal_id.clone(), "apply"))
                    .primary()
                    .fixed_width(px(96.0))
                    .label(confirm_label)
                    .disabled(!can_apply)
                    .on_click(move |_: &ClickEvent, _, cx| {
                        apply_store.update(cx, |s, cx| {
                            s.apply_sync_diff(cx);
                        });
                    }),
            );

        let rollback_control = if has_snapshot {
            div()
                .id((modal_id.clone(), "rollback-slot"))
                .test_support()
                .flex_shrink_0()
                .child(
                    ZpButton::new((modal_id.clone(), "rollback"))
                        .ghost()
                        .label("还原接入前快照")
                        .disabled(applying)
                        .on_click(move |_: &ClickEvent, window, cx| {
                            let rolled_back = rollback_store.update(cx, |s, cx| {
                                s.rollback_agent_sync(&rollback_plugin_id, None, cx)
                            });
                            if rolled_back {
                                Self::dismiss(&rollback_store, &rollback_dismiss, window, cx);
                            }
                        }),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("写入前自动保留快照")
                .into_any_element()
        };

        let slide_duration = if reduced_motion {
            Duration::ZERO
        } else {
            m.drawer_enter
        };
        let easing = m.gpui_ease_drawer();
        let drawer_shadows = tokens.shadow.drawer_shadows();
        let slide_travel = px(20.0);

        let sheet = v_flex()
            .id(modal_id.clone())
            .test_support()
            .relative()
            .w(tokens.layout.drawer_width)
            .max_w_full()
            .h_full()
            .bg(c.slab)
            .border_l_1()
            .border_color(c.line_strong)
            .overflow_hidden()
            .track_focus(&sheet_focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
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
                } else if ev.keystroke.key == "tab" {
                    // 焦点陷阱：阻止 Tab 逸出至遮罩后的底层工作台
                    if !trap_focus_handle.contains_focused(window, cx) {
                        window.focus(&trap_focus_handle, cx);
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            // 1. 顶栏：Agent 单色品牌图标 + 标题/主配置路径 + 关闭按钮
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
                                let path_tip = SharedString::from(path.clone());
                                this.child(
                                    h_flex()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            div()
                                                .id((modal_id.clone(), "header-path"))
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(path_tip.clone()).build(window, cx)
                                                })
                                                .child(path),
                                        )
                                        .when(file_count > 1, |row| {
                                            row.child(
                                                div()
                                                    .flex_shrink_0()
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
            // 2. 可选事实错误横幅（使用 AA 对比度 err_fg）
            .when_some(session.error.clone(), |this, err_msg| {
                this.child(
                    h_flex()
                        .id((modal_id.clone(), "error-banner"))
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
            })
            // 3. 语义变更摘要 + 可折叠原文统一 Diff
            .child(Self::render_sheet_body(
                &modal_id,
                &session,
                &semantic_rows,
                raw_expanded_state,
                selected_file_state,
                cx,
            ))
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
            .with_animation(
                (modal_id.clone(), open_session_id),
                Animation::new(slide_duration).with_easing(move |t| easing.sample(t)),
                move |this, delta| {
                    let (offset, opacity) = if reduced_motion {
                        (px(0.0), 1.0)
                    } else {
                        (slide_travel * (1.0 - delta), 0.12 + 0.88 * delta)
                    };
                    this.left(offset)
                        .opacity(opacity)
                        .shadow(scale_shadows(&drawer_shadows, opacity.powi(3)))
                },
            );

        // scrim 遮罩 + 468px 右侧滑出式 Proof Sheet
        div()
            .id((modal_id, "scrim"))
            .test_support()
            .absolute()
            .inset_0()
            .bg(c.scrim)
            .flex()
            .justify_end()
            .items_stretch()
            .on_click(move |_, window, cx| {
                Self::dismiss(&scrim_store, &scrim_dismiss, window, cx);
            })
            .child(sheet)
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

        assert_eq!(format_diff_summary(2, 14, 3), "2 个文件变更 · +14 / -3 行");
        assert_eq!(
            short_file_label("~/.claude/skills/verify-test/SKILL.md"),
            "verify-test/SKILL.md"
        );
        assert_eq!(short_file_label("~/.claude.json"), "~/.claude.json");

        // 验证语义变更摘要派生：包含接管模式、默认模型与待写入工具
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let _ = model.begin_plan_agent_sync("claude", false);
        let session = model
            .sync_diff_modal
            .clone()
            .expect("claude sync session created");
        let rows = build_semantic_changes(&model, &session);
        assert!(
            rows.iter()
                .any(|r| r.label == "接管模式" && r.detail == "完全接管"),
            "语义摘要应含接管模式: {rows:?}"
        );
        assert!(
            rows.iter().any(|r| r.label == "默认模型"
                && r.detail == "claude-opus-4-6"
                && r.detail_is_mono),
            "语义摘要应含默认模型: {rows:?}"
        );
        assert!(
            rows.iter()
                .any(|r| r.detail == "授权接入" && r.tone == StatusTone::Live),
            "语义摘要应含待写入工具授权变更: {rows:?}"
        );

        // OpenCode 默认处于 Merge 模式，语义摘要应准确写作「合并接管」而非「只读监控」
        let _ = model.begin_plan_agent_sync("opencode", false);
        let oc_session = model
            .sync_diff_modal
            .clone()
            .expect("opencode sync session created");
        let oc_rows = build_semantic_changes(&model, &oc_session);
        assert!(
            oc_rows
                .iter()
                .any(|r| r.label == "接管模式" && r.detail == "合并接管"),
            "Merge 模式语义摘要必须为「合并接管」: {oc_rows:?}"
        );
        assert!(
            oc_rows
                .iter()
                .any(|r| r.detail == "移除授权" && r.tone == StatusTone::Err),
            "待移除工具应以 Err 色标明「移除授权」: {oc_rows:?}"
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
            store.update(cx, |s, cx| s.plan_agent_sync("claude", cx));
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

            // 验证 468px 右侧 Proof Sheet 几何与语义摘要区
            let sheet_bounds = window.find("sync-diff-modal").bounds();
            assert!((f32::from(sheet_bounds.size.width) - 468.0).abs() < 1.5);
            assert!((f32::from(sheet_bounds.size.height) - 640.0).abs() < 1.5);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "semantic-summary"))
                    .is_some()
            );

            // 折叠再展开原文 Diff
            window.click((ElementId::from("sync-diff-modal"), "raw-diff-toggle"), cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "tab-all"))
                    .is_none()
            );
            window.click((ElementId::from("sync-diff-modal"), "raw-diff-toggle"), cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find((ElementId::from("sync-diff-modal"), "tab-all"))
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
                s.toggle_tool_assignment("pi", crate::matrix::Capability::Mcp, "github", cx);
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

        // 1. 多文件预览下验证文件页签切换与“全部文件”恢复
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        cx.update(|cx| {
            store.update(cx, |s, cx| {
                // 为 claude 制造一个 Skills 变更以确保预览含 2+ 个文件
                s.toggle_tool_assignment(
                    "claude",
                    crate::matrix::Capability::Skills,
                    "docstrata",
                    cx,
                );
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

        // 2. Live 模式下点击应用后进入 applying = true，此时取消与关闭按钮不可关闭模态
        let (cmd_tx, mut cmd_rx) = unbounded_channel();
        let (upd_tx, upd_rx) = unbounded_channel();
        let live_store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
        let preview = Preview {
            agent: "agent-claude".into(),
            digest: "live-digest-01".into(),
            changes: vec![FileChange {
                path: "~/.claude.json".into(),
                real: std::path::PathBuf::from("/tmp/.claude.json"),
                before: Some("{\"a\":1}\n".into()),
                after: Some("{\"a\":2}\n".into()),
            }],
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
        .expect("verify applying lock");

        // 确认后端收到了 ApplyAgentSync 命令
        let cmd = cmd_rx.try_recv().expect("ApplyAgentSync command sent");
        assert!(matches!(
            cmd,
            crate::session::Command::ApplyAgentSync { plugin_id, .. } if plugin_id == "agent-claude"
        ));
    }
}
