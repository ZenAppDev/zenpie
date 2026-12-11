//! Phase 0 CPUI compile stub for `ui/protocol/matrix_view.rs`.
//!
//! Phase 1 (`cpui-settings-remote`) will restore the full 4×4 protocol matrix view from
//! `git show main:crates/zenpie-desktop/src/ui/protocol/matrix_view.rs`.

use cpui::Ui;

use super::{
    GATEWAY_PROTOCOLS, PASSTHROUGH_GATEWAY_PROTOCOLS, ProtocolMatrixModel,
    build_gateway_endpoint_url, format_capability_summary, format_protocol_row_badge,
    format_runtime_stats, protocol_spec, resolve_engine_state,
    summarize_configured_provider_protocols,
};
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{label, mono_text, status_pill, tonal_section};

impl ShellView {
    /// Render the inline 4×4 interface format compatibility summary card.
    pub(in crate::ui) fn render_protocol_matrix_card(&self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let installed = live
            .local_plugins
            .as_ref()
            .map(|s| s.installed.as_slice())
            .unwrap_or(&[]);
        let state = resolve_engine_state(&live.protocol, installed, live.snapshot_loaded);
        let matrix = ProtocolMatrixModel::from_capabilities(live.protocol.capabilities.as_ref());
        let active_protos: Vec<String> = GATEWAY_PROTOCOLS.iter().map(|s| (*s).into()).collect();
        let active = state.is_active();
        let stats = format_runtime_stats(&live.protocol, active);
        let configured = summarize_configured_provider_protocols(
            &live.provider_capabilities,
            &live.keypools,
            &active_protos,
        );

        let tone = state.status();
        let cap_summary = format_capability_summary(&state, &matrix);

        tonal_section(ui, &p).children(|ui| {
            status_pill(ui, &p, tone, state.pill_label());
            label(ui, type_scale::SUB, p.text_primary, state.engine_title());
            label(ui, type_scale::CAPTION, p.text_secondary, stats);
            label(ui, type_scale::CAPTION, p.text_secondary, configured);
            label(ui, type_scale::CAPTION, p.text_tertiary, cap_summary);
            label(
                ui,
                type_scale::CAPTION,
                p.text_tertiary,
                format!(
                    "4×4 互转矩阵：{} 条有向转换（{} 条支持流式）",
                    matrix.directed_pair_count(),
                    matrix.streaming_pair_count()
                ),
            );
            for proto in GATEWAY_PROTOCOLS
                .iter()
                .chain(PASSTHROUGH_GATEWAY_PROTOCOLS.iter())
            {
                let spec = protocol_spec(proto);
                let badge = format_protocol_row_badge(&matrix, proto, active);
                let url = build_gateway_endpoint_url(&live.local_inference_url, proto)
                    .unwrap_or_else(|| spec.method_path.clone());
                let cell_lbl = matrix.cell(proto, "openai_chat").label();
                let _ = (
                    &spec.id,
                    &spec.short_label,
                    &spec.endpoint_path,
                    &spec.typical_clients,
                    &spec.usage_note,
                    cell_lbl,
                );
                mono_text(
                    ui,
                    p.text_secondary,
                    format!("{} · {badge} · {url}", spec.label),
                );
            }
        });
    }
}
