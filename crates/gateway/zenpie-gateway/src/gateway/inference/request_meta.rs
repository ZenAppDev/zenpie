use std::fmt;
use std::marker::PhantomData;

use axum::body::Bytes;
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use zenpie_x::json::Value;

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
    pub(crate) inbound_effort: Option<String>,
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
            .or(self.gen_max_output_tokens_snake)
    }

    pub(crate) fn needs_token_clamp(&self, cap: u64) -> bool {
        let caps = [
            self.max_tokens,
            self.max_completion_tokens,
            self.max_output_tokens,
            self.gen_max_output_tokens,
            self.gen_max_output_tokens_snake,
        ];
        caps.iter().any(Option::is_some)
            && (caps.into_iter().flatten().any(|v| v > cap) || self.has_thinking_budget)
    }
}

pub(crate) fn parse_inbound_request_meta(bytes: &[u8]) -> Result<InboundRequestMeta, String> {
    zenpie_x::json::from_slice::<RawInboundRequest>(bytes)
        .map(InboundRequestMeta::from)
        .map_err(|e| e.to_string())
}

fn push_snippet(out: &mut String, text: &str, sep: &str) {
    if text.is_empty() || out.len() >= 512 {
        return;
    }
    if !out.is_empty() {
        out.push_str(sep);
    }
    let rem = 512usize.saturating_sub(out.len());
    let mut end = text.len().min(rem);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&text[..end]);
}

fn clean_effort_str(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "default")
}

fn format_thinking_budget_effort(budget: i64) -> Option<String> {
    if budget == 0 {
        Some("off".to_string())
    } else if budget < 0 {
        Some("auto".to_string())
    } else if budget >= 1000 {
        Some(format!("budget:{}k", budget / 1000))
    } else {
        Some(format!("budget:{budget}"))
    }
}

fn drain_seq<'de, A: SeqAccess<'de>>(mut seq: A) -> Result<(), A::Error> {
    while seq.next_element::<IgnoredAny>()?.is_some() {}
    Ok(())
}

fn drain_map<'de, A: MapAccess<'de>>(mut map: A) -> Result<(), A::Error> {
    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
    Ok(())
}

macro_rules! ignore_other_visitors {
    ($ret:expr, $($name:ident($ty:ty)),* $(,)?) => {
        $(
            fn $name<E: serde::de::Error>(self, _v: $ty) -> Result<Self::Value, E> {
                Ok($ret)
            }
        )*
    };
}

#[derive(Default)]
struct AnyStr(Option<String>);

impl<'de> Deserialize<'de> for AnyStr {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = AnyStr;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional string")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(AnyStr(Some(v.to_owned())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(AnyStr(Some(v)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(AnyStr(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(AnyStr(None))
            }
            ignore_other_visitors!(
                AnyStr(None),
                visit_bool(bool),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64)
            );
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                drain_seq(seq)?;
                Ok(AnyStr(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                drain_map(map)?;
                Ok(AnyStr(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct AnyBool(Option<bool>);

impl<'de> Deserialize<'de> for AnyBool {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = AnyBool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional bool")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(AnyBool(Some(v)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(AnyBool(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(AnyBool(None))
            }
            ignore_other_visitors!(
                AnyBool(None),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64),
                visit_str(&str)
            );
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                drain_seq(seq)?;
                Ok(AnyBool(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                drain_map(map)?;
                Ok(AnyBool(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default, Clone, Copy)]
struct AnyNum(Option<u64>, Option<i64>);

impl<'de> Deserialize<'de> for AnyNum {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = AnyNum;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional integer")
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(AnyNum(Some(v), i64::try_from(v).ok()))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(AnyNum(u64::try_from(v).ok(), Some(v)))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(AnyNum(None, None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(AnyNum(None, None))
            }
            ignore_other_visitors!(
                AnyNum(None, None),
                visit_bool(bool),
                visit_f64(f64),
                visit_str(&str)
            );
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                drain_seq(seq)?;
                Ok(AnyNum(None, None))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                drain_map(map)?;
                Ok(AnyNum(None, None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct LenientMap<T>(T);

impl<T: Default> Default for LenientMap<T> {
    fn default() -> Self {
        Self(T::default())
    }
}

impl<'de, T: Default + Deserialize<'de>> Deserialize<'de> for LenientMap<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<fn() -> T>);
        impl<'de, T: Default + Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = LenientMap<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional object")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(LenientMap(T::default()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(LenientMap(T::default()))
            }
            ignore_other_visitors!(
                LenientMap(T::default()),
                visit_bool(bool),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64),
                visit_str(&str)
            );
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                drain_seq(seq)?;
                Ok(LenientMap(T::default()))
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(LenientMap)
            }
        }
        deserializer.deserialize_any(V(PhantomData))
    }
}

#[derive(Default)]
struct SeqLen(Option<usize>);

impl<'de> Deserialize<'de> for SeqLen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SeqLen;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("sequence length")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(SeqLen(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(SeqLen(None))
            }
            ignore_other_visitors!(
                SeqLen(None),
                visit_bool(bool),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64),
                visit_str(&str)
            );
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                drain_map(map)?;
                Ok(SeqLen(None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut count = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    count += 1;
                }
                Ok(SeqLen(Some(count)))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawThinking {
    #[serde(rename = "type")]
    kind: AnyStr,
    effort: AnyStr,
    budget_tokens: AnyNum,
    #[serde(rename = "includeThoughts")]
    include_thoughts_camel: AnyBool,
    include_thoughts: AnyBool,
    #[serde(rename = "thinkingLevel")]
    thinking_level_camel: AnyStr,
    thinking_level: AnyStr,
    #[serde(rename = "thinkingBudget")]
    thinking_budget_camel: AnyNum,
    thinking_budget: AnyNum,
}

impl RawThinking {
    fn resolve(self) -> (bool, Option<String>) {
        let kind = clean_effort_str(self.kind.0);
        let effort_raw = clean_effort_str(self.effort.0);
        let include_thoughts = self.include_thoughts.0.or(self.include_thoughts_camel.0);
        let thinking_level = clean_effort_str(self.thinking_level.0)
            .or_else(|| clean_effort_str(self.thinking_level_camel.0));
        let thinking_budget = self.thinking_budget.1.or(self.thinking_budget_camel.1);
        let has_budget = self.budget_tokens.0.is_some()
            || self.thinking_budget.1.is_some_and(|v| v > 0)
            || self.thinking_budget_camel.1.is_some_and(|v| v > 0);
        let effort = if let Some(ty) = kind.as_deref() {
            match ty {
                "disabled" => Some("off".to_string()),
                "adaptive" => effort_raw.or_else(|| Some("auto".to_string())),
                "enabled" => effort_raw
                    .or_else(|| self.budget_tokens.1.and_then(format_thinking_budget_effort))
                    .or_else(|| Some("auto".to_string())),
                _ => None,
            }
        } else if include_thoughts == Some(false) {
            Some("off".to_string())
        } else if let Some(lvl) = thinking_level {
            Some(lvl)
        } else if let Some(tb) = thinking_budget {
            format_thinking_budget_effort(tb)
        } else if include_thoughts == Some(true) {
            Some("auto".to_string())
        } else {
            effort_raw.or_else(|| self.budget_tokens.1.and_then(format_thinking_budget_effort))
        };
        (has_budget, effort)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawMetadata {
    session_id: AnyStr,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawEffortObj {
    effort: AnyStr,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawGenConfig {
    #[serde(rename = "maxOutputTokens")]
    max_output_camel: AnyNum,
    max_output_tokens: AnyNum,
    budget_tokens: AnyNum,
    #[serde(rename = "thinkingBudget")]
    thinking_budget_camel: AnyNum,
    thinking_budget: AnyNum,
    #[serde(rename = "thinkingConfig")]
    thinking_config_camel: LenientMap<RawThinking>,
    thinking_config: LenientMap<RawThinking>,
}

struct ToolEntry(usize);

impl<'de> Deserialize<'de> for ToolEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ToolEntry;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("tool entry")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(ToolEntry(0))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(ToolEntry(0))
            }
            ignore_other_visitors!(
                ToolEntry(0),
                visit_bool(bool),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64),
                visit_str(&str)
            );
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                drain_seq(seq)?;
                Ok(ToolEntry(0))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut non_empty = false;
                let mut decl_count: Option<usize> = None;
                while let Some(key) = map.next_key::<String>()? {
                    non_empty = true;
                    if matches!(
                        key.as_str(),
                        "functionDeclarations" | "function_declarations"
                    ) {
                        let len: SeqLen = map.next_value()?;
                        if decl_count.is_none() {
                            decl_count = len.0;
                        }
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(ToolEntry(decl_count.unwrap_or(usize::from(non_empty))))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct ToolsSummary {
    len: usize,
    gemini_count: usize,
}

impl<'de> Deserialize<'de> for ToolsSummary {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ToolsSummary;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("tools array")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(ToolsSummary::default())
            }
            ignore_other_visitors!(
                ToolsSummary::default(),
                visit_bool(bool),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64),
                visit_str(&str)
            );
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                drain_map(map)?;
                Ok(ToolsSummary::default())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = ToolsSummary::default();
                while let Some(entry) = seq.next_element::<ToolEntry>()? {
                    out.len += 1;
                    out.gemini_count += entry.0;
                }
                Ok(out)
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawContentPart {
    text: AnyStr,
}

#[derive(Default)]
struct TextSnippet(String);

impl<'de> Deserialize<'de> for TextSnippet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = TextSnippet;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("text or content array")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                let mut s = String::new();
                push_snippet(&mut s, v, " ");
                Ok(TextSnippet(s))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TextSnippet(String::new()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TextSnippet(String::new()))
            }
            ignore_other_visitors!(
                TextSnippet(String::new()),
                visit_bool(bool),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64)
            );
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                drain_map(map)?;
                Ok(TextSnippet(String::new()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut acc = String::new();
                while acc.len() < 512 {
                    let Some(part) = seq.next_element::<LenientMap<RawContentPart>>()? else {
                        return Ok(TextSnippet(acc));
                    };
                    if let Some(text) = part.0.text.0 {
                        push_snippet(&mut acc, &text, " ");
                    }
                }
                drain_seq(seq)?;
                Ok(TextSnippet(acc))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawMessageSnippet {
    content: TextSnippet,
}

#[derive(Default)]
struct MessagesSnippet(Vec<String>);

impl<'de> Deserialize<'de> for MessagesSnippet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MessagesSnippet;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("messages array")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(MessagesSnippet(Vec::new()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(MessagesSnippet(Vec::new()))
            }
            ignore_other_visitors!(
                MessagesSnippet(Vec::new()),
                visit_bool(bool),
                visit_i64(i64),
                visit_u64(u64),
                visit_f64(f64),
                visit_str(&str)
            );
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                drain_map(map)?;
                Ok(MessagesSnippet(Vec::new()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut acc = Vec::with_capacity(2);
                for _ in 0..2 {
                    let Some(msg) = seq.next_element::<LenientMap<RawMessageSnippet>>()? else {
                        return Ok(MessagesSnippet(acc));
                    };
                    if !msg.0.content.0.is_empty() {
                        acc.push(msg.0.content.0);
                    }
                }
                drain_seq(seq)?;
                Ok(MessagesSnippet(acc))
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawInboundRequest {
    model: AnyStr,
    stream: AnyBool,
    service_tier: AnyStr,
    prompt_cache_key: AnyStr,
    metadata: LenientMap<RawMetadata>,
    reasoning_effort: AnyStr,
    reasoning: LenientMap<RawEffortObj>,
    output_config: LenientMap<RawEffortObj>,
    enable_thinking: AnyBool,
    max_tokens: AnyNum,
    max_completion_tokens: AnyNum,
    max_output_tokens: AnyNum,
    thinking_budget: AnyNum,
    thinking: LenientMap<RawThinking>,
    #[serde(rename = "generationConfig")]
    generation_config_camel: LenientMap<RawGenConfig>,
    generation_config: LenientMap<RawGenConfig>,
    tools: ToolsSummary,
    system: TextSnippet,
    instructions: AnyStr,
    messages: MessagesSnippet,
}

impl From<RawInboundRequest> for InboundRequestMeta {
    fn from(raw: RawInboundRequest) -> Self {
        let (thinking_has_budget, thinking_effort) = raw.thinking.0.resolve();
        let gc1 = raw.generation_config_camel.0;
        let gc2 = raw.generation_config.0;
        let (gc1_tc_camel_budget, gc1_tc_camel_effort) = gc1.thinking_config_camel.0.resolve();
        let (gc1_tc_snake_budget, gc1_tc_snake_effort) = gc1.thinking_config.0.resolve();
        let (gc2_tc_camel_budget, gc2_tc_camel_effort) = gc2.thinking_config_camel.0.resolve();
        let (gc2_tc_snake_budget, gc2_tc_snake_effort) = gc2.thinking_config.0.resolve();

        let has_thinking_budget = raw.thinking_budget.1.is_some_and(|v| v > 0)
            || thinking_has_budget
            || gc1.budget_tokens.0.is_some()
            || gc2.budget_tokens.0.is_some()
            || gc1.thinking_budget_camel.1.is_some_and(|v| v > 0)
            || gc1.thinking_budget.1.is_some_and(|v| v > 0)
            || gc2.thinking_budget_camel.1.is_some_and(|v| v > 0)
            || gc2.thinking_budget.1.is_some_and(|v| v > 0)
            || gc1_tc_camel_budget
            || gc1_tc_snake_budget
            || gc2_tc_camel_budget
            || gc2_tc_snake_budget;

        let gen_thinking_effort = gc1_tc_camel_effort
            .or(gc1_tc_snake_effort)
            .or(gc2_tc_camel_effort)
            .or(gc2_tc_snake_effort);

        let enable_thinking_effort = match raw.enable_thinking.0 {
            Some(false) => Some("off".to_string()),
            Some(true) => raw
                .thinking_budget
                .1
                .filter(|&b| b > 0)
                .and_then(format_thinking_budget_effort)
                .or_else(|| Some("auto".to_string())),
            None => raw
                .thinking_budget
                .1
                .and_then(format_thinking_budget_effort),
        };

        let inbound_effort = clean_effort_str(raw.reasoning_effort.0)
            .or_else(|| clean_effort_str(raw.reasoning.0.effort.0))
            .or_else(|| clean_effort_str(raw.output_config.0.effort.0))
            .or(thinking_effort)
            .or(enable_thinking_effort)
            .or(gen_thinking_effort);

        let mut snippet = String::with_capacity(128);
        if !raw.system.0.is_empty() {
            push_snippet(&mut snippet, &raw.system.0, "\n");
        } else if let Some(inst) = raw.instructions.0.filter(|s| !s.is_empty()) {
            push_snippet(&mut snippet, &inst, "\n");
        }
        for m in raw.messages.0 {
            push_snippet(&mut snippet, &m, "\n");
        }
        snippet.make_ascii_lowercase();

        Self {
            model: raw.model.0,
            stream: raw.stream.0.unwrap_or(false),
            service_tier: raw
                .service_tier
                .0
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            prompt_cache_key: raw
                .prompt_cache_key
                .0
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            metadata_session_id: raw
                .metadata
                .0
                .session_id
                .0
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            max_tokens: raw.max_tokens.0,
            max_completion_tokens: raw.max_completion_tokens.0,
            max_output_tokens: raw.max_output_tokens.0,
            gen_max_output_tokens: gc2.max_output_camel.0.or(gc1.max_output_camel.0),
            gen_max_output_tokens_snake: gc2.max_output_tokens.0.or(gc1.max_output_tokens.0),
            has_thinking_budget,
            inbound_effort,
            tools_len: raw.tools.len,
            gemini_tools_count: raw.tools.gemini_count,
            prompt_snippet: snippet,
        }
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
                && !matches!(
                    bytes[pos],
                    b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']'
                )
            {
                pos += 1;
            }
            (pos > i).then_some(pos)
        }
    }
}

pub(crate) fn splice_top_level_fields(raw: &Bytes, updates: &[(&str, Vec<u8>)]) -> Bytes {
    if updates.is_empty() {
        return raw.clone();
    }
    let bytes = raw.as_ref();
    let Some(open) = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .filter(|&p| bytes[p] == b'{')
    else {
        return raw.clone();
    };
    let mut pos = skip_ws(bytes, open + 1);
    let is_empty = bytes.get(pos) == Some(&b'}');
    let mut replacements: Vec<(usize, usize, usize)> = Vec::new();
    let mut matched = vec![false; updates.len()];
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
            if let Some(idx) = updates.iter().position(|(k, _)| k.as_bytes() == key) {
                if matched[idx] {
                    fallback = true;
                    break;
                }
                matched[idx] = true;
                replacements.push((val_start, val_end, idx));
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
        if let Value::Object(ref mut map) = v {
            for (k, val_bytes) in updates {
                if let Ok(parsed) = zenpie_x::json::from_slice::<Value>(val_bytes) {
                    map.insert((*k).to_string(), parsed);
                }
            }
        }
        return Bytes::from(zenpie_x::json::to_vec(&v).unwrap_or_else(|_| raw.to_vec()));
    }
    replacements.sort_by_key(|(start, _, _)| *start);
    let mut out = Vec::with_capacity(bytes.len() + updates.len() * 24);
    out.extend_from_slice(&bytes[..open + 1]);
    let mut inserted_any = false;
    for (idx, (k, val_bytes)) in updates.iter().enumerate() {
        if !matched[idx] {
            if inserted_any {
                out.push(b',');
            }
            out.push(b'"');
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(br#"":"#);
            out.extend_from_slice(val_bytes);
            inserted_any = true;
        }
    }
    if inserted_any && !is_empty {
        out.push(b',');
    }
    let mut cursor = open + 1;
    for (vs, ve, idx) in replacements {
        out.extend_from_slice(&bytes[cursor..vs]);
        out.extend_from_slice(&updates[idx].1);
        cursor = ve;
    }
    out.extend_from_slice(&bytes[cursor..]);
    Bytes::from(out)
}

pub(crate) fn splice_top_level_model(raw: &Bytes, eff_model: &str) -> Bytes {
    let Ok(encoded_model) = zenpie_x::json::to_vec(&eff_model) else {
        return raw.clone();
    };
    splice_top_level_fields(raw, &[("model", encoded_model)])
}
