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
    CHAT_PROTOCOLS, PASSTHROUGH_PROTOCOLS, RouteCandidateConfig, RouteGroupConfig, RouterConfig,
    STANDARD_PROTOCOLS, is_chat_protocol, is_passthrough_only_protocol, normalize_protocol,
};
pub use strategy::{Report, Strategy};
