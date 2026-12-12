//! `zenpie-decl 1.1` `ConfigSchema` 表单值解析、显隐条件求值与 JSON 合并校验。

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};
use zenpie_decl::{ConfigSchema, FieldKind, FieldSpec, StatusTone, VisibleWhen};

use crate::pages::Status;

use zenpie_x::is_valid_allow_host;

fn normalize_single_host(raw: &str) -> Result<String, String> {
    let token = raw.trim();
    if token.is_empty() {
        return Ok(String::new());
    }
    let without_scheme = if let Some(rest) = token
        .strip_prefix("https://")
        .or_else(|| token.strip_prefix("http://"))
        .or_else(|| token.strip_prefix("HTTPS://"))
        .or_else(|| token.strip_prefix("HTTP://"))
    {
        rest
    } else if token.len() > 8 && token[..8].eq_ignore_ascii_case("https://") {
        &token[8..]
    } else if token.len() > 7 && token[..7].eq_ignore_ascii_case("http://") {
        &token[7..]
    } else {
        token
    };
    if without_scheme.contains("://") || without_scheme.contains('@') {
        return Err(format!(
            "允许访问的域名「{token}」格式无效：请填写纯域名（例如 api.example.com），不要包含协议或账号信息"
        ));
    }
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .trim();
    let host_only = match authority.rsplit_once(':') {
        Some((h, port))
            if !h.is_empty()
                && !port.is_empty()
                && port.len() <= 5
                && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            h
        }
        _ => authority,
    };
    let normalized = host_only.trim_end_matches('.').to_ascii_lowercase();
    if !is_valid_allow_host(&normalized) {
        return Err(format!(
            "允许访问的域名「{token}」格式无效：请填写纯域名（例如 api.example.com），不要包含通配符、端口或非法字符"
        ));
    }
    Ok(normalized)
}

/// 解析并规范化 `AllowHosts` 输入（自动剥离 `http(s)://`、路径与端口；遇非法域名返回平实中文报错）。
pub(in crate::ui) fn parse_and_normalize_hosts_text(raw: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for part in raw.split(['\n', '\r', ',']) {
        for piece in part.split_whitespace() {
            let host = normalize_single_host(piece)?;
            if !host.is_empty() && !out.iter().any(|h| h == &host) {
                out.push(host);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(super) fn parse_hosts_text(raw: &str) -> Vec<String> {
    parse_and_normalize_hosts_text(raw).unwrap_or_else(|_| {
        let mut out = Vec::new();
        for part in raw.split(['\n', '\r', ',']) {
            let host = part.trim();
            if !host.is_empty() && !out.iter().any(|h| h == host) {
                out.push(host.to_string());
            }
        }
        out
    })
}

pub(super) fn parse_string_list(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub(super) fn status_tone_to_status(tone: StatusTone) -> Status {
    match tone {
        StatusTone::Ok => Status::Ok,
        StatusTone::Warn => Status::Warn,
        StatusTone::Error => Status::Error,
        StatusTone::Neutral | StatusTone::Unknown | _ => Status::Idle,
    }
}

pub(super) fn is_field_visible(field: &FieldSpec, values: &Map<String, Value>) -> bool {
    let Some(VisibleWhen {
        field: dep_key,
        equals,
    }) = &field.visible_when
    else {
        return true;
    };
    match values.get(dep_key) {
        Some(actual) => actual == equals,
        None => {
            equals.is_null()
                || equals == &Value::Bool(false)
                || equals == &Value::String(String::new())
        }
    }
}

/// 将 `ConfigSchema` 表单值合并回原 JSON 配置对象，完整保留未出现在表单中的既有键。
pub(super) fn merge_schema_values(
    base: &Value,
    schema: &ConfigSchema,
    bool_values: &BTreeMap<String, bool>,
    select_values: &BTreeMap<String, String>,
    multi_values: &BTreeMap<String, BTreeSet<String>>,
    text_values: &BTreeMap<String, String>,
) -> Result<Value, String> {
    let mut obj = base.as_object().cloned().unwrap_or_default();

    let mut preview = obj.clone();
    for field in &schema.fields {
        match &field.kind {
            FieldKind::Bool => {
                if let Some(&v) = bool_values.get(&field.key) {
                    preview.insert(field.key.clone(), Value::Bool(v));
                }
            }
            FieldKind::Select { .. } => {
                if let Some(v) = select_values.get(&field.key) {
                    preview.insert(field.key.clone(), Value::String(v.trim().to_string()));
                }
            }
            FieldKind::MultiSelect { .. } => {
                if let Some(set) = multi_values.get(&field.key) {
                    preview.insert(
                        field.key.clone(),
                        Value::Array(set.iter().cloned().map(Value::String).collect()),
                    );
                }
            }
            FieldKind::Text | FieldKind::MultilineText => {
                if let Some(v) = text_values.get(&field.key) {
                    preview.insert(field.key.clone(), Value::String(v.trim().to_string()));
                }
            }
            FieldKind::Integer { .. } => {
                if let Some(v) = text_values.get(&field.key) {
                    let trimmed = v.trim();
                    if let Ok(n) = trimmed.parse::<i64>() {
                        preview.insert(field.key.clone(), Value::from(n));
                    } else {
                        preview.insert(field.key.clone(), Value::String(trimmed.to_string()));
                    }
                }
            }
            FieldKind::Number { .. } => {
                if let Some(v) = text_values.get(&field.key) {
                    let trimmed = v.trim();
                    if let Ok(n) = trimmed.parse::<f64>()
                        && n.is_finite()
                    {
                        preview.insert(field.key.clone(), Value::from(n));
                    } else {
                        preview.insert(field.key.clone(), Value::String(trimmed.to_string()));
                    }
                }
            }
            FieldKind::StringList => {
                if let Some(v) = text_values.get(&field.key) {
                    let items = parse_string_list(v);
                    preview.insert(
                        field.key.clone(),
                        Value::Array(items.into_iter().map(Value::String).collect()),
                    );
                }
            }
            FieldKind::JsonObject => {
                if let Some(v) = text_values.get(&field.key)
                    && let Ok(parsed) = serde_json::from_str::<Value>(v.trim())
                    && parsed.is_object()
                {
                    preview.insert(field.key.clone(), parsed);
                }
            }
            _ => {}
        }
    }

    for field in &schema.fields {
        if !is_field_visible(field, &preview) {
            continue;
        }
        let label = if field.label.trim().is_empty() {
            field.key.as_str()
        } else {
            field.label.as_str()
        };
        match &field.kind {
            FieldKind::Secret { .. } | FieldKind::AllowHosts | FieldKind::Unknown => {}
            FieldKind::Bool => {
                let v = bool_values.get(&field.key).copied().unwrap_or(false);
                obj.insert(field.key.clone(), Value::Bool(v));
            }
            FieldKind::Select { .. } => {
                let v = select_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if field.required && v.is_empty() {
                    return Err(format!("请选择「{label}」"));
                }
                if !v.is_empty() {
                    obj.insert(field.key.clone(), Value::String(v));
                } else {
                    obj.remove(&field.key);
                }
            }
            FieldKind::MultiSelect { .. } => {
                let vals: Vec<Value> = multi_values
                    .get(&field.key)
                    .map(|set| set.iter().cloned().map(Value::String).collect())
                    .unwrap_or_default();
                if field.required && vals.is_empty() {
                    return Err(format!("请至少选择一项「{label}」"));
                }
                obj.insert(field.key.clone(), Value::Array(vals));
            }
            FieldKind::Text | FieldKind::MultilineText => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if field.required && raw.is_empty() {
                    return Err(format!("请填写「{label}」"));
                }
                if raw.is_empty() && !field.required {
                    obj.remove(&field.key);
                } else {
                    obj.insert(field.key.clone(), Value::String(raw));
                }
            }
            FieldKind::Integer { min, max } => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let n = raw
                    .parse::<i64>()
                    .map_err(|_| format!("「{label}」需要填写整数"))?;
                if let Some(lo) = min
                    && n < *lo
                {
                    return Err(format!("「{label}」不能小于 {lo}"));
                }
                if let Some(hi) = max
                    && n > *hi
                {
                    return Err(format!("「{label}」不能大于 {hi}"));
                }
                obj.insert(field.key.clone(), Value::from(n));
            }
            FieldKind::Number { min, max } => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let n = raw
                    .parse::<f64>()
                    .map_err(|_| format!("「{label}」需要填写数字"))?;
                if !n.is_finite() {
                    return Err(format!("「{label}」必须是有效数字"));
                }
                if let Some(lo) = min
                    && n < *lo
                {
                    return Err(format!("「{label}」不能小于 {lo}"));
                }
                if let Some(hi) = max
                    && n > *hi
                {
                    return Err(format!("「{label}」不能大于 {hi}"));
                }
                obj.insert(field.key.clone(), Value::from(n));
            }
            FieldKind::StringList => {
                let raw = text_values
                    .get(&field.key)
                    .map(String::as_str)
                    .unwrap_or_default();
                let items = parse_string_list(raw);
                if field.required && items.is_empty() {
                    return Err(format!("请至少填写一项「{label}」"));
                }
                obj.insert(
                    field.key.clone(),
                    Value::Array(items.into_iter().map(Value::String).collect()),
                );
            }
            FieldKind::JsonObject => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let parsed: Value = serde_json::from_str(&raw)
                    .map_err(|e| format!("「{label}」JSON 格式有误：{e}"))?;
                if !parsed.is_object() {
                    return Err(format!("「{label}」需要填写 JSON 对象（{{ ... }}）"));
                }
                obj.insert(field.key.clone(), parsed);
            }
            _ => {}
        }
    }

    // Clean stale empty `"sources": []` (and `{"search": {"sources": []}}`) left by older configs
    // when the form schema does not declare a `sources` field, so flat provider toggles are never shadowed.
    if !schema.fields.iter().any(|f| f.key == "sources") {
        if obj
            .get("sources")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            obj.remove("sources");
        }
        let remove_search =
            if let Some(search_obj) = obj.get_mut("search").and_then(Value::as_object_mut) {
                if search_obj
                    .get("sources")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty)
                {
                    search_obj.remove("sources");
                }
                search_obj.is_empty()
            } else {
                false
            };
        if remove_search {
            obj.remove("search");
        }
    }

    Ok(Value::Object(obj))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn parse_hosts_text_dedups_and_splits_lines_and_commas() {
        let got = parse_hosts_text(" api.a.com \n\napi.b.com, api.a.com\r\nllm.local ");
        assert_eq!(got, vec!["api.a.com", "api.b.com", "llm.local"]);
    }

    #[core::prelude::v1::test]
    fn merge_schema_values_preserves_unknown_keys_and_validates_bounds() {
        let schema = ConfigSchema {
            fields: vec![
                FieldSpec {
                    key: "retries".into(),
                    label: "重试次数".into(),
                    kind: FieldKind::Integer {
                        min: Some(0),
                        max: Some(5),
                    },
                    required: true,
                    ..Default::default()
                },
                FieldSpec {
                    key: "enabled".into(),
                    label: "启用".into(),
                    kind: FieldKind::Bool,
                    ..Default::default()
                },
                FieldSpec {
                    key: "tags".into(),
                    label: "标签".into(),
                    kind: FieldKind::StringList,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let base = serde_json::json!({ "legacy_keep": "yes" });
        let mut bools = BTreeMap::new();
        bools.insert("enabled".into(), true);
        let mut texts = BTreeMap::new();
        texts.insert("retries".into(), "3".into());
        texts.insert("tags".into(), "alpha\nbeta\n".into());

        let merged = merge_schema_values(
            &base,
            &schema,
            &bools,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &texts,
        )
        .expect("merge succeeds");
        assert_eq!(merged["legacy_keep"], "yes");
        assert_eq!(merged["retries"], 3);
        assert_eq!(merged["enabled"], true);
        assert_eq!(merged["tags"], serde_json::json!(["alpha", "beta"]));

        texts.insert("retries".into(), "9".into());
        let err = merge_schema_values(
            &base,
            &schema,
            &bools,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &texts,
        )
        .expect_err("out of bounds must fail");
        assert!(err.contains("不能大于 5"));
    }

    #[core::prelude::v1::test]
    fn normalize_hosts_strips_scheme_path_port_and_rejects_wildcards() {
        let normalized = parse_and_normalize_hosts_text(
            "https://API.Example.com/v1/search?q=1\nhttp://searx.local:8080/search, api.example.com",
        )
        .expect("valid urls normalize to hostnames");
        assert_eq!(normalized, vec!["api.example.com", "searx.local"]);

        let err = parse_and_normalize_hosts_text("*.example.com")
            .expect_err("wildcard host must fail with clear message");
        assert!(err.contains("纯域名"));
    }

    #[core::prelude::v1::test]
    fn merge_schema_values_uses_text_values_for_visible_when_and_cleans_empty_sources() {
        let schema = ConfigSchema {
            fields: vec![
                FieldSpec {
                    key: "mode".into(),
                    label: "模式".into(),
                    kind: FieldKind::Text,
                    ..Default::default()
                },
                FieldSpec {
                    key: "custom_url".into(),
                    label: "自定义地址".into(),
                    kind: FieldKind::Text,
                    visible_when: Some(VisibleWhen {
                        field: "mode".into(),
                        equals: serde_json::json!("custom"),
                    }),
                    ..Default::default()
                },
                FieldSpec {
                    key: "tavily_enabled".into(),
                    label: "启用 Tavily".into(),
                    kind: FieldKind::Bool,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let base = serde_json::json!({
            "sources": [],
            "search": { "sources": [] },
            "keep_me": 42
        });
        let mut bools = BTreeMap::new();
        bools.insert("tavily_enabled".into(), true);
        let mut texts = BTreeMap::new();
        texts.insert("mode".into(), "custom".into());
        texts.insert("custom_url".into(), "https://search.example.com".into());

        let merged = merge_schema_values(
            &base,
            &schema,
            &bools,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &texts,
        )
        .expect("merge succeeds");
        assert_eq!(merged["mode"], "custom");
        assert_eq!(
            merged["custom_url"], "https://search.example.com",
            "visible_when depending on text_values must be evaluated from draft text_values"
        );
        assert!(
            merged.get("sources").is_none(),
            "stale empty sources must be removed"
        );
        assert!(
            merged.get("search").is_none(),
            "empty search wrapper must be removed"
        );
        assert_eq!(merged["keep_me"], 42);

        // Non-empty structured sources are preserved intact.
        let base_non_empty = serde_json::json!({
            "sources": [{ "id": "tavily", "kind": "tavily", "enabled": true }]
        });
        let kept = merge_schema_values(
            &base_non_empty,
            &schema,
            &bools,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &texts,
        )
        .expect("merge preserves non-empty sources");
        assert_eq!(kept["sources"].as_array().map(Vec::len), Some(1));
    }
}
