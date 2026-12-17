#![deny(unsafe_code)]

use serde_json::{Value, json};

pub use serde_json;
pub use zenpie_abi::core as abi;

#[cfg(target_arch = "wasm32")]
pub mod guest;

#[cfg(feature = "testing")]
#[forbid(unsafe_code)]
pub mod testing;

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
        Value::Object(mut m) if m.contains_key("ok") => Ok(m.remove("ok").unwrap_or(Value::Null)),
        Value::Object(m) if m.contains_key("err") => Err(PluginError::from_json(&m["err"])),
        other => Ok(other),
    }
}

pub fn result(r: Result<Value, PluginError>) -> Option<Value> {
    Some(match r {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "err": e.to_json() }),
    })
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
                r#"{"abi":"1.0","wit":"zenpie:plugin@1.0.0","worlds":[""#,
                $first, "\""
                $(, ",\"", $rest, "\"")*,
                r#"],"sdk":""#
            ),
            r#""}"#,
        )
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __abi_parts_1_1 {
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
macro_rules! abi_section_1_1 {
    ($($world:literal),+ $(,)?) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            const PARTS: (&str, &str) = $crate::__abi_parts_1_1!($($world),+);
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
            #[unsafe(export_name = concat!("zenpie:plugin/", $iface, "@1.0.0#", $function))]
            extern "C" fn __zenpie_export(ptr: *mut u8, len: usize) -> i64 {
                unsafe { $crate::guest::dispatch(ptr, len, $handler) }
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        const _: fn($crate::serde_json::Value) -> Option<$crate::serde_json::Value> = $handler;
    };
}

#[macro_export]
macro_rules! export_1_1 {
    ($iface:literal, $function:literal, $handler:path) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[unsafe(export_name = concat!("zenpie:plugin/", $iface, "@1.1.0#", $function))]
            extern "C" fn __zenpie_export(ptr: *mut u8, len: usize) -> i64 {
                unsafe { $crate::guest::v1_1::dispatch(ptr, len, $handler) }
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        const _: fn($crate::serde_json::Value) -> Option<$crate::serde_json::Value> = $handler;
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_json_matches_the_constant_table() {
        const P2: (&str, &str) = __abi_parts!("mcp-hub-plugin", "observer-plugin");
        const L2: usize = P2.0.len() + SDK_ID.len() + P2.1.len();
        let bytes = __abi_bytes::<L2>(P2.0, SDK_ID, P2.1);
        let json: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(json["abi"], abi::LEGACY_1_0.abi);
        assert_eq!(json["wit"], abi::LEGACY_1_0.wit_package);
        assert_eq!(
            json["worlds"],
            serde_json::json!(["mcp-hub-plugin", "observer-plugin"])
        );
        assert_eq!(json["sdk"], SDK_ID);

        const P11: (&str, &str) = __abi_parts_1_1!("protocol-plugin");
        const L11: usize = P11.0.len() + SDK_ID.len() + P11.1.len();
        let bytes11 = __abi_bytes::<L11>(P11.0, SDK_ID, P11.1);
        let v11: Value = serde_json::from_slice(&bytes11).expect("json 1.1");
        assert_eq!(v11["abi"], abi::CURRENT.abi);
        assert_eq!(v11["wit"], abi::CURRENT.wit_package);
        assert_eq!(v11["worlds"], serde_json::json!(["protocol-plugin"]));
    }

    #[test]
    fn export_macro_version_matches_wit() {
        assert_eq!(
            abi::LEGACY_1_0.export_name("mcp-hub", "call-tool"),
            "zenpie:plugin/mcp-hub@1.0.0#call-tool"
        );
        assert_eq!(
            abi::CURRENT.export_name("protocol", "translate-request"),
            "zenpie:plugin/protocol@1.1.0#translate-request"
        );
    }

    #[test]
    fn guest_import_modules_match_the_constant_table() {
        let src = include_str!("guest.rs");
        for g in [&abi::CURRENT, &abi::LEGACY_1_0] {
            for module in [g.host_module, g.local_probe_module, g.abi_module] {
                let needle = format!("\"{module}\"");
                assert!(src.contains(&needle), "guest.rs 缺少 {needle}");
            }
        }
    }

    #[test]
    fn result_envelope_roundtrip() {
        let ok = result(Ok(json!(1))).expect("some");
        assert_eq!(unwrap_result(ok), Ok(json!(1)));
        let err = result(Err(PluginError::quota_exhausted("slow down", Some(1500)))).expect("some");
        let e = unwrap_result(err).expect_err("err");
        assert_eq!(e.code, "quota-exhausted");
        assert_eq!(e.retry_after_ms, Some(1500));
    }
}
