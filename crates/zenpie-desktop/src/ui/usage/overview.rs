//! Phase 0 CPUI compile stub for `ui/usage/overview.rs`.
//!
//! Phase 1 (`cpui-overview-usage`) will restore full quota & chart cards from
//! `git show main:crates/zenpie-desktop/src/ui/usage/overview.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, metric_text, tonal_section};

impl ShellView {
    pub(super) fn render_usage_overview_stub(&self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let (trace_count, quota_count, loading, refreshed) = self.live.as_ref().map_or(
            (0, 0, false, None),
            |l| {
                (
                    l.traces.len(),
                    l.provider_quotas.as_ref().map_or(0, |q| q.entries.len()),
                    l.provider_quotas_loading,
                    l.usage_last_refreshed,
                )
            },
        );

        tonal_section(ui, &p).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "用量与配额概览");
            metric_text(ui, p.text_primary, format!("{trace_count} 条近期请求"));
            let quota_line = if loading {
                "正在拉取供应商额度…".to_string()
            } else {
                format!("已同步 {quota_count} 个供应商配额快照")
            };
            label(ui, type_scale::SUB, p.text_secondary, quota_line);
            if let Some(ts) = refreshed {
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_tertiary,
                    format!("最近刷新时间戳：{ts}"),
                );
            }
        });
    }
}
