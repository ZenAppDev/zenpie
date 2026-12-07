//! 总线错误与 WIT `error-code` 的对应关系。

use thiserror::Error;

use crate::Slot;

/// 与 `wit/zenpie-plugin.wit` 中 `types.error-code` 一一对应。
///
/// 等 `zenpie-abi` 落地正式绑定后迁过去；在那之前由 `tests/bus.rs` 的契约测试
/// 直接读取 WIT 真源防止漂移。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// `needs-reauth`
    NeedsReauth,
    /// `quota-exhausted`
    QuotaExhausted,
    /// `refused`
    Refused,
    /// `device-unavailable`
    DeviceUnavailable,
    /// `state-mismatch`
    StateMismatch,
    /// `auth-expired`
    AuthExpired,
    /// `invalid-input`
    InvalidInput,
    /// `unauthorized`
    Unauthorized,
    /// `capability-denied`
    CapabilityDenied,
    /// `timeout`
    Timeout,
    /// `unsupported`
    Unsupported,
    /// `internal`
    Internal,
}

impl ErrorCode {
    /// 全部错误码，顺序与 WIT 一致。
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

    /// WIT 中的名字。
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

/// 与 WIT `types.plugin-error` 对应：插件之间、插件与宿主之间传递的错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("[{}] {message}", .code.as_wit())]
pub struct PluginError {
    /// 错误码。
    pub code: ErrorCode,
    /// 人类可读的说明。
    pub message: String,
    /// 建议的重试等待（毫秒）。
    pub retry_after_ms: Option<u64>,
}

impl PluginError {
    /// 构造不带重试建议的错误。
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retry_after_ms: None,
        }
    }
}

/// 总线调用失败。
///
/// 宿主内部保留结构化信息便于诊断；交还给插件时用 [`BusError::into_plugin_error`]
/// 折叠成 WIT 的 `plugin-error`。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum BusError {
    /// 调用方没有在 `[capabilities].use_slots` 中声明目标槽位（§2.2 第 1 条）。
    #[error("插件 `{caller}` 未在 use_slots 中声明槽位 `{}`", .slot.as_str())]
    CapabilityDenied {
        /// 调用方插件 id。
        caller: String,
        /// 目标槽位。
        slot: Slot,
    },
    /// 槽位名不认识。
    #[error("未知槽位 `{0}`")]
    UnknownSlot(String),
    /// 多例槽位的寻址方式（指定哪一个 `provider_id` / `agent_id`）尚未在 ABI 中定义。
    #[error("槽位 `{}` 是多例槽位，总线暂不支持寻址", .0.as_str())]
    MultiSlotNotRoutable(Slot),
    /// 目标独占槽位当前没有启用的插件。
    #[error("槽位 `{}` 当前没有启用的插件", .0.as_str())]
    NoActivePlugin(Slot),
    /// 调用链出现环路（§2.2 第 3 条）。
    #[error("检测到总线调用环路：{}", .path.join(" -> "))]
    CycleDetected {
        /// 含重复插件在内的完整调用链。
        path: Vec<String>,
    },
    /// 调用链超过最大跳数（§2.2 第 3 条，默认 8）。
    #[error("总线调用超过最大跳数 {max}")]
    MaxHopsExceeded {
        /// 当前上限。
        max: usize,
    },
    /// 上游超时预算耗尽。
    #[error("总线调用超时")]
    Timeout,
    /// 懒加载插件首次实例化失败。
    #[error("插件 `{plugin}` 实例化失败：{source}")]
    InstantiateFailed {
        /// 插件 id。
        plugin: String,
        /// 实例化返回的错误。
        source: PluginError,
    },
    /// 目标插件自己返回的错误，原样透传。
    #[error(transparent)]
    Plugin(#[from] PluginError),
}

impl BusError {
    /// 对应的 WIT 错误码。
    pub const fn code(&self) -> ErrorCode {
        match self {
            BusError::CapabilityDenied { .. } => ErrorCode::CapabilityDenied,
            BusError::UnknownSlot(_)
            | BusError::CycleDetected { .. }
            | BusError::MaxHopsExceeded { .. } => ErrorCode::InvalidInput,
            BusError::MultiSlotNotRoutable(_) | BusError::NoActivePlugin(_) => {
                ErrorCode::Unsupported
            }
            BusError::Timeout => ErrorCode::Timeout,
            BusError::InstantiateFailed { .. } => ErrorCode::Internal,
            BusError::Plugin(e) => e.code,
        }
    }

    /// 折叠成交还给插件的 `plugin-error`；插件自己的错误原样返回。
    pub fn into_plugin_error(self) -> PluginError {
        match self {
            BusError::Plugin(e) => e,
            other => PluginError::new(other.code(), other.to_string()),
        }
    }
}
