//! 单源多 Key 池：健康状态机与调度（03-plugin-abi.md 的「槽位与跨插件调用」一节）。
//!
//! 状态机：
//!
//! ```text
//! Healthy --report(Cooling)--> Cooldown --到期--> HalfOpen --Success--> Healthy
//!                                              └--失败--> Cooldown(退避翻倍)
//! Healthy/HalfOpen --report(InvalidCredential)--> Invalid（永久摘除）
//! ```

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::clock::Clock;
use crate::strategy::{Report, Strategy};

/// Key 在池内的稳定标识（不是 Key 本身，宿主才不会把明文传到日志里）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(pub u64);

/// Key 的健康状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Health {
    /// 可用。
    Healthy,
    /// 冷却中，到期后进入半开。
    Cooldown,
    /// 半开：只放行一次探活。
    HalfOpen,
    /// 凭证失效，已摘除。
    Invalid,
}

/// 池内的一个 Key。
#[derive(Debug, Clone)]
pub struct KeySlot {
    /// 稳定标识。
    pub id: KeyId,
    /// 整数权重，`round_robin` 用；`0` 视同 `1`。
    pub weight: u32,
    /// 优先级，`failover` 用；数字越小越优先。
    pub priority: u32,
    pub(crate) health: Health,
    /// 冷却到期时间点。
    pub(crate) cooldown_until: Option<Instant>,
    /// 连续失败次数，用于指数退避。
    pub(crate) consecutive_failures: u32,
}

impl KeySlot {
    /// 新建一个健康 Key。
    pub fn new(id: KeyId) -> Self {
        Self {
            id,
            weight: 1,
            priority: 0,
            health: Health::Healthy,
            cooldown_until: None,
            consecutive_failures: 0,
        }
    }

    /// 设置权重。
    #[must_use]
    pub fn with_weight(mut self, weight: u32) -> Self {
        self.weight = weight.max(1);
        self
    }

    /// 设置优先级。
    #[must_use]
    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    /// 当前生效的健康状态（会把到期的冷却推进成半开）。
    pub fn health(&self) -> Health {
        self.health
    }

    /// 冷却到期时间（仅 `Cooldown` 状态有值）。
    pub fn cooldown_until(&self) -> Option<Instant> {
        self.cooldown_until
    }
}

/// 池配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolConfig {
    /// 调度策略。
    pub strategy: Strategy,
    /// 指数退避序列，默认 `15s → 30s → 60s → 300s`，超出后停在最后一档。
    pub backoff: [Duration; 4],
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            strategy: Strategy::default(),
            backoff: [
                Duration::from_secs(15),
                Duration::from_secs(30),
                Duration::from_secs(60),
                Duration::from_secs(300),
            ],
        }
    }
}

/// `acquire` 失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AcquireError {
    /// 所有 Key 都在冷却或半开占用中，等下一轮。
    #[error("池内没有可用的 Key（全部冷却中）")]
    Exhausted,
    /// 池是空的，或全部 Key 都已失效。
    #[error("池内没有有效 Key")]
    NoUsableKey,
}

/// 单次冷却上限（365 天），防止恶意或损坏的超大 `Retry-After` 导致 `Instant + Duration` 溢出 panic。
const MAX_COOLDOWN: Duration = Duration::from_secs(365 * 86_400);

fn saturating_cooldown_until(now: Instant, wait: Duration) -> Instant {
    now.checked_add(wait.min(MAX_COOLDOWN))
        .or_else(|| now.checked_add(Duration::from_secs(86_400)))
        .unwrap_or(now)
}

fn weighted_pick(slots: &[KeySlot], mut point: u64) -> KeyId {
    let mut last = KeyId(0);
    for s in slots
        .iter()
        .filter(|s| matches!(s.health, Health::Healthy | Health::HalfOpen))
    {
        last = s.id;
        let weight = u64::from(s.weight.max(1));
        if point < weight {
            return s.id;
        }
        point -= weight;
    }
    last
}

/// 一组可调度的 Key。
#[derive(Debug)]
pub struct KeyPool {
    slots: Mutex<Vec<KeySlot>>,
    config: PoolConfig,
    clock: Arc<dyn Clock>,
    /// `round_robin` 的原子游标（按权重展开的序号）。
    cursor: AtomicU64,
}

impl KeyPool {
    /// 新建一个池。
    pub fn new(config: PoolConfig, keys: Vec<KeySlot>, clock: Arc<dyn Clock>) -> Self {
        Self {
            slots: Mutex::new(keys),
            config,
            clock,
            cursor: AtomicU64::new(0),
        }
    }

    /// 用默认配置快速建池。
    pub fn with_keys(keys: Vec<KeySlot>, clock: Arc<dyn Clock>) -> Self {
        Self::new(PoolConfig::default(), keys, clock)
    }

    /// 当前池内 Key 数量（含冷却与失效）。
    pub fn len(&self) -> usize {
        self.slots.lock().expect("池锁不可中毒").len()
    }

    /// 池是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 只读判断池内是否存在立即可用的 Key（健康、半开或冷却已到期），
    /// 不推进轮询游标，也不将槽位状态推进为 `HalfOpen`。
    pub fn has_available(&self) -> bool {
        let now = self.clock.now();
        let slots = self.slots.lock().expect("池锁不可中毒");
        slots.iter().any(|s| match s.health {
            Health::Healthy | Health::HalfOpen => true,
            Health::Cooldown => s.cooldown_until.is_some_and(|until| now >= until),
            Health::Invalid => false,
        })
    }

    /// 取一个可用 Key。
    pub fn acquire(&self) -> Result<KeyId, AcquireError> {
        let now = self.clock.now();
        let mut slots = self.slots.lock().expect("池锁不可中毒");

        for slot in slots.iter_mut() {
            if slot.health == Health::Cooldown {
                match slot.cooldown_until {
                    Some(until) if now >= until => {
                        // 冷却到期，放行一次探活。
                        slot.health = Health::HalfOpen;
                        slot.cooldown_until = None;
                    }
                    _ => {}
                }
            }
        }

        if slots.iter().all(|s| s.health == Health::Invalid) {
            return Err(AcquireError::NoUsableKey);
        }

        let has_usable = slots
            .iter()
            .any(|s| matches!(s.health, Health::Healthy | Health::HalfOpen));
        if !has_usable {
            return Err(AcquireError::Exhausted);
        }

        let picked = match self.config.strategy {
            Strategy::Failover => self.pick_failover(&slots),
            Strategy::Random => self.pick_random(&slots),
            Strategy::RoundRobin => self.pick_round_robin(&slots),
        };
        Ok(picked)
    }

    fn pick_failover(&self, slots: &[KeySlot]) -> KeyId {
        // 优先级数字小者优先；同级保持声明顺序。
        slots
            .iter()
            .filter(|s| matches!(s.health, Health::Healthy | Health::HalfOpen))
            .min_by_key(|s| s.priority)
            .map(|s| s.id)
            .expect("候选非空")
    }

    fn pick_random(&self, slots: &[KeySlot]) -> KeyId {
        // 权重随机；用游标做确定性伪随机，避免引入 rand 依赖且测试可复现。
        let total: u64 = slots
            .iter()
            .filter(|s| matches!(s.health, Health::Healthy | Health::HalfOpen))
            .map(|s| u64::from(s.weight.max(1)))
            .sum();
        let tick = self.cursor.fetch_add(1, Ordering::Relaxed);
        // 简单的 64 位混洗，够用且无外部依赖。
        let mut x = tick
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        x ^= x >> 33;
        weighted_pick(slots, x % total)
    }

    fn pick_round_robin(&self, slots: &[KeySlot]) -> KeyId {
        // O(N) 零分配加权轮询（等价于按权重展开后取 tick % total_weight）。
        let total: u64 = slots
            .iter()
            .filter(|s| matches!(s.health, Health::Healthy | Health::HalfOpen))
            .map(|s| u64::from(s.weight.max(1)))
            .sum();
        weighted_pick(slots, self.cursor.fetch_add(1, Ordering::Relaxed) % total)
    }

    /// 回报一次调用结果，驱动状态机。
    ///
    /// 并发在途请求（如冷却前发起的后台 `/models` 探活或旧推理请求）的迟到 `Report::Success`
    /// 绝不覆盖尚未到期的 `Cooldown` 或已摘除的 `Invalid` 状态；只有 `Healthy`、`HalfOpen`
    /// 或冷却已到期时才恢复为健康。管理员显式轮换凭据请调用 [`Self::reset_health`]。
    pub fn report(&self, id: KeyId, report: Report) {
        let now = self.clock.now();
        let mut slots = self.slots.lock().expect("池锁不可中毒");
        let Some(slot) = slots.iter_mut().find(|s| s.id == id) else {
            return;
        };
        match report {
            Report::Success => {
                if slot.health == Health::Invalid {
                    return;
                }
                if slot.health == Health::Cooldown
                    && slot.cooldown_until.is_some_and(|until| now < until)
                {
                    return;
                }
                slot.health = Health::Healthy;
                slot.cooldown_until = None;
                slot.consecutive_failures = 0;
            }
            Report::Cooling { retry_after } => {
                if slot.health == Health::Invalid {
                    return;
                }
                slot.consecutive_failures = slot.consecutive_failures.saturating_add(1);
                let wait =
                    retry_after.unwrap_or_else(|| self.backoff_for(slot.consecutive_failures));
                let next_until = saturating_cooldown_until(now, wait);
                slot.cooldown_until = Some(match (slot.health, slot.cooldown_until) {
                    (Health::Cooldown, Some(existing)) => existing.max(next_until),
                    _ => next_until,
                });
                slot.health = Health::Cooldown;
            }
            Report::InvalidCredential => {
                slot.health = Health::Invalid;
                slot.cooldown_until = None;
            }
        }
    }

    /// 管理员显式轮换凭据后强制将指定 Key 的健康状态重置为健康，清除冷却与失效标记。
    pub fn reset_health(&self, id: KeyId) {
        let mut slots = self.slots.lock().expect("池锁不可中毒");
        let Some(slot) = slots.iter_mut().find(|s| s.id == id) else {
            return;
        };
        slot.health = Health::Healthy;
        slot.cooldown_until = None;
        slot.consecutive_failures = 0;
    }

    fn backoff_for(&self, failures: u32) -> Duration {
        let index = (failures.saturating_sub(1) as usize).min(self.config.backoff.len() - 1);
        self.config.backoff[index]
    }

    /// 所有 Key 的快照，供界面展示冷却倒计时。
    pub fn snapshot(&self) -> Vec<KeySlot> {
        self.slots.lock().expect("池锁不可中毒").clone()
    }

    /// 连续失败次数（供运行态健康持久化使用）。
    pub fn consecutive_failures(&self, id: KeyId) -> u32 {
        self.slots
            .lock()
            .expect("池锁不可中毒")
            .iter()
            .find(|s| s.id == id)
            .map_or(0, |s| s.consecutive_failures)
    }

    /// 按持久化健康态恢复单把 Key 的冷却或失效状态（09-persistence-and-caching.md 的「目录分工」一节）。
    ///
    /// 绝不涉及任何明文凭据；已过期的冷却记录由调用方跳过，只恢复尚未到期的冷却或永久失效标记。
    pub fn restore_health(
        &self,
        id: KeyId,
        health: Health,
        remaining_cooldown: Option<Duration>,
        consecutive_failures: u32,
    ) {
        let now = self.clock.now();
        let mut slots = self.slots.lock().expect("池锁不可中毒");
        let Some(slot) = slots.iter_mut().find(|s| s.id == id) else {
            return;
        };
        slot.consecutive_failures = consecutive_failures;
        match health {
            Health::Invalid => {
                slot.health = Health::Invalid;
                slot.cooldown_until = None;
            }
            Health::Cooldown => {
                if let Some(rem) = remaining_cooldown
                    && !rem.is_zero()
                {
                    slot.health = Health::Cooldown;
                    slot.cooldown_until = Some(saturating_cooldown_until(now, rem));
                }
            }
            Health::Healthy | Health::HalfOpen => {
                slot.health = health;
                slot.cooldown_until = None;
            }
        }
    }

    /// 计算当前未到期冷却的剩余时长（`None` 表示不在冷却或已到期）。
    pub fn remaining_cooldown(&self, id: KeyId) -> Option<Duration> {
        let now = self.clock.now();
        let slots = self.slots.lock().expect("池锁不可中毒");
        let slot = slots.iter().find(|s| s.id == id)?;
        if slot.health != Health::Cooldown {
            return None;
        }
        let until = slot.cooldown_until?;
        until.checked_duration_since(now).filter(|d| !d.is_zero())
    }
}

/// 一次调用的回报。
pub type KeyReport = Report;
