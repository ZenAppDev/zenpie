use serde_json::Value as Json;
use thiserror::Error;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike, Value};

#[derive(Debug, Error)]
pub enum TomlEditError {
    #[error("无法解析 TOML 文档：{0}")]
    Parse(#[from] toml_edit::TomlError),
    #[error("配置键路径为空")]
    EmptyPath,
    #[error("已有键 {0} 与计划期望的类型冲突")]
    Conflict(String),
    #[error("值超出 TOML 可表示的范围")]
    InvalidValue,
}

fn to_value(json: &Json) -> Result<Value, TomlEditError> {
    Ok(match json {
        Json::String(s) => Value::from(s.as_str()),
        Json::Bool(b) => Value::from(*b),
        Json::Number(n) if n.is_f64() => {
            Value::from(n.as_f64().ok_or(TomlEditError::InvalidValue)?)
        }
        Json::Number(n) => Value::from(n.as_i64().ok_or(TomlEditError::InvalidValue)?),
        Json::Array(values) => {
            let mut array = Array::new();
            for v in values {
                array.push(to_value(v)?);
            }
            Value::Array(array)
        }
        Json::Object(fields) => {
            let mut table = InlineTable::new();
            for (key, value) in fields {
                table.insert(key, to_value(value)?);
            }
            Value::InlineTable(table)
        }
        Json::Null => return Err(TomlEditError::InvalidValue),
    })
}

fn to_item(json: &Json) -> Result<Item, TomlEditError> {
    match json {
        Json::Object(fields) => {
            let mut table = Table::new();
            table.set_implicit(false);
            for (key, value) in fields {
                table.insert(key, to_item(value)?);
            }
            Ok(Item::Table(table))
        }
        _ => Ok(Item::Value(to_value(json)?)),
    }
}

pub fn edit_toml(
    text: &str,
    keys: &[String],
    replacement: Option<&Json>,
) -> Result<String, TomlEditError> {
    let (key, parents) = keys.split_last().ok_or(TomlEditError::EmptyPath)?;
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    let crlf = content
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'));
    let mut doc: DocumentMut = content.parse()?;
    let mut table: &mut dyn TableLike = doc.as_table_mut();
    for parent in parents {
        if !table.contains_key(parent) {
            if replacement.is_none() {
                return Ok(text.into());
            }
            table.insert(parent, Item::Table(Table::new()));
        }
        table = table
            .get_mut(parent)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| TomlEditError::Conflict(parent.clone()))?;
    }
    match replacement {
        None => {
            if table.remove(key).is_none() {
                return Ok(text.into());
            }
        }
        Some(json @ Json::Object(_)) => {
            let next_item = to_item(json)?;
            if let Some(existing) = table.get_mut(key) {
                if !existing.is_table_like() {
                    return Err(TomlEditError::Conflict(key.clone()));
                }
                *existing = next_item;
            } else {
                table.insert(key, next_item);
            }
        }
        Some(json) => {
            let mut value = to_value(json)?;
            if let Some(item) = table.get_mut(key) {
                let old = item
                    .as_value_mut()
                    .ok_or_else(|| TomlEditError::Conflict(key.clone()))?;
                *value.decor_mut() = old.decor().clone();
                *old = value;
            } else {
                table.insert(key, Item::Value(value));
            }
        }
    }
    let mut rendered = doc.to_string();
    if crlf {
        rendered = rendered.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    if !content.is_empty() && !content.ends_with('\n') && rendered.ends_with('\n') {
        rendered.pop();
        if rendered.ends_with('\r') {
            rendered.pop();
        }
    }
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
    fn updates_only_the_selected_value() {
        let source = "\u{feff}# 我的配置\r\n[mcp_servers.zenpie]\r\n  url  =  \"old\"  # local\r\nkeep = true";
        let keys = ["mcp_servers".into(), "zenpie".into(), "url".into()];
        let edited = edit_toml(source, &keys, Some(&json!("new"))).expect("edit");
        assert_eq!(edited, source.replace("\"old\"", "\"new\""));
        assert_eq!(
            edit_toml(&edited, &keys, Some(&json!("new"))).expect("repeat"),
            edited
        );
    }

    #[test]
    fn constructs_tables_and_rejects_conflicting_parent() {
        let keys = ["mcp_servers".into(), "zenpie".into(), "url".into()];
        let edited = edit_toml("", &keys, Some(&json!("endpoint"))).expect("new");
        let doc: DocumentMut = edited.parse().expect("parse");
        assert_eq!(
            doc["mcp_servers"]["zenpie"]["url"].as_str(),
            Some("endpoint")
        );
        assert!(matches!(
            edit_toml("mcp_servers = true", &keys, Some(&json!(42))),
            Err(TomlEditError::Conflict(_))
        ));
        assert_eq!(
            edit_toml("# unchanged", &keys, None).expect("absent"),
            "# unchanged"
        );
    }
}
