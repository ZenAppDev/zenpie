use super::format_unix_secs_short;
use super::log_parser::{
    ParsedLogLevel, ParsedLogLine, format_log_ts_hms, parse_and_filter_log_tail,
};
use crate::model::pages::Status;
use crate::model::session::{Command, LogSource};
use crate::model::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, empty_state_card, hairline_h, label, modal_window_sized, mono_chip,
    mono_text, padded_page, page_header_bar, pointer_on_hover, row_m, scroll_column,
    section_divider, segmented_control, state_layer_hover, status_pill, subtle_pill, surface_card,
    weight, window_pager_bar,
};
use crate::ui::motion::modal_progress;
use crate::ui::state::format_bytes;
use cpui::{Container, Ui};
use cpui_icons::IconName;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use zenpie_api::{LogEntry, LogFileInfo, StorageStats};

const LIVE_LOG_PAGE_SIZE: usize = 60;
const LOG_FILE_PAGE_SIZE: usize = 50;
const LOG_TAIL_PAGE_SIZE: usize = 80;

#[derive(Debug, Clone, Default)]
pub(in crate::ui) struct LogsWorkspaceState {
    mode: usize,
    storage_collapsed: bool,
    search: String,
    selected_log_file: Option<String>,
    file_modal_open: bool,
    pending_tail_file: Option<String>,
    prev_live_tail_loading: bool,
    log_tail_content: String,
    log_tail_loading: bool,
    copied_tail: bool,
    cached_tail_key: Option<(u64, usize, usize, String)>,
    cached_tail_lines: Vec<ParsedLogLine>,
    live_limit: usize,
    file_limit: usize,
    tail_limit: usize,
    last_filter_key: Option<(usize, String)>,
}

impl LogsWorkspaceState {
    fn reset_tail(&mut self) {
        self.selected_log_file = None;
        self.file_modal_open = false;
        self.pending_tail_file = None;
        self.log_tail_content.clear();
        self.log_tail_loading = false;
        self.copied_tail = false;
    }

    fn ensure_limits(&mut self, level_filter: usize) {
        let key = (level_filter, self.search.clone());
        if self.live_limit == 0 || self.last_filter_key.as_ref() != Some(&key) {
            self.live_limit = LIVE_LOG_PAGE_SIZE;
            self.tail_limit = LOG_TAIL_PAGE_SIZE;
            self.last_filter_key = Some(key);
        }
        if self.file_limit == 0 {
            self.file_limit = LOG_FILE_PAGE_SIZE;
        }
    }

    fn parsed_tail_lines(&mut self, level_filter: usize) -> &[ParsedLogLine] {
        let mut h = DefaultHasher::new();
        self.log_tail_content.hash(&mut h);
        let key = (
            h.finish(),
            self.log_tail_content.len(),
            level_filter,
            self.search.clone(),
        );
        if self.cached_tail_key.as_ref() != Some(&key) {
            self.cached_tail_lines =
                parse_and_filter_log_tail(&self.log_tail_content, level_filter, &self.search);
            self.cached_tail_key = Some(key);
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
        let stale = self.selected_log_file.as_deref().is_some_and(|sel| {
            live_selected.is_none() || !live_files.iter().any(|f| f.name == sel)
        });
        if self.pending_tail_file.is_none() && stale {
            self.selected_log_file = None;
            self.log_tail_content.clear();
            self.log_tail_loading = false;
            self.copied_tail = false;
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
            self.pending_tail_file = None;
            self.log_tail_loading = false;
        }
        self.prev_live_tail_loading = live_loading;
    }
}

enum LogsAction {
    OpenLogsDir,
    ClearCache,
    SetSource(LogSource),
    ClearLogs(LogSource),
    LoadLogFiles(LogSource),
    LoadLogTail(LogSource, String),
    CopyTail,
}

fn storage_total_bytes(s: &StorageStats) -> u64 {
    s.source_bytes
        .saturating_add(s.cache_bytes)
        .saturating_add(s.logs_bytes)
        .saturating_add(s.state_bytes)
}

fn row_bw<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(gap)
}

fn render_pager(
    ui: &mut Ui<'_>,
    p: &Palette,
    counts: (usize, usize, usize),
    unit: &str,
    with_hairline: bool,
    limit: &mut usize,
) {
    let (shown, total, page_size) = counts;
    if total <= page_size {
        return;
    }
    if with_hairline {
        hairline_h(ui, p);
    }
    if let Some(next) = window_pager_bar(ui, p, shown, total, page_size, unit) {
        *limit = next;
    }
}

#[inline(never)]
fn render_log_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    is_live: bool,
    ts: &str,
    badge: &mut dyn FnMut(&mut Ui<'_>),
    src: Option<(f32, &str)>,
    msg: (u32, &str),
) {
    let (msg_col, msg) = msg;
    let base = ui
        .row()
        .w_fill()
        .items_start()
        .gap(if is_live { 10.0 } else { 8.0 });
    let row = if is_live { base.px(14.0).py(9.0) } else { base };
    fn fit<'u, 'a>(r: Container<'u, 'a>, is_live: bool) -> Container<'u, 'a> {
        if is_live {
            r.min_h(20.0).items_center()
        } else {
            r
        }
    }
    row.show(|ui| {
        fit(ui.row().w(78.0), is_live).show(|ui| {
            mono_text(ui, p.text_tertiary(), ts).tabular_nums(true);
        });
        badge(ui);
        if let Some((src_w, src_txt)) = src {
            let (_, resp) =
                fit(ui.row().w(src_w).overflow_hidden(), is_live).show_with_response(|ui| {
                    mono_text(ui, p.text_secondary, src_txt).w_fill().truncate();
                });
            if is_live || !src_txt.is_empty() {
                ui.tooltip(&resp, src_txt);
            }
        }
        fit(ui.row().w_fill().min_w(0.0), is_live).show(|ui| {
            mono_text(ui, msg_col, msg).w_fill().selectable();
        });
    });
}

fn render_logs_storage_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    storage: Option<&StorageStats>,
    collapsed: &mut bool,
    log_source: LogSource,
    actions: &mut Vec<LogsAction>,
) {
    let home_dir = storage.map_or("~/.zenpie", |s| s.home_dir.as_str());
    let total_label = storage.map_or_else(
        || "统计中…".into(),
        |s| format!("共 {}", format_bytes(storage_total_bytes(s))),
    );
    let tile_bg = c(p.surface_container_high);
    let hover_bg = state_layer_hover(p, false);

    surface_card(ui, p).px(16.0).py(12.0).gap(10.0).show(|ui| {
        row_bw(ui, 12.0).show(|ui| {
            let (_, resp) = ui
                .row()
                .min_w(0.0)
                .px(6.0)
                .py(3.0)
                .rounded(size::COMPACT_TRACK_RADIUS)
                .hover(|s| s.bg(hover_bg))
                .items_center()
                .gap(7.0)
                .show_with_response(|ui| {
                    let chev = if *collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    };
                    ui.icon(chev).size(13.0).text_color(c(p.text_secondary));
                    ui.icon(IconName::HardDrive)
                        .size(14.0)
                        .text_color(c(p.text_secondary));
                    label(ui, type_scale::BODY, p.text_primary, "本地存储空间")
                        .font_weight(weight(600));
                    subtle_pill(ui, p, &total_label);
                    mono_chip(ui, p, home_dir);
                });
            pointer_on_hover(ui, &resp);
            let tip = if *collapsed {
                "展开本地存储空间明细"
            } else {
                "折叠存储空间明细以留出更多日志空间"
            };
            ui.tooltip(&resp, tip);
            if resp.clicked() {
                *collapsed = !*collapsed;
            }
            row_m(ui, 8.0).flex_wrap().show(|ui| {
                if *collapsed && let Some(s) = storage {
                    let info = format!(
                        "缓存 {} · 日志 {}",
                        format_bytes(s.cache_bytes),
                        format_bytes(s.logs_bytes)
                    );
                    label(ui, type_scale::CAPTION, p.text_tertiary, info).tabular_nums(true);
                }
                for (text, tip, act) in [
                    (
                        "清理日志",
                        "清空当前来源的日志并删除对应日志文件",
                        LogsAction::ClearLogs(log_source),
                    ),
                    (
                        "清理缓存",
                        "仅删除 cache/ 可重建临时文件，不影响配置、密钥与技能库",
                        LogsAction::ClearCache,
                    ),
                ] {
                    if ui
                        .button(text)
                        .icon(IconName::Trash)
                        .tooltip(tip)
                        .outline()
                        .clicked()
                    {
                        actions.push(act);
                    }
                }
            });
        });

        if !*collapsed {
            let fmt = |f: fn(&StorageStats) -> u64| {
                storage.map_or_else(|| "—".into(), |s| format_bytes(f(s)))
            };
            let tiles = [
                ("配置与数据", fmt(|s| s.source_bytes), "config/ 与 data/"),
                ("临时缓存", fmt(|s| s.cache_bytes), "cache/（可安全清理）"),
                ("运行日志", fmt(|s| s.logs_bytes), "logs/（历史日志文件）"),
                (
                    "运行态数据",
                    fmt(|s| s.state_bytes),
                    "state/（本地运行状态）",
                ),
            ];
            let cols = if ui.window_size().0 < 920.0 { 2 } else { 4 };
            ui.grid_cols(cols)
                .w_fill()
                .gap(8.0)
                .items_stretch()
                .show(|ui| {
                    for (title, val, hint) in tiles {
                        ui.column()
                            .w_fill()
                            .min_w(0.0)
                            .px(12.0)
                            .py(9.0)
                            .gap(2.0)
                            .rounded(size::CARD_RADIUS)
                            .bg(tile_bg)
                            .show(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(6.0)
                                    .show(|ui| {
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
    pub(super) fn live_logs_page(&mut self, ui: &mut Ui<'_>) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let p = self.palette;
        let is_remote = !live.active_workspace.is_local();
        let gw_connected = live.active_connection().is_online();
        let sse_connected = live.sse_connected;
        let log_source = live.log_source;
        let active_files = live.active_log_files();
        let mut level_filter = live.log_filter;
        let reduce_motion = self.reduce_motion();
        let state = self
            .logs_workspace
            .get_or_insert_with(LogsWorkspaceState::default);
        state.sync_from_live(
            active_files,
            live.selected_log_file.as_deref(),
            &live.log_tail_content,
            live.log_tail_loading,
        );
        state.ensure_limits(level_filter);

        let source_options = [
            if is_remote {
                "远程服务日志"
            } else {
                "本地服务日志"
            },
            "桌面客户端日志",
        ];
        let source_idx = usize::from(log_source == LogSource::Gui);
        let file_base = match log_source {
            LogSource::Gateway if is_remote => "远程服务日志文件",
            LogSource::Gateway => "服务日志文件",
            LogSource::Gui => "客户端与托盘日志文件",
        };
        let mode_options = [
            format!("实时运行日志 ({})", live.logs.len()),
            if active_files.is_empty() {
                file_base.to_string()
            } else {
                format!("{file_base} ({})", active_files.len())
            },
        ];
        let mut actions = Vec::new();
        let subtitle = match log_source {
            LogSource::Gateway if is_remote => {
                "查看当前远程服务的实时日志流、历史服务日志文件并管理远程存储空间"
            }
            LogSource::Gateway => "查看本地服务的实时日志流、历史服务日志文件并管理存储空间",
            LogSource::Gui => "查看本机桌面客户端与托盘进程日志文件（与服务日志严格分离）",
        };

        padded_page(ui).gap(12.0).show(|ui| {
            page_header_bar(ui, &p, "日志与存储", Some(subtitle), |ui| {
                if let Some(next_src) = segmented_control(ui, &p, &source_options, source_idx) {
                    let target = if next_src == 1 {
                        LogSource::Gui
                    } else {
                        LogSource::Gateway
                    };
                    if target != log_source {
                        state.reset_tail();
                        actions.push(LogsAction::SetSource(target));
                    }
                }
                if log_source == LogSource::Gateway && gw_connected {
                    let (st, txt) = if sse_connected {
                        (Status::Ok, "实时同步中")
                    } else {
                        (Status::Warn, "重新连接中")
                    };
                    status_pill(ui, &p, st, txt);
                }
                if ui
                    .button("打开本地日志目录")
                    .icon(IconName::FileText)
                    .tooltip("打开本机 ~/.zenpie/logs 目录")
                    .outline()
                    .clicked()
                {
                    actions.push(LogsAction::OpenLogsDir);
                }
            });

            if log_source == LogSource::Gateway && gw_connected {
                render_logs_storage_card(
                    ui,
                    &p,
                    live.storage.as_ref(),
                    &mut state.storage_collapsed,
                    log_source,
                    &mut actions,
                );
            }

            row_bw(ui, 12.0).show(|ui| {
                if log_source == LogSource::Gateway {
                    if let Some(next_mode) = segmented_control(ui, &p, &mode_options, state.mode) {
                        state.mode = next_mode;
                        if next_mode == 1 {
                            actions.push(LogsAction::LoadLogFiles(LogSource::Gateway));
                        }
                    }
                } else {
                    row_m(ui, 8.0).show(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format!("{file_base} ({})", active_files.len()),
                        );
                        if ui
                            .button("清理客户端日志")
                            .icon(IconName::Trash)
                            .outline()
                            .clicked()
                        {
                            actions.push(LogsAction::ClearLogs(LogSource::Gui));
                        }
                    });
                }
                row_m(ui, 10.0).flex_wrap().show(|ui| {
                    let levels = ["全部", "Info", "Warn", "Error"];
                    if let Some(next_lvl) = segmented_control(ui, &p, &levels, level_filter) {
                        level_filter = next_lvl;
                    }
                    ui.text_input(&mut state.search)
                        .w(240.0)
                        .clearable()
                        .icon(IconName::Search)
                        .placeholder("搜索模块、关键词或错误信息…");
                });
            });

            section_divider(ui, &p);

            if log_source == LogSource::Gateway && state.mode == 0 {
                if !gw_connected {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::FileText,
                        "尚未连接到服务",
                        "连接本地或远程服务后可查看服务实时日志；也可切换到上方「桌面客户端日志」查看本机客户端日志。",
                        |_| {},
                    );
                } else {
                    render_live_stream(
                        ui,
                        &p,
                        &live.logs,
                        level_filter,
                        &state.search,
                        &mut state.live_limit,
                    );
                }
            } else {
                render_file_browser(
                    ui,
                    &p,
                    (log_source, active_files),
                    state,
                    (level_filter, reduce_motion),
                    &mut actions,
                );
            }
        });

        let copied = actions
            .iter()
            .any(|act| matches!(act, LogsAction::CopyTail))
            .then(|| state.log_tail_content.clone());
        if actions
            .iter()
            .any(|act| matches!(act, LogsAction::ClearLogs(_)))
        {
            state.reset_tail();
        }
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
                    LogsAction::SetSource(src) => {
                        live.log_source = src;
                        live.selected_log_file = None;
                        live.log_tail_content.clear();
                        live.log_tail_loading = false;
                        let _ = live.tx.send(Command::SetLogSource(src));
                        let _ = live.tx.send(Command::LoadLogFiles(src));
                    }
                    LogsAction::ClearLogs(src) => {
                        live.selected_log_file = None;
                        live.log_tail_content.clear();
                        live.log_tail_loading = false;
                        let _ = live.tx.send(Command::ClearLogs(src));
                    }
                    LogsAction::LoadLogFiles(src) => {
                        let _ = live.tx.send(Command::LoadLogFiles(src));
                    }
                    LogsAction::LoadLogTail(src, file) => {
                        live.log_tail_loading = true;
                        let _ = live.tx.send(Command::LoadLogTail {
                            source: src,
                            file,
                            lines: 300,
                        });
                    }
                    LogsAction::CopyTail => {
                        if let Some(ref text) = copied {
                            ui.copy_text(text);
                        }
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
    limit: &mut usize,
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
            q.is_empty()
                || l.plugin.to_lowercase().contains(&q)
                || l.target.to_lowercase().contains(&q)
                || l.message.to_lowercase().contains(&q)
                || format_log_ts_hms(l.ts).is_some_and(|t| t.contains(&q))
        })
        .collect();
    if filtered.is_empty() {
        let title = if logs.is_empty() {
            "暂无实时日志"
        } else {
            "没有符合筛选条件的日志"
        };
        let body = "可调整日志级别或清空搜索关键词，也可以切换到「本地日志文件」查看历史记录。";
        empty_state_card(ui, p, IconName::Terminal, title, body, |_| {});
        return;
    }
    let total = filtered.len();
    let shown = total.min((*limit).max(LIVE_LOG_PAGE_SIZE));
    scroll_column(ui).show(|ui| {
        surface_card(ui, p).show(|ui| {
            for (idx, entry) in filtered.into_iter().take(shown).enumerate() {
                let (st, level_lbl, msg_col) = match entry.level.to_ascii_uppercase().as_str() {
                    "ERROR" | "ERR" => (Status::Error, "Error".to_string(), p.error),
                    "WARN" | "WARNING" => (Status::Warn, "Warn".to_string(), p.warn),
                    "INFO" => (Status::Ok, "Info".to_string(), p.text_primary),
                    other => (Status::Idle, other.to_string(), p.text_primary),
                };
                let ts = format_log_ts_hms(entry.ts).unwrap_or_else(|| "--:--:--".into());
                let src = if entry.target.trim().is_empty() || entry.target == entry.plugin {
                    entry.plugin.clone()
                } else {
                    format!("{} · {}", entry.plugin, entry.target)
                };
                if idx > 0 {
                    hairline_h(ui, p);
                }
                ui.key(("live-log", idx, entry.ts), |ui| {
                    let badge = &mut |ui: &mut Ui<'_>| {
                        ui.row()
                            .w(86.0)
                            .min_h(20.0)
                            .items_center()
                            .show(|ui| status_pill(ui, p, st, &level_lbl));
                    };
                    let src = Some((192.0, src.as_str()));
                    render_log_row(ui, p, true, &ts, badge, src, (msg_col, &entry.message));
                });
            }
            render_pager(
                ui,
                p,
                (shown, total, LIVE_LOG_PAGE_SIZE),
                "条日志",
                true,
                limit,
            );
        });
    });
}

fn render_file_browser(
    ui: &mut Ui<'_>,
    p: &Palette,
    (log_source, log_files): (LogSource, &[LogFileInfo]),
    state: &mut LogsWorkspaceState,
    (level_filter, reduce_motion): (usize, bool),
    actions: &mut Vec<LogsAction>,
) {
    let hover_bg = state_layer_hover(p, false);
    if state.file_modal_open {
        let _ = state.parsed_tail_lines(level_filter);
    }
    let total_files = log_files.len();
    let shown_files = total_files.min(state.file_limit.max(LOG_FILE_PAGE_SIZE));

    scroll_column(ui).pb(24.0).show(|ui| {
        surface_card(ui, p).w_fill().clip_rounded_fit().show(|ui| {
            ui.row()
                .w_fill()
                .px(16.0)
                .py(10.0)
                .items_center()
                .justify_between()
                .show(|ui| {
                    let hdr = match log_source {
                        LogSource::Gateway => format!("服务日志目录（{total_files} 个文件）"),
                        LogSource::Gui => {
                            format!("~/.zenpie/logs/ 客户端日志（{total_files} 个文件）")
                        }
                    };
                    label(ui, type_scale::SUB, p.text_secondary, hdr);
                    if ui
                        .button("刷新日志文件")
                        .icon(IconName::Refresh)
                        .outline()
                        .clicked()
                    {
                        actions.push(LogsAction::LoadLogFiles(log_source));
                    }
                });
            hairline_h(ui, p);
            if log_files.is_empty() {
                ui.column().w_fill().p(24.0).show(|ui| {
                    let msg = "未发现本地日志文件，可点击右上角刷新或打开日志目录。";
                    label(ui, type_scale::SUB, p.text_secondary, msg);
                });
            } else {
                for (idx, file) in log_files.iter().take(shown_files).enumerate() {
                    if idx > 0 {
                        hairline_h(ui, p);
                    }
                    ui.key(("log-file", idx, &file.name), |ui| {
                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .px(16.0)
                            .py(12.0)
                            .hover(|s| s.bg(hover_bg))
                            .items_center()
                            .justify_between()
                            .gap(12.0)
                            .show_with_response(|ui| {
                                row_m(ui, 10.0).min_w(0.0).show(|ui| {
                                    ui.icon(IconName::FileText)
                                        .size(15.0)
                                        .text_color(c(p.text_secondary));
                                    mono_text(ui, p.text_primary, &file.name)
                                        .font_weight(weight(500))
                                        .truncate();
                                });
                                row_m(ui, 12.0).show(|ui| {
                                    let meta = format!(
                                        "{} · {}",
                                        format_bytes(file.size_bytes),
                                        format_unix_secs_short(file.modified_at)
                                    );
                                    label(ui, type_scale::SUB, p.text_secondary, meta)
                                        .tabular_nums(true);
                                    ui.icon(IconName::ChevronRight)
                                        .size(14.0)
                                        .text_color(c(p.text_tertiary));
                                });
                            });
                        pointer_on_hover(ui, &resp);
                        ui.tooltip(&resp, &file.name);
                        if resp.clicked() {
                            state.selected_log_file = Some(file.name.clone());
                            state.file_modal_open = true;
                            state.pending_tail_file = Some(file.name.clone());
                            state.log_tail_loading = true;
                            state.log_tail_content.clear();
                            state.copied_tail = false;
                            state.tail_limit = LOG_TAIL_PAGE_SIZE;
                            actions.push(LogsAction::LoadLogTail(log_source, file.name.clone()));
                        }
                    });
                }
                render_pager(
                    ui,
                    p,
                    (shown_files, total_files, LOG_FILE_PAGE_SIZE),
                    "个文件",
                    true,
                    &mut state.file_limit,
                );
            }
        });
    });

    if state.file_modal_open
        && let Some(selected_name) = state.selected_log_file.clone()
    {
        let total_lines = state.cached_tail_lines.len();
        let shown_lines = total_lines.min(state.tail_limit.max(LOG_TAIL_PAGE_SIZE));
        let has_src = state
            .cached_tail_lines
            .iter()
            .take(shown_lines)
            .any(|l| l.source.is_some());
        let mut close_modal = false;
        let progress = modal_progress(ui, "logs-file-viewer-modal", true, reduce_motion);
        let modal = modal_window_sized(ui, p, 860.0, 700.0, progress, true, |ui| {
            ui.column().fill().show(|ui| {
                row_bw(ui, 12.0).px(20.0).py(12.0).show(|ui| {
                    row_m(ui, 8.0).min_w(0.0).flex_wrap().show(|ui| {
                        mono_text(ui, p.text_primary, &selected_name)
                            .font_weight(weight(600))
                            .truncate();
                        if !state.log_tail_loading {
                            let cnt = format!("· {total_lines} 行");
                            label(ui, type_scale::SUB, p.text_secondary, cnt);
                        }
                    });
                    row_m(ui, 6.0).show(|ui| {
                        let r_lbl = if state.log_tail_loading {
                            "读取中…"
                        } else {
                            "刷新"
                        };
                        let r_btn = ui.button(r_lbl).icon(IconName::Refresh).outline();
                        if r_btn.disabled(state.log_tail_loading).clicked() {
                            state.pending_tail_file = Some(selected_name.clone());
                            state.log_tail_loading = true;
                            actions
                                .push(LogsAction::LoadLogTail(log_source, selected_name.clone()));
                        }
                        if !state.log_tail_content.is_empty() {
                            let (c_lbl, c_icon) = if state.copied_tail {
                                ("已复制", IconName::Check)
                            } else {
                                ("复制", IconName::Copy)
                            };
                            if ui.button(c_lbl).icon(c_icon).ghost().clicked() {
                                state.copied_tail = true;
                                actions.push(LogsAction::CopyTail);
                            }
                        }
                        let close = ui.button("关闭").icon(IconName::Close).icon_only().ghost();
                        if close.tooltip("关闭").clicked() {
                            close_modal = true;
                        }
                    });
                });
                hairline_h(ui, p);
                scroll_column(ui).px(20.0).py(12.0).gap(4.0).show(|ui| {
                    if state.log_tail_loading {
                        row_m(ui, 8.0).show(|ui| {
                            ui.spinner().size(13.0);
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "正在读取日志尾部内容…",
                            );
                        });
                    } else if total_lines == 0 {
                        let empty_msg = if state.log_tail_content.trim().is_empty() {
                            "该日志文件当前为空。"
                        } else {
                            "没有符合当前级别或搜索关键词的日志行。"
                        };
                        label(ui, type_scale::SUB, p.text_secondary, empty_msg);
                    } else {
                        let iter = state.cached_tail_lines.iter().take(shown_lines).enumerate();
                        for (idx, line) in iter {
                            let (badge_col, msg_col) = match line.level {
                                ParsedLogLevel::Error => (p.error, p.error),
                                ParsedLogLevel::Warn => (p.warn, p.warn),
                                ParsedLogLevel::Info => (p.accent_text(), p.text_primary),
                                ParsedLogLevel::Other => (p.text_tertiary(), p.text_primary),
                            };
                            ui.key(("log-tail-line", idx), |ui| {
                                if line.ts_hms.is_some()
                                    || line.level_badge.is_some()
                                    || line.source.is_some()
                                {
                                    let b_txt = line.level_badge.as_deref().unwrap_or("");
                                    let ts = line.ts_hms.as_deref().unwrap_or("");
                                    let src_txt = line.source.as_deref().unwrap_or("");
                                    let src = has_src.then_some((156.0, src_txt));
                                    let badge = &mut |ui: &mut Ui<'_>| {
                                        ui.row().w(60.0).show(|ui| {
                                            mono_text(ui, badge_col, b_txt)
                                                .font_weight(weight(600));
                                        });
                                    };
                                    let msg = &line.message;
                                    render_log_row(ui, p, false, ts, badge, src, (msg_col, msg));
                                } else {
                                    mono_text(ui, msg_col, &line.message).w_fill().selectable();
                                }
                            });
                        }
                        render_pager(
                            ui,
                            p,
                            (shown_lines, total_lines, LOG_TAIL_PAGE_SIZE),
                            "行",
                            false,
                            &mut state.tail_limit,
                        );
                    }
                });
            });
        });
        if close_modal || modal.should_close() {
            state.file_modal_open = false;
        }
    }
}
