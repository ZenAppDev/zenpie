use serde::Serialize;
use serde::de::DeserializeOwned;

pub fn from_str<T: DeserializeOwned>(input: &str) -> Result<T, String> {
    toml_edit::de::from_str(input).map_err(|e| e.to_string())
}

pub fn to_string_pretty<T: Serialize>(value: &T) -> Result<String, String> {
    toml_edit::ser::to_string_pretty(value).map_err(|e| e.to_string())
}
