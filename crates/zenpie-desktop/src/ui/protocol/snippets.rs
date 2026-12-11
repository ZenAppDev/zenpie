//! Inline `curl` / Python SDK call snippet tabs and centered `4×4` interface format compatibility
//! matrix for `路由与转发` (`接口格式兼容 (4×4)`) and `网关与兼容`.

use cpui::Ui;
use cpui_icons::IconName;

use super::{
    MatrixCell, ProtocolEngineState, ProtocolMatrixModel, normalize_gateway_base_url, protocol_spec,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, label, mono_text, section_heading, segmented_control, tonal_section,
    weight,
};

/// Four chat format tabs inside the inline snippet preview card.
const EXAMPLE_TAB_LABELS: [&str; 4] = ["OpenAI Chat", "OpenAI Responses", "Claude", "Gemini"];

/// Fixed width for the left row-header column in the `4×4` compatibility matrix.
pub(in crate::ui) const PROTOCOL_MATRIX_ROW_LABEL_W: f32 = 136.0;

/// Build a copyable `curl` call example for each of the 4 chat formats.
pub(in crate::ui) fn protocol_example_snippet(tab: usize, base_url: &str) -> String {
    let base = normalize_gateway_base_url(base_url);
    match tab {
        0 => format!(
            "# OpenAI Chat（可直接调用 Claude / Gemini 等不同格式模型）\n\
             curl {base}/v1/chat/completions \\\n\
               -H \"Authorization: Bearer YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"model\": \"YOUR_ENABLED_MODEL\",\n\
                 \"stream\": true,\n\
                 \"messages\": [{{\"role\": \"user\", \"content\": \"你好\"}}]\n\
               }}'"
        ),
        1 => format!(
            "# OpenAI Responses（Codex CLI / 新版 SDK，不同格式自动转换）\n\
             curl {base}/v1/responses \\\n\
               -H \"Authorization: Bearer YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"model\": \"YOUR_ENABLED_MODEL\",\n\
                 \"stream\": true,\n\
                 \"input\": \"你好\"\n\
               }}'"
        ),
        2 => format!(
            "# Anthropic Claude（Claude Code，可直接调用 OpenAI / Gemini 模型）\n\
             curl {base}/v1/messages \\\n\
               -H \"x-api-key: YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"anthropic-version: 2023-06-01\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"model\": \"YOUR_ENABLED_MODEL\",\n\
                 \"max_tokens\": 1024,\n\
                 \"stream\": true,\n\
                 \"messages\": [{{\"role\": \"user\", \"content\": \"你好\"}}]\n\
               }}'"
        ),
        _ => format!(
            "# Google Gemini（流式请改用 :streamGenerateContent?alt=sse）\n\
             curl \"{base}/v1beta/models/YOUR_ENABLED_MODEL:generateContent\" \\\n\
               -H \"x-goog-api-key: YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"contents\": [{{\n\
                   \"role\": \"user\",\n\
                   \"parts\": [{{\"text\": \"你好\"}}]\n\
                 }}]\n\
               }}'"
        ),
    }
}

/// Build a copyable Python official SDK call example for each of the 4 chat formats.
pub(in crate::ui) fn protocol_sdk_snippet(tab: usize, base_url: &str) -> String {
    let base = normalize_gateway_base_url(base_url);
    match tab {
        0 => format!(
            "from openai import OpenAI\n\n\
             client = OpenAI(\n\
                 base_url=\"{base}/v1\",\n\
                 api_key=\"YOUR_ZENPIE_API_KEY\",\n\
             )\n\
             resp = client.chat.completions.create(\n\
                 model=\"YOUR_ENABLED_MODEL\",\n\
                 messages=[{{\"role\": \"user\", \"content\": \"你好\"}}],\n\
             )"
        ),
        1 => format!(
            "from openai import OpenAI\n\n\
             client = OpenAI(\n\
                 base_url=\"{base}/v1\",\n\
                 api_key=\"YOUR_ZENPIE_API_KEY\",\n\
             )\n\
             resp = client.responses.create(\n\
                 model=\"YOUR_ENABLED_MODEL\",\n\
                 input=\"你好\",\n\
             )"
        ),
        2 => format!(
            "from anthropic import Anthropic\n\n\
             client = Anthropic(\n\
                 base_url=\"{base}\",\n\
                 api_key=\"YOUR_ZENPIE_API_KEY\",\n\
             )\n\
             msg = client.messages.create(\n\
                 model=\"YOUR_ENABLED_MODEL\",\n\
                 max_tokens=1024,\n\
                 messages=[{{\"role\": \"user\", \"content\": \"你好\"}}],\n\
             )"
        ),
        _ => format!(
            "from google import genai\n\
             from google.genai import types\n\n\
             client = genai.Client(\n\
                 api_key=\"YOUR_ZENPIE_API_KEY\",\n\
                 http_options=types.HttpOptions(base_url=\"{base}\"),\n\
             )\n\
             resp = client.models.generate_content(\n\
                 model=\"YOUR_ENABLED_MODEL\",\n\
                 contents=\"你好\",\n\
             )"
        ),
    }
}

#[derive(Debug, Clone, Default)]
struct SnippetsLocalState {
    format_tab: usize,
    sdk_mode: usize,
    copied_hint: Option<String>,
}

/// Interactive inline call snippet card (`OpenAI Chat | OpenAI Responses | Claude | Gemini`
/// × `curl 命令 | Python SDK`) backed by CPUI widget-local state.
#[derive(Debug, Default)]
pub(in crate::ui) struct ProtocolSnippetsView;

impl ProtocolSnippetsView {
    /// Render the interactive `curl` + Python SDK snippet card for `base_url`.
    pub(in crate::ui) fn render(ui: &mut Ui<'_>, palette: &Palette, base_url: &str) {
        let _ = Self::render_with_copy_notice(ui, palette, base_url);
    }

    /// Render the interactive snippet card and return `Some(notice)` when the user copies a snippet.
    pub(in crate::ui) fn render_with_copy_notice(
        ui: &mut Ui<'_>,
        p: &Palette,
        base_url: &str,
    ) -> Option<&'static str> {
        let mut st = ui.local("protocol-snippets-state", SnippetsLocalState::default);
        let mut copied_now = false;

        let snippet = if st.sdk_mode == 1 {
            protocol_sdk_snippet(st.format_tab, base_url)
        } else {
            protocol_example_snippet(st.format_tab, base_url)
        };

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
                        if let Some(idx) =
                            segmented_control(ui, p, &EXAMPLE_TAB_LABELS, st.format_tab)
                        {
                            st.format_tab = idx;
                            st.copied_hint = None;
                        }
                        ui.row().items_center().gap(8.0).children(|ui| {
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
                                .small()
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
                    .overflow_hidden()
                    .children(|ui| {
                        mono_text(ui, p.text_primary, &snippet).selectable();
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
        .min_w(88.0)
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
                .text_color(c(fg))
                .truncate();
        });
}

/// Render the centered `4×4` chat format compatibility matrix (`请求 \ 供应商`).
pub(super) fn render_inline_4x4_matrix(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
) {
    ui.column().w_fill().gap(8.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Replace,
            "4×4 对话格式兼容矩阵（AI 工具请求格式 → 供应商接口格式）",
            |_| {},
        );

        if matrix.protocols.is_empty() {
            let msg = if matches!(state, ProtocolEngineState::ExternalDisabled { .. }) {
                "当前外部格式转换组件已停用，仅支持 AI 工具与供应商使用同一种格式直接转发。启用该组件或在「插件管理」卸载后即可恢复内置 4 种格式互转。"
            } else {
                "当前未启用接口格式转换，仅支持相同格式直接转发。"
            };
            tonal_section(ui, p).p(14.0).children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, msg);
            });
            return;
        }

        tonal_section(ui, p).overflow_hidden().children(|ui| {
            // Header row
            ui.row()
                .w_fill()
                .px(12.0)
                .py(9.0)
                .bg(c(p.surface_container_high))
                .items_center()
                .gap(8.0)
                .children(|ui| {
                    ui.row().w(PROTOCOL_MATRIX_ROW_LABEL_W).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "请求 \\ 供应商")
                            .font_weight(weight(600));
                    });
                    for target in &matrix.protocols {
                        let spec = protocol_spec(target);
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_center()
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &spec.short_label)
                                    .font_weight(weight(600))
                                    .truncate();
                            });
                    }
                });

            // Matrix rows
            for from in &matrix.protocols {
                let from_spec = protocol_spec(from);
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .px(12.0)
                    .py(9.0)
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().w(PROTOCOL_MATRIX_ROW_LABEL_W).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, &from_spec.short_label)
                                .font_weight(weight(500))
                                .truncate();
                        });
                        for to in &matrix.protocols {
                            let cell = matrix.cell(from, to);
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_center()
                                .children(|ui| {
                                    render_matrix_cell_badge(ui, p, cell);
                                });
                        }
                    });
            }
        });

        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "说明：格式相同的模型始终优先直接转发；仅当 AI 工具请求格式与供应商接口不一致时，才自动转换请求与流式响应。",
        );
    });
}
