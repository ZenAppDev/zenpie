#![deny(unsafe_code)]

use zenpie_abi::json::{Map, Value, json};

pub use zenpie_abi::core as abi;
pub use zenpie_abi::json as json_abi;

#[cfg(target_arch = "wasm32")]
pub mod guest;

pub const SDK_ID: &str = concat!("zenpie-plugin/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginError {
    pub code: String,
    pub message: String,
    pub retry_after_ms: Option<u64>,
}

impl PluginError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            retry_after_ms: None,
        }
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid-input", message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }

    pub fn quota_exhausted(message: impl Into<String>, retry_after_ms: Option<u64>) -> Self {
        Self {
            retry_after_ms,
            ..Self::new("quota-exhausted", message)
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"code": self.code, "message": self.message, "retry-after-ms": self.retry_after_ms})
    }

    pub fn from_json(v: &Value) -> Self {
        Self {
            code: v
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("internal")
                .to_string(),
            message: v
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| v.to_string(), str::to_string),
            retry_after_ms: v.get("retry-after-ms").and_then(Value::as_u64),
        }
    }
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for PluginError {}

pub fn unwrap_result(v: Value) -> Result<Value, PluginError> {
    match v {
        Value::Object(mut m) => {
            if let Some(ok) = m.remove("ok") {
                Ok(ok)
            } else if let Some(err) = m.get("err") {
                Err(PluginError::from_json(err))
            } else {
                Ok(Value::Object(m))
            }
        }
        other => Ok(other),
    }
}

pub fn result(r: Result<Value, PluginError>) -> Option<Value> {
    let mut map = Map::new();
    match r {
        Ok(v) => {
            map.insert("ok".into(), v);
        }
        Err(e) => {
            map.insert("err".into(), e.to_json());
        }
    }
    Some(Value::Object(map))
}

#[doc(hidden)]
pub const fn __abi_bytes<const N: usize>(prefix: &str, sdk: &str, suffix: &str) -> [u8; N] {
    let mut out = [0u8; N];
    let mut idx = 0;
    let parts = [prefix.as_bytes(), sdk.as_bytes(), suffix.as_bytes()];
    let mut p = 0;
    while p < parts.len() {
        let src = parts[p];
        let mut i = 0;
        while i < src.len() {
            out[idx] = src[i];
            idx += 1;
            i += 1;
        }
        p += 1;
    }
    out
}

#[doc(hidden)]
#[macro_export]
macro_rules! __abi_parts {
    ($first:literal $(, $rest:literal)* $(,)?) => {
        (
            concat!(
                r#"{"abi":"1.1","wit":"zenpie:plugin@1.1.0","worlds":[""#,
                $first, "\""
                $(, ",\"", $rest, "\"")*,
                r#"],"sdk":""#
            ),
            r#""}"#,
        )
    };
}

#[macro_export]
macro_rules! abi_section {
    ($($world:literal),+ $(,)?) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            const PARTS: (&str, &str) = $crate::__abi_parts!($($world),+);
            const LEN: usize = PARTS.0.len() + $crate::SDK_ID.len() + PARTS.1.len();
            #[unsafe(link_section = "zenpie:abi")]
            #[used]
            static ZENPIE_ABI: [u8; LEN] =
                $crate::__abi_bytes::<LEN>(PARTS.0, $crate::SDK_ID, PARTS.1);
        };
    };
}

#[macro_export]
macro_rules! export {
    ($iface:literal, $function:literal, $handler:path) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[unsafe(export_name = concat!("zenpie:plugin/", $iface, "@1.1.0#", $function))]
            extern "C" fn __zenpie_export(ptr: *mut u8, len: usize) -> i64 {
                unsafe { $crate::guest::dispatch(ptr, len, $handler) }
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        const _: fn($crate::json_abi::Value) -> Option<$crate::json_abi::Value> = $handler;
    };
}
