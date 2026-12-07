//! 可注入时钟。
//!
//! 冷却、退避与半开探活全部依赖时间；把时钟抽出来才能在测试里
//! 精确断言 `15s → 30s → 60s → 300s` 的退避序列，而不是 `sleep`。

use std::sync::Arc;
use std::time::{Duration, Instant};

/// 单调时钟。
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// 单调递增的当前时间点。
    fn now(&self) -> Instant;
}

/// 生产用时钟。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// 测试用可控时钟。
#[derive(Debug, Clone)]
pub struct ManualClock {
    state: Arc<std::sync::Mutex<Instant>>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualClock {
    /// 从当前时刻起算。
    pub fn new() -> Self {
        Self {
            state: Arc::new(std::sync::Mutex::new(Instant::now())),
        }
    }

    /// 把时间往前拨。
    pub fn advance(&self, by: Duration) {
        let mut now = self.state.lock().expect("时钟锁不可中毒");
        *now += by;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.state.lock().expect("时钟锁不可中毒")
    }
}
