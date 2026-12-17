use thiserror::Error;

use crate::Slot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    NeedsReauth,
    QuotaExhausted,
    Refused,
    DeviceUnavailable,
    StateMismatch,
    AuthExpired,
    InvalidInput,
    Unauthorized,
    CapabilityDenied,
    Timeout,
    Unsupported,
    Internal,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 12] = [
        ErrorCode::NeedsReauth,
        ErrorCode::QuotaExhausted,
        ErrorCode::Refused,
        ErrorCode::DeviceUnavailable,
        ErrorCode::StateMismatch,
        ErrorCode::AuthExpired,
        ErrorCode::InvalidInput,
        ErrorCode::Unauthorized,
        ErrorCode::CapabilityDenied,
        ErrorCode::Timeout,
        ErrorCode::Unsupported,
        ErrorCode::Internal,
    ];

    pub fn from_wit(name: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|c| c.as_wit() == name)
            .unwrap_or(ErrorCode::Internal)
    }

    pub const fn as_wit(self) -> &'static str {
        match self {
            ErrorCode::NeedsReauth => "needs-reauth",
            ErrorCode::QuotaExhausted => "quota-exhausted",
            ErrorCode::Refused => "refused",
            ErrorCode::DeviceUnavailable => "device-unavailable",
            ErrorCode::StateMismatch => "state-mismatch",
            ErrorCode::AuthExpired => "auth-expired",
            ErrorCode::InvalidInput => "invalid-input",
            ErrorCode::Unauthorized => "unauthorized",
            ErrorCode::CapabilityDenied => "capability-denied",
            ErrorCode::Timeout => "timeout",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::Internal => "internal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("[{}] {message}", .code.as_wit())]
pub struct PluginError {
    pub code: ErrorCode,
    pub message: String,
    pub retry_after_ms: Option<u64>,
}

impl PluginError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retry_after_ms: None,
        }
    }

    pub fn capability_denied(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::CapabilityDenied, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }

    pub fn to_wire(&self) -> serde_json::Value {
        serde_json::json!({
            "code": self.code.as_wit(),
            "message": self.message,
            "retry-after-ms": self.retry_after_ms,
        })
    }

    pub fn from_wire(value: &serde_json::Value) -> Self {
        let code = value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map_or(ErrorCode::Internal, ErrorCode::from_wit);
        let message = value
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map_or_else(|| value.to_string(), str::to_string);
        let retry_after_ms = value
            .get("retry-after-ms")
            .and_then(serde_json::Value::as_u64);
        Self {
            code,
            message,
            retry_after_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum BusError {
    #[error("插件 `{caller}` 未在 use_slots 中声明槽位 `{}`", .slot.as_str())]
    CapabilityDenied { caller: String, slot: Slot },
    #[error("未知槽位 `{0}`")]
    UnknownSlot(String),
    #[error("槽位 `{}` 是多例槽位，总线暂不支持寻址", .0.as_str())]
    MultiSlotNotRoutable(Slot),
    #[error("槽位 `{}` 当前没有启用的插件", .0.as_str())]
    NoActivePlugin(Slot),
    #[error("槽位 `{}` 下插件 `{plugin_id}` 当前未启用", .slot.as_str())]
    PluginNotActive { slot: Slot, plugin_id: String },
    #[error("检测到总线调用环路：{}", .path.join(" -> "))]
    CycleDetected { path: Vec<String> },
    #[error("总线调用超过最大跳数 {max}")]
    MaxHopsExceeded { max: usize },
    #[error("总线调用超时")]
    Timeout,
    #[error("插件 `{plugin}` 实例化失败：{source}")]
    InstantiateFailed { plugin: String, source: PluginError },
    #[error(transparent)]
    Plugin(#[from] PluginError),
}

impl BusError {
    pub const fn code(&self) -> ErrorCode {
        match self {
            BusError::CapabilityDenied { .. } => ErrorCode::CapabilityDenied,
            BusError::UnknownSlot(_)
            | BusError::CycleDetected { .. }
            | BusError::MaxHopsExceeded { .. } => ErrorCode::InvalidInput,
            BusError::MultiSlotNotRoutable(_)
            | BusError::NoActivePlugin(_)
            | BusError::PluginNotActive { .. } => ErrorCode::Unsupported,
            BusError::Timeout => ErrorCode::Timeout,
            BusError::InstantiateFailed { .. } => ErrorCode::Internal,
            BusError::Plugin(e) => e.code,
        }
    }

    pub fn into_plugin_error(self) -> PluginError {
        match self {
            BusError::Plugin(e) => e,
            other => PluginError::new(other.code(), other.to_string()),
        }
    }
}
