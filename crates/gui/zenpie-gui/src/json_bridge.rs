//! Lightweight conversion bridge between `zenpie_abi::json::Value` (`deser`) and
//! `serde_json::Value` (Tauri IPC boundary).

use serde_json::{Map as SerdeMap, Number as SerdeNumber, Value as SerdeValue};
use zenpie_abi::json::{Map as AbiMap, Number as AbiNumber, Value as AbiValue};

pub fn abi_to_serde(value: &AbiValue) -> SerdeValue {
    match value {
        AbiValue::Null => SerdeValue::Null,
        AbiValue::Bool(b) => SerdeValue::Bool(*b),
        AbiValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                SerdeValue::Number(SerdeNumber::from(i))
            } else if let Some(u) = n.as_u64() {
                SerdeValue::Number(SerdeNumber::from(u))
            } else if let Some(f) = n.as_f64().and_then(SerdeNumber::from_f64) {
                SerdeValue::Number(f)
            } else {
                SerdeValue::Null
            }
        }
        AbiValue::String(s) => SerdeValue::String(s.clone()),
        AbiValue::Array(items) => SerdeValue::Array(items.iter().map(abi_to_serde).collect()),
        AbiValue::Object(map) => {
            let mut out = SerdeMap::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), abi_to_serde(v));
            }
            SerdeValue::Object(out)
        }
    }
}

pub fn serde_to_abi(value: &SerdeValue) -> AbiValue {
    match value {
        SerdeValue::Null => AbiValue::Null,
        SerdeValue::Bool(b) => AbiValue::Bool(*b),
        SerdeValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                AbiValue::Number(AbiNumber::from(i))
            } else if let Some(u) = n.as_u64() {
                AbiValue::Number(AbiNumber::from(u))
            } else if let Some(f) = n.as_f64().and_then(AbiNumber::from_f64) {
                AbiValue::Number(f)
            } else {
                AbiValue::Null
            }
        }
        SerdeValue::String(s) => AbiValue::String(s.clone()),
        SerdeValue::Array(items) => AbiValue::Array(items.iter().map(serde_to_abi).collect()),
        SerdeValue::Object(map) => {
            let mut out = AbiMap::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), serde_to_abi(v));
            }
            AbiValue::Object(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_nested_json_values() {
        let serde_val = serde_json::json!({
            "str": "hello",
            "int": -42,
            "uint": 99,
            "float": 3.5,
            "bool": true,
            "null": null,
            "arr": [1, "two", {"nested": false}]
        });
        let abi_val = serde_to_abi(&serde_val);
        let back = abi_to_serde(&abi_val);
        assert_eq!(back, serde_val);
    }
}
