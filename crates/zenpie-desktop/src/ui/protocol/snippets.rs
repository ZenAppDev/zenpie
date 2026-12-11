//! Inline `curl` and official SDK call snippet tabs for the 4 chat formats.

use gpui_kit::component::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::*;

use super::{
    MatrixCell, ProtocolEngineState, ProtocolMatrixModel, normalize_gateway_base_url, protocol_spec,
};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, mono, scaled_rem, section_heading, text, tonal_section, weight};
use crate::ui::motion::themed_segmented_tab_bar;

/// Four chat format tabs inside the inline snippet preview card.
const EXAMPLE_TAB_LABELS: [&str; 4] = ["OpenAI Chat", "OpenAI Responses", "Claude", "Gemini"];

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

/// Window-scoped inline snippet switcher (`OpenAI Chat | OpenAI Responses | Claude | Gemini`
/// × `curl 命令 | Python SDK`).
pub(in crate::ui) struct ProtocolSnippetsView {
    shell: WeakEntity<ShellView>,
    palette: Palette,
    base_url: String,
    format_tab: usize,
    sdk_mode: usize,
    copied_hint: Option<String>,
}

impl ProtocolSnippetsView {
    pub(in crate::ui) fn new(
        shell: WeakEntity<ShellView>,
        palette: Palette,
        base_url: String,
    ) -> Self {
        Self {
            shell,
            palette,
            base_url,
            format_tab: 0,
            sdk_mode: 0,
            copied_hint: None,
        }
    }

    pub(in crate::ui) fn sync(&mut self, palette: Palette, base_url: &str) -> bool {
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.base_url != base_url {
            self.base_url = base_url.to_string();
            changed = true;
        }
        changed
    }
}

impl Render for ProtocolSnippetsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let snippet = if self.sdk_mode == 1 {
            protocol_sdk_snippet(self.format_tab, &self.base_url)
        } else {
            protocol_example_snippet(self.format_tab, &self.base_url)
        };
        let snippet_for_copy = snippet.clone();

        let entity_fmt = cx.entity().downgrade();
        let fmt_tabs = themed_segmented_tab_bar(
            "proto-inline-fmt-tabs",
            EXAMPLE_TAB_LABELS,
            self.format_tab,
            true,
            &p,
            move |&idx, _window, cx| {
                if let Some(view) = entity_fmt.upgrade() {
                    view.update(cx, |this, cx| {
                        this.format_tab = idx;
                        this.copied_hint = None;
                        cx.notify();
                    });
                }
            },
        );

        let entity_mode = cx.entity().downgrade();
        let mode_tabs = themed_segmented_tab_bar(
            "proto-inline-sdk-tabs",
            ["curl 命令", "Python SDK"],
            self.sdk_mode,
            true,
            &p,
            move |&idx, _window, cx| {
                if let Some(view) = entity_mode.upgrade() {
                    view.update(cx, |this, cx| {
                        this.sdk_mode = idx;
                        this.copied_hint = None;
                        cx.notify();
                    });
                }
            },
        );

        div()
            .debug_selector(|| "protocol-snippets-card".to_string())
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(section_heading(
                &p,
                IconName::SquareTerminal,
                "调用示例（curl 与官方 SDK）",
                self.copied_hint
                    .as_ref()
                    .map(|msg| text(type_scale::SUB, p.ok, msg.clone()).into_any_element()),
            ))
            .child(
                tonal_section(&p)
                    .p(px(14.))
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(fmt_tabs)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(mode_tabs)
                                    .child(
                                        Button::new("proto-inline-copy-snippet")
                                            .label("复制示例")
                                            .icon(IconName::Copy)
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    snippet_for_copy.clone(),
                                                ));
                                                this.copied_hint = Some("已复制调用示例".into());
                                                if let Some(shell) = this.shell.upgrade() {
                                                    shell.update(cx, |shell, cx| {
                                                        if let Some(live) = &mut shell.live {
                                                            live.message =
                                                                Some("已复制调用示例".into());
                                                        }
                                                        cx.notify();
                                                    });
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .p(px(12.))
                            .rounded(px(size::COMPACT_TRACK_RADIUS))
                            .bg(c(p.surface_container_low))
                            .border_1()
                            .border_color(c(p.hairline))
                            .overflow_hidden()
                            .child(mono(p.text_primary, snippet, cx)),
                    ),
            )
    }
}

fn render_matrix_cell_badge(p: &Palette, cell: MatrixCell) -> Div {
    let (fg, bg) = match cell {
        MatrixCell::Passthrough => (p.text_secondary, c(p.surface_container_high)),
        MatrixCell::TranslateStreaming => (p.ok, c(p.ok_soft)),
        MatrixCell::TranslateSyncOnly => (p.warn, c(p.warn_soft)),
        MatrixCell::Unsupported => (p.text_tertiary, c(p.surface_container_high).opacity(0.55)),
    };
    div()
        .min_w(px(88.))
        .px(px(8.))
        .py(px(3.))
        .rounded(px(size::COMPACT_CONTROL_RADIUS))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(scaled_rem(11.5))
                .font_weight(weight(500))
                .line_height(scaled_rem(15.))
                .text_color(c(fg))
                .whitespace_nowrap()
                .child(cell.label()),
        )
}

pub(super) fn render_inline_4x4_matrix(
    p: &Palette,
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
) -> Div {
    let section = div()
        .debug_selector(|| "protocol-4x4-matrix".to_string())
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(section_heading(
            p,
            IconName::Replace,
            "4×4 对话格式兼容矩阵（AI 工具请求格式 → 供应商接口格式）",
            None,
        ));

    if matrix.protocols.is_empty() {
        let msg = if matches!(state, ProtocolEngineState::ExternalDisabled { .. }) {
            "当前外部格式转换组件已停用，仅支持 AI 工具与供应商使用同一种格式直接转发。启用该组件或在「插件管理」卸载后即可恢复内置 4 种格式互转。"
        } else {
            "当前未启用接口格式转换，仅支持相同格式直接转发。"
        };
        return section.child(tonal_section(p).p(px(14.)).child(text(
            type_scale::SUB,
            p.text_secondary,
            msg,
        )));
    }

    let mut header_row = div()
        .px(px(12.))
        .py(px(9.))
        .bg(c(p.surface_container_high))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().w(px(136.)).flex_none().child(
            text(type_scale::SUB, p.text_secondary, "请求 \\ 供应商").font_weight(weight(600)),
        ));
    for (c_idx, target) in matrix.protocols.iter().enumerate() {
        let spec = protocol_spec(target);
        header_row = header_row.child(
            div()
                .debug_selector(move || format!("protocol-matrix-hdr-{c_idx}"))
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    text(type_scale::SUB, p.text_primary, spec.short_label)
                        .font_weight(weight(600))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                ),
        );
    }

    let mut table = tonal_section(p).overflow_hidden().child(header_row);
    for (r_idx, from) in matrix.protocols.iter().enumerate() {
        let from_spec = protocol_spec(from);
        let mut row = div()
            .debug_selector(move || format!("protocol-matrix-row-{r_idx}"))
            .px(px(12.))
            .py(px(9.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div().w(px(136.)).flex_none().child(
                    text(type_scale::SUB, p.text_primary, from_spec.short_label)
                        .font_weight(weight(500))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                ),
            );
        for (c_idx, to) in matrix.protocols.iter().enumerate() {
            let cell = matrix.cell(from, to);
            row = row.child(
                div()
                    .debug_selector(move || format!("protocol-matrix-cell-{r_idx}-{c_idx}"))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(render_matrix_cell_badge(p, cell)),
            );
        }
        table = table.child(row);
    }

    section.child(table).child(text(
        type_scale::SUB,
        p.text_secondary,
        "说明：格式相同的模型始终优先直接转发；仅当 AI 工具请求格式与供应商接口不一致时，才自动转换请求与流式响应。",
    ))
}
