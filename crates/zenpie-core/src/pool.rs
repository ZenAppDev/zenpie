use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::clock::Clock;
use crate::strategy::{Report, Strategy};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Health {
    Healthy,
    Cooldown,
    HalfOpen,
    Invalid,
}

#[derive(Debug, Clone)]
pub struct KeySlot {
    pub id: KeyId,
    pub weight: u32,
    pub priority: u32,
    pub(crate) health: Health,
    pub(crate) cooldown_until: Option<Instant>,
    pub(crate) consecutive_failures: u32,
}

impl KeySlot {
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

    #[must_use]
    pub fn with_weight(mut self, weight: u32) -> Self {
        self.weight = weight.max(1);
        self
    }

    #[must_use]
    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    pub fn health(&self) -> Health {
        self.health
    }

    pub fn cooldown_until(&self) -> Option<Instant> {
        self.cooldown_until
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolConfig {
    pub strategy: Strategy,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AcquireError {
    Exhausted,
    NoUsableKey,
}

impl std::fmt::Display for AcquireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exhausted => f.write_str("池内没有可用的 Key（全部冷却中）"),
            Self::NoUsableKey => f.write_str("池内没有有效 Key"),
        }
    }
}

impl std::error::Error for AcquireError {}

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

#[derive(Debug)]
pub struct KeyPool {
    slots: Mutex<Vec<KeySlot>>,
    config: PoolConfig,
    clock: Arc<dyn Clock>,
    cursor: AtomicU64,
}

impl KeyPool {
    pub fn new(config: PoolConfig, keys: Vec<KeySlot>, clock: Arc<dyn Clock>) -> Self {
        Self {
            slots: Mutex::new(keys),
            config,
            clock,
            cursor: AtomicU64::new(0),
        }
    }

    pub fn len(&self) -> usize {
        self.slots.lock().expect("池锁不可中毒").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has_available(&self) -> bool {
        let now = self.clock.now();
        let slots = self.slots.lock().expect("池锁不可中毒");
        slots.iter().any(|s| match s.health {
            Health::Healthy | Health::HalfOpen => true,
            Health::Cooldown => s.cooldown_until.is_some_and(|until| now >= until),
            Health::Invalid => false,
        })
    }

    pub fn acquire(&self) -> Result<KeyId, AcquireError> {
        let now = self.clock.now();
        let mut slots = self.slots.lock().expect("池锁不可中毒");

        for slot in slots.iter_mut() {
            if slot.health == Health::Cooldown {
                match slot.cooldown_until {
                    Some(until) if now >= until => {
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
        slots
            .iter()
            .filter(|s| matches!(s.health, Health::Healthy | Health::HalfOpen))
            .min_by_key(|s| s.priority)
            .map(|s| s.id)
            .expect("候选非空")
    }

    fn pick_random(&self, slots: &[KeySlot]) -> KeyId {
        let total: u64 = slots
            .iter()
            .filter(|s| matches!(s.health, Health::Healthy | Health::HalfOpen))
            .map(|s| u64::from(s.weight.max(1)))
            .sum();
        let tick = self.cursor.fetch_add(1, Ordering::Relaxed);
        let mut x = tick
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        x ^= x >> 33;
        weighted_pick(slots, x % total)
    }

    fn pick_round_robin(&self, slots: &[KeySlot]) -> KeyId {
        let total: u64 = slots
            .iter()
            .filter(|s| matches!(s.health, Health::Healthy | Health::HalfOpen))
            .map(|s| u64::from(s.weight.max(1)))
            .sum();
        weighted_pick(slots, self.cursor.fetch_add(1, Ordering::Relaxed) % total)
    }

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

    pub fn snapshot(&self) -> Vec<KeySlot> {
        self.slots.lock().expect("池锁不可中毒").clone()
    }

    pub fn consecutive_failures(&self, id: KeyId) -> u32 {
        self.slots
            .lock()
            .expect("池锁不可中毒")
            .iter()
            .find(|s| s.id == id)
            .map_or(0, |s| s.consecutive_failures)
    }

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
