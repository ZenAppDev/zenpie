use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, TableLike, Value};
use zenpie_x::json::Value as Json;

#[derive(Debug)]
pub enum TomlEditError {
    Parse(toml_edit::TomlError),
    EmptyPath,
    Conflict(String),
    InvalidValue,
}

impl std::fmt::Display for TomlEditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parse(v0) => write!(f, "无法解析 TOML 文档：{v0}"),
            Self::EmptyPath => f.write_str("配置键路径为空"),
            Self::Conflict(v0) => write!(f, "已有键 {v0} 与计划期望的类型冲突"),
            Self::InvalidValue => f.write_str("值超出 TOML 可表示的范围"),
        }
    }
}

impl std::error::Error for TomlEditError {}

impl From<toml_edit::TomlError> for TomlEditError {
    fn from(value: toml_edit::TomlError) -> Self {
        Self::Parse(value)
    }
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
    edit_toml_batch(text, &[(keys, replacement)])
}

pub fn edit_toml_batch(
    text: &str,
    edits: &[(&[String], Option<&Json>)],
) -> Result<String, TomlEditError> {
    if edits.is_empty() {
        return Ok(text.into());
    }
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    let crlf = content
        .split_once('\n')
        .is_some_and(|(line, _)| line.ends_with('\r'));
    let mut doc: DocumentMut = content.parse()?;
    let mut changed = false;
    for &(keys, replacement) in edits {
        let (key, parents) = keys.split_last().ok_or(TomlEditError::EmptyPath)?;
        let mut table: &mut dyn TableLike = doc.as_table_mut();
        let mut missing_parent = false;
        for parent in parents {
            if !table.contains_key(parent) {
                if replacement.is_none() {
                    missing_parent = true;
                    break;
                }
                table.insert(parent, Item::Table(Table::new()));
            }
            table = table
                .get_mut(parent)
                .and_then(Item::as_table_like_mut)
                .ok_or_else(|| TomlEditError::Conflict(parent.clone()))?;
        }
        if missing_parent {
            continue;
        }
        match replacement {
            None => {
                if table.remove(key).is_some() {
                    changed = true;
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
                changed = true;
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
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(text.into());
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
