use std::collections::{BTreeMap, BTreeSet};

use zenpie_decl::{
    ActionSpec, ConfigSchema, FieldKind, FieldSpec, PluginUiDescribe, SelectOption, StatusTone,
    VisibleWhen,
};
use zenpie_x::is_valid_allow_host;
use zenpie_x::json::{Map, Value};

use crate::model::agent_labels::strip_prefix_ci;
use crate::model::pages::Status;

pub fn field_display_label(field: &FieldSpec) -> &str {
    let trimmed = field.label.trim();
    if trimmed.is_empty() {
        field.key.as_str()
    } else {
        trimmed
    }
}

pub fn field_required_label(field: &FieldSpec) -> String {
    let base = field_display_label(field);
    if field.required {
        format!("{base} *")
    } else {
        base.to_string()
    }
}

pub fn field_placeholder(field: &FieldSpec) -> &str {
    field.placeholder.as_deref().unwrap_or("")
}

pub fn field_description(field: &FieldSpec) -> Option<&str> {
    field
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn find_action<'a>(describe: &'a PluginUiDescribe, action_id: &str) -> Option<&'a ActionSpec> {
    describe.actions.iter().find(|a| a.id == action_id)
}

pub fn find_input<'a>(action: &'a ActionSpec, key: &str) -> Option<&'a FieldSpec> {
    action.inputs.iter().find(|f| f.key == key)
}

pub fn select_options(field: &FieldSpec) -> &[SelectOption] {
    match &field.kind {
        FieldKind::Select { options } | FieldKind::MultiSelect { options } => options.as_slice(),
        _ => &[],
    }
}

pub fn value_to_string(value: &Value, kind: &FieldKind) -> String {
    match (kind, value) {
        (FieldKind::StringList, Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        (FieldKind::JsonObject, Value::Object(_)) => {
            zenpie_x::json::to_string_pretty(value).unwrap_or_default()
        }
        (_, Value::String(s)) => s.clone(),
        (_, Value::Number(n)) => n.to_string(),
        (_, Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn normalize_single_host(raw: &str) -> Result<String, String> {
    let token = raw.trim();
    if token.is_empty() {
        return Ok(String::new());
    }
    let without_scheme = strip_prefix_ci(token, "https://")
        .or_else(|| strip_prefix_ci(token, "http://"))
        .unwrap_or(token);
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

pub fn parse_and_normalize_hosts_text(raw: &str) -> Result<Vec<String>, String> {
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

pub fn parse_string_list(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub fn status_tone_to_status(tone: StatusTone) -> Status {
    match tone {
        StatusTone::Ok => Status::Ok,
        StatusTone::Warn => Status::Warn,
        StatusTone::Error => Status::Error,
        StatusTone::Neutral | StatusTone::Unknown | _ => Status::Idle,
    }
}

pub fn is_field_visible(field: &FieldSpec, values: &Map<String, Value>) -> bool {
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

pub fn parse_integer_field(
    raw: &str,
    label: &str,
    min: &Option<i64>,
    max: &Option<i64>,
) -> Result<i64, String> {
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
    Ok(n)
}

pub fn parse_number_field(
    raw: &str,
    label: &str,
    min: &Option<f64>,
    max: &Option<f64>,
) -> Result<f64, String> {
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
    Ok(n)
}

pub fn parse_json_object_field(raw: &str, label: &str) -> Result<Value, String> {
    let parsed: Value =
        zenpie_x::json::from_str(raw).map_err(|e| format!("「{label}」JSON 格式有误：{e}"))?;
    if !parsed.is_object() {
        return Err(format!("「{label}」需要填写 JSON 对象（{{ ... }}）"));
    }
    Ok(parsed)
}

pub fn merge_schema_values(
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
                    && let Ok(parsed) = zenpie_x::json::from_str::<Value>(v.trim())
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
                    .map(|s| s.trim())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let n = parse_integer_field(raw, label, min, max)?;
                obj.insert(field.key.clone(), Value::from(n));
            }
            FieldKind::Number { min, max } => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let n = parse_number_field(raw, label, min, max)?;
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
                    .map(|s| s.trim())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let parsed = parse_json_object_field(raw, label)?;
                obj.insert(field.key.clone(), parsed);
            }
            _ => {}
        }
    }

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
