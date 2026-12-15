//! Dynamic `curl` / Python SDK call snippet tabs (consumed from `Slot::Protocol` `protocol-snippets`)
//! and centered interface format compatibility matrix for `路由与转发` and `网关与兼容`.

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::ProtocolCapabilities;

use super::{
    MatrixCell, ProtocolCatalogMeta, ProtocolEngineState, ProtocolMatrixModel,
    ProtocolSnippetsMeta, canonical_chat_protocol_label, normalize_gateway_base_url,
    normalize_protocol_id, protocol_spec,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, label, mono_text, section_heading, segmented_control, tonal_section,
    weight,
};

/// Fixed width for the left row-header column in the compatibility matrix.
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

#[derive(Debug, Clone, Default)]
struct SnippetsLocalState {
    format_tab: usize,
    sdk_mode: usize,
    copied_hint: Option<String>,
}

/// Interactive inline call snippet card backed by `Slot::Protocol` `protocol-snippets` metadata,
/// with a minimal neutral passthrough fallback when no protocol plugin is installed.
#[derive(Debug, Default)]
pub(in crate::ui) struct ProtocolSnippetsView;

impl ProtocolSnippetsView {
    /// Render the interactive snippet card optionally pinned to `selected_protocol` (used by the
    /// Master-Detail `协议兼容` workspace so code snippets follow the left protocol selection).
    pub(in crate::ui) fn render_for_protocol_with_copy_notice(
        ui: &mut Ui<'_>,
        p: &Palette,
        base_url: &str,
        snippets: Option<&ProtocolSnippetsMeta>,
        selected_protocol: Option<&str>,
    ) -> Option<&'static str> {
        let mut st = ui.local("protocol-snippets-state", SnippetsLocalState::default);
        let mut copied_now = false;
        let items = snippets.map(|m| m.snippets.as_slice()).unwrap_or(&[]);
        let snippet_base = snippets.map(|m| m.base_url.as_str()).unwrap_or("");
        let base = normalize_gateway_base_url(base_url);

        if items.is_empty() {
            let fallback_curl = format!(
                "# 当前未启用跨协议转换组件（同协议直连转发模式）\n\
                 # 本地网关根地址：{base}\n\
                 # 在「插件管理 · 插件市场」安装并启用接口协议转换插件后，此处将自动展示各协议调用示例。"
            );
            ui.column().w_fill().gap(10.0).children(|ui| {
                section_heading(
                    ui,
                    p,
                    IconName::Terminal,
                    "快速接入说明",
                    |ui| {
                        if let Some(msg) = &st.copied_hint {
                            label(ui, type_scale::SUB, p.ok, msg);
                        }
                    },
                );
                tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(200.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "当前以同协议直连转发模式运行；安装接口协议转换插件后即可查看多协议接入示例。",
                                )
                                .w_fill();
                            });
                            if ui
                                .button("复制网关地址")
                                .icon(IconName::Copy)
                                .outline()
                                .clicked()
                            {
                                ui.copy_text(&base);
                                st.copied_hint = Some("已复制网关地址".into());
                                copied_now = true;
                            }
                        });
                    ui.column()
                        .w_fill()
                        .p(12.0)
                        .rounded(size::COMPACT_TRACK_RADIUS)
                        .bg(c(p.surface_container_low))
                        .border(1.0, c(p.hairline))
                        .children(|ui| {
                            mono_text(ui, p.text_primary, &fallback_curl)
                                .w_fill()
                                .selectable();
                        });
                });
            });
            ui.local_mut(
                "protocol-snippets-state",
                SnippetsLocalState::default,
                |kept| *kept = st,
            );
            return copied_now.then_some("已复制网关地址");
        }

        let pinned_idx = selected_protocol.and_then(|want| {
            let norm_want = normalize_protocol_id(want);
            items
                .iter()
                .position(|s| normalize_protocol_id(&s.protocol_id) == norm_want)
        });
        if let Some(idx) = pinned_idx {
            st.format_tab = idx;
        } else if st.format_tab >= items.len() {
            st.format_tab = 0;
        }
        let tab_labels: Vec<&str> = items
            .iter()
            .map(|s| {
                if let Some(canon) = canonical_chat_protocol_label(&s.protocol_id) {
                    return canon;
                }
                let short = s.short_label.trim();
                if !short.is_empty() {
                    short
                } else if !s.label.trim().is_empty() {
                    s.label.trim()
                } else {
                    s.protocol_id.as_str()
                }
            })
            .collect();
        let active_item = &items[st.format_tab];
        let raw_code = if st.sdk_mode == 1 && !active_item.python_sdk.trim().is_empty() {
            active_item.python_sdk.as_str()
        } else {
            active_item.curl.as_str()
        };
        let snippet = expand_snippet_base_url(raw_code, snippet_base, &base);

        ui.column().w_fill().gap(10.0).children(|ui| {
            section_heading(
                ui,
                p,
                IconName::Terminal,
                "调用示例（curl 与官方 SDK）",
                |ui| {
                    if let Some(msg) = &st.copied_hint {
                        label(ui, type_scale::SUB, p.ok, msg);
                    }
                },
            );

            tonal_section(ui, p).p(14.0).gap(10.0).children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .children(|ui| {
                        if pinned_idx.is_none() {
                            if let Some(idx) = segmented_control(ui, p, &tab_labels, st.format_tab)
                            {
                                st.format_tab = idx;
                                st.copied_hint = None;
                            }
                        } else if let Some(lbl) = tab_labels.get(st.format_tab) {
                            label(ui, type_scale::SUB, p.text_secondary, *lbl)
                                .font_weight(weight(600));
                        }
                        ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                            if let Some(idx) =
                                segmented_control(ui, p, &["curl 命令", "Python SDK"], st.sdk_mode)
                            {
                                st.sdk_mode = idx;
                                st.copied_hint = None;
                            }
                            if ui
                                .button("复制示例")
                                .icon(IconName::Copy)
                                .outline()
                                .clicked()
                            {
                                ui.copy_text(&snippet);
                                st.copied_hint = Some("已复制调用示例".into());
                                copied_now = true;
                            }
                        });
                    });

                ui.column()
                    .w_fill()
                    .p(12.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(p.surface_container_low))
                    .border(1.0, c(p.hairline))
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &snippet)
                            .w_fill()
                            .selectable();
                    });
            });
        });

        ui.local_mut(
            "protocol-snippets-state",
            SnippetsLocalState::default,
            |kept| *kept = st,
        );
        copied_now.then_some("已复制调用示例")
    }
}

fn render_matrix_cell_badge(ui: &mut Ui<'_>, p: &Palette, cell: MatrixCell) {
    let (fg, bg) = match cell {
        MatrixCell::Passthrough => (p.text_secondary, c(p.surface_container_high)),
        MatrixCell::TranslateStreaming => (p.ok, c(p.ok_soft)),
        MatrixCell::TranslateSyncOnly => (p.warn, c(p.warn_soft)),
        MatrixCell::Unsupported => (p.text_tertiary, c_alpha(p.surface_container_high, 0.55)),
    };
    ui.row()
        .min_w(84.0)
        .px(8.0)
        .py(3.0)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .bg(bg)
        .items_center()
        .justify_center()
        .children(|ui| {
            ui.text(cell.label())
                .text_size(11.5)
                .font_weight(weight(500))
                .line_height(15.0)
                .text_color(c(fg));
        });
}

/// Render the centered chat format compatibility matrix (`请求 \ 供应商`).
pub(super) fn render_inline_4x4_matrix(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
) {
    ui.column().w_fill().gap(8.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Replace,
            "对话协议兼容矩阵（AI 工具请求协议 → 供应商接口协议）",
            |_| {},
        );

        if matrix.protocols.is_empty() {
            let msg = if matches!(state, ProtocolEngineState::ExternalDisabled { .. }) {
                "当前协议转换组件已停用，仅支持 AI 工具与供应商使用同一种协议直接转发。启用该组件后即可恢复跨协议自动互转。"
            } else {
                "当前未启用跨协议转换组件，仅支持相同协议直接转发；在插件市场安装接口协议转换插件后即可解锁全向协议互转。"
            };
            tonal_section(ui, p).p(14.0).children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, msg);
            });
            return;
        }

        tonal_section(ui, p).children(|ui| {
            // Header row
            ui.row()
                .w_fill()
                .px(12.0)
                .py(9.0)
                .bg(c(p.surface_container_high))
                .items_center()
                .gap(8.0)
                .children(|ui| {
                    ui.row()
                        .w(PROTOCOL_MATRIX_ROW_LABEL_W)
                        .min_w(0.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, "请求 \\ 供应商")
                                .font_weight(weight(600));
                        });
                    for target in &matrix.protocols {
                        let spec = protocol_spec(target, catalog, caps);
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .justify_center()
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &spec.short_label)
                                    .font_weight(weight(600));
                            });
                    }
                });

            // Matrix rows
            for from in &matrix.protocols {
                let from_spec = protocol_spec(from, catalog, caps);
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .px(12.0)
                    .py(9.0)
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row()
                            .w(PROTOCOL_MATRIX_ROW_LABEL_W)
                            .min_w(0.0)
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &from_spec.short_label)
                                    .font_weight(weight(500));
                            });
                        for to in &matrix.protocols {
                            let cell = matrix.cell(from, to);
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .items_center()
                                .justify_center()
                                .children(|ui| {
                                    render_matrix_cell_badge(ui, p, cell);
                                });
                        }
                    });
            }
        });

        let note = catalog
            .map(|c| c.matrix_note.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("说明：协议相同的模型始终优先直接转发；仅当 AI 工具请求协议与供应商接口不一致时，才自动转换请求与流式响应。");
        label(ui, type_scale::SUB, p.text_secondary, note);
    });
}

#[cfg(test)]
mod tests {
    use super::PROTOCOL_MATRIX_ROW_LABEL_W;
    use crate::shell::PageId;
    use crate::tokens::{MAX_TEXT_SCALE, ThemeMode};
    use crate::ui::ShellView;
    use crate::ui::protocol::matrix_view::{
        PROTOCOL_ENDPOINT_COPY_COL_W, PROTOCOL_ENDPOINT_LEFT_COL_W,
    };
    use crate::ui::theme_sync::apply_theme_to_ui;

    struct ProtocolScaleHarness {
        shell: ShellView,
        section_rect: Option<cpui::Rect>,
    }

    impl cpui::App for ProtocolScaleHarness {
        fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
            apply_theme_to_ui(
                ui,
                self.shell.theme_preset,
                self.shell.appearance_mode,
                self.shell.accent,
                MAX_TEXT_SCALE,
                true,
            );
            ui.column().w(720.0).children(|ui| {
                let (_, resp) = ui.column().w_fill().children_with_response(|ui| {
                    self.shell.protocol_translation_section(ui);
                });
                self.section_rect = Some(resp.rect());
            });
        }
    }

    #[core::prelude::v1::test]
    fn protocol_matrix_and_endpoints_render_without_overflow_at_max_text_scale() {
        assert_eq!(PROTOCOL_ENDPOINT_LEFT_COL_W, 204.0);
        assert_eq!(PROTOCOL_ENDPOINT_COPY_COL_W, 118.0);
        assert_eq!(PROTOCOL_MATRIX_ROW_LABEL_W, 168.0);

        let mut shell =
            ShellView::new(PageId::Routing, ThemeMode::Light, false).with_preview_live();
        shell.text_scale = MAX_TEXT_SCALE;
        shell.reduce_motion = true;

        let mut harness = ProtocolScaleHarness {
            shell,
            section_rect: None,
        };
        let mut off = cpui::Offscreen::new(960.0, 1200.0, 1.0).expect("offscreen");
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        ctx.frame(&mut off, &mut harness);
        ctx.frame(&mut off, &mut harness);

        let rect = harness.section_rect.expect("protocol section rect");
        assert!(
            rect.w <= 720.5,
            "4x4 protocol workspace must not overflow compact 720px content pane at 1.25 scale (rect={rect:?})"
        );
        assert!(!off.snapshot().pixels.is_empty());
    }
}
