//! 同步配置行级 Diff 确认模态面板（`SyncDiffModal`）。
//!
//! 遵循 `DESIGN.md` Overlays / Diff 规范与 `crates/desktop/AGENTS.md` 最小侵入落盘约束：
//! - 任何写入用户本地 Agent 配置文件的操作必须先经由本面板展示完整行级 Diff，由用户显式确认后才落盘；
//! - 叠在 `scrim` 遮罩层之上，使用 `slab` 实面、`8px` 圆角与浮层投影（自带 1px 描边环，不重复外描边）；
//! - 行级差异严格消费 `diff-add-fg` / `diff-add-bg` 与 `diff-del-fg` / `diff-del-bg` 语义 Token，
//!   路径、行号与增删计数统一使用 `Geist Mono 12px`；
//! - 写入中（`applying == true`）禁用确认、取消与遮罩关闭并切换文案为 `"正在写入…"`，避免重复提交；
//! - 严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

use std::fmt;
use std::rc::Rc;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClickEvent, ElementId, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled,
    TestSupportExt as _, Window, div,
};

use crate::diff_util::{DiffHunk, DiffLine, DiffLineKind, FileChangeKind, FileDiff, PreviewDiff};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::ZpButton;
use crate::ui::state::{DesktopStore, SyncDiffSession};

type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// 返回同步确认按钮的正式中文文案（按 `DESIGN.md` Copy 规范使用“动词 + 对象”）。
pub const fn sync_confirm_button_label(is_unsync: bool, applying: bool) -> &'static str {
    if applying {
        "正在写入…"
    } else if is_unsync {
        "确认解绑还原"
    } else {
        "应用配置变更"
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

/// 生成模态顶栏汇总文案（`N 个文件变更 · +A / -D 行`）。
pub fn format_diff_summary(
    files_changed: usize,
    lines_added: usize,
    lines_removed: usize,
) -> String {
    format!("{files_changed} 个文件变更 · +{lines_added} / -{lines_removed} 行")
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

/// 同步配置 Diff 确认面板（当 `store.model().sync_diff_modal` 为 `Some` 时叠于 `scrim` 遮罩上方）。
#[derive(IntoElement)]
pub struct SyncDiffModal {
    id: ElementId,
    store: Entity<DesktopStore>,
    on_dismiss: Option<DismissCallback>,
}

impl SyncDiffModal {
    /// 创建绑定至 [`DesktopStore`] 的同步 Diff 确认模态。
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

    /// 注册模态关闭后的额外回调（如由父视图将焦点归还触发控件）。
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
            .py(tokens.spacing.sm)
            .gap(tokens.spacing.lg)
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
                let kind_label = file_change_kind_label(file.kind);
                let (badge_fg, badge_bg) = Self::kind_colors(file.kind, cx);

                div()
                    .id((
                        modal_id.clone(),
                        SharedString::from(format!("tab:{}", file.path)),
                    ))
                    .test_support()
                    .relative()
                    .flex_shrink_0()
                    .max_w(px_to_rems(280.0))
                    .h(tokens.height.control)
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
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(tokens.spacing.xs)
                            .rounded(tokens.radius.sm)
                            .bg(badge_bg)
                            .text_color(badge_fg)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(kind_label),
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
            }))
    }

    fn kind_colors(kind: FileChangeKind, cx: &App) -> (gpui_kit::Hsla, gpui_kit::Hsla) {
        let c = zp_tokens(cx).colors;
        match kind {
            FileChangeKind::Added => (c.diff_add_fg, c.diff_add_bg),
            FileChangeKind::Modified => (c.ink_2, c.bench),
            FileChangeKind::Deleted => (c.diff_del_fg, c.diff_del_bg),
            FileChangeKind::Unchanged => (c.ink_3, c.bench),
        }
    }

    fn render_file_section(modal_id: &ElementId, file: &FileDiff, cx: &App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let (badge_fg, badge_bg) = Self::kind_colors(file.kind, cx);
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
            // 文件路径与变更形态头（实面 + 发丝线，无框中框）
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .bg(c.slab)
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
                                Icon::new(IconName::FileText)
                                    .size(px_to_rems(13.0))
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
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(full_path_tip.clone()).build(window, cx)
                                    })
                                    .child(file.path.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(tokens.spacing.xs)
                                    .py(tokens.spacing.xxs)
                                    .rounded(tokens.radius.sm)
                                    .bg(badge_bg)
                                    .border_1()
                                    .border_color(c.line)
                                    .text_color(badge_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(file_change_kind_label(file.kind)),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .zp_text(tokens.typography.mono, &fonts)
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
            // Hunk 与统一行级差异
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

        let (row_bg, text_fg, prefix_fg) = match line.kind {
            DiffLineKind::Added => (c.diff_add_bg, c.diff_add_fg, c.diff_add_fg),
            DiffLineKind::Removed => (c.diff_del_bg, c.diff_del_fg, c.diff_del_fg),
            DiffLineKind::Context => (c.slab, c.ink_2, c.ink_4),
        };
        let old_num = line.old_line.map_or_else(String::new, |n| n.to_string());
        let new_num = line.new_line.map_or_else(String::new, |n| n.to_string());
        let prefix = line.kind.prefix().to_string();

        h_flex()
            .w_full()
            .flex_shrink_0()
            .items_start()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.xxs)
            .gap(tokens.spacing.sm)
            .bg(row_bg)
            .zp_text(tokens.typography.mono, &fonts)
            // 旧文件行号
            .child(
                div()
                    .w(px_to_rems(36.0))
                    .flex_shrink_0()
                    .text_right()
                    .text_color(c.ink_3)
                    .child(old_num),
            )
            // 新文件行号
            .child(
                div()
                    .w(px_to_rems(36.0))
                    .flex_shrink_0()
                    .text_right()
                    .text_color(c.ink_3)
                    .child(new_num),
            )
            // 统一前缀 (+ / - / 空格)
            .child(
                div()
                    .w(px_to_rems(14.0))
                    .flex_shrink_0()
                    .text_center()
                    .text_color(prefix_fg)
                    .child(prefix),
            )
            // 文本正文（允许超长行自然折行，绝不撑破弹窗宽度）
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

    fn render_diff_body(
        modal_id: &ElementId,
        session: &SyncDiffSession,
        selected_path: &Option<String>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let body = v_flex()
            .id((modal_id.clone(), "diff-scroll"))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .bg(c.bench);

        if session.loading {
            return body.child(
                v_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xxl)
                    .items_center()
                    .justify_center()
                    .gap(tokens.spacing.sm)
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

    fn render_header_summary(
        session: &SyncDiffSession,
        diff: Option<&PreviewDiff>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        if session.loading {
            return h_flex().flex_shrink_0().items_center().child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .child("正在生成预览…"),
            );
        }

        if let Some(diff) = diff {
            let s = diff.summary;
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(tokens.spacing.xs)
                .zp_text(tokens.typography.mono, &fonts)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .child(format!("{} 个文件变更", s.files_changed)),
                )
                .child(div().text_color(c.ink_4).child("·"))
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
                )
        } else {
            h_flex().flex_shrink_0()
        }
    }
}

impl RenderOnce for SyncDiffModal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(session) = self.store.read(cx).model().sync_diff_modal.clone() else {
            return div().into_any_element();
        };

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let modal_id = self.id.clone();
        let store = self.store.clone();
        let on_dismiss = self.on_dismiss.clone();

        // 按会话键保存文件页签选中项（切换 Agent 或刷新预览后自动归零至“全部文件”）
        let session_key = SharedString::from(format!(
            "sync-diff-tab:{}:{}:{}",
            session.plugin_id,
            session.is_unsync,
            session
                .diff
                .as_ref()
                .map_or("loading", |d| d.digest.as_str())
        ));
        let selected_file_state = window.use_keyed_state(session_key, cx, |_, _| None::<String>);
        let selected_file = selected_file_state.read(cx).clone();

        let title_text = if session.is_unsync {
            format!("解除接管预览 · {}", session.agent_name)
        } else {
            format!("配置同步预览 · {}", session.agent_name)
        };
        let footer_note = if session.is_unsync {
            "仅移除 ZenPie 受管配置条目，确认前自动保留还原快照"
        } else {
            "确认写入前将自动生成还原快照，可随时一键回滚"
        };

        let scrim_store = store.clone();
        let scrim_dismiss = on_dismiss.clone();
        let close_store = store.clone();
        let close_dismiss = on_dismiss.clone();
        let cancel_store = store.clone();
        let cancel_dismiss = on_dismiss.clone();
        let apply_store = store.clone();
        let key_store = store.clone();
        let key_dismiss = on_dismiss.clone();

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
                    .label(confirm_label)
                    .disabled(!can_apply)
                    .on_click(move |_: &ClickEvent, _, cx| {
                        apply_store.update(cx, |s, cx| {
                            s.apply_sync_diff(cx);
                        });
                    }),
            );

        // scrim 遮罩 + 居中模态（符合 DESIGN.md Overlays & Topmost First Rule）
        div()
            .id((modal_id.clone(), "scrim"))
            .test_support()
            .absolute()
            .inset_0()
            .bg(c.scrim)
            .flex()
            .items_center()
            .justify_center()
            .p(tokens.spacing.xl)
            .on_click(move |_, window, cx| {
                Self::dismiss(&scrim_store, &scrim_dismiss, window, cx);
            })
            .on_key_down(move |ev, window, cx| {
                if ev.keystroke.key == "escape" && !applying {
                    Self::dismiss(&key_store, &key_dismiss, window, cx);
                    cx.stop_propagation();
                }
            })
            .child(
                v_flex()
                    .id(modal_id.clone())
                    .test_support()
                    .w(px_to_rems(820.0))
                    .max_w_full()
                    .h(px_to_rems(560.0))
                    .max_h_full()
                    .bg(c.slab)
                    .rounded(tokens.radius.lg)
                    .overflow_hidden()
                    .shadow(tokens.shadow.overlay_shadows())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        // 阻止点击面板内部触发遮罩关闭
                        cx.stop_propagation();
                    })
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    // 1. 56px 顶栏：Agent 名称 + Diff 汇总 + 关闭按钮
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.list_row)
                            .flex_shrink_0()
                            .px(tokens.spacing.xl)
                            .bg(c.slab)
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
                                    .gap(tokens.spacing.md)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.title, &fonts)
                                            .child(title_text),
                                    )
                                    .child(Self::render_header_summary(
                                        &session,
                                        session.diff.as_ref(),
                                        cx,
                                    )),
                            )
                            .child(close_btn),
                    )
                    // 2. 可选事实错误横幅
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
                                        .text_color(c.err),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_color(c.err)
                                        .zp_text(tokens.typography.body, &fonts)
                                        .child(err_msg),
                                ),
                        )
                    })
                    // 3. 文件切换页签（多文件或单文件均清晰列出路径与形态）
                    .when_some(
                        session.diff.as_ref().filter(|d| !d.files.is_empty()),
                        |this, diff| {
                            this.child(Self::render_file_tabs(
                                &modal_id,
                                &diff.files,
                                &selected_file,
                                selected_file_state.clone(),
                                cx,
                            ))
                        },
                    )
                    // 4. 可滚动统一行级 Diff 主体
                    .child(Self::render_diff_body(
                        &modal_id,
                        &session,
                        &selected_file,
                        cx,
                    ))
                    // 5. 56px 固定底栏：快照回滚说明 + 取消 / 显式确认写入按钮
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.list_row)
                            .flex_shrink_0()
                            .px(tokens.spacing.xl)
                            .bg(c.slab)
                            .border_t_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.md)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(footer_note),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .child(cancel_btn)
                                    .child(apply_btn),
                            ),
                    ),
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
    fn pure_helpers_format_labels_and_summary_accurately() {
        assert_eq!(sync_confirm_button_label(false, false), "应用配置变更");
        assert_eq!(sync_confirm_button_label(true, false), "确认解绑还原");
        assert_eq!(sync_confirm_button_label(false, true), "正在写入…");
        assert_eq!(sync_confirm_button_label(true, true), "正在写入…");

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
    }

    #[gpui_kit::test]
    async fn sync_diff_modal_renders_switches_files_and_applies_at_960x640(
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
            .expect("open sync modal test window");

        let pending_before = cx.read_entity(&store, |s, _| s.model().agent_pending_count("claude"));
        assert!(pending_before > 0);

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            let modal_bounds = window.find("sync-diff-modal").bounds();
            assert!(modal_bounds.size.width <= px(960.0));
            assert!(modal_bounds.size.height <= px(640.0));

            // 暗色主题下同样可完整渲染
            apply_theme(ThemeMode::Dark, cx);
            window.render_frame(cx);

            // 点击确认按钮后应写入并关闭模态、清空待同步计数
            window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
        })
        .expect("interact with sync modal");

        cx.update(|cx| {
            let model = store.read(cx).model();
            assert!(model.sync_diff_modal.is_none());
            assert_eq!(model.agent_pending_count("claude"), 0);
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
