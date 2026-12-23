use std::fmt;

use axum::body::Bytes;
use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub(crate) struct InboundRequestMeta {
    pub(crate) model: Option<String>,
    pub(crate) stream: bool,
    pub(crate) service_tier: Option<String>,
    pub(crate) prompt_cache_key: Option<String>,
    pub(crate) metadata_session_id: Option<String>,
    pub(crate) max_tokens: Option<u64>,
    pub(crate) max_completion_tokens: Option<u64>,
    pub(crate) max_output_tokens: Option<u64>,
    pub(crate) gen_max_output_tokens: Option<u64>,
    pub(crate) gen_max_output_tokens_snake: Option<u64>,
    pub(crate) has_thinking_budget: bool,
    pub(crate) tools_len: usize,
    pub(crate) gemini_tools_count: usize,
    pub(crate) prompt_snippet: String,
}

impl InboundRequestMeta {
    pub(crate) fn request_max_tokens(&self) -> Option<u64> {
        self.max_tokens
            .or(self.max_output_tokens)
            .or(self.max_completion_tokens)
            .or(self.gen_max_output_tokens)
    }

    pub(crate) fn needs_token_clamp(&self, cap: u64) -> bool {
        let caps = [
            self.max_tokens,
            self.max_completion_tokens,
            self.max_output_tokens,
            self.gen_max_output_tokens,
            self.gen_max_output_tokens_snake,
        ];
        let any_present = caps.iter().any(Option::is_some);
        if !any_present {
            return false;
        }
        caps.into_iter().flatten().any(|v| v > cap) || self.has_thinking_budget
    }
}

pub(crate) fn parse_inbound_request_meta(bytes: &[u8]) -> Result<InboundRequestMeta, String> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let meta = de.deserialize_map(RootVisitor).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(meta)
}

fn trim_utf8_prefix_lower(parts: &[String]) -> String {
    if parts.is_empty() {
        return String::new();
    }
    let joined = parts.join("\n");
    let mut end = joined.len().min(512);
    while end > 0 && !joined.is_char_boundary(end) {
        end -= 1;
    }
    joined[..end].to_ascii_lowercase()
}

fn append_text_from_value(val: Option<&Value>, out: &mut String) {
    let Some(val) = val else { return };
    if let Some(s) = val.as_str() {
        if !s.is_empty() {
            out.push_str(s);
        }
    } else if let Some(arr) = val.as_array() {
        for item in arr {
            if let Some(t) = item.get("text").and_then(Value::as_str)
                && !t.is_empty()
            {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(t);
            }
            if out.len() >= 512 {
                break;
            }
        }
    }
}

struct RootVisitor;

impl<'de> Visitor<'de> for RootVisitor {
    type Value = InboundRequestMeta;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut meta = InboundRequestMeta::default();
        let mut system_text: Option<String> = None;
        let mut instructions_text: Option<String> = None;
        let mut msg_texts: Vec<String> = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "model" => {
                    meta.model = map
                        .next_value::<Option<StringOrIgnored>>()?
                        .and_then(|v| v.0);
                }
                "stream" => {
                    meta.stream = map
                        .next_value::<Option<BoolOrIgnored>>()?
                        .is_some_and(|v| v.0);
                }
                "service_tier" => {
                    meta.service_tier = map
                        .next_value::<Option<StringOrIgnored>>()?
                        .and_then(|v| v.0)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
                "prompt_cache_key" => {
                    meta.prompt_cache_key = map
                        .next_value::<Option<StringOrIgnored>>()?
                        .and_then(|v| v.0)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
                "metadata" => {
                    if let Some(sid) = map.next_value::<MetadataField>()?.session_id {
                        meta.metadata_session_id = Some(sid);
                    }
                }
                "max_tokens" => {
                    meta.max_tokens = map.next_value::<MaybeU64>()?.0;
                }
                "max_completion_tokens" => {
                    meta.max_completion_tokens = map.next_value::<MaybeU64>()?.0;
                }
                "max_output_tokens" => {
                    meta.max_output_tokens = map.next_value::<MaybeU64>()?.0;
                }
                "thinking_budget" => {
                    if map.next_value::<MaybeI64>()?.0.is_some_and(|v| v > 0) {
                        meta.has_thinking_budget = true;
                    }
                }
                "thinking" => {
                    if map.next_value::<ThinkingField>()?.has_budget {
                        meta.has_thinking_budget = true;
                    }
                }
                "generationConfig" => {
                    let gc = map.next_value::<GenConfigField>()?;
                    meta.gen_max_output_tokens = gc.max_output_camel.or(meta.gen_max_output_tokens);
                    meta.gen_max_output_tokens_snake =
                        gc.max_output_snake.or(meta.gen_max_output_tokens_snake);
                    meta.has_thinking_budget |= gc.has_thinking_budget;
                }
                "generation_config" => {
                    let gc = map.next_value::<GenConfigField>()?;
                    meta.gen_max_output_tokens = gc.max_output_camel.or(meta.gen_max_output_tokens);
                    meta.gen_max_output_tokens_snake =
                        gc.max_output_snake.or(meta.gen_max_output_tokens_snake);
                    meta.has_thinking_budget |= gc.has_thinking_budget;
                }
                "tools" => {
                    let tools = map.next_value::<ToolsSummary>()?;
                    meta.tools_len = tools.len;
                    meta.gemini_tools_count = tools.gemini_count;
                }
                "system" => {
                    let t = map.next_value::<TextSnippetField>()?.0;
                    system_text = Some(t);
                }
                "instructions" => {
                    if let Some(s) = map
                        .next_value::<Option<StringOrIgnored>>()?
                        .and_then(|v| v.0)
                        && !s.is_empty()
                    {
                        instructions_text = Some(s);
                    }
                }
                "messages" => {
                    msg_texts = map.next_value::<MessagesSnippetField>()?.0;
                }
                _ => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let mut parts = Vec::with_capacity(3);
        if let Some(s) = system_text {
            if !s.is_empty() {
                parts.push(s);
            }
        } else if let Some(inst) = instructions_text {
            parts.push(inst);
        }
        parts.extend(msg_texts);
        meta.prompt_snippet = trim_utf8_prefix_lower(&parts);
        Ok(meta)
    }
}

struct StringOrIgnored(Option<String>);
impl<'de> Deserialize<'de> for StringOrIgnored {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StringOrIgnored;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any json value")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StringOrIgnored(Some(v.to_string())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(StringOrIgnored(Some(v)))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(StringOrIgnored(None))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(StringOrIgnored(None))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(StringOrIgnored(None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(StringOrIgnored(None))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(StringOrIgnored(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(StringOrIgnored(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(StringOrIgnored(None))
            }
        }
        d.deserialize_any(V)
    }
}

struct BoolOrIgnored(bool);
impl<'de> Deserialize<'de> for BoolOrIgnored {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = BoolOrIgnored;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any json value")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(BoolOrIgnored(v))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(BoolOrIgnored(false))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(BoolOrIgnored(false))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(BoolOrIgnored(false))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(BoolOrIgnored(false))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(BoolOrIgnored(false))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(BoolOrIgnored(false))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(BoolOrIgnored(false))
            }
        }
        d.deserialize_any(V)
    }
}

struct MaybeU64(Option<u64>);
impl<'de> Deserialize<'de> for MaybeU64 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(Self(v.as_u64()))
    }
}

struct MaybeI64(Option<i64>);
impl<'de> Deserialize<'de> for MaybeI64 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(Self(v.as_i64()))
    }
}

#[derive(Default)]
struct MetadataField {
    session_id: Option<String>,
}
impl<'de> Deserialize<'de> for MetadataField {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let val = Value::deserialize(d)?;
        let session_id = val
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok(Self { session_id })
    }
}

#[derive(Default)]
struct ThinkingField {
    has_budget: bool,
}
impl<'de> Deserialize<'de> for ThinkingField {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let val = Value::deserialize(d)?;
        let has_budget = val.get("budget_tokens").and_then(Value::as_u64).is_some()
            || val
                .get("thinkingBudget")
                .and_then(Value::as_i64)
                .is_some_and(|v| v > 0)
            || val
                .get("thinking_budget")
                .and_then(Value::as_i64)
                .is_some_and(|v| v > 0);
        Ok(Self { has_budget })
    }
}

#[derive(Default)]
struct GenConfigField {
    max_output_camel: Option<u64>,
    max_output_snake: Option<u64>,
    has_thinking_budget: bool,
}
impl<'de> Deserialize<'de> for GenConfigField {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let val = Value::deserialize(d)?;
        let tc = val
            .get("thinkingConfig")
            .or_else(|| val.get("thinking_config"));
        let has_thinking_budget = tc.is_some_and(|t| {
            t.get("thinkingBudget")
                .or_else(|| t.get("thinking_budget"))
                .and_then(Value::as_i64)
                .is_some_and(|v| v > 0)
        });
        Ok(Self {
            max_output_camel: val.get("maxOutputTokens").and_then(Value::as_u64),
            max_output_snake: val.get("max_output_tokens").and_then(Value::as_u64),
            has_thinking_budget,
        })
    }
}

#[derive(Default)]
struct ToolsSummary {
    len: usize,
    gemini_count: usize,
}
impl<'de> Deserialize<'de> for ToolsSummary {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ToolsSummary;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("tools array or ignored value")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = ToolsSummary::default();
                while let Some(item) = seq.next_element::<ToolEntrySummary>()? {
                    out.len += 1;
                    out.gemini_count += item.count;
                }
                Ok(out)
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(ToolsSummary::default())
            }
        }
        d.deserialize_any(V)
    }
}

struct ToolEntrySummary {
    count: usize,
}
impl<'de> Deserialize<'de> for ToolEntrySummary {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ToolEntrySummary;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("tool entry")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut non_empty = false;
                let mut decl_count: Option<usize> = None;
                while let Some(k) = map.next_key::<String>()? {
                    non_empty = true;
                    if k == "functionDeclarations" || k == "function_declarations" {
                        let len = map.next_value::<SeqLenOrIgnored>()?.0;
                        if decl_count.is_none() {
                            decl_count = len;
                        }
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                let count = decl_count.unwrap_or(usize::from(non_empty));
                Ok(ToolEntrySummary { count })
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(ToolEntrySummary { count: 0 })
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(ToolEntrySummary { count: 0 })
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(ToolEntrySummary { count: 0 })
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(ToolEntrySummary { count: 0 })
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(ToolEntrySummary { count: 0 })
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ToolEntrySummary { count: 0 })
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(ToolEntrySummary { count: 0 })
            }
        }
        d.deserialize_any(V)
    }
}

struct SeqLenOrIgnored(Option<usize>);
impl<'de> Deserialize<'de> for SeqLenOrIgnored {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SeqLenOrIgnored;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("array or ignored")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut n = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    n += 1;
                }
                Ok(SeqLenOrIgnored(Some(n)))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(SeqLenOrIgnored(None))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(SeqLenOrIgnored(None))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(SeqLenOrIgnored(None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(SeqLenOrIgnored(None))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(SeqLenOrIgnored(None))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(SeqLenOrIgnored(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(SeqLenOrIgnored(None))
            }
        }
        d.deserialize_any(V)
    }
}

struct TextSnippetField(String);
impl<'de> Deserialize<'de> for TextSnippetField {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let val = Value::deserialize(d)?;
        let mut out = String::new();
        append_text_from_value(Some(&val), &mut out);
        Ok(Self(out))
    }
}

struct MessagesSnippetField(Vec<String>);
impl<'de> Deserialize<'de> for MessagesSnippetField {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MessagesSnippetField;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("messages array or ignored")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                let mut idx = 0usize;
                while idx < 2 {
                    let Some(msg) = seq.next_element::<MessageContentField>()? else {
                        return Ok(MessagesSnippetField(out));
                    };
                    if !msg.0.is_empty() {
                        out.push(msg.0);
                    }
                    idx += 1;
                }
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(MessagesSnippetField(out))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MessagesSnippetField(Vec::new()))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(MessagesSnippetField(Vec::new()))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(MessagesSnippetField(Vec::new()))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MessagesSnippetField(Vec::new()))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(MessagesSnippetField(Vec::new()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(MessagesSnippetField(Vec::new()))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(MessagesSnippetField(Vec::new()))
            }
        }
        d.deserialize_any(V)
    }
}

struct MessageContentField(String);
impl<'de> Deserialize<'de> for MessageContentField {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MessageContentField;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("message object or ignored")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut content = String::new();
                while let Some(k) = map.next_key::<String>()? {
                    if k == "content" {
                        content = map.next_value::<TextSnippetField>()?.0;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(MessageContentField(content))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(MessageContentField(String::new()))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(MessageContentField(String::new()))
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(MessageContentField(String::new()))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(MessageContentField(String::new()))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Ok(MessageContentField(String::new()))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(MessageContentField(String::new()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(MessageContentField(String::new()))
            }
        }
        d.deserialize_any(V)
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn scan_json_string(bytes: &[u8], start: usize) -> Option<(usize, bool)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                escaped = true;
                i += 2;
            }
            b'"' => return Some((i + 1, escaped)),
            _ => i += 1,
        }
    }
    None
}

fn scan_json_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let i = skip_ws(bytes, start);
    let b = *bytes.get(i)?;
    match b {
        b'"' => scan_json_string(bytes, i).map(|(end, _)| end),
        b'{' | b'[' => {
            let mut depth = 1usize;
            let mut pos = i + 1;
            while pos < bytes.len() && depth > 0 {
                match bytes[pos] {
                    b'"' => pos = scan_json_string(bytes, pos)?.0,
                    b'{' | b'[' => {
                        depth += 1;
                        pos += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        pos += 1;
                    }
                    _ => pos += 1,
                }
            }
            (depth == 0).then_some(pos)
        }
        _ => {
            let mut pos = i;
            while pos < bytes.len()
                && !bytes[pos].is_ascii_whitespace()
                && bytes[pos] != b','
                && bytes[pos] != b'}'
                && bytes[pos] != b']'
            {
                pos += 1;
            }
            (pos > i).then_some(pos)
        }
    }
}

pub(crate) fn splice_top_level_model(raw: &Bytes, eff_model: &str) -> Bytes {
    let bytes = raw.as_ref();
    let encoded_model = match zenpie_x::json::to_vec(&eff_model) {
        Ok(b) => b,
        Err(_) => return raw.clone(),
    };
    let Some(open) = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .filter(|&p| bytes[p] == b'{')
    else {
        return raw.clone();
    };
    let mut pos = skip_ws(bytes, open + 1);
    let is_empty = bytes.get(pos) == Some(&b'}');
    let mut found: Option<(usize, usize)> = None;
    let mut fallback = false;
    if !is_empty {
        loop {
            pos = skip_ws(bytes, pos);
            let Some((key_end, escaped)) = scan_json_string(bytes, pos) else {
                fallback = true;
                break;
            };
            if escaped {
                fallback = true;
                break;
            }
            let key = &bytes[pos + 1..key_end - 1];
            let colon = skip_ws(bytes, key_end);
            if bytes.get(colon) != Some(&b':') {
                fallback = true;
                break;
            }
            let val_start = skip_ws(bytes, colon + 1);
            let Some(val_end) = scan_json_value_end(bytes, val_start) else {
                fallback = true;
                break;
            };
            if key == b"model" {
                if found.is_some() {
                    fallback = true;
                    break;
                }
                found = Some((val_start, val_end));
            }
            let next = skip_ws(bytes, val_end);
            match bytes.get(next) {
                Some(b',') => pos = next + 1,
                Some(b'}') => break,
                _ => {
                    fallback = true;
                    break;
                }
            }
        }
    }
    if fallback {
        let Ok(mut v @ Value::Object(_)) = zenpie_x::json::from_slice::<Value>(bytes) else {
            return raw.clone();
        };
        v["model"] = Value::String(eff_model.to_string());
        return Bytes::from(zenpie_x::json::to_vec(&v).unwrap_or_else(|_| raw.to_vec()));
    }
    if let Some((vs, ve)) = found {
        let mut out = Vec::with_capacity(bytes.len() - (ve - vs) + encoded_model.len());
        out.extend_from_slice(&bytes[..vs]);
        out.extend_from_slice(&encoded_model);
        out.extend_from_slice(&bytes[ve..]);
        Bytes::from(out)
    } else {
        let mut out = Vec::with_capacity(bytes.len() + encoded_model.len() + 10);
        out.extend_from_slice(&bytes[..open + 1]);
        out.extend_from_slice(br#""model":"#);
        out.extend_from_slice(&encoded_model);
        if !is_empty {
            out.push(b',');
        }
        out.extend_from_slice(&bytes[open + 1..]);
        Bytes::from(out)
    }
}
