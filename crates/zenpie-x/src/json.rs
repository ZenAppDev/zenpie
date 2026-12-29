use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub type JsonError = serde_json::Error;

#[inline(never)]
fn value_to_bytes(value: &serde_json::Value) -> Result<Vec<u8>, JsonError> {
    serde_json::to_vec(value)
}

#[inline(never)]
fn bytes_to_value(bytes: &[u8]) -> Result<serde_json::Value, JsonError> {
    serde_json::from_slice(bytes)
}

#[inline(never)]
fn utf8_from_json_bytes(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_default()
}

pub fn from_slice<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T, JsonError> {
    serde_json::from_slice(bytes)
}

pub fn from_str<'de, T: Deserialize<'de>>(s: &'de str) -> Result<T, JsonError> {
    serde_json::from_slice(s.as_bytes())
}

pub fn from_value<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, JsonError> {
    let bytes = value_to_bytes(&value)?;
    serde_json::from_slice(&bytes)
}

pub fn from_value_direct<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, JsonError> {
    serde_json::from_value(value)
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, JsonError> {
    serde_json::to_vec(value)
}

pub fn to_vec_pretty<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, JsonError> {
    serde_json::to_vec_pretty(value)
}

pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String, JsonError> {
    serde_json::to_vec(value).map(utf8_from_json_bytes)
}

pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> Result<String, JsonError> {
    serde_json::to_vec_pretty(value).map(utf8_from_json_bytes)
}

pub fn to_value<T: Serialize>(value: T) -> Result<serde_json::Value, JsonError> {
    let bytes = serde_json::to_vec(&value)?;
    bytes_to_value(&bytes)
}

pub fn to_value_direct<T: Serialize>(value: T) -> Result<serde_json::Value, JsonError> {
    serde_json::to_value(value)
}
