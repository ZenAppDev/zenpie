use super::normalize_protocol_id;

pub fn canonical_chat_protocol_label(id: &str) -> Option<&'static str> {
    match normalize_protocol_id(id).as_str() {
        "openai_chat" => Some("OpenAI Chat"),
        "openai_responses" => Some("OpenAI Responses"),
        "anthropic" => Some("Anthropic Messages"),
        "gemini" => Some("Google Gemini"),
        _ => None,
    }
}

pub fn canonical_protocol_token(token: &str) -> Option<&'static str> {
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

fn replace_protocol_terms(raw: &str, pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .fold(raw.to_string(), |acc, (from, to)| acc.replace(from, to))
}

const LABEL_REPLACEMENTS: &[(&str, &str)] = &[
    ("上游格式", "上游协议"),
    ("接口格式", "接口协议"),
    ("对话格式", "对话协议"),
    ("支持格式", "支持协议"),
    ("协议格式", "接口协议"),
];

pub fn normalize_status_item_label(raw: &str) -> String {
    if raw.trim() == "支持格式" {
        "支持协议".into()
    } else {
        replace_protocol_terms(raw, LABEL_REPLACEMENTS)
    }
}

pub fn is_protocol_status_label(label: &str) -> bool {
    let t = label.trim();
    t == "支持格式"
        || t == "支持协议"
        || [
            "上游格式",
            "上游协议",
            "接口格式",
            "接口协议",
            "对话格式",
            "对话协议",
        ]
        .iter()
        .any(|k| t.contains(k))
}

fn map_protocol_token(part: &str) -> String {
    let t = part.trim();
    canonical_protocol_token(t).unwrap_or(t).to_string()
}

pub fn normalize_protocol_delimited_segment(segment: &str) -> String {
    let (needle, joiner) = ('·', " · ");
    if segment.contains(needle) {
        return segment
            .split(needle)
            .map(map_protocol_token)
            .collect::<Vec<_>>()
            .join(joiner);
    }
    if segment.contains(" / ") {
        return segment
            .split(" / ")
            .map(map_protocol_token)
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
            out.push_str(&map_protocol_token(part));
            if let Some(s) = sep {
                out.push_str(s);
            }
            rest = tail;
        }
        return out;
    }
    canonical_protocol_token(segment)
        .unwrap_or(segment)
        .to_string()
}

pub fn normalize_status_item_value(label: &str, raw_value: &str) -> String {
    if is_protocol_status_label(label) {
        normalize_protocol_delimited_segment(raw_value)
    } else {
        raw_value.to_string()
    }
}

pub fn normalize_status_summary(raw: &str) -> String {
    let base = replace_protocol_terms(
        raw,
        &[
            ("上游格式", "上游协议"),
            ("接口格式", "接口协议"),
            ("对话格式", "对话协议"),
            ("支持格式", "支持协议"),
            ("格式转换", "协议转换"),
            ("跨格式", "跨协议"),
            ("同格式", "同协议"),
        ],
    );
    base.split(" · ")
        .map(|clause| {
            let Some(rest) = clause.strip_prefix("支持 ") else {
                return clause.to_string();
            };
            let (body, suffix) = [
                (" 格式", " 协议"),
                ("格式", "协议"),
                (" 协议", " 协议"),
                ("协议", "协议"),
            ]
            .into_iter()
            .find_map(|(s, out)| rest.strip_suffix(s).map(|inner| (inner, out)))
            .unwrap_or((rest, ""));
            format!(
                "支持 {}{suffix}",
                normalize_protocol_delimited_segment(body)
            )
        })
        .collect::<Vec<_>>()
        .join(" · ")
}
