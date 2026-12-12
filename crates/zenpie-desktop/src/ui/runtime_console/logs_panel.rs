//! 运行控制台「运行日志」二级页与无状态子视图。

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClipboardItem, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window, div, uniform_list,
};

use super::RuntimeConsoleView;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    FilterInput, OverflowTooltipText, SegmentItem, SegmentedUnderline, StatusTone, ZpButton,
    format_storage_bytes,
};
use crate::ui::state::DesktopStore;
use crate::ui::state_system::FilteredLogLine;
use zenpie_api::LogFileInfo;

/// 紧凑化单行日志预览（剥离 ISO 日期前缀保留时间与正文）。
fn format_compact_log_line(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() > 11
        && trimmed.as_bytes().get(4) == Some(&b'-')
        && trimmed.as_bytes().get(7) == Some(&b'-')
        && matches!(trimmed.as_bytes().get(10), Some(&b'T' | &b' '))
    {
        return trimmed[11..].trim_start().to_string();
    }
    trimmed.to_string()
}

/// 日志文件切换栏（无状态 `RenderOnce` 子视图）。
#[derive(IntoElement)]
struct LogFileBar {
    files: Vec<LogFileInfo>,
    current_tail_name: Option<String>,
    store: Entity<DesktopStore>,
}

impl RenderOnce for LogFileBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let store_files = self.store;

        h_flex()
            .id("rt-logs-file-bar")
            .w_full()
            .h(tokens.height.group_header)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.xs)
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("日志文件"),
            )
            .children(self.files.iter().take(4).map(|f| {
                let active = self.current_tail_name.as_deref() == Some(f.name.as_str());
                let fname = f.name.clone();
                let full_tip = format!("{}（{}）", f.name, format_storage_bytes(f.size_bytes));
                let short_name = f
                    .name
                    .strip_suffix(".log")
                    .unwrap_or(&f.name)
                    .chars()
                    .take(26)
                    .collect::<String>();
                let label = format!("{}（{}）", short_name, format_storage_bytes(f.size_bytes));
                let store_f = store_files.clone();
                ZpButton::new(SharedString::from(format!("rt-log-file-{}", f.name)))
                    .ghost()
                    .small()
                    .selected(active)
                    .label(label)
                    .tooltip(full_tip)
                    .on_click(move |_, _, cx| {
                        store_f.update(cx, |s, cx| {
                            s.load_log_tail_flow(fname.clone(), 200, cx);
                        });
                    })
            }))
    }
}

impl RuntimeConsoleView {
    pub(super) fn render_logs_tab(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let (
            files,
            loading,
            current_tail_name,
            selected_level,
            filtered_lines,
            total_lines,
            diag_summary,
        ) = {
            let model = self.store.read(cx).model();
            let (fl, tl) = model.filtered_log_lines();
            (
                model.log_files().to_vec(),
                model.is_log_tail_loading(),
                model.log_tail().map(|(f, _)| f.to_string()),
                model
                    .selected_log_level()
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_else(|| "all".to_string()),
                fl,
                tl,
                model.build_diagnostic_summary(),
            )
        };

        let refresh_file = current_tail_name
            .clone()
            .or_else(|| files.first().map(|f| f.name.clone()));
        let store_level = self.store.clone();
        let store_refresh = self.store.clone();
        let store_copy = self.store.clone();
        let store_dir = self.store.clone();

        let toolbar = h_flex()
            .id("rt-logs-toolbar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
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
                        SegmentedUnderline::new(
                            "rt-logs-level",
                            vec![
                                SegmentItem::new("all", "全部"),
                                SegmentItem::new("info", "INFO"),
                                SegmentItem::new("warn", "WARN"),
                                SegmentItem::new("error", "ERROR"),
                            ],
                            selected_level,
                        )
                        .on_select(move |lvl: &SharedString, _, cx| {
                            let target = if lvl.as_ref() == "all" {
                                None
                            } else {
                                Some(lvl.to_string())
                            };
                            store_level.update(cx, |s, cx| s.set_log_level_filter(target, cx));
                        }),
                    )
                    .child(
                        div().w(px_to_rems(180.0)).flex_shrink_0().child(
                            FilterInput::filter("rt-logs-search", &self.log_search_input)
                                .prefix_icon(None),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!("{} / {} 行", filtered_lines.len(), total_lines)),
                    )
                    .child(
                        ZpButton::new("rt-logs-refresh")
                            .ghost()
                            .small()
                            .label("刷新")
                            .on_click(move |_, _, cx| {
                                store_refresh.update(cx, |s, cx| {
                                    s.refresh_logs_flow(refresh_file.clone(), cx);
                                });
                            }),
                    )
                    .child(
                        ZpButton::new("rt-logs-copy-summary")
                            .ghost()
                            .small()
                            .label("复制排障摘要")
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    diag_summary.clone(),
                                ));
                                store_copy.update(cx, |s, cx| {
                                    s.notify_system_toast(
                                        "已复制排障摘要至剪贴板",
                                        StatusTone::Live,
                                        cx,
                                    );
                                });
                            }),
                    )
                    .child(
                        ZpButton::new("rt-logs-open-dir")
                            .ghost()
                            .small()
                            .label("日志目录")
                            .on_click(move |_, _, cx| {
                                store_dir.update(cx, |s, cx| s.open_logs_dir_flow(cx));
                            }),
                    ),
            );

        let has_real_lines = !loading && !filtered_lines.is_empty();
        let display_lines: Vec<FilteredLogLine> = if loading {
            vec![FilteredLogLine {
                text: "正在加载最新日志…".into(),
                level: "",
            }]
        } else if filtered_lines.is_empty() {
            vec![FilteredLogLine {
                text: if total_lines == 0 {
                    "暂无日志内容".into()
                } else {
                    "当前筛选条件下无匹配日志".into()
                },
                level: "",
            }]
        } else {
            filtered_lines
        };

        let expanded_ix = if has_real_lines {
            self.expanded_log_index
                .filter(|&ix| ix < display_lines.len())
        } else {
            None
        };
        let expanded_line = expanded_ix.and_then(|ix| display_lines.get(ix).cloned());
        let lines_rc = Rc::new(display_lines);
        let line_count = lines_rc.len();

        let log_list = uniform_list(
            "rt-logs-virtual-list",
            line_count,
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let tokens = zp_tokens(cx);
                let c = tokens.colors;
                let active_exp = this.expanded_log_index;
                range
                    .filter_map(|ix| {
                        let line = lines_rc.get(ix)?;
                        let text_color = match line.level {
                            "ERROR" => c.err_fg,
                            "WARN" => c.warn_fg,
                            _ => c.ink_2,
                        };
                        let is_exp = has_real_lines && active_exp == Some(ix);
                        let row_bg = if is_exp { c.slab } else { c.bench };
                        let compact = if has_real_lines {
                            format_compact_log_line(&line.text)
                        } else {
                            line.text.clone()
                        };
                        Some(
                            h_flex()
                                .id(("rt-log-line", ix))
                                .w_full()
                                .h(px_to_rems(28.0))
                                .px(tokens.spacing.xl)
                                .gap(tokens.spacing.sm)
                                .items_center()
                                .bg(row_bg)
                                .border_b_1()
                                .border_color(c.line.opacity(0.5))
                                .when(has_real_lines, |el| {
                                    el.hover(move |s| s.bg(c.hover_on(row_bg))).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.expanded_log_index =
                                                if this.expanded_log_index == Some(ix) {
                                                    None
                                                } else {
                                                    Some(ix)
                                                };
                                            cx.notify();
                                        }),
                                    )
                                })
                                .when(has_real_lines, |el| {
                                    el.child(
                                        Icon::new(if is_exp {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .size(px_to_rems(11.0))
                                        .text_color(if is_exp { c.ink } else { c.ink_3 }),
                                    )
                                })
                                .child(
                                    OverflowTooltipText::new(
                                        ("rt-log-line-text", ix),
                                        SharedString::from(compact),
                                    )
                                    .full_text(SharedString::from(line.text.clone()))
                                    .role(tokens.typography.mono)
                                    .color(text_color)
                                    .flex_1(),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect()
            }),
        )
        .size_full()
        .track_scroll(&self.log_scroll_handle);

        let expanded_detail = expanded_ix.zip(expanded_line).map(|(ix, line)| {
            let raw = line.text.clone();
            let store_cp = self.store.clone();
            v_flex()
                .id("rt-log-expanded-detail")
                .w_full()
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .bg(c.slab)
                .border_t_1()
                .border_color(c.line_strong)
                .gap(tokens.spacing.xs)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(format!("第 {} 行完整原文", ix + 1)),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new("rt-log-copy-line")
                                        .small()
                                        .icon(IconName::Copy)
                                        .label("复制该行")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                raw.clone(),
                                            ));
                                            store_cp.update(cx, |s, cx| {
                                                s.notify_system_toast(
                                                    "已复制该行日志",
                                                    StatusTone::Live,
                                                    cx,
                                                );
                                            });
                                        }),
                                )
                                .child(
                                    ZpButton::new("rt-log-collapse")
                                        .ghost()
                                        .small()
                                        .label("收起")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.expanded_log_index = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .p(tokens.spacing.sm)
                        .bg(c.bench)
                        .border_1()
                        .border_color(c.line)
                        .rounded(tokens.radius.sm)
                        .text_color(c.ink)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(line.text),
                )
        });

        let file_bar = (!files.is_empty()).then(|| LogFileBar {
            files,
            current_tail_name,
            store: self.store.clone(),
        });

        v_flex()
            .id("rt-logs-tab")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(toolbar)
            .when_some(file_bar, |this, bar| this.child(bar))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(log_list)
                    .child(Scrollbar::vertical(&self.log_scroll_handle).viewport_from_layout()),
            )
            .when_some(expanded_detail, |this, d| this.child(d))
    }
}
