//! Canonical display names for the four core chat protocols and plugin `StatusView` copy
//! normalization (`格式` -> `协议` for protocol descriptions).

use super::normalize_protocol_id;

/// Canonical display name for the four core chat protocols.
pub(in crate::ui) fn canonical_chat_protocol_label(id: &str) -> Option<&'static str> {
    match normalize_protocol_id(id).as_str() {
        "openai_chat" => Some("OpenAI Chat"),
        "openai_responses" => Some("OpenAI Responses"),
        "anthropic" => Some("Anthropic Messages"),
        "gemini" => Some("Google Gemini"),
        _ => None,
    }
}

fn canonical_protocol_token(token: &str) -> Option<&'static str> {
    match token.trim() {
        "OpenAI" | "OpenAI 兼容" | "OpenAI Chat" | "OpenAI Chat Completions" => {
            Some("OpenAI Chat")
        }
        "Responses" | "OpenAI Responses" => Some("OpenAI Responses"),
        "Anthropic" | "Anthropic Claude" | "Anthropic Messages" | "Claude" => {
            Some("Anthropic Messages")
        }
        "Gemini" | "Gemini 原生" | "Google Gemini" => Some("Google Gemini"),
        _ => None,
    }
}

/// Normalize protocol-related `StatusItem.label` text returned by plugins (e.g. `支持格式` -> `支持协议`).
pub(in crate::ui) fn normalize_status_item_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "支持格式" {
        return "支持协议".into();
    }
    raw.replace("上游格式", "上游协议")
        .replace("接口格式", "接口协议")
        .replace("对话格式", "对话协议")
        .replace("支持格式", "支持协议")
        .replace("协议格式", "接口协议")
}

fn is_protocol_status_label(label: &str) -> bool {
    let trimmed = label.trim();
    trimmed == "支持格式"
        || trimmed == "支持协议"
        || trimmed.contains("上游格式")
        || trimmed.contains("上游协议")
        || trimmed.contains("接口格式")
        || trimmed.contains("接口协议")
        || trimmed.contains("对话格式")
        || trimmed.contains("对话协议")
}

fn normalize_protocol_delimited_segment(segment: &str) -> String {
    if segment.contains('·') {
        return segment
            .split('·')
            .map(|part| {
                canonical_protocol_token(part)
                    .map(str::to_string)
                    .unwrap_or_else(|| part.trim().to_string())
            })
            .collect::<Vec<_>>()
            .join(" · ");
    }
    if segment.contains(" / ") {
        return segment
            .split(" / ")
            .map(|part| {
                canonical_protocol_token(part)
                    .map(str::to_string)
                    .unwrap_or_else(|| part.trim().to_string())
            })
            .collect::<Vec<_>>()
            .join(" / ");
    }
    if segment.contains('、') || segment.contains(" 与 ") {
        let mut out = String::new();
        let mut rest = segment;
        while !rest.is_empty() {
            let next_sep = [
                rest.find('、').map(|i| (i, "、")),
                rest.find(" 与 ").map(|i| (i, " 与 ")),
            ]
            .into_iter()
            .flatten()
            .min_by_key(|(i, _)| *i);
            let (part, sep, tail) = match next_sep {
                Some((idx, s)) => (&rest[..idx], Some(s), &rest[idx + s.len()..]),
                None => (rest, None, ""),
            };
            let trimmed = part.trim();
            if let Some(canon) = canonical_protocol_token(trimmed) {
                out.push_str(canon);
            } else {
                out.push_str(trimmed);
            }
            if let Some(s) = sep {
                out.push_str(s);
            }
            rest = tail;
        }
        return out;
    }
    canonical_protocol_token(segment)
        .map(str::to_string)
        .unwrap_or_else(|| segment.to_string())
}

/// Normalize protocol names inside a plugin `StatusItem.value` when its label describes protocols.
pub(in crate::ui) fn normalize_status_item_value(label: &str, raw_value: &str) -> String {
    if !is_protocol_status_label(label) {
        return raw_value.to_string();
    }
    normalize_protocol_delimited_segment(raw_value)
}

/// Normalize protocol terminology in a plugin `StatusView.summary` without mutating provider brand titles.
pub(in crate::ui) fn normalize_status_summary(raw: &str) -> String {
    let base = raw
        .replace("上游格式", "上游协议")
        .replace("接口格式", "接口协议")
        .replace("对话格式", "对话协议")
        .replace("支持格式", "支持协议")
        .replace("格式转换", "协议转换")
        .replace("跨格式", "跨协议")
        .replace("同格式", "同协议");
    base.split(" · ")
        .map(|clause| {
            let Some(rest) = clause.strip_prefix("支持 ") else {
                return clause.to_string();
            };
            let (body, suffix) = if let Some(inner) = rest.strip_suffix(" 格式") {
                (inner, " 协议")
            } else if let Some(inner) = rest.strip_suffix("格式") {
                (inner, "协议")
            } else if let Some(inner) = rest.strip_suffix(" 协议") {
                (inner, " 协议")
            } else if let Some(inner) = rest.strip_suffix("协议") {
                (inner, "协议")
            } else {
                (rest, "")
            };
            let normalized = normalize_protocol_delimited_segment(body);
            format!("支持 {normalized}{suffix}")
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn normalizes_plugin_status_view_protocol_copy_without_mutating_brand_names() {
        assert_eq!(normalize_status_item_label("支持格式"), "支持协议");
        assert_eq!(normalize_status_item_label("上游格式"), "上游协议");
        assert_eq!(normalize_status_item_label("密钥标识"), "密钥标识");

        assert_eq!(
            normalize_status_item_value("支持格式", "OpenAI · Responses · Anthropic"),
            "OpenAI Chat · OpenAI Responses · Anthropic Messages"
        );
        assert_eq!(
            normalize_status_item_value("支持格式", "Gemini 原生 · OpenAI 兼容 · Imagen / Veo"),
            "Google Gemini · OpenAI Chat · Imagen / Veo"
        );
        assert_eq!(normalize_status_item_value("密钥标识", "OpenAI"), "OpenAI");

        assert_eq!(
            normalize_status_summary("DeepSeek 已就绪 · 支持 OpenAI、Responses 与 Anthropic 格式"),
            "DeepSeek 已就绪 · 支持 OpenAI Chat、OpenAI Responses 与 Anthropic Messages 协议"
        );
        assert_eq!(
            normalize_status_summary(
                "Open Design Cloud 已就绪 · 支持 OpenAI / Responses / Anthropic"
            ),
            "Open Design Cloud 已就绪 · 支持 OpenAI Chat / OpenAI Responses / Anthropic Messages"
        );
        assert_eq!(
            normalize_status_summary("OpenAI 已就绪 · 全部模型"),
            "OpenAI 已就绪 · 全部模型"
        );
    }
}
