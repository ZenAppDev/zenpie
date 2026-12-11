//! Inline `curl` and official SDK call snippet generators for the 4 chat formats, plus a minimal
//! Phase 0 CPUI preview view.
//!
//! Phase 1 (`cpui-settings-remote`) will expand tabbed snippet switching from
//! `git show main:crates/zenpie-desktop/src/ui/protocol/snippets.rs`.

use cpui::Ui;

use super::normalize_gateway_base_url;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{label, mono_text, tonal_section};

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

/// CPUI inline call snippet preview widget.
#[derive(Debug, Default)]
pub(in crate::ui) struct ProtocolSnippetsView;

impl ProtocolSnippetsView {
    /// Render a compact `curl` + Python SDK preview card for `base_url`.
    pub(in crate::ui) fn render(ui: &mut Ui<'_>, palette: &Palette, base_url: &str) {
        let curl = protocol_example_snippet(0, base_url);
        let sdk = protocol_sdk_snippet(0, base_url);
        tonal_section(ui, palette).children(|ui| {
            label(
                ui,
                type_scale::GROUP,
                palette.text_primary,
                "调用示例（curl 与官方 SDK）",
            );
            mono_text(ui, palette.text_secondary, curl);
            mono_text(ui, palette.text_tertiary, sdk);
        });
    }
}
