//! 网关核心原语：宿主通用 `KeyPool` 多凭据调度（03-plugin-abi.md §2.3）与纯 Rust 出站 HTTP 客户端（[`net`]）。
//!
//! ## KeyPool
//!
//! 模型 `provider` 与 `mcp` 联网搜索工具共用这一层：跨源回退（多源）× 单源多 Key 池。
//! 设计要点：
//!
//! - **时钟可注入**：所有冷却与退避都基于 [`Clock`]，测试不依赖真实时间。
//! - **状态机显式**：`Healthy → Cooldown → HalfOpen` 三态，`Invalid` 是摘除态。
//! - **选择与回报分离**：先 `acquire` 拿一个 Key，用完 `report` 回报结果，
//!   避免把上游错误语义混进调度策略里。

#![forbid(unsafe_code)]

mod clock;
pub mod config;
pub mod crypto;
pub mod net;
mod pool;
pub mod router;
mod strategy;

pub use clock::{Clock, ManualClock, SystemClock};
pub use pool::{AcquireError, Health, KeyId, KeyPool, KeyReport, KeySlot, PoolConfig};
pub use router::{
    BREAKER_THRESHOLD, CHAT_PROTOCOLS, PASSTHROUGH_PROTOCOLS, RouteCandidateConfig,
    RouteGroupConfig, RouteOutcome, RoutedModel, RoutedModelOrigin, RouterConfig, RouterEngine,
    STANDARD_PROTOCOLS, SelectedCandidate, is_chat_protocol, is_passthrough_only_protocol,
    normalize_protocol,
};
pub use strategy::{Report, Strategy};
