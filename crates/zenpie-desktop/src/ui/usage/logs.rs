//! `PageId::Logs` (`运行日志`) workspace view: live stream & local rolling log file browser.

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{LogEntry, LogFileInfo};

use super::log_parser::{ParsedLogLevel, format_log_ts_hms, parse_and_filter_log_tail};
use super::{format_unix_secs_short, requests_list_section, requests_scroll_column};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, empty_state_card, mono, page_header_bar, section_divider, status_pill, text, tonal_section,
    weight,
};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::{LiveMatrix, format_bytes};

impl ShellView {
    #[inline(never)]
    pub(super) fn live_logs_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = *self.palette();
        let view = {
            let mut slot = self.logs_view.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.clone()
            } else {
                let created = cx.new(|_| LogsWorkspaceView::new(p, live));
                *slot = Some(created.clone());
                created
            }
        };

        view.update(cx, |v, cx| {
            if v.sync(p, live) {
                cx.notify();
            }
        });

        self.padded()
            .min_h_0()
            .overflow_hidden()
            .child(view)
            .into_any_element()
    }
}

pub(in crate::ui) struct LogsWorkspaceView {
    palette: Palette,
    tx: UnboundedSender<Command>,
    mode: usize,
    pub(super) level_filter: usize,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    sse_connected: bool,
    logs: Vec<LogEntry>,
    log_files: Vec<LogFileInfo>,
    pub(super) selected_log_file: Option<String>,
    pending_tail_file: Option<String>,
    prev_live_tail_loading: bool,
    log_tail_content: String,
    pub(super) log_tail_loading: bool,
    copied_tail: bool,
}

impl LogsWorkspaceView {
    fn new(palette: Palette, live: &LiveMatrix) -> Self {
        Self {
            palette,
            tx: live.tx.clone(),
            mode: 0,
            level_filter: live.log_filter,
            search_input: None,
            _search_sub: None,
            sse_connected: live.sse_connected,
            logs: live.logs.clone(),
            log_files: live.log_files.clone(),
            selected_log_file: live.selected_log_file.clone(),
            pending_tail_file: None,
            prev_live_tail_loading: live.log_tail_loading,
            log_tail_content: live.log_tail_content.clone(),
            log_tail_loading: live.log_tail_loading,
            copied_tail: false,
        }
    }

    fn sync(&mut self, palette: Palette, live: &LiveMatrix) -> bool {
        self.tx = live.tx.clone();
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.sse_connected != live.sse_connected {
            self.sse_connected = live.sse_connected;
            changed = true;
        }
        if self.logs != live.logs {
            self.logs = live.logs.clone();
            changed = true;
        }
        if self.log_files != live.log_files {
            self.log_files = live.log_files.clone();
            changed = true;
        }

        if self.selected_log_file.is_none() && live.selected_log_file.is_some() {
            self.selected_log_file = live.selected_log_file.clone();
            self.log_tail_content = live.log_tail_content.clone();
            self.log_tail_loading = live.log_tail_loading;
            changed = true;
        } else if self.selected_log_file.is_some()
            && self.selected_log_file == live.selected_log_file
        {
            self.pending_tail_file = None;
            if self.log_tail_content != live.log_tail_content {
                self.log_tail_content = live.log_tail_content.clone();
                changed = true;
            }
            if self.log_tail_loading != live.log_tail_loading {
                self.log_tail_loading = live.log_tail_loading;
                changed = true;
            }
        } else if self.pending_tail_file.is_some()
            && self.prev_live_tail_loading
            && !live.log_tail_loading
        {
            // Tail request finished with an error before changing `live.selected_log_file`;
            // preserve local file selection while clearing the in-flight spinner.
            self.pending_tail_file = None;
            if self.log_tail_loading {
                self.log_tail_loading = false;
                changed = true;
            }
        }
        self.prev_live_tail_loading = live.log_tail_loading;
        changed
    }

    fn ensure_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("搜索模块、关键词或错误信息…"));
            let sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.search_input = Some(input);
            self._search_sub = Some(sub);
        }
    }

    fn mode_segment(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let hover_bg = state_layer_hover(p, false);
        let options = [
            format!("实时运行日志 ({})", self.logs.len()),
            if self.log_files.is_empty() {
                "本地日志文件".to_string()
            } else {
                format!("本地日志文件 ({})", self.log_files.len())
            },
        ];

        let mut track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.segment_track()));
        for (i, label) in options.into_iter().enumerate() {
            let active = self.mode == i;
            let fg = if active {
                p.on_primary_container()
            } else {
                p.text_secondary
            };
            track = track.child(
                div()
                    .debug_selector(move || format!("logs-mode-{i}"))
                    .id(SharedString::from(format!("logs-mode-{i}")))
                    .h(px(28.))
                    .px(px(14.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container())))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mode = i;
                        if i == 1 {
                            let _ = this.tx.send(Command::LoadLogFiles);
                            if let Some(file) = this
                                .selected_log_file
                                .clone()
                                .or_else(|| this.log_files.first().map(|f| f.name.clone()))
                            {
                                this.selected_log_file = Some(file.clone());
                                this.pending_tail_file = Some(file.clone());
                                this.log_tail_loading = true;
                                let _ = this.tx.send(Command::LoadLogTail { file, lines: 300 });
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }

    fn level_segment(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let hover_bg = state_layer_hover(p, false);
        let options = ["全部", "Info", "Warn", "Error"];

        let mut track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.segment_track()));
        for (i, label) in options.into_iter().enumerate() {
            let active = self.level_filter == i;
            let fg = if active {
                p.on_primary_container()
            } else {
                p.text_secondary
            };
            track = track.child(
                div()
                    .debug_selector(move || format!("logs-level-{i}"))
                    .id(SharedString::from(format!("logs-level-{i}")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container())))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.level_filter = i;
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }

    fn render_live_stream(&self, query: &str, cx: &App) -> AnyElement {
        let p = &self.palette;
        let q = query.trim().to_lowercase();
        let filtered: Vec<&LogEntry> = self
            .logs
            .iter()
            .filter(|l| match self.level_filter {
                1 => l.level.eq_ignore_ascii_case("info"),
                2 => {
                    l.level.eq_ignore_ascii_case("warn") || l.level.eq_ignore_ascii_case("warning")
                }
                3 => l.level.eq_ignore_ascii_case("error") || l.level.eq_ignore_ascii_case("err"),
                _ => true,
            })
            .filter(|l| {
                if q.is_empty() {
                    return true;
                }
                let ts_str = format_log_ts_hms(l.ts).unwrap_or_default();
                l.plugin.to_lowercase().contains(&q)
                    || l.target.to_lowercase().contains(&q)
                    || l.message.to_lowercase().contains(&q)
                    || ts_str.contains(&q)
            })
            .take(200)
            .collect();

        if filtered.is_empty() {
            return empty_state_card(
                p,
                IconName::SquareTerminal,
                if self.logs.is_empty() {
                    "暂无实时日志"
                } else {
                    "没有符合筛选条件的日志"
                },
                "可调整日志级别或清空搜索关键词，也可以切换到「本地日志文件」查看历史记录。",
                None,
            )
            .flex_shrink_0()
            .into_any_element();
        }

        let mut list = requests_list_section(p);
        for (idx, entry) in filtered.into_iter().enumerate() {
            let level_upper = entry.level.to_ascii_uppercase();
            let st = match level_upper.as_str() {
                "ERROR" | "ERR" => Status::Error,
                "WARN" | "WARNING" => Status::Warn,
                "INFO" => Status::Ok,
                _ => Status::Idle,
            };
            let level_label = match level_upper.as_str() {
                "ERROR" | "ERR" => "Error",
                "WARN" | "WARNING" => "Warn",
                "INFO" => "Info",
                other => other,
            };
            let msg_color = match st {
                Status::Error => p.error,
                Status::Warn => p.warn,
                _ => p.text_primary,
            };
            let ts_label = format_log_ts_hms(entry.ts).unwrap_or_else(|| "--:--:--".into());
            let source_tag = if entry.target.trim().is_empty() || entry.target == entry.plugin {
                entry.plugin.clone()
            } else {
                format!("{} · {}", entry.plugin, entry.target)
            };
            list = list.child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(9.))
                    .when(idx > 0, |d| {
                        d.border_t_1().border_color(c(p.outline_variant()))
                    })
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        div()
                            .debug_selector(move || format!("live-log-ts-{idx}"))
                            .w(px(64.))
                            .flex_none()
                            .min_h(px(20.))
                            .flex()
                            .items_center()
                            .child(mono(p.text_tertiary(), ts_label, cx).whitespace_nowrap()),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("live-log-level-{idx}"))
                            .w(px(70.))
                            .flex_none()
                            .min_h(px(20.))
                            .flex()
                            .items_center()
                            .child(status_pill(p, st, level_label)),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("live-log-src-{idx}"))
                            .w(px(180.))
                            .flex_none()
                            .min_h(px(20.))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                mono(p.text_secondary, source_tag, cx)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("live-log-msg-{idx}"))
                            .flex_1()
                            .min_w_0()
                            .min_h(px(20.))
                            .flex()
                            .items_center()
                            .child(mono(msg_color, entry.message.clone(), cx)),
                    ),
            );
        }

        requests_scroll_column("live-logs-stream-scroll")
            .child(list)
            .into_any_element()
    }

    fn render_file_browser(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let hover_bg = state_layer_hover(p, false);

        let mut file_list = tonal_section(p)
            .w(px(272.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text(type_scale::SUB, p.text_secondary, "~/.zenpie/logs/"))
                    .child(
                        Button::new("logs-files-reload")
                            .icon(IconName::RefreshCw)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.tx.send(Command::LoadLogFiles);
                                cx.notify();
                            })),
                    ),
            );

        let mut files_scroll = requests_scroll_column("logs-file-list-scroll").pb(px(12.));
        if self.log_files.is_empty() {
            files_scroll = files_scroll.p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "未发现本地日志文件，可点击右上角刷新或打开日志目录。",
            ));
        } else {
            for (idx, file) in self.log_files.iter().enumerate() {
                let selected = self.selected_log_file.as_deref() == Some(file.name.as_str());
                let fname = file.name.clone();
                files_scroll = files_scroll.child(
                    div()
                        .debug_selector(move || format!("log-file-{idx}"))
                        .id(SharedString::from(format!("log-file-{idx}")))
                        .flex_shrink_0()
                        .px(px(14.))
                        .py(px(10.))
                        .when(idx > 0, |d| {
                            d.border_t_1().border_color(c(p.outline_variant()))
                        })
                        .when(selected, |d| d.bg(c(p.primary_container())))
                        .when(!selected, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            mono(
                                if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                file.name.clone(),
                                cx,
                            )
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                        )
                        .child(text(
                            type_scale::SUB,
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                            format!(
                                "{} · {}",
                                format_bytes(file.size_bytes),
                                format_unix_secs_short(file.modified_at)
                            ),
                        ))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.selected_log_file = Some(fname.clone());
                            this.pending_tail_file = Some(fname.clone());
                            this.log_tail_loading = true;
                            this.log_tail_content.clear();
                            this.copied_tail = false;
                            let _ = this.tx.send(Command::LoadLogTail {
                                file: fname.clone(),
                                lines: 300,
                            });
                            cx.notify();
                        })),
                );
            }
        }
        file_list = file_list.child(files_scroll);

        let selected_name = self.selected_log_file.clone();
        let visible_lines =
            parse_and_filter_log_tail(&self.log_tail_content, self.level_filter, query);

        let tail_header = div()
            .flex_shrink_0()
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        mono(
                            p.text_primary,
                            selected_name
                                .clone()
                                .unwrap_or_else(|| "请选择左侧日志文件".into()),
                            cx,
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .when(!self.log_tail_loading && selected_name.is_some(), |d| {
                        d.child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("· {} 行", visible_lines.len()),
                        ))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when_some(selected_name.clone(), |d, fname| {
                        d.child(
                            Button::new("log-tail-refresh")
                                .label(if self.log_tail_loading {
                                    "读取中…"
                                } else {
                                    "刷新"
                                })
                                .icon(IconName::RefreshCw)
                                .outline()
                                .compact()
                                .disabled(self.log_tail_loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pending_tail_file = Some(fname.clone());
                                    this.log_tail_loading = true;
                                    let _ = this.tx.send(Command::LoadLogTail {
                                        file: fname.clone(),
                                        lines: 300,
                                    });
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!self.log_tail_content.is_empty(), |d| {
                        d.child(
                            Button::new("log-tail-copy")
                                .label(if self.copied_tail {
                                    "已复制"
                                } else {
                                    "复制"
                                })
                                .icon(if self.copied_tail {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        this.log_tail_content.clone(),
                                    ));
                                    this.copied_tail = true;
                                    cx.notify();
                                })),
                        )
                    }),
            );

        let mut tail_body = requests_scroll_column("logs-tail-content-scroll")
            .px(px(16.))
            .py(px(12.))
            .gap(px(4.));

        if self.log_tail_loading {
            tail_body = tail_body.child(text(
                type_scale::SUB,
                p.text_secondary,
                "正在读取日志尾部内容…",
            ));
        } else if selected_name.is_none() {
            tail_body = tail_body.child(text(
                type_scale::SUB,
                p.text_secondary,
                "点击左侧任意日志文件（如本地服务日志或桌面端日志）即可预览最近 300 行内容。",
            ));
        } else if visible_lines.is_empty() {
            tail_body = tail_body.child(text(
                type_scale::SUB,
                p.text_secondary,
                if self.log_tail_content.trim().is_empty() {
                    "该日志文件当前为空。"
                } else {
                    "没有符合当前级别或搜索关键词的日志行。"
                },
            ));
        } else {
            let has_any_source = visible_lines.iter().any(|l| l.source.is_some());
            for (line_idx, line) in visible_lines.into_iter().enumerate() {
                let (badge_color, msg_color) = match line.level {
                    ParsedLogLevel::Error => (p.error, p.error),
                    ParsedLogLevel::Warn => (p.warn, p.warn),
                    ParsedLogLevel::Info => (p.accent_text(), p.text_primary),
                    ParsedLogLevel::Other => (p.text_tertiary(), p.text_primary),
                };
                if line.ts_hms.is_some() || line.level_badge.is_some() || line.source.is_some() {
                    let mut row = div().flex_shrink_0().flex().items_start().gap(px(8.));
                    row = row.child(
                        div()
                            .debug_selector(move || format!("log-tail-ts-{line_idx}"))
                            .w(px(64.))
                            .flex_none()
                            .child(
                                mono(p.text_tertiary(), line.ts_hms.unwrap_or_default(), cx)
                                    .whitespace_nowrap(),
                            ),
                    );
                    row = row.child(
                        div()
                            .debug_selector(move || format!("log-tail-level-{line_idx}"))
                            .w(px(48.))
                            .flex_none()
                            .child(
                                mono(badge_color, line.level_badge.unwrap_or_default(), cx)
                                    .font_weight(weight(600))
                                    .whitespace_nowrap(),
                            ),
                    );
                    if has_any_source {
                        row = row.child(
                            div()
                                .debug_selector(move || format!("log-tail-src-{line_idx}"))
                                .w(px(140.))
                                .flex_none()
                                .overflow_hidden()
                                .child(
                                    mono(p.text_secondary, line.source.unwrap_or_default(), cx)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                ),
                        );
                    }
                    row = row.child(
                        div()
                            .debug_selector(move || format!("log-tail-msg-{line_idx}"))
                            .flex_1()
                            .min_w_0()
                            .child(mono(msg_color, line.message, cx)),
                    );
                    tail_body = tail_body.child(row);
                } else {
                    tail_body = tail_body.child(mono(msg_color, line.message, cx).flex_shrink_0());
                }
            }
        }

        let tail_pane = tonal_section(p)
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(tail_header)
            .child(tail_body);

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .gap(px(12.))
            .child(file_list)
            .child(tail_pane)
            .into_any_element()
    }
}

impl Render for LogsWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_search_input(window, cx);
        let p = self.palette;
        let query = self
            .search_input
            .as_ref()
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();

        let status_el = if self.sse_connected {
            status_pill(&p, Status::Ok, "实时同步中")
        } else {
            status_pill(&p, Status::Warn, "重新连接中")
        };

        let header = page_header_bar(
            &p,
            "运行日志",
            Some("查看本地服务实时日志流，或浏览保存于本机的历史日志文件".into()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(status_el)
                    .child(
                        div().debug_selector(|| "logs-open-dir".to_string()).child(
                            Button::new("logs-open-dir")
                                .label("打开日志文件夹")
                                .icon(IconName::HardDrive)
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let _ = this.tx.send(Command::OpenLogsDir);
                                    cx.notify();
                                })),
                        ),
                    )
                    .into_any_element(),
            ),
        );

        let mut toolbar = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(self.mode_segment(cx));

        let mut right_tools = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(self.level_segment(cx));
        if let Some(search) = &self.search_input {
            right_tools = right_tools.child(
                div()
                    .debug_selector(|| "logs-search-bar".to_string())
                    .w(px(240.))
                    .child(Input::new(search)),
            );
        }
        toolbar = toolbar.child(right_tools);

        let body = if self.mode == 0 {
            self.render_live_stream(&query, cx)
        } else {
            self.render_file_browser(&query, cx)
        };

        div()
            .flex_1()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(header.flex_shrink_0())
            .child(toolbar.flex_shrink_0())
            .child(section_divider(&p).flex_shrink_0())
            .child(body)
    }
}
