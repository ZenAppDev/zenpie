//! 原生联网搜索能力（`ModelWebSearchCapability`）供应商矩阵兜底补全。

use zenpie_api::{ModelWebSearchCapability, ProviderModelItem};

use super::reasoning::{bare_model_id, is_pure_passthrough_protocols};

fn web_search_cap(
    protocols: &[&str],
    with_function_tools: bool,
    quirks: &[&str],
) -> ModelWebSearchCapability {
    ModelWebSearchCapability {
        protocols: protocols.iter().map(|s| (*s).to_string()).collect(),
        with_function_tools,
        quirks: quirks.iter().map(|s| (*s).to_string()).collect(),
    }
}

fn infer_provider_web_search(
    key: &str,
    bare_model: &str,
    protos: &[String],
) -> Option<ModelWebSearchCapability> {
    let k = key.trim().to_ascii_lowercase();
    if k.is_empty() {
        return None;
    }
    if k == "deepseek" || k.starts_with("deepseek-") {
        return Some(web_search_cap(
            &["anthropic", "openai_responses"],
            true,
            &["deepseek_native_web_tools"],
        ));
    }
    if k == "openrouter" || k.starts_with("openrouter-") {
        return Some(web_search_cap(
            &["openai_chat"],
            true,
            &["openrouter_web_plugin"],
        ));
    }
    if k == "xai" || k == "x-ai" || k.starts_with("xai-") {
        return Some(web_search_cap(
            &["openai_responses"],
            true,
            &["omit_include_sources"],
        ));
    }
    if k.starts_with("volcengine") || k == "ark" || k.starts_with("ark-") {
        return Some(web_search_cap(
            &["openai_responses"],
            true,
            &["ark_minimal_tool"],
        ));
    }
    if k.starts_with("glm")
        || k.starts_with("zhipu")
        || k.starts_with("zai")
        || k.starts_with("z-ai")
        || k == "bigmodel"
    {
        let supports_responses = protos.is_empty()
            || protos
                .iter()
                .any(|p| crate::gateway::protocol::same_protocol(p, "openai_responses"));
        return Some(if supports_responses {
            web_search_cap(&["openai_responses"], true, &[])
        } else {
            web_search_cap(&[], false, &[])
        });
    }
    if k.starts_with("minimax") {
        return Some(web_search_cap(&[], false, &[]));
    }
    if k == "anthropic" || k == "claude" || k.starts_with("anthropic-") || k.starts_with("claude-")
    {
        return Some(web_search_cap(&["anthropic"], true, &[]));
    }
    if k == "openai" || k.starts_with("openai-") {
        let mut ws_protos = vec!["openai_responses"];
        if bare_model.contains("search-preview") || bare_model.contains("-search") {
            ws_protos.push("openai_chat");
        }
        return Some(web_search_cap(&ws_protos, true, &[]));
    }
    if k == "gemini" || k.starts_with("gemini-") || k == "google" || k.starts_with("google-") {
        let is_image = bare_model.contains("-image")
            || bare_model.contains("imagen")
            || bare_model.contains("dall-e")
            || bare_model.contains("-tts");
        return Some(
            if (bare_model.is_empty() || bare_model.contains("gemini")) && !is_image {
                web_search_cap(&["gemini"], false, &[])
            } else {
                web_search_cap(&[], false, &[])
            },
        );
    }
    None
}

/// 当插件未上报 `item.web_search` 时，按已知原生联网搜索供应商与模型特征补全纯内存能力声明。
pub(super) fn enrich_item_web_search(
    item: &mut ProviderModelItem,
    plugin_id: &str,
    provider_id: &str,
    fallback_protocols: &[String],
) {
    if item.web_search.is_some() {
        return;
    }
    let protos = if item.protocols.is_empty() {
        fallback_protocols
    } else {
        &item.protocols
    };
    if is_pure_passthrough_protocols(protos) {
        return;
    }
    let bare = bare_model_id(&item.id);
    let plugin_key = plugin_id.trim().to_ascii_lowercase();
    let plugin_base = plugin_key.strip_prefix("provider-").unwrap_or(&plugin_key);
    item.web_search = infer_provider_web_search(provider_id, &bare, protos)
        .or_else(|| infer_provider_web_search(plugin_base, &bare, protos));
}
