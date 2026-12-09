//! 插件作者 SDK（`1.0`）：用纯 Rust 编写 Core Wasm 插件（03-plugin-abi.md §5）。
//!
//! - [`abi_section!`]：写入 `zenpie:abi` 自定义段，声明实现的 world（core-wasm-abi.md §2）；
//! - [`export!`]：把 `fn(Value) -> Option<Value>` 导出为 `zenpie:plugin/<iface>@1.0.0#<fn>`（§3、§5.1）；
//! - `guest::host`：全部宿主导入的安全封装（`wasm32` 目标下可用）。
//!
//! 产出的插件声明 `abi_version = "1.0"`，需要 `zenpie` v0.3.0 及以上的宿主。
//! Track B（`rust-dylib`）不在 `1.0` 范围内（ADR-0006）。

#![deny(unsafe_code)]

use serde_json::{Value, json};

pub use serde_json;
pub use zenpie_abi::core as abi;

#[cfg(target_arch = "wasm32")]
pub mod guest;

/// SDK 标识，写进 `zenpie:abi` 段的 `sdk` 字段（仅诊断）。
pub const SDK_ID: &str = concat!("zenpie-plugin/", env!("CARGO_PKG_VERSION"));

/// WIT `plugin-error`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginError {
    /// WIT `error-code` 的 case 名（kebab-case）。
    pub code: String,
    /// 人类可读说明。
    pub message: String,
    /// 建议重试等待（毫秒）。
    pub retry_after_ms: Option<u64>,
}

impl PluginError {
    /// 任意错误码。
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            retry_after_ms: None,
        }
    }

    /// `invalid-input`
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new("invalid-input", message)
    }

    /// `internal`
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    /// `unsupported`
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }

    /// `quota-exhausted`，带重试建议。
    pub fn quota_exhausted(message: impl Into<String>, retry_after_ms: Option<u64>) -> Self {
        Self {
            retry_after_ms,
            ..Self::new("quota-exhausted", message)
        }
    }

    /// JSON 线上形态。
    pub fn to_json(&self) -> Value {
        json!({"code": self.code, "message": self.message, "retry-after-ms": self.retry_after_ms})
    }

    /// 从 JSON 线上形态解析。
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

/// 拆开 `{"ok": v}` / `{"err": e}` 信封。
pub fn unwrap_result(v: Value) -> Result<Value, PluginError> {
    match v {
        Value::Object(mut m) if m.contains_key("ok") => Ok(m.remove("ok").unwrap_or(Value::Null)),
        Value::Object(m) if m.contains_key("err") => Err(PluginError::from_json(&m["err"])),
        other => Ok(other),
    }
}

/// `Result` → WIT 返回值 JSON（`{"ok"}` / `{"err"}` 信封），供导出函数直接返回。
pub fn result(r: Result<Value, PluginError>) -> Option<Value> {
    Some(match r {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "err": e.to_json() }),
    })
}

/// 编译期拼接 `prefix + sdk + suffix` 到定长字节数组（供 `abi_section!` 写入 `zenpie:abi` 段，
/// 自动跟随 `SDK_ID` 版本号，避免每次发版手工改宏字面量）。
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

/// 当前构建目标采用的 ABI 代：默认 `1.0`（兼容存量插件），启用 `abi-1-1` 特性时为 `1.1`。
#[cfg(feature = "abi-1-1")]
pub const TARGET_ABI: &abi::AbiGeneration = &abi::CURRENT;

/// 当前构建目标采用的 ABI 代：默认 `1.0`（兼容存量插件），启用 `abi-1-1` 特性时为 `1.1`。
#[cfg(not(feature = "abi-1-1"))]
pub const TARGET_ABI: &abi::AbiGeneration = &abi::LEGACY_1_0;

/// 生成 `zenpie:abi` 段的前缀与后缀（宏内部用，也便于在原生目标上测试）。
#[cfg(feature = "abi-1-1")]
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

/// 生成 `zenpie:abi` 段的前缀与后缀（宏内部用，也便于在原生目标上测试）。
#[cfg(not(feature = "abi-1-1"))]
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

/// 声明插件实现的 world，写入 `zenpie:abi` 自定义段（core-wasm-abi.md §2）。
///
/// ```ignore
/// zenpie_plugin::abi_section!("mcp-hub-plugin", "observer-plugin");
/// ```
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

/// 把 `fn(Value) -> Option<Value>` 导出为 WIT 导出（默认 `@1.0.0#`，开启 `abi-1-1` 为 `@1.1.0#`）。
///
/// 处理函数收到参数对象（§4），返回完整 WIT 返回值 JSON；`None` 表示无返回值或已提前返回。
///
/// ```ignore
/// fn call_tool(args: Value) -> Option<Value> { zenpie_plugin::result(Ok(args)) }
/// zenpie_plugin::export!("mcp-hub", "call-tool", call_tool);
/// ```
#[cfg(feature = "abi-1-1")]
#[macro_export]
macro_rules! export {
    ($iface:literal, $function:literal, $handler:path) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[unsafe(export_name = concat!("zenpie:plugin/", $iface, "@1.1.0#", $function))]
            extern "C" fn __zenpie_export(ptr: *mut u8, len: usize) -> i64 {
                // SAFETY: 宿主按 §5.1 传入参数缓冲区。
                unsafe { $crate::guest::dispatch(ptr, len, $handler) }
            }
        };
        // 原生目标上不生成导出，但仍引用处理函数：类型检查签名，也避免「未使用」告警。
        #[cfg(not(target_arch = "wasm32"))]
        const _: fn($crate::serde_json::Value) -> Option<$crate::serde_json::Value> = $handler;
    };
}

/// 把 `fn(Value) -> Option<Value>` 导出为 WIT 导出（默认 `@1.0.0#`，开启 `abi-1-1` 为 `@1.1.0#`）。
///
/// 处理函数收到参数对象（§4），返回完整 WIT 返回值 JSON；`None` 表示无返回值或已提前返回。
///
/// ```ignore
/// fn call_tool(args: Value) -> Option<Value> { zenpie_plugin::result(Ok(args)) }
/// zenpie_plugin::export!("mcp-hub", "call-tool", call_tool);
/// ```
#[cfg(not(feature = "abi-1-1"))]
#[macro_export]
macro_rules! export {
    ($iface:literal, $function:literal, $handler:path) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[unsafe(export_name = concat!("zenpie:plugin/", $iface, "@1.0.0#", $function))]
            extern "C" fn __zenpie_export(ptr: *mut u8, len: usize) -> i64 {
                // SAFETY: 宿主按 §5.1 传入参数缓冲区。
                unsafe { $crate::guest::dispatch(ptr, len, $handler) }
            }
        };
        // 原生目标上不生成导出，但仍引用处理函数：类型检查签名，也避免「未使用」告警。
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
        assert_eq!(json["abi"], TARGET_ABI.abi);
        assert_eq!(json["wit"], TARGET_ABI.wit_package);
        assert_eq!(
            json["worlds"],
            serde_json::json!(["mcp-hub-plugin", "observer-plugin"])
        );
        assert_eq!(json["sdk"], SDK_ID);

        const P1: (&str, &str) = __abi_parts!("agent-plugin");
        const L1: usize = P1.0.len() + SDK_ID.len() + P1.1.len();
        let bytes1 = __abi_bytes::<L1>(P1.0, SDK_ID, P1.1);
        let single: Value = serde_json::from_slice(&bytes1).expect("json");
        assert_eq!(single["worlds"], serde_json::json!(["agent-plugin"]));
    }

    #[test]
    fn export_macro_version_matches_wit() {
        assert_eq!(
            TARGET_ABI.export_name("mcp-hub", "call-tool"),
            format!("zenpie:plugin/mcp-hub@{}#call-tool", TARGET_ABI.wit_version)
        );
    }

    #[test]
    fn guest_import_modules_match_the_constant_table() {
        // guest.rs 只在 wasm32 下编译，`#[link]` 属性又只能写字面量：这里按源码核对模块名。
        let src = include_str!("guest.rs");
        for g in [&abi::CURRENT, &abi::LEGACY_1_0] {
            for module in [g.host_module, g.local_probe_module, g.abi_module] {
                let needle = format!("wasm_import_module = \"{module}\"");
                assert!(src.contains(&needle), "guest.rs 缺少 {needle}");
            }
        }
        assert_eq!(src.matches("wasm_import_module").count(), 6);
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
