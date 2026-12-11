//! Phase 0 CPUI compile stub for `ui/usage/requests.rs`.
//!
//! Phase 1 (`cpui-overview-usage`) will restore the full request trace table from
//! `git show main:crates/zenpie-desktop/src/ui/usage/requests.rs`.

use cpui::Ui;

use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, mono_text, tonal_section};

impl ShellView {
    pub(super) fn render_usage_requests_stub(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hide_accounts = self.hide_accounts;

        if let Some(live) = self.live.as_ref() {
            tonal_section(ui, &p).children(|ui| {
                self.flow_canvas_state
                    .render(ui, p, live, hide_accounts);
            });
        }

        let traces: Vec<(String, String, String, u16, u64)> = self
            .live
            .as_ref()
            .map(|l| {
                l.traces
                    .iter()
                    .take(12)
                    .map(|t| {
                        (
                            t.request_id.clone(),
                            t.agent.clone(),
                            t.target.clone(),
                            t.status,
                            t.total_ms,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        tonal_section(ui, &p).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "最近请求记录");
            if traces.is_empty() {
                label(ui, type_scale::SUB, p.text_secondary, "暂无请求记录");
            } else {
                for (id, agent, target, status, total_ms) in traces {
                    mono_text(
                        ui,
                        p.text_secondary,
                        format!("[{status}] {agent} -> {target} · {total_ms}ms · {id}"),
                    );
                }
            }
        });
    }
}
