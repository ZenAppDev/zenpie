//! `PageId::Logs` (`日志与存储`) workspace view: local storage breakdown & cache cleanup,
//! plus live stream & local rolling log file browser with fixed timestamp / level badge / source
//! column widths and local-timezone timestamps.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{LogEntry, LogFileInfo, StorageStats};

use super::format_unix_secs_short;
use super::log_parser::{
    ParsedLogLevel, ParsedLogLine, format_log_ts_hms, parse_and_filter_log_tail,
};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, empty_state_card, hairline_h, label, mono_text, padded_page, page_header_bar,
    pointer_on_hover, scroll_column, section_divider, segmented_control, state_layer_hover,
    status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::state::format_bytes;

#[derive(Debug, Clone, Default)]
struct LogsWorkspaceState {
    mode: usize,
    storage_collapsed: bool,
    search: String,
    selected_log_file: Option<String>,
    pending_tail_file: Option<String>,
    prev_live_tail_loading: bool,
    log_tail_content: String,
    log_tail_loading: bool,
    copied_tail: bool,
    cached_tail_key: Option<(u64, usize, usize, String)>,
    cached_tail_lines: Vec<ParsedLogLine>,
}

impl LogsWorkspaceState {
    fn parsed_tail_lines(&mut self, level_filter: usize) -> &[ParsedLogLine] {
        let mut hasher = DefaultHasher::new();
        self.log_tail_content.hash(&mut hasher);
        let content_hash = hasher.finish();
        let content_len = self.log_tail_content.len();
        let needs_reparse = match &self.cached_tail_key {
            Some((h, len, lvl, q)) => {
                *h != content_hash
                    || *len != content_len
                    || *lvl != level_filter
                    || q != &self.search
            }
            None => true,
        };
        if needs_reparse {
            self.cached_tail_lines =
                parse_and_filter_log_tail(&self.log_tail_content, level_filter, &self.search);
            self.cached_tail_key =
                Some((content_hash, content_len, level_filter, self.search.clone()));
        }
        &self.cached_tail_lines
    }
    fn sync_from_live(
        &mut self,
        live_files: &[LogFileInfo],
        live_selected: Option<&str>,
        live_content: &str,
        live_loading: bool,
    ) {
        if self.pending_tail_file.is_none() {
            let selected_missing = self
                .selected_log_file
                .as_deref()
                .is_some_and(|sel| !live_files.iter().any(|f| f.name == sel));
            if selected_missing || (self.selected_log_file.is_some() && live_selected.is_none()) {
                self.selected_log_file = None;
                self.log_tail_content.clear();
                self.log_tail_loading = false;
                self.copied_tail = false;
            }
        }
        if self.selected_log_file.is_none()
            && let Some(sel) = live_selected
        {
            self.selected_log_file = Some(sel.to_string());
            self.log_tail_content = live_content.to_string();
            self.log_tail_loading = live_loading;
        } else if self.selected_log_file.is_some()
            && self.selected_log_file.as_deref() == live_selected
        {
            self.pending_tail_file = None;
            if self.log_tail_content != live_content {
                self.log_tail_content = live_content.to_string();
            }
            self.log_tail_loading = live_loading;
        } else if self.pending_tail_file.is_some() && self.prev_live_tail_loading && !live_loading {
            // Tail request finished with an error before changing `live.selected_log_file`;
            // preserve local file selection while clearing the in-flight spinner.
            self.pending_tail_file = None;
            self.log_tail_loading = false;
        }
        self.prev_live_tail_loading = live_loading;
    }
}

enum LogsAction {
    OpenLogsDir,
    ClearCache,
    ClearLogs,
    LoadLogFiles,
    LoadLogTail(String),
    CopyTail,
}

fn storage_total_bytes(stats: &StorageStats) -> u64 {
    stats
        .source_bytes
        .saturating_add(stats.cache_bytes)
        .saturating_add(stats.logs_bytes)
        .saturating_add(stats.state_bytes)
}

fn render_logs_storage_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    storage: Option<&StorageStats>,
    collapsed: &mut bool,
    actions: &mut Vec<LogsAction>,
) {
    let home_dir = storage.map_or("~/.zenpie", |s| s.home_dir.as_str());
    let total_label = storage
        .map(|s| format!("共 {}", format_bytes(storage_total_bytes(s))))
        .unwrap_or_else(|| "统计中…".into());
    let tile_bg = if p.is_translucent() {
        c_alpha(p.surface_container_high, 0.78)
    } else {
        c(p.surface_container_high)
    };
    let hover_bg = state_layer_hover(p, false);

    tonal_section(ui, p)
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    let (_, toggle_resp) = ui
                        .row()
                        .min_w(0.0)
                        .px(6.0)
                        .py(3.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .gap(7.0)
                        .children_with_response(|ui| {
                            ui.icon(if *collapsed {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .size(13.0)
                            .text_color(c(p.text_secondary));
                            ui.icon(IconName::HardDrive)
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                            label(ui, type_scale::BODY, p.text_primary, "本地存储空间")
                                .font_weight(weight(600));
                            subtle_pill(ui, p, &total_label);
                            ui.row()
                                .px(7.0)
                                .py(2.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .bg(tile_bg)
                                .items_center()
                                .children(|ui| {
                                    mono_text(ui, p.text_secondary, home_dir).truncate();
                                });
                        });
                    pointer_on_hover(ui, &toggle_resp);
                    ui.tooltip(
                        &toggle_resp,
                        if *collapsed {
                            "展开本地存储空间明细"
                        } else {
                            "折叠存储空间明细以留出更多日志空间"
                        },
                    );
                    if toggle_resp.clicked() {
                        *collapsed = !*collapsed;
                    }

                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if *collapsed && let Some(s) = storage {
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                format!(
                                    "缓存 {} · 日志 {}",
                                    format_bytes(s.cache_bytes),
                                    format_bytes(s.logs_bytes)
                                ),
                            )
                            .tabular_nums(true);
                        }
                        if ui
                            .button("清理日志")
                            .icon(IconName::Trash)
                            .tooltip("清空当前实时日志并删除 logs/ 下的历史日志文件")
                            .outline()
                            .clicked()
                        {
                            actions.push(LogsAction::ClearLogs);
                        }
                        if ui
                            .button("清理缓存")
                            .icon(IconName::Trash)
                            .tooltip("仅删除 cache/ 可重建临时文件，不影响配置、密钥与技能库")
                            .outline()
                            .clicked()
                        {
                            actions.push(LogsAction::ClearCache);
                        }
                    });
                });

            if !*collapsed {
                let source_size = storage
                    .map(|s| format_bytes(s.source_bytes))
                    .unwrap_or_else(|| "—".into());
                let cache_size = storage
                    .map(|s| format_bytes(s.cache_bytes))
                    .unwrap_or_else(|| "—".into());
                let logs_size = storage
                    .map(|s| format_bytes(s.logs_bytes))
                    .unwrap_or_else(|| "—".into());
                let state_size = storage
                    .map(|s| format_bytes(s.state_bytes))
                    .unwrap_or_else(|| "—".into());

                let storage_cols = if ui.window_size().0 < 920.0 { 2 } else { 4 };
                ui.grid_cols(storage_cols)
                    .w_fill()
                    .gap(8.0)
                    .items_stretch()
                    .children(|ui| {
                        let tiles = [
                            ("配置与数据", source_size.as_str(), "config/ 与 data/"),
                            ("临时缓存", cache_size.as_str(), "cache/（可安全清理）"),
                            ("运行日志", logs_size.as_str(), "logs/（历史日志文件）"),
                            ("运行态数据", state_size.as_str(), "state/（本地运行状态）"),
                        ];
                        for (title, val, hint) in tiles {
                            ui.column()
                                .w_fill()
                                .min_w(0.0)
                                .px(12.0)
                                .py(9.0)
                                .gap(2.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(tile_bg)
                                .children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .items_center()
                                        .justify_between()
                                        .gap(6.0)
                                        .children(|ui| {
                                            label(ui, type_scale::CAPTION, p.text_secondary, title)
                                                .truncate();
                                            label(ui, type_scale::BODY, p.text_primary, val)
                                                .font_weight(weight(600))
                                                .tabular_nums(true)
                                                .truncate();
                                        });
                                    label(ui, type_scale::CAPTION, p.text_tertiary, hint)
                                        .w_fill()
                                        .truncate();
                                });
                        }
                    });
            }
        });
}

impl ShellView {
    /// Render `PageId::Logs` (`日志与存储`): local storage breakdown, live stream & rolling log files.
    pub(super) fn live_logs_page(&mut self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };

        let p = self.palette;
        let is_remote = !live.active_workspace.is_local();
        let sse_connected = live.sse_connected;
        let mut level_filter = live.log_filter;
        let logs_count = live.logs.len();
        let files_count = live.log_files.len();

        let mut state = ui.local("logs-workspace-state", LogsWorkspaceState::default);
        state.sync_from_live(
            &live.log_files,
            live.selected_log_file.as_deref(),
            &live.log_tail_content,
            live.log_tail_loading,
        );

        let files_tab_base = if is_remote {
            "历史日志文件"
        } else {
            "本地日志文件"
        };
        let mode_options = [
            format!("实时运行日志 ({logs_count})"),
            if files_count == 0 {
                files_tab_base.to_string()
            } else {
                format!("{files_tab_base} ({files_count})")
            },
        ];
        let level_options = ["全部", "Info", "Warn", "Error"];
        let mut actions: Vec<LogsAction> = Vec::new();
        let header_subtitle = if is_remote {
            "查看当前远程服务器实时日志流、浏览历史日志文件并管理存储空间"
        } else {
            "查看本地服务实时日志流、浏览本机历史日志文件并管理本地存储空间"
        };

        padded_page(ui).gap(12.0).children(|ui| {
            page_header_bar(ui, &p, "日志与存储", Some(header_subtitle), |ui| {
                if sse_connected {
                    status_pill(ui, &p, Status::Ok, "实时同步中");
                } else {
                    status_pill(ui, &p, Status::Warn, "重新连接中");
                }
                if ui
                    .button("打开日志文件夹")
                    .icon(if is_remote {
                        IconName::Lock
                    } else {
                        IconName::FileText
                    })
                    .tooltip(if is_remote {
                        "仅限本地实例"
                    } else {
                        "打开本机日志文件夹"
                    })
                    .outline()
                    .disabled(is_remote)
                    .clicked()
                {
                    actions.push(LogsAction::OpenLogsDir);
                }
            });

            render_logs_storage_card(
                ui,
                &p,
                live.storage.as_ref(),
                &mut state.storage_collapsed,
                &mut actions,
            );

            // Toolbar: mode segment on left, level filter + search box on right
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    if let Some(next_mode) = segmented_control(ui, &p, &mode_options, state.mode) {
                        state.mode = next_mode;
                        if next_mode == 1 {
                            actions.push(LogsAction::LoadLogFiles);
                            if let Some(file) = state
                                .selected_log_file
                                .clone()
                                .or_else(|| live.log_files.first().map(|f| f.name.clone()))
                            {
                                state.selected_log_file = Some(file.clone());
                                state.pending_tail_file = Some(file.clone());
                                state.log_tail_loading = true;
                                actions.push(LogsAction::LoadLogTail(file));
                            }
                        }
                    }

                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .children(|ui| {
                            if let Some(next_level) =
                                segmented_control(ui, &p, &level_options, level_filter)
                            {
                                level_filter = next_level;
                            }
                            ui.text_input(&mut state.search)
                                .w(240.0)
                                .clearable()
                                .icon(IconName::Search)
                                .placeholder("搜索模块、关键词或错误信息…");
                        });
                });

            section_divider(ui, &p);

            if state.mode == 0 {
                render_live_stream(ui, &p, &live.logs, level_filter, &state.search);
            } else {
                render_file_browser(
                    ui,
                    &p,
                    &live.log_files,
                    &mut state,
                    level_filter,
                    &mut actions,
                );
            }
        });

        let copied_content = state.log_tail_content.clone();
        if actions
            .iter()
            .any(|act| matches!(act, LogsAction::ClearLogs))
        {
            state.selected_log_file = None;
            state.pending_tail_file = None;
            state.log_tail_content.clear();
            state.log_tail_loading = false;
            state.copied_tail = false;
        }
        ui.local_mut(
            "logs-workspace-state",
            LogsWorkspaceState::default,
            |slot| {
                *slot = state;
            },
        );

        if let Some(live) = &mut self.live {
            live.log_filter = level_filter;
            for act in actions {
                match act {
                    LogsAction::OpenLogsDir => {
                        let _ = live.tx.send(Command::OpenLogsDir);
                    }
                    LogsAction::ClearCache => {
                        let _ = live.tx.send(Command::ClearCache);
                    }
                    LogsAction::ClearLogs => {
                        let _ = live.tx.send(Command::ClearLogs);
                    }
                    LogsAction::LoadLogFiles => {
                        let _ = live.tx.send(Command::LoadLogFiles);
                    }
                    LogsAction::LoadLogTail(file) => {
                        live.log_tail_loading = true;
                        let _ = live.tx.send(Command::LoadLogTail { file, lines: 300 });
                    }
                    LogsAction::CopyTail => {
                        ui.copy_text(&copied_content);
                        self.push_toast("已复制日志内容", false);
                        break;
                    }
                }
            }
        }
    }
}

fn render_live_stream(
    ui: &mut Ui<'_>,
    p: &Palette,
    logs: &[LogEntry],
    level_filter: usize,
    query: &str,
) {
    let q = query.trim().to_lowercase();
    let filtered: Vec<&LogEntry> = logs
        .iter()
        .filter(|l| match level_filter {
            1 => l.level.eq_ignore_ascii_case("info"),
            2 => l.level.eq_ignore_ascii_case("warn") || l.level.eq_ignore_ascii_case("warning"),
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
        empty_state_card(
            ui,
            p,
            IconName::Terminal,
            if logs.is_empty() {
                "暂无实时日志"
            } else {
                "没有符合筛选条件的日志"
            },
            "可调整日志级别或清空搜索关键词，也可以切换到「本地日志文件」查看历史记录。",
            |_| {},
        );
        return;
    }

    scroll_column(ui).children(|ui| {
        tonal_section(ui, p).children(|ui| {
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

                if idx > 0 {
                    hairline_h(ui, p);
                }
                ui.key(("live-log", idx, entry.ts), |ui| {
                    ui.row()
                        .w_fill()
                        .px(14.0)
                        .py(9.0)
                        .items_start()
                        .gap(10.0)
                        .children(|ui| {
                            // Fixed 78px local timestamp column (fits HH:MM:SS at 125% text scale)
                            ui.row().w(78.0).min_h(20.0).items_center().children(|ui| {
                                mono_text(ui, p.text_tertiary(), &ts_label).tabular_nums(true);
                            });
                            // Fixed 86px level badge column
                            ui.row().w(86.0).min_h(20.0).items_center().children(|ui| {
                                status_pill(ui, p, st, level_label);
                            });
                            // Fixed 192px source column with full-text hover tooltip
                            let (_, src_resp) = ui
                                .row()
                                .w(192.0)
                                .min_h(20.0)
                                .items_center()
                                .overflow_hidden()
                                .children_with_response(|ui| {
                                    mono_text(ui, p.text_secondary, &source_tag)
                                        .w_fill()
                                        .truncate();
                                });
                            ui.tooltip(&src_resp, &source_tag);
                            // Flexible selectable message column
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .min_h(20.0)
                                .items_center()
                                .children(|ui| {
                                    mono_text(ui, msg_color, &entry.message)
                                        .w_fill()
                                        .selectable();
                                });
                        });
                });
            }
        });
    });
}

fn render_file_browser(
    ui: &mut Ui<'_>,
    p: &Palette,
    log_files: &[LogFileInfo],
    state: &mut LogsWorkspaceState,
    level_filter: usize,
    actions: &mut Vec<LogsAction>,
) {
    let hover_bg = state_layer_hover(p, false);
    let _ = state.parsed_tail_lines(level_filter);
    let visible_lines = state.cached_tail_lines.clone();

    ui.row().fill().gap(12.0).children(|ui| {
        // Left file list pane (272px fixed width)
        tonal_section(ui, p)
            .w(272.0)
            .h_fill()
            .overflow_hidden()
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .px(14.0)
                    .py(10.0)
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "~/.zenpie/logs/");
                        if ui
                            .button("刷新日志文件")
                            .icon(IconName::Refresh)
                            .icon_only()
                            .tooltip("刷新日志文件列表")
                            .ghost()
                            .clicked()
                        {
                            actions.push(LogsAction::LoadLogFiles);
                        }
                    });
                hairline_h(ui, p);

                scroll_column(ui).pb(12.0).children(|ui| {
                    if log_files.is_empty() {
                        ui.column().w_fill().p(16.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "未发现本地日志文件，可点击右上角刷新或打开日志目录。",
                            );
                        });
                    } else {
                        for (idx, file) in log_files.iter().enumerate() {
                            let selected =
                                state.selected_log_file.as_deref() == Some(file.name.as_str());
                            if idx > 0 {
                                hairline_h(ui, p);
                            }
                            ui.key(("log-file", idx, &file.name), |ui| {
                                let (_, resp) = ui
                                    .column()
                                    .w_fill()
                                    .px(14.0)
                                    .py(10.0)
                                    .gap(3.0)
                                    .when(selected, |d| d.bg(c(p.primary_container())))
                                    .when(!selected, |d| d.hover(|s| s.bg(hover_bg)))
                                    .children_with_response(|ui| {
                                        mono_text(
                                            ui,
                                            if selected {
                                                p.on_primary_container()
                                            } else {
                                                p.text_primary
                                            },
                                            &file.name,
                                        )
                                        .w_fill()
                                        .truncate();
                                        label(
                                            ui,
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
                                        )
                                        .tabular_nums(true)
                                        .truncate();
                                    });
                                pointer_on_hover(ui, &resp);
                                ui.tooltip(&resp, &file.name);
                                if resp.clicked() {
                                    state.selected_log_file = Some(file.name.clone());
                                    state.pending_tail_file = Some(file.name.clone());
                                    state.log_tail_loading = true;
                                    state.log_tail_content.clear();
                                    state.copied_tail = false;
                                    actions.push(LogsAction::LoadLogTail(file.name.clone()));
                                }
                            });
                        }
                    }
                });
            });

        // Right tail viewer pane
        tonal_section(ui, p)
            .fill()
            .overflow_hidden()
            .children(|ui| {
                let selected_name = state.selected_log_file.clone();
                ui.row()
                    .w_fill()
                    .px(16.0)
                    .py(10.0)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(180.0)
                            .flex_wrap()
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                mono_text(
                                    ui,
                                    p.text_primary,
                                    selected_name
                                        .as_deref()
                                        .unwrap_or("请选择左侧日志文件"),
                                );
                                if !state.log_tail_loading && selected_name.is_some() {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!("· {} 行", visible_lines.len()),
                                    );
                                }
                            });

                        ui.row().items_center().gap(6.0).children(|ui| {
                            if let Some(fname) = &selected_name
                                && ui
                                    .button(if state.log_tail_loading {
                                        "读取中…"
                                    } else {
                                        "刷新"
                                    })
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .disabled(state.log_tail_loading)
                                    .clicked()
                            {
                                state.pending_tail_file = Some(fname.clone());
                                state.log_tail_loading = true;
                                actions.push(LogsAction::LoadLogTail(fname.clone()));
                            }
                            if !state.log_tail_content.is_empty()
                                && ui
                                    .button(if state.copied_tail { "已复制" } else { "复制" })
                                    .icon(if state.copied_tail {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .ghost()
                                    .clicked()
                            {
                                state.copied_tail = true;
                                actions.push(LogsAction::CopyTail);
                            }
                        });
                    });

                hairline_h(ui, p);

                scroll_column(ui)
                    .px(16.0)
                    .py(12.0)
                    .gap(4.0)
                    .children(|ui| {
                        if state.log_tail_loading {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                ui.spinner().size(13.0);
                                label(ui, type_scale::SUB, p.text_secondary, "正在读取日志尾部内容…");
                            });
                        } else if selected_name.is_none() {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "点击左侧任意日志文件（如本地服务日志或桌面端日志）即可预览最近 300 行内容。",
                            );
                        } else if visible_lines.is_empty() {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                if state.log_tail_content.trim().is_empty() {
                                    "该日志文件当前为空。"
                                } else {
                                    "没有符合当前级别或搜索关键词的日志行。"
                                },
                            );
                        } else {
                            let has_any_source = visible_lines.iter().any(|l| l.source.is_some());
                            for (line_idx, line) in visible_lines.into_iter().enumerate() {
                                let (badge_color, msg_color) = match line.level {
                                    ParsedLogLevel::Error => (p.error, p.error),
                                    ParsedLogLevel::Warn => (p.warn, p.warn),
                                    ParsedLogLevel::Info => (p.accent_text(), p.text_primary),
                                    ParsedLogLevel::Other => (p.text_tertiary(), p.text_primary),
                                };
                                ui.key(("log-tail-line", line_idx), |ui| {
                                    if line.ts_hms.is_some()
                                        || line.level_badge.is_some()
                                        || line.source.is_some()
                                    {
                                        ui.row()
                                            .w_fill()
                                            .items_start()
                                            .gap(8.0)
                                            .children(|ui| {
                                                // Fixed 78px local timestamp column
                                                ui.row().w(78.0).children(|ui| {
                                                    mono_text(
                                                        ui,
                                                        p.text_tertiary(),
                                                        line.ts_hms.as_deref().unwrap_or(""),
                                                    )
                                                    .tabular_nums(true);
                                                });
                                                // Fixed 60px level badge column
                                                ui.row().w(60.0).children(|ui| {
                                                    mono_text(
                                                        ui,
                                                        badge_color,
                                                        line.level_badge.as_deref().unwrap_or(""),
                                                    )
                                                    .font_weight(weight(600));
                                                });
                                                // Fixed 156px source column (when present in file)
                                                if has_any_source {
                                                    let src_txt =
                                                        line.source.as_deref().unwrap_or("");
                                                    let (_, src_resp) = ui
                                                        .row()
                                                        .w(156.0)
                                                        .overflow_hidden()
                                                        .children_with_response(|ui| {
                                                            mono_text(
                                                                ui,
                                                                p.text_secondary,
                                                                src_txt,
                                                            )
                                                            .w_fill()
                                                            .truncate();
                                                        });
                                                    if !src_txt.is_empty() {
                                                        ui.tooltip(&src_resp, src_txt);
                                                    }
                                                }
                                                // Flexible selectable message column
                                                ui.column().w_fill().min_w(0.0).children(|ui| {
                                                    mono_text(ui, msg_color, &line.message)
                                                        .w_fill()
                                                        .selectable();
                                                });
                                            });
                                    } else {
                                        mono_text(ui, msg_color, &line.message)
                                            .w_fill()
                                            .selectable();
                                    }
                                });
                            }
                        }
                    });
            });
    });
}

#[cfg(test)]
mod tests {
    use zenpie_api::StorageStats;

    use super::{LogsWorkspaceState, storage_total_bytes};

    #[core::prelude::v1::test]
    fn storage_total_bytes_sums_all_buckets_with_saturation() {
        let stats = StorageStats {
            home_dir: "~/.zenpie".into(),
            source_bytes: 3_420_000,
            cache_bytes: 18_900_000,
            logs_bytes: 2_150_000,
            state_bytes: 640_000,
        };
        assert_eq!(storage_total_bytes(&stats), 25_110_000);

        let maxed = StorageStats {
            home_dir: "~/.zenpie".into(),
            source_bytes: u64::MAX,
            cache_bytes: 10,
            logs_bytes: 0,
            state_bytes: 0,
        };
        assert_eq!(storage_total_bytes(&maxed), u64::MAX);
    }

    #[core::prelude::v1::test]
    fn sync_from_live_preserves_selected_file_and_loading_until_target_arrives() {
        let files = vec![
            zenpie_api::LogFileInfo {
                name: "first.log".into(),
                path: "first.log".into(),
                size_bytes: 10,
                modified_at: 1,
            },
            zenpie_api::LogFileInfo {
                name: "second.log".into(),
                path: "second.log".into(),
                size_bytes: 20,
                modified_at: 2,
            },
        ];
        let mut st = LogsWorkspaceState::default();
        st.sync_from_live(&files, Some("first.log"), "line1\n", false);
        assert_eq!(st.selected_log_file.as_deref(), Some("first.log"));
        assert!(!st.log_tail_loading);

        // User clicks a second file while live still reports the previous file
        st.selected_log_file = Some("second.log".into());
        st.pending_tail_file = Some("second.log".into());
        st.log_tail_loading = true;
        st.log_tail_content.clear();

        // Sync while load is in-flight must NOT clobber local selection or loading spinner
        st.sync_from_live(&files, Some("first.log"), "line1\n", true);
        assert_eq!(st.selected_log_file.as_deref(), Some("second.log"));
        assert!(st.log_tail_loading);

        // Once backend delivers the new file tail, content updates and spinner clears
        st.sync_from_live(&files, Some("second.log"), "new tail\n", false);
        assert_eq!(st.selected_log_file.as_deref(), Some("second.log"));
        assert_eq!(st.log_tail_content, "new tail\n");
        assert!(!st.log_tail_loading);
        assert!(st.pending_tail_file.is_none());

        // Clearing logs empties live selection/files and must reset stale local selection/tail
        st.sync_from_live(&[], None, "", false);
        assert!(st.selected_log_file.is_none());
        assert!(st.log_tail_content.is_empty());
    }

    #[core::prelude::v1::test]
    fn logs_page_clear_logs_button_emits_clear_command() {
        use cpui::{Context, Offscreen, Theme};
        use zenpie_api::{LogEntry, LogFileInfo};

        use crate::session::Command;
        use crate::shell::PageId;
        use crate::tokens::ThemeMode;
        use crate::ui::ShellView;
        use crate::ui::state::LiveMatrix;

        let now_secs = zenpie_x::now_unix_secs();
        let (mut live, mut rx) = LiveMatrix::new_for_test();
        live.sse_connected = true;
        live.storage = Some(StorageStats {
            home_dir: "~/.zenpie".into(),
            source_bytes: 1024,
            cache_bytes: 2048,
            logs_bytes: 4096,
            state_bytes: 512,
        });
        live.logs = vec![LogEntry {
            ts: now_secs,
            plugin: "gateway".into(),
            level: "info".into(),
            target: "server".into(),
            message: "ready".into(),
        }];
        live.log_files = vec![LogFileInfo {
            name: "zenpie-2026-12-15.jsonl".into(),
            path: "~/.zenpie/logs/zenpie-2026-12-15.jsonl".into(),
            size_bytes: 4096,
            modified_at: now_secs,
        }];
        live.selected_log_file = Some("zenpie-2026-12-15.jsonl".into());
        live.log_tail_content =
            r#"{"ts":1700000000,"level":"info","plugin":"gateway","message":"ready"}"#.into();

        let mut shell = ShellView::new(PageId::Logs, ThemeMode::Light, false);
        shell.live = Some(live);

        let mut target = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);
        while rx.try_recv().is_ok() {}

        let clear_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("清理日志"))
            .and_then(|(_, n)| n.bounds())
            .expect("清理日志 button must be rendered on PageId::Logs");
        let cx = ((clear_bounds.x0 + clear_bounds.x1) * 0.5) as f32;
        let cy = ((clear_bounds.y0 + clear_bounds.y1) * 0.5) as f32;
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut shell);
        ctx.input.pointer = Some((cx, cy));
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut shell);

        let mut saw_clear = false;
        while let Ok(cmd) = rx.try_recv() {
            if matches!(cmd, Command::ClearLogs) {
                saw_clear = true;
            }
        }
        assert!(
            saw_clear,
            "clicking 清理日志 must dispatch Command::ClearLogs"
        );
    }
}
