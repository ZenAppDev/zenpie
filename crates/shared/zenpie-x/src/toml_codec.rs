use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::json::{Map, Number, Value};

pub fn from_str<T: DeserializeOwned>(input: &str) -> Result<T, String> {
    toml_edit::de::from_str(input).map_err(|e| e.to_string())
}

pub fn to_string_pretty<T: Serialize>(value: &T) -> Result<String, String> {
    toml_edit::ser::to_string_pretty(value).map_err(|e| e.to_string())
}

pub fn parse_value(input: &str) -> Result<Value, String> {
    let doc: toml_edit::DocumentMut = input.parse().map_err(|e| format!("{e}"))?;
    Ok(table_to_value(doc.as_table()))
}

fn table_to_value(table: &toml_edit::Table) -> Value {
    let mut map = Map::new();
    for (k, item) in table {
        if let Some(v) = item_to_value(item) {
            map.insert(k.to_string(), v);
        }
    }
    Value::Object(map)
}

fn item_to_value(item: &toml_edit::Item) -> Option<Value> {
    match item {
        toml_edit::Item::None => None,
        toml_edit::Item::Value(v) => Some(toml_value_to_json(v)),
        toml_edit::Item::Table(t) => Some(table_to_value(t)),
        toml_edit::Item::ArrayOfTables(arr) => {
            Some(Value::Array(arr.iter().map(table_to_value).collect()))
        }
    }
}

fn toml_value_to_json(val: &toml_edit::Value) -> Value {
    match val {
        toml_edit::Value::String(s) => Value::String(s.value().clone()),
        toml_edit::Value::Integer(i) => Value::Number(Number::from(*i.value())),
        toml_edit::Value::Float(f) => {
            Number::from_f64(*f.value()).map_or(Value::Null, Value::Number)
        }
        toml_edit::Value::Boolean(b) => Value::Bool(*b.value()),
        toml_edit::Value::Datetime(d) => Value::String(d.value().to_string()),
        toml_edit::Value::Array(arr) => Value::Array(arr.iter().map(toml_value_to_json).collect()),
        toml_edit::Value::InlineTable(t) => {
            let mut map = Map::new();
            for (k, v) in t {
                map.insert(k.to_string(), toml_value_to_json(v));
            }
            Value::Object(map)
        }
    }
}
