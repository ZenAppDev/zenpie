//! `SyncDiffModal` 的语义变更摘要、多文件页签滚动条与虚拟化统一 Diff 主体面板。

use std::time::Duration;

use gpui_kit::base::{InteractiveElementExt as _, ScrollableMask, Transition, transition};
use gpui_kit::component::diff::{
    Diff, DiffChangeIndicator, DiffFile, DiffHunkSeparator, DiffState,
};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ElementId, Entity, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled, TestSupportExt as _,
    Window, div, linear_color_stop, linear_gradient, point, px,
};

use super::helpers::{SemanticChangeRow, deduplicate_file_tab_labels, detect_diff_format_label};
use crate::diff_util::{FileDiff, PreviewDiff};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, StatusTone};
use crate::ui::state::SyncDiffSession;

/// 文件页签横向翻页按钮每次点击的滚动步长（像素）。
const FILE_TABS_SCROLL_STEP_PX: f32 = 148.0;

/// 顶部语义变更摘要在原文 Diff 展开时的最大高度（避免多条能力变更挤占 Diff 视口）。
const SEMANTIC_SUMMARY_MAX_HEIGHT_PX: f32 = 200.0;

/// 多文件页签的横向滚动与首帧探测状态（按模态 ID 持久缓存）。
pub(super) struct FileTabsScrollState {
    pub(super) handle: ScrollHandle,
    pub(super) primed_key: SharedString,
}

/// 模态按帧复用的内部状态句柄集合（避免渲染辅助方法参数膨胀）。
pub(super) struct SyncModalViewHandles {
    pub(super) selected_file: Entity<Option<String>>,
    pub(super) raw_expanded: Entity<bool>,
    pub(super) tabs_scroll: Entity<FileTabsScrollState>,
    pub(super) diff_state: Entity<DiffState>,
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

/// 顶部语义变更摘要列表（无状态子视图）。
#[derive(IntoElement)]
struct SemanticSummaryList {
    modal_id: ElementId,
    rows: Vec<SemanticChangeRow>,
    cap_height: bool,
}

impl RenderOnce for SemanticSummaryList {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let modal_id = &self.modal_id;

        let list = v_flex()
            .w_full()
            .bg(c.slab)
            .children(self.rows.iter().enumerate().map(|(ix, row)| {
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
            .child(if self.cap_height && self.rows.len() > 4 {
                list.max_h(px_to_rems(SEMANTIC_SUMMARY_MAX_HEIGHT_PX))
                    .overflow_y_scrollbar()
                    .id((modal_id.clone(), "semantic-summary-scroll"))
                    .into_any_element()
            } else {
                list.into_any_element()
            })
    }
}

/// 原文 Diff 折叠/展开控制栏（无状态子视图）。
#[derive(IntoElement)]
struct RawDiffToggleBar {
    modal_id: ElementId,
    format_label: &'static str,
    lines_added: usize,
    lines_removed: usize,
    expanded: bool,
    expanded_state: Entity<bool>,
}

impl RenderOnce for RawDiffToggleBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let toggle_label = if self.expanded {
            "收起原文变更"
        } else {
            "查看原文变更"
        };
        let expanded_state = self.expanded_state;

        h_flex()
            .id((self.modal_id, "raw-diff-toggle"))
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
                    .child(self.format_label),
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
                                    .child(format!("+{}", self.lines_added)),
                            )
                            .child(div().text_color(c.ink_4).child("/"))
                            .child(
                                div()
                                    .text_color(c.diff_del_fg)
                                    .child(format!("-{} 行", self.lines_removed)),
                            ),
                    )
                    .child(
                        Icon::new(if self.expanded {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px_to_rems(13.0))
                        .text_color(c.ink_3),
                    ),
            )
    }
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
        .child(ScrollableMask::vertical_wheel(&handle).id((modal_id.clone(), "file-tabs-wheel")))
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
) -> impl IntoElement {
    RawDiffToggleBar {
        modal_id: modal_id.clone(),
        format_label: detect_diff_format_label(&diff.files),
        lines_added: diff.summary.lines_added,
        lines_removed: diff.summary.lines_removed,
        expanded,
        expanded_state,
    }
}

/// 渲染 Proof Sheet 主体区域（语义变更摘要 + 可折叠虚拟化原文统一 Diff）。
pub(super) fn render_sheet_body(
    modal_id: &ElementId,
    session_key: &SharedString,
    session: &SyncDiffSession,
    semantic_rows: Vec<SemanticChangeRow>,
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
        body = body.child(SemanticSummaryList {
            modal_id: modal_id.clone(),
            rows: semantic_rows,
            cap_height: raw_expanded,
        });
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

    body = body.child(render_raw_diff_toggle(
        modal_id,
        diff,
        raw_expanded,
        handles.raw_expanded.clone(),
    ));

    if !raw_expanded {
        return body;
    }

    body = body.child(render_file_tabs(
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
        let selected_file_path =
            selected_path.or_else(|| (diff.files.len() == 1).then(|| diff.files[0].path.clone()));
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
