use std::borrow::Cow;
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
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let meta = de.deserialize_map(RootVisitor).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(meta)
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

fn drain_seq<'de, A: SeqAccess<'de>>(seq: &mut A) -> Result<(), A::Error> {
    while seq.next_element::<IgnoredAny>()?.is_some() {}
    Ok(())
}

fn drain_map<'de, A: MapAccess<'de>>(map: &mut A) -> Result<(), A::Error> {
    while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
    Ok(())
}

macro_rules! ignore_scalars {
    ($ty:ty, $val:expr) => {
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<$ty, E> {
            Ok($val)
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<$ty, E> {
            Ok($val)
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<$ty, E> {
            Ok($val)
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<$ty, E> {
            Ok($val)
        }
        fn visit_unit<E: de::Error>(self) -> Result<$ty, E> {
            Ok($val)
        }
    };
}

macro_rules! ignore_all_except_str {
    () => {
        ignore_scalars!(Self::Value, None);
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            drain_seq(&mut seq)?;
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            drain_map(&mut map)?;
            Ok(None)
        }
    };
}

struct CowStr<'de>(Option<Cow<'de, str>>);
impl<'de> Deserialize<'de> for CowStr<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Option<Cow<'de, str>>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("any json value")
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(Some(Cow::Borrowed(v)))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Some(Cow::Owned(v.to_string())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(Some(Cow::Owned(v)))
            }
            ignore_all_except_str!();
        }
        d.deserialize_any(V).map(Self)
    }
}

struct MaybeKey<'de>(Cow<'de, str>);
impl<'de> Deserialize<'de> for MaybeKey<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Cow<'de, str>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("object key")
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(Cow::Borrowed(v))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Cow::Owned(v.to_string()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(Cow::Owned(v))
            }
        }
        d.deserialize_str(V).map(Self)
    }
}

struct MaybeBool(bool);
impl<'de> Deserialize<'de> for MaybeBool {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("bool or ignored")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<bool, E> {
                Ok(v)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_unit<E: de::Error>(self) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
                drain_seq(&mut seq)?;
                Ok(false)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                drain_map(&mut map)?;
                Ok(false)
            }
        }
        d.deserialize_any(V).map(Self)
    }
}

struct MaybeNum(Option<u64>, Option<i64>);
impl<'de> Deserialize<'de> for MaybeNum {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = MaybeNum;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("int or ignored")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<MaybeNum, E> {
                Ok(MaybeNum(Some(v), i64::try_from(v).ok()))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<MaybeNum, E> {
                Ok(MaybeNum(u64::try_from(v).ok(), Some(v)))
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<MaybeNum, E> {
                Ok(MaybeNum(None, None))
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<MaybeNum, E> {
                Ok(MaybeNum(None, None))
            }
            fn visit_unit<E: de::Error>(self) -> Result<MaybeNum, E> {
                Ok(MaybeNum(None, None))
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<MaybeNum, E> {
                Ok(MaybeNum(None, None))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<MaybeNum, A::Error> {
                drain_seq(&mut seq)?;
                Ok(MaybeNum(None, None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MaybeNum, A::Error> {
                drain_map(&mut map)?;
                Ok(MaybeNum(None, None))
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Default)]
struct SubObj {
    session_id: Option<String>,
    effort: Option<String>,
    max_output_camel: Option<u64>,
    max_output_snake: Option<u64>,
    has_thinking_budget: bool,
    thinking_effort: Option<String>,
}

fn clean_effort_str(raw: Option<Cow<'_, str>>) -> Option<String> {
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

#[derive(Default)]
struct ThinkingField {
    has_budget: bool,
    effort: Option<String>,
}

fn read_thinking_map<'de, A: MapAccess<'de>>(map: &mut A) -> Result<ThinkingField, A::Error> {
    let mut has_budget = false;
    let mut kind: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut budget_tokens: Option<i64> = None;
    let mut include_thoughts: Option<bool> = None;
    let mut thinking_level: Option<String> = None;
    let mut thinking_budget: Option<i64> = None;
    while let Some(k) = map.next_key::<MaybeKey<'de>>()? {
        match k.0.as_ref() {
            "type" => kind = clean_effort_str(map.next_value::<CowStr<'de>>()?.0),
            "effort" => effort = clean_effort_str(map.next_value::<CowStr<'de>>()?.0),
            "budget_tokens" => {
                let n = map.next_value::<MaybeNum>()?;
                has_budget |= n.0.is_some();
                if n.1.is_some() {
                    budget_tokens = n.1;
                }
            }
            "includeThoughts" | "include_thoughts" => {
                include_thoughts = Some(map.next_value::<MaybeBool>()?.0);
            }
            "thinkingLevel" | "thinking_level" => {
                thinking_level = clean_effort_str(map.next_value::<CowStr<'de>>()?.0);
            }
            "thinkingBudget" | "thinking_budget" => {
                let n = map.next_value::<MaybeNum>()?;
                has_budget |= n.1.is_some_and(|v| v > 0);
                if n.1.is_some() {
                    thinking_budget = n.1;
                }
            }
            _ => {
                let _ = map.next_value::<IgnoredAny>()?;
            }
        }
    }
    let resolved_effort = if let Some(ty) = kind.as_deref() {
        match ty {
            "disabled" => Some("off".to_string()),
            "adaptive" => effort.or_else(|| Some("auto".to_string())),
            "enabled" => effort
                .or_else(|| budget_tokens.and_then(format_thinking_budget_effort))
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
        effort.or_else(|| budget_tokens.and_then(format_thinking_budget_effort))
    };
    Ok(ThinkingField {
        has_budget,
        effort: resolved_effort,
    })
}

impl<'de> Deserialize<'de> for SubObj {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SubObj;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("object or ignored")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SubObj, A::Error> {
                let mut out = SubObj::default();
                while let Some(k) = map.next_key::<MaybeKey<'de>>()? {
                    match k.0.as_ref() {
                        "session_id" => {
                            out.session_id = map
                                .next_value::<CowStr<'de>>()?
                                .0
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty());
                        }
                        "effort" => {
                            out.effort = clean_effort_str(map.next_value::<CowStr<'de>>()?.0);
                        }
                        "budget_tokens" => {
                            out.has_thinking_budget |= map.next_value::<MaybeNum>()?.0.is_some();
                        }
                        "thinkingBudget" | "thinking_budget" => {
                            out.has_thinking_budget |=
                                map.next_value::<MaybeNum>()?.1.is_some_and(|v| v > 0);
                        }
                        "maxOutputTokens" => {
                            out.max_output_camel = map.next_value::<MaybeNum>()?.0;
                        }
                        "max_output_tokens" => {
                            out.max_output_snake = map.next_value::<MaybeNum>()?.0;
                        }
                        "thinkingConfig" | "thinking_config" => {
                            let tf = map.next_value::<ThinkingBudgetField>()?.0;
                            out.has_thinking_budget |= tf.has_budget;
                            if out.thinking_effort.is_none() {
                                out.thinking_effort = tf.effort;
                            }
                        }
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }
            ignore_scalars!(SubObj, SubObj::default());
            fn visit_str<E: de::Error>(self, _: &str) -> Result<SubObj, E> {
                Ok(SubObj::default())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<SubObj, A::Error> {
                drain_seq(&mut seq)?;
                Ok(SubObj::default())
            }
        }
        d.deserialize_any(V)
    }
}

struct ThinkingBudgetField(ThinkingField);
impl<'de> Deserialize<'de> for ThinkingBudgetField {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ThinkingField;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("thinking config or ignored")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ThinkingField, A::Error> {
                read_thinking_map(&mut map)
            }
            ignore_scalars!(ThinkingField, ThinkingField::default());
            fn visit_str<E: de::Error>(self, _: &str) -> Result<ThinkingField, E> {
                Ok(ThinkingField::default())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<ThinkingField, A::Error> {
                drain_seq(&mut seq)?;
                Ok(ThinkingField::default())
            }
        }
        d.deserialize_any(V).map(Self)
    }
}

struct MaybeOptBool(Option<bool>);
impl<'de> Deserialize<'de> for MaybeOptBool {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Option<bool>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional bool or ignored")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Option<bool>, E> {
                Ok(Some(v))
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Option<bool>, E> {
                Ok(None)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Option<bool>, E> {
                Ok(None)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Option<bool>, E> {
                Ok(None)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Option<bool>, E> {
                Ok(None)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Option<bool>, E> {
                Ok(None)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Option<bool>, A::Error> {
                drain_seq(&mut seq)?;
                Ok(None)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Option<bool>, A::Error> {
                drain_map(&mut map)?;
                Ok(None)
            }
        }
        d.deserialize_any(V).map(Self)
    }
}

struct ToolsSummary {
    len: usize,
    gemini_count: usize,
}
impl<'de> Deserialize<'de> for ToolsSummary {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Entry(usize);
        impl<'de> Deserialize<'de> for Entry {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = usize;
                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str("tool entry")
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<usize, A::Error> {
                        let mut non_empty = false;
                        let mut decl_count: Option<usize> = None;
                        while let Some(k) = map.next_key::<MaybeKey<'de>>()? {
                            non_empty = true;
                            if matches!(
                                k.0.as_ref(),
                                "functionDeclarations" | "function_declarations"
                            ) {
                                let len = map.next_value::<SeqLen>()?.0;
                                if decl_count.is_none() {
                                    decl_count = len;
                                }
                            } else {
                                let _ = map.next_value::<IgnoredAny>()?;
                            }
                        }
                        Ok(decl_count.unwrap_or(usize::from(non_empty)))
                    }
                    ignore_scalars!(usize, 0);
                    fn visit_str<E: de::Error>(self, _: &str) -> Result<usize, E> {
                        Ok(0)
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
                        drain_seq(&mut seq)?;
                        Ok(0)
                    }
                }
                d.deserialize_any(V).map(Self)
            }
        }
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ToolsSummary;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("tools array or ignored")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<ToolsSummary, A::Error> {
                let mut len = 0usize;
                let mut gemini_count = 0usize;
                while let Some(e) = seq.next_element::<Entry>()? {
                    len += 1;
                    gemini_count += e.0;
                }
                Ok(ToolsSummary { len, gemini_count })
            }
            ignore_scalars!(
                ToolsSummary,
                ToolsSummary {
                    len: 0,
                    gemini_count: 0
                }
            );
            fn visit_str<E: de::Error>(self, _: &str) -> Result<ToolsSummary, E> {
                Ok(ToolsSummary {
                    len: 0,
                    gemini_count: 0,
                })
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ToolsSummary, A::Error> {
                drain_map(&mut map)?;
                Ok(ToolsSummary {
                    len: 0,
                    gemini_count: 0,
                })
            }
        }
        d.deserialize_any(V)
    }
}

struct SeqLen(Option<usize>);
impl<'de> Deserialize<'de> for SeqLen {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Option<usize>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("array or ignored")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Option<usize>, A::Error> {
                let mut n = 0usize;
                while seq.next_element::<IgnoredAny>()?.is_some() {
                    n += 1;
                }
                Ok(Some(n))
            }
            ignore_scalars!(Option<usize>, None);
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Option<usize>, E> {
                Ok(None)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Option<usize>, A::Error> {
                drain_map(&mut map)?;
                Ok(None)
            }
        }
        d.deserialize_any(V).map(Self)
    }
}

struct TextSnippet(String);
impl<'de> Deserialize<'de> for TextSnippet {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Part(String);
        impl<'de> Deserialize<'de> for Part {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = String;
                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str("content part")
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<String, A::Error> {
                        let mut text = String::new();
                        while let Some(k) = map.next_key::<MaybeKey<'de>>()? {
                            if k.0.as_ref() == "text" {
                                if let Some(s) = map.next_value::<CowStr<'de>>()?.0 {
                                    push_snippet(&mut text, s.as_ref(), " ");
                                }
                            } else {
                                let _ = map.next_value::<IgnoredAny>()?;
                            }
                        }
                        Ok(text)
                    }
                    ignore_scalars!(String, String::new());
                    fn visit_str<E: de::Error>(self, _: &str) -> Result<String, E> {
                        Ok(String::new())
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<String, A::Error> {
                        drain_seq(&mut seq)?;
                        Ok(String::new())
                    }
                }
                d.deserialize_any(V).map(Self)
            }
        }
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = String;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("text or content array")
            }
            fn visit_borrowed_str<E: de::Error>(self, v: &'de str) -> Result<String, E> {
                let mut out = String::new();
                push_snippet(&mut out, v, " ");
                Ok(out)
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<String, E> {
                let mut out = String::new();
                push_snippet(&mut out, v, " ");
                Ok(out)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<String, A::Error> {
                let mut out = String::new();
                while let Some(p) = seq.next_element::<Part>()? {
                    push_snippet(&mut out, &p.0, " ");
                    if out.len() >= 512 {
                        drain_seq(&mut seq)?;
                        break;
                    }
                }
                Ok(out)
            }
            ignore_scalars!(String, String::new());
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<String, A::Error> {
                drain_map(&mut map)?;
                Ok(String::new())
            }
        }
        d.deserialize_any(V).map(Self)
    }
}

struct MessagesSnippet(Vec<String>);
impl<'de> Deserialize<'de> for MessagesSnippet {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Msg(String);
        impl<'de> Deserialize<'de> for Msg {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = String;
                    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                        f.write_str("message object")
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<String, A::Error> {
                        let mut content = String::new();
                        while let Some(k) = map.next_key::<MaybeKey<'de>>()? {
                            if k.0.as_ref() == "content" {
                                content = map.next_value::<TextSnippet>()?.0;
                            } else {
                                let _ = map.next_value::<IgnoredAny>()?;
                            }
                        }
                        Ok(content)
                    }
                    ignore_scalars!(String, String::new());
                    fn visit_str<E: de::Error>(self, _: &str) -> Result<String, E> {
                        Ok(String::new())
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<String, A::Error> {
                        drain_seq(&mut seq)?;
                        Ok(String::new())
                    }
                }
                d.deserialize_any(V).map(Self)
            }
        }
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Vec<String>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("messages array or ignored")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<String>, A::Error> {
                let mut out = Vec::with_capacity(2);
                for _ in 0..2 {
                    let Some(m) = seq.next_element::<Msg>()? else {
                        return Ok(out);
                    };
                    if !m.0.is_empty() {
                        out.push(m.0);
                    }
                }
                drain_seq(&mut seq)?;
                Ok(out)
            }
            ignore_scalars!(Vec<String>, Vec::new());
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Vec<String>, E> {
                Ok(Vec::new())
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<String>, A::Error> {
                drain_map(&mut map)?;
                Ok(Vec::new())
            }
        }
        d.deserialize_any(V).map(Self)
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
        let mut direct_effort: Option<String> = None;
        let mut reasoning_obj_effort: Option<String> = None;
        let mut output_config_effort: Option<String> = None;
        let mut thinking_effort: Option<String> = None;
        let mut enable_thinking: Option<bool> = None;
        let mut top_thinking_budget: Option<i64> = None;
        let mut gen_thinking_effort: Option<String> = None;
        while let Some(key) = map.next_key::<MaybeKey<'de>>()? {
            match key.0.as_ref() {
                "model" => meta.model = map.next_value::<CowStr<'de>>()?.0.map(Cow::into_owned),
                "stream" => meta.stream = map.next_value::<MaybeBool>()?.0,
                "service_tier" => {
                    meta.service_tier = map
                        .next_value::<CowStr<'de>>()?
                        .0
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
                "prompt_cache_key" => {
                    meta.prompt_cache_key = map
                        .next_value::<CowStr<'de>>()?
                        .0
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
                "metadata" => {
                    if let Some(sid) = map.next_value::<SubObj>()?.session_id {
                        meta.metadata_session_id = Some(sid);
                    }
                }
                "reasoning_effort" => {
                    direct_effort = clean_effort_str(map.next_value::<CowStr<'de>>()?.0);
                }
                "reasoning" => {
                    if reasoning_obj_effort.is_none() {
                        reasoning_obj_effort = map.next_value::<SubObj>()?.effort;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                "output_config" => {
                    if output_config_effort.is_none() {
                        output_config_effort = map.next_value::<SubObj>()?.effort;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                "enable_thinking" => {
                    enable_thinking = map.next_value::<MaybeOptBool>()?.0.or(enable_thinking);
                }
                "max_tokens" => meta.max_tokens = map.next_value::<MaybeNum>()?.0,
                "max_completion_tokens" => {
                    meta.max_completion_tokens = map.next_value::<MaybeNum>()?.0
                }
                "max_output_tokens" => meta.max_output_tokens = map.next_value::<MaybeNum>()?.0,
                "thinking_budget" => {
                    let n = map.next_value::<MaybeNum>()?;
                    meta.has_thinking_budget |= n.1.is_some_and(|v| v > 0);
                    if n.1.is_some() {
                        top_thinking_budget = n.1;
                    }
                }
                "thinking" => {
                    let tf = map.next_value::<ThinkingBudgetField>()?.0;
                    meta.has_thinking_budget |= tf.has_budget;
                    if thinking_effort.is_none() {
                        thinking_effort = tf.effort;
                    }
                }
                "generationConfig" | "generation_config" => {
                    let gc = map.next_value::<SubObj>()?;
                    meta.gen_max_output_tokens = gc.max_output_camel.or(meta.gen_max_output_tokens);
                    meta.gen_max_output_tokens_snake =
                        gc.max_output_snake.or(meta.gen_max_output_tokens_snake);
                    meta.has_thinking_budget |= gc.has_thinking_budget;
                    if gen_thinking_effort.is_none() {
                        gen_thinking_effort = gc.thinking_effort;
                    }
                }
                "tools" => {
                    let t = map.next_value::<ToolsSummary>()?;
                    meta.tools_len = t.len;
                    meta.gemini_tools_count = t.gemini_count;
                }
                "system" => system_text = Some(map.next_value::<TextSnippet>()?.0),
                "instructions" => {
                    if let Some(s) = map.next_value::<CowStr<'de>>()?.0
                        && !s.is_empty()
                    {
                        instructions_text = Some(s.into_owned());
                    }
                }
                "messages" => msg_texts = map.next_value::<MessagesSnippet>()?.0,
                _ => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
            }
        }
        let enable_thinking_effort = match enable_thinking {
            Some(false) => Some("off".to_string()),
            Some(true) => top_thinking_budget
                .filter(|&b| b > 0)
                .and_then(format_thinking_budget_effort)
                .or_else(|| Some("auto".to_string())),
            None => top_thinking_budget.and_then(format_thinking_budget_effort),
        };
        meta.inbound_effort = direct_effort
            .or(reasoning_obj_effort)
            .or(output_config_effort)
            .or(thinking_effort)
            .or(enable_thinking_effort)
            .or(gen_thinking_effort);
        let mut snippet = String::with_capacity(128);
        if let Some(s) = system_text.filter(|s| !s.is_empty()) {
            push_snippet(&mut snippet, &s, "\n");
        } else if let Some(inst) = instructions_text {
            push_snippet(&mut snippet, &inst, "\n");
        }
        for m in msg_texts {
            push_snippet(&mut snippet, &m, "\n");
        }
        snippet.make_ascii_lowercase();
        meta.prompt_snippet = snippet;
        Ok(meta)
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
