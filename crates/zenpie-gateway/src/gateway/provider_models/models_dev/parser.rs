//! `models.dev/api.json` 零 DOM 流式强类型反序列化器。
//!
//! 直接从原始 HTTP 字节流解析出紧凑的 `ParsedModelsDevCatalog`：
//! - 未知字段使用 `serde::de::IgnoredAny` 就地跳过，完全避免构造数十 MB 的 `serde_json::Value` 树；
//! - 对上游偶发的字段类型漂移（`null` / 字符串 / 浮点）宽容降级，绝不因单条脏数据导致整份目录刷新失败。

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use zenpie_api::ProviderModelLimit;

use super::super::reasoning::normalize_effort_list;
use super::{ModelsDevReasoning, ParsedModelsDevCatalog};

macro_rules! ignore_other_types {
    ($default:expr, $($kind:ident),* $(,)?) => {
        $(
            ignore_other_types!(@one $default, $kind);
        )*
    };
    (@one $default:expr, bool) => {
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> { Ok($default) }
    };
    (@one $default:expr, i64) => {
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> { Ok($default) }
    };
    (@one $default:expr, u64) => {
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> { Ok($default) }
    };
    (@one $default:expr, f64) => {
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> { Ok($default) }
    };
    (@one $default:expr, str) => {
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> { Ok($default) }
    };
    (@one $default:expr, unit) => {
        fn visit_none<E>(self) -> Result<Self::Value, E> { Ok($default) }
        fn visit_unit<E>(self) -> Result<Self::Value, E> { Ok($default) }
    };
    (@one $default:expr, seq) => {
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok($default)
        }
    };
    (@one $default:expr, map) => {
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok($default)
        }
    };
}

struct OptU64(Option<u64>);

impl<'de> Deserialize<'de> for OptU64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptU64;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional integer")
            }
            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(OptU64(Some(v)))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
                Ok(OptU64(u64::try_from(v).ok()))
            }
            ignore_other_types!(OptU64(None), f64, bool, str, unit, seq, map);
        }
        deserializer.deserialize_any(V)
    }
}

struct OptBool(Option<bool>);

impl<'de> Deserialize<'de> for OptBool {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptBool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional bool")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(OptBool(Some(v)))
            }
            ignore_other_types!(OptBool(None), i64, u64, f64, str, unit, seq, map);
        }
        deserializer.deserialize_any(V)
    }
}

struct OptString(Option<String>);

impl<'de> Deserialize<'de> for OptString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptString;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional string")
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptString(Some(v.to_string())))
            }
            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptString(Some(v)))
            }
            ignore_other_types!(OptString(None), bool, i64, u64, f64, unit, seq, map);
        }
        deserializer.deserialize_any(V)
    }
}

struct OptStringVec(Vec<String>);

impl<'de> Deserialize<'de> for OptStringVec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptStringVec;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional string array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(item) = seq.next_element::<OptString>()? {
                    if let Some(s) = item.0 {
                        out.push(s);
                    }
                }
                Ok(OptStringVec(out))
            }
            ignore_other_types!(
                OptStringVec(Vec::new()),
                bool,
                i64,
                u64,
                f64,
                str,
                unit,
                map
            );
        }
        deserializer.deserialize_any(V)
    }
}

struct ParsedLimitField(Option<ProviderModelLimit>);

impl<'de> Deserialize<'de> for ParsedLimitField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ParsedLimitField;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional limit object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut context = None;
                let mut raw_out = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "context" => context = map.next_value::<OptU64>()?.0.filter(|&v| v > 0),
                        "output" => raw_out = map.next_value::<OptU64>()?.0.filter(|&v| v > 0),
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                let output = raw_out.map(|o| context.map_or(o, |c| o.min(c)));
                Ok(ParsedLimitField(
                    (context.is_some() || output.is_some())
                        .then_some(ProviderModelLimit { context, output }),
                ))
            }
            ignore_other_types!(ParsedLimitField(None), bool, i64, u64, f64, str, unit, seq);
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct RawReasoningOption {
    kind: Option<String>,
    values: Vec<String>,
}

impl<'de> Deserialize<'de> for RawReasoningOption {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawReasoningOption;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("reasoning option object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = RawReasoningOption::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "type" => out.kind = map.next_value::<OptString>()?.0,
                        "values" => out.values = map.next_value::<OptStringVec>()?.0,
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }
            ignore_other_types!(
                RawReasoningOption::default(),
                bool,
                i64,
                u64,
                f64,
                str,
                unit,
                seq
            );
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct OptReasoningOptions(Vec<RawReasoningOption>);

impl<'de> Deserialize<'de> for OptReasoningOptions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OptReasoningOptions;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional reasoning_options array")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(item) = seq.next_element::<RawReasoningOption>()? {
                    out.push(item);
                }
                Ok(OptReasoningOptions(out))
            }
            ignore_other_types!(
                OptReasoningOptions::default(),
                bool,
                i64,
                u64,
                f64,
                str,
                unit,
                map
            );
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct StreamedModelEntry {
    id: Option<String>,
    limit: Option<ProviderModelLimit>,
    reasoning: Option<bool>,
    reasoning_options: Vec<RawReasoningOption>,
}

impl<'de> Deserialize<'de> for StreamedModelEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StreamedModelEntry;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("model object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = StreamedModelEntry::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "id" => out.id = map.next_value::<OptString>()?.0,
                        "limit" => out.limit = map.next_value::<ParsedLimitField>()?.0,
                        "reasoning" => out.reasoning = map.next_value::<OptBool>()?.0,
                        "reasoning_options" => {
                            out.reasoning_options = map.next_value::<OptReasoningOptions>()?.0;
                        }
                        _ => {
                            let _ = map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }
            ignore_other_types!(
                StreamedModelEntry::default(),
                bool,
                i64,
                u64,
                f64,
                str,
                unit,
                seq
            );
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct StreamedProviderModels {
    reasoning: BTreeMap<String, ModelsDevReasoning>,
    limits: BTreeMap<String, ProviderModelLimit>,
}

impl<'de> Deserialize<'de> for StreamedProviderModels {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StreamedProviderModels;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("provider models map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = StreamedProviderModels::default();
                while let Some((model_key, model)) =
                    map.next_entry::<String, StreamedModelEntry>()?
                {
                    let key_lower = model_key.trim().to_ascii_lowercase();
                    let id_lower = model
                        .id
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty());
                    if let Some(lim) = model.limit {
                        if !key_lower.is_empty() {
                            out.limits.insert(key_lower.clone(), lim.clone());
                        }
                        if let Some(ref id_l) = id_lower
                            && id_l != &key_lower
                        {
                            out.limits.insert(id_l.clone(), lim);
                        }
                    }
                    let Some(reasoning) = model.reasoning else {
                        continue;
                    };
                    let entry = classify_reasoning(reasoning, model.reasoning_options);
                    if !key_lower.is_empty() {
                        out.reasoning.insert(key_lower.clone(), entry.clone());
                    }
                    if let Some(id_l) = id_lower
                        && id_l != key_lower
                    {
                        out.reasoning.insert(id_l, entry);
                    }
                }
                Ok(out)
            }
            ignore_other_types!(
                StreamedProviderModels::default(),
                bool,
                i64,
                u64,
                f64,
                str,
                unit,
                seq
            );
        }
        deserializer.deserialize_any(V)
    }
}

fn classify_reasoning(reasoning: bool, options: Vec<RawReasoningOption>) -> ModelsDevReasoning {
    if !reasoning {
        return ModelsDevReasoning::Disabled;
    }
    let mut effort_values: Vec<String> = Vec::new();
    let mut has_toggle = false;
    let mut has_budget = false;
    for opt in options {
        match opt.kind.as_deref() {
            Some("effort") => {
                let norm = normalize_effort_list(&opt.values);
                if !norm.is_empty() {
                    effort_values = norm;
                }
            }
            Some("toggle") => has_toggle = true,
            Some("budget") => has_budget = true,
            _ => {}
        }
    }
    if !effort_values.is_empty() {
        ModelsDevReasoning::Effort {
            values: effort_values,
        }
    } else if has_budget {
        ModelsDevReasoning::BudgetOnly { toggle: has_toggle }
    } else if has_toggle {
        ModelsDevReasoning::ToggleOnly
    } else {
        ModelsDevReasoning::Levelless
    }
}

#[derive(Default)]
struct StreamedProviderEntry {
    models: StreamedProviderModels,
}

impl<'de> Deserialize<'de> for StreamedProviderEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = StreamedProviderEntry;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("provider object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut models = StreamedProviderModels::default();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "models" {
                        models = map.next_value::<StreamedProviderModels>()?;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(StreamedProviderEntry { models })
            }
            ignore_other_types!(
                StreamedProviderEntry::default(),
                bool,
                i64,
                u64,
                f64,
                str,
                unit,
                seq
            );
        }
        deserializer.deserialize_any(V)
    }
}

impl<'de> Deserialize<'de> for ParsedModelsDevCatalog {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = ParsedModelsDevCatalog;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("models.dev root catalog object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = ParsedModelsDevCatalog::default();
                while let Some((prov_key, prov)) =
                    map.next_entry::<String, StreamedProviderEntry>()?
                {
                    let prov_norm = prov_key.trim().to_ascii_lowercase();
                    if !prov.models.reasoning.is_empty() {
                        out.providers
                            .insert(prov_norm.clone(), prov.models.reasoning);
                    }
                    if !prov.models.limits.is_empty() {
                        out.limits.insert(prov_norm, prov.models.limits);
                    }
                }
                Ok(out)
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ParsedModelsDevCatalog::default())
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ParsedModelsDevCatalog::default())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(ParsedModelsDevCatalog::default())
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// 直接从原始 JSON 字节流式强类型反序列化 `models.dev/api.json`，跳过 `serde_json::Value` 整棵 DOM。
pub(super) fn parse_models_dev_catalog_slice(
    bytes: &[u8],
) -> Result<ParsedModelsDevCatalog, serde_json::Error> {
    serde_json::from_slice(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_models_dev_slice_ignoring_unknown_and_malformed_fields() {
        let raw = br#"{
            "openai": {
                "name": "OpenAI",
                "npm": "@ai-sdk/openai",
                "extra_nested": {"a": [1, 2, 3]},
                "models": {
                    "gpt-5.4": {
                        "id": "gpt-5.4",
                        "name": "GPT-5.4",
                        "cost": {"input": 5.0, "output": 15.0},
                        "limit": {"context": 200000, "output": 999999, "extra": true},
                        "reasoning": true,
                        "reasoning_options": [
                            {"type": "effort", "values": ["low", 123, "high", "xhigh"]},
                            {"type": "unknown", "values": null}
                        ]
                    },
                    "bad-types": {
                        "id": 42,
                        "limit": {"context": "invalid", "output": 4096},
                        "reasoning": "yes",
                        "reasoning_options": "not-an-array"
                    }
                }
            },
            "anthropic": {
                "models": {
                    "claude-sonnet-4": {
                        "id": "claude-sonnet-4-alias",
                        "limit": {"context": 200000, "output": 64000},
                        "reasoning": true,
                        "reasoning_options": [{"type": "budget"}, {"type": "toggle"}]
                    },
                    "claude-instant": {
                        "reasoning": false
                    }
                }
            },
            "malformed_provider": "ignored"
        }"#;

        let parsed = parse_models_dev_catalog_slice(raw).expect("stream parse");
        assert_eq!(
            parsed.providers["openai"]["gpt-5.4"],
            ModelsDevReasoning::Effort {
                values: vec!["low".into(), "high".into(), "xhigh".into()]
            }
        );
        // output clamped to context (999999 -> 200000)
        assert_eq!(
            parsed.limits["openai"]["gpt-5.4"],
            ProviderModelLimit {
                context: Some(200_000),
                output: Some(200_000),
            }
        );
        // bad-types still extracted valid numeric output while ignoring non-bool reasoning
        assert_eq!(
            parsed.limits["openai"]["bad-types"],
            ProviderModelLimit {
                context: None,
                output: Some(4096),
            }
        );
        assert!(!parsed.providers["openai"].contains_key("bad-types"));
        assert_eq!(
            parsed.providers["anthropic"]["claude-sonnet-4"],
            ModelsDevReasoning::BudgetOnly { toggle: true }
        );
        assert_eq!(
            parsed.providers["anthropic"]["claude-sonnet-4-alias"],
            ModelsDevReasoning::BudgetOnly { toggle: true }
        );
        assert_eq!(
            parsed.providers["anthropic"]["claude-instant"],
            ModelsDevReasoning::Disabled
        );
    }
}
