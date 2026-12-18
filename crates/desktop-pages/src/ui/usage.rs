pub use desktop_widgets::ui::usage::*;

mod logs;
mod overview;
mod requests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_mismatch;

use super::ShellView;
use crate::shell::PageId;
use cpui::Ui;
pub(in crate::ui) use overview::{observer_has_network_destination, resolve_observer_display_name};
pub(in crate::ui) use requests::{
    ReasoningBadgeTone, format_row_reasoning_badge, trace_cache_hit_pct,
    trace_model_window_and_reasoning, trace_output_tps,
};

impl ShellView {
    pub(in crate::ui) fn select_trace(&mut self, trace_id: Option<String>) {
        if let Some(live) = &mut self.live {
            match &trace_id {
                Some(id) => live.usage.ensure_trace_detail_loaded(id, &live.tx),
                None => live.usage.clear_trace_detail(),
            }
            live.selected_trace_id = trace_id;
        }
    }

    pub(super) fn live_usage(&mut self, ui: &mut Ui<'_>) {
        match self.page {
            PageId::Requests => self.live_requests_page(ui),
            PageId::Logs => self.live_logs_page(ui),
            _ => self.live_usage_overview_page(ui),
        }
    }
}
