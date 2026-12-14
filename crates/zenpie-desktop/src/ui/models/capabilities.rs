//! Model capability & output-modality classification (`全部 | 已启用 | 深度思考 | 视觉理解 | 图像生成 | 视频生成 | 联网搜索`).

use serde_json::Value;
use zenpie_api::ProviderModelItem;

use crate::hub::{CustomProviderPresetsMeta, ProviderStdInstance};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ModelCapabilityFilter {
    #[default]
    All,
    Enabled,
    Reasoning,
    Vision,
    ImageGen,
    VideoGen,
    WebSearch,
}

impl ModelCapabilityFilter {
    pub(super) const ALL: [Self; 7] = [
        Self::All,
        Self::Enabled,
        Self::Reasoning,
        Self::Vision,
        Self::ImageGen,
        Self::VideoGen,
        Self::WebSearch,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Enabled => "已启用",
            Self::Reasoning => "深度思考",
            Self::Vision => "视觉理解",
            Self::ImageGen => "图像生成",
            Self::VideoGen => "视频生成",
            Self::WebSearch => "联网搜索",
        }
    }
}

fn cap_bool(caps: Option<&Value>, keys: &[&str]) -> Option<bool> {
    let obj = caps?.as_object()?;
    for &k in keys {
        if let Some(v) = obj.get(k).and_then(Value::as_bool) {
            return Some(v);
        }
    }
    None
}

fn cap_array_contains(caps: Option<&Value>, array_keys: &[&str], needle: &str) -> bool {
    let Some(obj) = caps.and_then(Value::as_object) else {
        return false;
    };
    for &ak in array_keys {
        if let Some(arr) = obj.get(ak).and_then(Value::as_array)
            && arr.iter().any(|v| {
                v.as_str()
                    .is_some_and(|s| s.to_ascii_lowercase().contains(needle))
            })
        {
            return true;
        }
    }
    false
}

fn cap_input_supports_image(caps: Option<&Value>) -> bool {
    if cap_array_contains(caps, &["input_modalities"], "image") {
        return true;
    }
    let Some(input) = caps.and_then(|c| c.get("input")) else {
        return false;
    };
    match input {
        Value::Array(arr) => arr.iter().any(|v| {
            v.as_str()
                .is_some_and(|s| s.to_ascii_lowercase().contains("image"))
        }),
        Value::Object(map) => map.get("image").and_then(Value::as_bool) == Some(true),
        _ => false,
    }
}

pub(super) fn model_has_reasoning(m: &ProviderModelItem) -> bool {
    if !m.reasoning_efforts.is_empty() {
        return true;
    }
    cap_bool(m.capabilities.as_ref(), &["reasoning", "thinking"]).unwrap_or(false)
}

pub(super) fn model_has_image_gen(m: &ProviderModelItem) -> bool {
    if let Some(v) = cap_bool(m.capabilities.as_ref(), &["image_generation", "image_gen"]) {
        return v;
    }
    m.supports_output_modality("image") || m.media_kinds().contains(&"image")
}

pub(super) fn model_has_video_gen(m: &ProviderModelItem) -> bool {
    if let Some(v) = cap_bool(m.capabilities.as_ref(), &["video_generation", "video_gen"]) {
        return v;
    }
    m.supports_output_modality("video") || m.media_kinds().contains(&"video")
}

pub(super) fn model_has_vision(m: &ProviderModelItem) -> bool {
    if let Some(v) = cap_bool(m.capabilities.as_ref(), &["vision"]) {
        return v;
    }
    if cap_input_supports_image(m.capabilities.as_ref()) {
        return true;
    }
    if m.is_media_only_model() {
        return false;
    }
    if let Some(v) = cap_bool(m.capabilities.as_ref(), &["images", "image", "multimodal"]) {
        return v;
    }
    cap_array_contains(m.capabilities.as_ref(), &["modalities"], "image")
}

pub(super) fn model_has_web_search(m: &ProviderModelItem) -> bool {
    if let Some(v) = cap_bool(
        m.capabilities.as_ref(),
        &["web_search", "search", "grounding"],
    ) {
        return v;
    }
    m.web_search
        .as_ref()
        .is_some_and(|ws| !ws.protocols.is_empty())
}

pub(super) fn canonical_provider_protocol_key(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "openai_chat" | "openai-chat" | "chat" | "chat_completions"
        | "chat.completions" => "openai".into(),
        "openai_responses" | "openai-responses" | "responses" => "openai_responses".into(),
        "anthropic" | "anthropic_messages" | "anthropic-messages" | "messages" => {
            "anthropic".into()
        }
        "gemini" | "google" | "google_gemini" | "google-gemini" => "gemini".into(),
        other => other.to_string(),
    }
}

pub(super) fn push_unique_protocol(out: &mut Vec<String>, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = canonical_provider_protocol_key(trimmed);
    if !key.is_empty()
        && !out
            .iter()
            .any(|existing| canonical_provider_protocol_key(existing) == key)
    {
        out.push(key);
    }
}

fn explicit_instance_protocols_from_settings(settings: &Value, instance_id: &str) -> Vec<String> {
    let extract = |entry: &Value| -> Vec<String> {
        let mut out = Vec::new();
        if let Some(arr) = entry.get("protocols").and_then(Value::as_array) {
            for item in arr.iter().filter_map(Value::as_str) {
                push_unique_protocol(&mut out, item);
            }
        }
        out
    };
    if let Some(entry) = settings
        .get("instances")
        .and_then(Value::as_object)
        .and_then(|map| map.get(instance_id))
    {
        let found = extract(entry);
        if !found.is_empty() {
            return found;
        }
    }
    if let Some(arr) = settings.get("instances").and_then(Value::as_array)
        && let Some(entry) = arr.iter().find(|v| {
            v.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.trim() == instance_id)
        })
    {
        let found = extract(entry);
        if !found.is_empty() {
            return found;
        }
    }
    let quick_id = settings
        .get("provider_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("custom");
    if quick_id.eq_ignore_ascii_case(instance_id) {
        return extract(settings);
    }
    Vec::new()
}

/// Resolve the full supported wire-protocol list for a custom endpoint instance, preserving
/// multi-protocol capabilities (including `gemini`) from explicit settings, preset templates,
/// `/v1beta/openai` Gemini dual endpoints, and fetched model catalog metadata.
pub(super) fn resolve_custom_instance_protocols(
    inst: &ProviderStdInstance,
    settings: &Value,
    presets: Option<&CustomProviderPresetsMeta>,
    models_protocols: &[String],
) -> Vec<String> {
    let explicit = explicit_instance_protocols_from_settings(settings, &inst.id);
    let mut out = Vec::new();
    if !explicit.is_empty() {
        for p in &explicit {
            push_unique_protocol(&mut out, p);
        }
        push_unique_protocol(&mut out, &inst.protocol);
    } else {
        push_unique_protocol(&mut out, &inst.protocol);
        if let Some(meta) = presets {
            let clean_url = inst.base_url.trim().trim_end_matches('/');
            for preset in meta
                .templates
                .iter()
                .chain(meta.presets.iter())
                .chain(meta.builtins.iter())
            {
                let id_match = preset.id.eq_ignore_ascii_case(&inst.id);
                let url_match = !clean_url.is_empty()
                    && preset
                        .base_url
                        .trim()
                        .trim_end_matches('/')
                        .eq_ignore_ascii_case(clean_url);
                if id_match || url_match {
                    for p in &preset.protocols {
                        push_unique_protocol(&mut out, p);
                    }
                }
            }
        }
        if canonical_provider_protocol_key(&inst.protocol) == "gemini"
            && inst
                .base_url
                .trim()
                .trim_end_matches('/')
                .ends_with("/v1beta/openai")
        {
            push_unique_protocol(&mut out, "openai");
        }
    }
    for p in models_protocols {
        push_unique_protocol(&mut out, p);
    }
    if out.is_empty() {
        out.push("openai".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_api::ProviderModelItem;

    use super::{
        ModelCapabilityFilter, model_has_image_gen, model_has_video_gen, model_has_vision,
    };

    #[core::prelude::v1::test]
    fn model_modality_classifiers_distinguish_multimodal_image_video_and_vision() {
        let nano_banana = ProviderModelItem {
            id: "google/gemini-nano-banana-3".into(),
            name: "Gemini Nano Banana 3".into(),
            capabilities: Some(json!({
                "input_modalities": ["text", "image"],
                "output_modalities": ["text", "image"]
            })),
            ..ProviderModelItem::default()
        };
        assert!(model_has_image_gen(&nano_banana));
        assert!(model_has_vision(&nano_banana));
        assert!(!model_has_video_gen(&nano_banana));

        let imagen = ProviderModelItem {
            id: "google/imagen-3".into(),
            name: "Imagen 3".into(),
            capabilities: Some(json!({
                "output_modalities": ["image"]
            })),
            ..ProviderModelItem::default()
        };
        assert!(model_has_image_gen(&imagen));
        assert!(!model_has_video_gen(&imagen));
        assert!(
            !model_has_vision(&imagen),
            "pure image-generation model without image input must not be mislabeled as vision"
        );

        let veo = ProviderModelItem {
            id: "google/veo-3".into(),
            name: "Veo 3".into(),
            capabilities: Some(json!({
                "output_modalities": ["video"]
            })),
            supported_apis: vec!["videos".into()],
            ..ProviderModelItem::default()
        };
        assert!(model_has_video_gen(&veo));
        assert!(!model_has_image_gen(&veo));
        assert!(!model_has_vision(&veo));

        let chat_vision = ProviderModelItem {
            id: "openai/gpt-4o".into(),
            name: "GPT-4o".into(),
            capabilities: Some(json!({
                "input_modalities": ["text", "image"],
                "output_modalities": ["text"]
            })),
            ..ProviderModelItem::default()
        };
        assert!(model_has_vision(&chat_vision));
        assert!(!model_has_image_gen(&chat_vision));
        assert!(!model_has_video_gen(&chat_vision));

        assert!(ModelCapabilityFilter::ALL.contains(&ModelCapabilityFilter::ImageGen));
        assert!(ModelCapabilityFilter::ALL.contains(&ModelCapabilityFilter::VideoGen));
    }

    #[core::prelude::v1::test]
    fn classifiers_rely_on_capabilities_not_hardcoded_vendor_id_regexes() {
        use super::{model_has_reasoning, model_has_web_search};
        use zenpie_api::ModelWebSearchCapability;

        let unenriched_vendor = ProviderModelItem {
            id: "gpt-4o".into(),
            ..ProviderModelItem::default()
        };
        assert!(!model_has_vision(&unenriched_vendor));
        assert!(!model_has_reasoning(&unenriched_vendor));
        assert!(!model_has_web_search(&unenriched_vendor));

        let enriched = ProviderModelItem {
            id: "custom-flagship".into(),
            capabilities: Some(json!({
                "reasoning": true,
                "vision": true
            })),
            web_search: Some(ModelWebSearchCapability {
                protocols: vec!["openai_chat".into()],
                ..ModelWebSearchCapability::default()
            }),
            ..ProviderModelItem::default()
        };
        assert!(model_has_reasoning(&enriched));
        assert!(model_has_vision(&enriched));
        assert!(model_has_web_search(&enriched));
    }
}
