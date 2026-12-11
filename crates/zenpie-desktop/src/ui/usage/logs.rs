//! Phase 0 CPUI compile stub for `ui/usage/logs.rs`.
//!
//! Exercises pure [`super::log_parser`] helpers cleanly.
//! Phase 1 (`cpui-overview-usage`) will restore full log file & stream inspection from
//! `git show main:crates/zenpie-desktop/src/ui/usage/logs.rs`.

use cpui::Ui;

use super::log_parser::{format_log_ts_hms, parse_and_filter_log_tail};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, mono_text, tonal_section};

impl ShellView {
    pub(super) fn render_usage_logs_stub(&self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };

        let parsed = parse_and_filter_log_tail(&live.log_tail_content, live.log_filter, "");
        let selected_name = live
            .selected_log_file
            .as_deref()
            .unwrap_or("默认运行日志");

        tonal_section(ui, &p).children(|ui| {
            label(
                ui,
                type_scale::GROUP,
                p.text_primary,
                format!(
                    "运行日志 · {selected_name}（共 {} 个日志文件，实时缓冲 {} 条）",
                    live.log_files.len(),
                    live.logs.len()
                ),
            );
            if live.log_tail_loading {
                label(ui, type_scale::SUB, p.text_secondary, "正在读取日志内容…");
            }
            for entry in live.logs.iter().take(6) {
                let hms = format_log_ts_hms(entry.ts).unwrap_or_else(|| "--:--:--".into());
                mono_text(
                    ui,
                    p.text_secondary,
                    format!("{hms} [{}] {}", entry.level, entry.message),
                );
            }
            for line in parsed.iter().take(12) {
                let _ = line.matches_query("");
                let _ = line.level.matches_filter(live.log_filter);
                mono_text(
                    ui,
                    p.text_tertiary,
                    format!(
                        "{} {}",
                        line.ts_hms.as_deref().unwrap_or("--:--:--"),
                        line.message
                    ),
                );
            }
        });
    }
}
