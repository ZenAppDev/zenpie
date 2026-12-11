use jsonc_parser::ParseOptions;
use jsonc_parser::cst::{CstInputValue, CstObject, CstObjectProp, CstRootNode};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum JsoncEditError {
    #[error("无法解析 JSONC 配置：{0}")]
    Parse(String),
    #[error("配置键路径为空")]
    EmptyPath,
    #[error("预期 {0} 为对象")]
    ExpectedObject(String),
    #[error("配置中存在重复键 {0}")]
    DuplicateKey(String),
}

fn input(v: &Value) -> CstInputValue {
    match v {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => (*b).into(),
        Value::String(s) => s.clone().into(),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::Array(a) => CstInputValue::Array(a.iter().map(input).collect()),
        Value::Object(o) => {
            CstInputValue::Object(o.iter().map(|(k, v)| (k.clone(), input(v))).collect())
        }
    }
}

fn property(object: &CstObject, key: &str) -> Result<Option<CstObjectProp>, JsoncEditError> {
    let mut matches = object
        .properties()
        .into_iter()
        .filter(|p| p.decoded_name().as_deref() == Some(key));
    let first = matches.next();
    if matches.next().is_some() {
        return Err(JsoncEditError::DuplicateKey(key.into()));
    }
    Ok(first)
}

/// 设置或删除一个 JSONC 键。使用语法树保留目标值周围的注释和空白。
pub fn edit_jsonc(
    text: &str,
    keys: &[String],
    replacement: Option<&Value>,
) -> Result<String, JsoncEditError> {
    let (key, parents) = keys.split_last().ok_or(JsoncEditError::EmptyPath)?;
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    let options = ParseOptions {
        allow_missing_commas: false,
        allow_loose_object_property_names: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
        ..Default::default()
    };
    let root =
        CstRootNode::parse(content, &options).map_err(|e| JsoncEditError::Parse(e.to_string()))?;
    if root.value().is_none() && replacement.is_none() {
        return Ok(text.into());
    }
    let mut object = root
        .object_value_or_create()
        .ok_or_else(|| JsoncEditError::ExpectedObject("根节点".into()))?;
    for parent in parents {
        if property(&object, parent)?.is_none() && replacement.is_none() {
            return Ok(text.into());
        }
        object = object
            .object_value_or_create(parent)
            .ok_or_else(|| JsoncEditError::ExpectedObject(parent.clone()))?;
    }
    match (property(&object, key)?, replacement) {
        (None, None) => return Ok(text.into()),
        (Some(p), None) => p.remove(),
        (Some(p), Some(v)) => p.set_value(input(v)),
        (None, Some(v)) => {
            object.append(key, input(v));
        }
    }
    let mut rendered = root.to_string();
    if content.len() != text.len() {
        rendered.insert(0, '\u{feff}');
    }
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_neighboring_bytes() {
        let text = "\u{feff}{\r\n\t// handwritten\r\n\t\"model\": { \"url\": \"old\", }, /* local */\r\n}\r\n";
        let keys = ["model".into(), "url".into()];
        assert_eq!(
            edit_jsonc(text, &keys, Some(&json!("new"))).expect("replace"),
            text.replace("\"old\"", "\"new\"")
        );
        assert!(matches!(
            edit_jsonc(r#"{"model":{},"model":{}}"#, &keys, None),
            Err(JsoncEditError::DuplicateKey(_))
        ));
        assert!(matches!(
            edit_jsonc(r#"{"model":1}"#, &keys, Some(&json!(42))),
            Err(JsoncEditError::ExpectedObject(_))
        ));
    }

    #[test]
    fn inserts_and_removes_nested_properties() {
        let keys = ["models".into(), "zenpie".into()];
        let value = json!({"hosts": ["localhost"], "enabled": true});
        let result = edit_jsonc("", &keys, Some(&value)).expect("create");
        let parsed: Value = serde_json::from_str(&result).expect("valid JSON");
        assert_eq!(parsed["models"]["zenpie"], value);
        let removed = edit_jsonc(&result, &keys, None).expect("remove");
        let parsed: Value = serde_json::from_str(&removed).expect("valid JSON");
        assert_eq!(parsed, json!({"models": {}}));
    }
}
