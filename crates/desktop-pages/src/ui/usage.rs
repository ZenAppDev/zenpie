pub use desktop_widgets::ui::usage::*;

mod logs;
pub(in crate::ui) use logs::LogsWorkspaceState;
mod overview;
mod requests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_mismatch;

use super::ShellView;
use crate::shell::PageId;
use crate::tokens::Palette;
use crate::ui::components::{ModalSize, modal_window};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use desktop_model::federation::TraceRow;
pub(in crate::ui) use overview::{observer_has_network_destination, resolve_observer_display_name};
pub(in crate::ui) use requests::{
    ReasoningBadgeTone, format_row_reasoning_badge, trace_cache_hit_pct,
    trace_model_window_and_reasoning, trace_output_tps,
};

pub(in crate::ui) struct TraceModalOutcome {
    pub(in crate::ui) close: bool,
    pub(in crate::ui) copy_request_id: Option<String>,
    pub(in crate::ui) fetch_preview: Option<(String, Option<String>, Option<String>)>,
}

pub(in crate::ui) struct TraceModalInput<'a> {
    pub(in crate::ui) modal_key: &'static str,
    pub(in crate::ui) trace: &'a TraceRow,
    pub(in crate::ui) hide_accounts: bool,
    pub(in crate::ui) reduce_motion: bool,
    pub(in crate::ui) allow_escape: bool,
    pub(in crate::ui) detail: Option<&'a zenpie_api::TraceDetailDto>,
    pub(in crate::ui) detail_loading: bool,
    pub(in crate::ui) context_window: Option<u64>,
    pub(in crate::ui) supports_reasoning: Option<bool>,
    pub(in crate::ui) card_state: &'a mut context_card::ContextCardState,
}

pub(in crate::ui) fn render_selected_trace_modal(
    ui: &mut Ui<'_>,
    p: &Palette,
    input: TraceModalInput<'_>,
) -> TraceModalOutcome {
    let progress = modal_progress(ui, input.modal_key, true, input.reduce_motion);
    let modal = modal_window(
        ui,
        p,
        ModalSize::Detail,
        progress,
        input.allow_escape,
        |ui| {
            trace_drawer::render_trace_drawer(
                ui,
                p,
                input.trace,
                input.hide_accounts,
                Some(trace_drawer::TraceDrawerContext {
                    detail: input.detail,
                    detail_loading: input.detail_loading,
                    context_window: input.context_window,
                    supports_reasoning: input.supports_reasoning,
                    card_state: input.card_state,
                }),
            )
        },
    );
    TraceModalOutcome {
        close: modal.inner.close_clicked || modal.should_close(),
        copy_request_id: modal.inner.copy_request_id,
        fetch_preview: modal.inner.fetch_preview,
    }
}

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
