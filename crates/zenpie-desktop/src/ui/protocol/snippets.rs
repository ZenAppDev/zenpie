//! Snippet base-URL expansion helper shared by `PageId::Gateway` (`快速接入代码`).

use super::normalize_gateway_base_url;

/// Fixed width for the left row-header column retained for layout contract tests.
#[cfg(test)]
pub(in crate::ui) const PROTOCOL_MATRIX_ROW_LABEL_W: f32 = 168.0;

pub(in crate::ui) fn expand_snippet_base_url(
    raw_snippet: &str,
    snippet_base: &str,
    live_base_url: &str,
) -> String {
    let target = normalize_gateway_base_url(live_base_url);
    let expanded = raw_snippet.replace("{base_url}", &target);
    let old_base = snippet_base.trim().trim_end_matches('/');
    if !old_base.is_empty() && old_base != target {
        expanded.replace(old_base, &target)
    } else {
        expanded
    }
}

#[cfg(test)]
mod tests {
    use super::PROTOCOL_MATRIX_ROW_LABEL_W;
    use crate::shell::PageId;
    use crate::tokens::{AccentPreset, AppearanceMode, MAX_TEXT_SCALE, ThemeMode, ThemePreset};
    use crate::ui::ShellView;
    use crate::ui::protocol::matrix_view::{
        PROTOCOL_ENDPOINT_COPY_COL_W, PROTOCOL_ENDPOINT_LEFT_COL_W,
    };
    use crate::ui::theme_sync::apply_theme_to_ui;

    #[core::prelude::v1::test]
    fn protocol_quickstart_fits_at_max_text_scale() {
        assert_eq!(PROTOCOL_ENDPOINT_LEFT_COL_W, 204.0);
        assert_eq!(PROTOCOL_ENDPOINT_COPY_COL_W, 118.0);
        assert_eq!(PROTOCOL_MATRIX_ROW_LABEL_W, 168.0);

        struct QuickStartScaleHarness {
            shell: ShellView,
            page_rect: Option<cpui::Rect>,
        }

        impl cpui::App for QuickStartScaleHarness {
            fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
                apply_theme_to_ui(
                    ui,
                    ThemePreset::GraphiteLight,
                    AppearanceMode::Light,
                    AccentPreset::Graphite,
                    MAX_TEXT_SCALE,
                    false,
                );
                let (_, resp) = ui.column().fill().children_with_response(|ui| {
                    self.shell.live_gateway_bridge(ui);
                });
                self.page_rect = Some(resp.rect());
            }
        }

        let mut shell = ShellView::new(PageId::Gateway, ThemeMode::Light, true).with_preview_live();
        shell.open_protocol_details();
        let mut harness = QuickStartScaleHarness {
            shell,
            page_rect: None,
        };
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        let mut off = cpui::Offscreen::new(1024.0, 760.0, 1.0).expect("offscreen");
        ctx.frame(&mut off, &mut harness);
        ctx.frame(&mut off, &mut harness);
        let rect = harness.page_rect.expect("gateway quickstart rect");
        assert!(rect.w <= 1024.0 + 1.0);
    }
}
