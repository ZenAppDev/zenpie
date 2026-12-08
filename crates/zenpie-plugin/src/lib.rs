//! 插件作者 SDK：一套纯 Rust 源码双端编译 Wasm 与原生动态库（03-plugin-abi.md §5）。
//!
//! M0 已落地 **Wasm 端（Track A）最小 SDK**：
//!
//! - [`abi_section!`]：写入 `zenpie:abi` 自定义段，声明实现的 world（core-wasm-abi.md §2）；
//! - [`export!`]：把 `fn(Value) -> Option<Value>` 导出为 `zenpie:plugin/<iface>@0.1.0#<fn>`（§3、§5.1）；
//! - `guest::host`：全部宿主导入的安全封装（`wasm32` 目标下可用）。
//!
//! 基于 trait 的异步作者 API（`McpHubPlugin` / `AgentPlugin` …）与 Track B（`rust-dylib`）
//! 胶水按 01-architecture.md §10 在 M3 定版。

#![deny(unsafe_code)]

use serde_json::{Value, json};

pub use serde_json;
pub use zenpie_abi::core as abi;

#[cfg(target_arch = "wasm32")]
pub mod guest;

/// SDK 标识，写进 `zenpie:abi` 段的 `sdk` 字段（仅诊断）。
pub const SDK_ID: &str = concat!("zenpie-plugin/", env!("CARGO_PKG_VERSION"));

/// WIT `plugin-error`。
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// 生成 `zenpie:abi` 段的 JSON 字面量（宏内部用，也便于在原生目标上测试）。
#[doc(hidden)]
#[macro_export]
macro_rules! __abi_json {
    ($first:literal $(, $rest:literal)* $(,)?) => {
        concat!(
            r#"{"abi":"0.1","wit":"zenpie:plugin@0.1.0","worlds":[""#,
            $first, "\""
            $(, ",\"", $rest, "\"")*,
            r#"],"sdk":"zenpie-plugin/0.0.0"}"#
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
            const JSON: &str = $crate::__abi_json!($($world),+);
            #[unsafe(link_section = "zenpie:abi")]
            #[used]
            static ZENPIE_ABI: [u8; JSON.len()] = {
                let src = JSON.as_bytes();
                let mut out = [0u8; JSON.len()];
                let mut i = 0;
                while i < src.len() {
                    out[i] = src[i];
                    i += 1;
                }
                out
            };
        };
    };
}

/// 把 `fn(Value) -> Option<Value>` 导出为 WIT 导出 `zenpie:plugin/<iface>@0.1.0#<function>`。
///
/// 处理函数收到参数对象（§4），返回完整 WIT 返回值 JSON；`None` 表示无返回值或已提前返回。
///
/// ```ignore
/// fn call_tool(args: Value) -> Option<Value> { zenpie_plugin::result(Ok(args)) }
/// zenpie_plugin::export!("mcp-hub", "call-tool", call_tool);
/// ```
#[macro_export]
macro_rules! export {
    ($iface:literal, $function:literal, $handler:path) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            #[unsafe(export_name = concat!("zenpie:plugin/", $iface, "@0.1.0#", $function))]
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
        let json: Value =
            serde_json::from_str(__abi_json!("mcp-hub-plugin", "observer-plugin")).expect("json");
        assert_eq!(json["abi"], abi::ABI_VERSION);
        assert_eq!(json["wit"], abi::WIT_PACKAGE);
        assert_eq!(
            json["worlds"],
            serde_json::json!(["mcp-hub-plugin", "observer-plugin"])
        );
        assert_eq!(
            json["sdk"], SDK_ID,
            "宏里写死的 SDK 版本要随 crate 版本更新"
        );
        let single: Value = serde_json::from_str(__abi_json!("agent-plugin")).expect("json");
        assert_eq!(single["worlds"], serde_json::json!(["agent-plugin"]));
    }

    #[test]
    fn export_macro_version_matches_wit() {
        // export! 宏里写死了 "@0.1.0#"
        assert_eq!(abi::WIT_VERSION, "0.1.0");
        assert_eq!(
            abi::export_name("mcp-hub", "call-tool"),
            concat!("zenpie:plugin/", "mcp-hub", "@0.1.0#", "call-tool")
        );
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
