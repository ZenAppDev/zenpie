use deser::Deserialize;
use deser::Serialize;
use zenpie_abi::json::{Map, Number, Value};

pub fn from_str<T: for<'de> Deserialize<'de>>(input: &str) -> Result<T, String> {
    let doc: toml_edit::DocumentMut = input.parse().map_err(|e| format!("{e}"))?;
    let val = table_to_value(doc.as_table());
    crate::json::from_value(val).map_err(|e| e.to_string())
}

pub fn to_string_pretty<T: Serialize>(value: &T) -> Result<String, String> {
    let val = crate::json::to_value(value).map_err(|e| e.to_string())?;
    let Value::Object(map) = val else {
        return Err("TOML root must be a table".into());
    };
    let mut doc = toml_edit::DocumentMut::new();
    fill_table(doc.as_table_mut(), &map)?;
    Ok(doc.to_string())
}

fn table_to_value(table: &toml_edit::Table) -> Value {
    let mut map = Map::new();
    for (k, item) in table.iter() {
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
            for (k, v) in t.iter() {
                map.insert(k.to_string(), toml_value_to_json(v));
            }
            Value::Object(map)
        }
    }
}

fn fill_table(table: &mut toml_edit::Table, map: &Map<String, Value>) -> Result<(), String> {
    for (k, v) in map {
        if let Some(item) = json_to_item(v)? {
            table.insert(k, item);
        }
    }
    Ok(())
}

fn json_to_item(val: &Value) -> Result<Option<toml_edit::Item>, String> {
    match val {
        Value::Null => Ok(None),
        Value::Object(map) => {
            let mut table = toml_edit::Table::new();
            fill_table(&mut table, map)?;
            Ok(Some(toml_edit::Item::Table(table)))
        }
        Value::Array(arr) if !arr.is_empty() && arr.iter().all(Value::is_object) => {
            let mut tables = toml_edit::ArrayOfTables::new();
            for item in arr {
                if let Value::Object(map) = item {
                    let mut table = toml_edit::Table::new();
                    fill_table(&mut table, map)?;
                    tables.push(table);
                }
            }
            Ok(Some(toml_edit::Item::ArrayOfTables(tables)))
        }
        other => Ok(Some(toml_edit::Item::Value(json_to_toml_value(other)?))),
    }
}

fn json_to_toml_value(val: &Value) -> Result<toml_edit::Value, String> {
    match val {
        Value::Bool(b) => Ok(toml_edit::Value::from(*b)),
        Value::String(s) => Ok(toml_edit::Value::from(s.as_str())),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(toml_edit::Value::from(i))
            } else if let Some(u) = n.as_u64() {
                i64::try_from(u)
                    .map(toml_edit::Value::from)
                    .map_err(|_| format!("integer out of TOML i64 range: {u}"))
            } else if let Some(f) = n.as_f64() {
                Ok(toml_edit::Value::from(f))
            } else {
                Err("invalid number for TOML".into())
            }
        }
        Value::Array(arr) => {
            let mut out = toml_edit::Array::new();
            for item in arr {
                if !item.is_null() {
                    out.push(json_to_toml_value(item)?);
                }
            }
            Ok(toml_edit::Value::Array(out))
        }
        Value::Object(map) => {
            let mut inline = toml_edit::InlineTable::new();
            for (k, v) in map {
                if !v.is_null() {
                    inline.insert(k, json_to_toml_value(v)?);
                }
            }
            Ok(toml_edit::Value::InlineTable(inline))
        }
        Value::Null => Err("TOML does not support null values".into()),
    }
}
