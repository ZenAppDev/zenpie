use std::sync::Arc;
use std::time::Duration;

use zenpie_core::{
    AcquireError, Health, KeyId, KeyPool, KeySlot, ManualClock, PoolConfig, Report, Strategy,
};

fn key(id: u64) -> KeySlot {
    KeySlot::new(KeyId(id))
}

fn pool_with(strategy: Strategy, keys: Vec<KeySlot>, clock: &Arc<ManualClock>) -> KeyPool {
    let config = PoolConfig {
        strategy,
        ..PoolConfig::default()
    };
    KeyPool::new(config, keys, clock.clone())
}

#[test]
fn starts_healthy() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::RoundRobin, vec![key(1)], &clock);
    assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(1));
    assert_eq!(pool.snapshot()[0].health(), Health::Healthy);
}

#[test]
fn cooling_moves_key_out_of_rotation() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(
        Strategy::Failover,
        vec![key(1).with_priority(0), key(2).with_priority(1)],
        &clock,
    );
    pool.report(KeyId(1), Report::Cooling { retry_after: None });

    assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(2));
    assert_eq!(pool.snapshot()[0].health(), Health::Cooldown);
}

#[test]
fn backoff_follows_the_documented_sequence() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1)], &clock);

    for expected in [15u64, 30, 60, 300, 300] {
        pool.report(KeyId(1), Report::Cooling { retry_after: None });

        clock.advance(Duration::from_secs(expected - 1));
        assert_eq!(
            pool.acquire().expect_err("应当失败"),
            AcquireError::Exhausted,
            "{expected}s 退避未到期时不应放行"
        );
        clock.advance(Duration::from_secs(1));
        assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(1));
        assert_eq!(pool.snapshot()[0].health(), Health::HalfOpen);
    }
}

#[test]
fn retry_after_overrides_backoff() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1)], &clock);
    pool.report(
        KeyId(1),
        Report::Cooling {
            retry_after: Some(Duration::from_secs(3)),
        },
    );
    clock.advance(Duration::from_secs(2));
    assert_eq!(
        pool.acquire().expect_err("应当失败"),
        AcquireError::Exhausted
    );
    clock.advance(Duration::from_secs(1));
    assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(1));
}

#[test]
fn half_open_failure_re_enters_cooldown_with_doubled_backoff() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1)], &clock);

    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    clock.advance(Duration::from_secs(15));
    assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(1));

    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    clock.advance(Duration::from_secs(29));
    assert_eq!(
        pool.acquire().expect_err("应当失败"),
        AcquireError::Exhausted
    );
    clock.advance(Duration::from_secs(1));
    assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(1));
}

#[test]
fn half_open_success_restores_health() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1)], &clock);
    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    clock.advance(Duration::from_secs(15));
    assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(1));

    pool.report(KeyId(1), Report::Success);
    assert_eq!(pool.snapshot()[0].health(), Health::Healthy);
    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    clock.advance(Duration::from_secs(15));
    assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(1));
}

#[test]
fn invalid_credential_is_removed_permanently() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1), key(2)], &clock);
    pool.report(KeyId(1), Report::InvalidCredential);

    assert_eq!(pool.snapshot()[0].health(), Health::Invalid);
    clock.advance(Duration::from_secs(86_400));
    for _ in 0..4 {
        assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(2));
    }
}

#[test]
fn all_invalid_reports_no_usable_key() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1), key(2)], &clock);
    pool.report(KeyId(1), Report::InvalidCredential);
    pool.report(KeyId(2), Report::InvalidCredential);
    assert_eq!(
        pool.acquire().expect_err("应当失败"),
        AcquireError::NoUsableKey
    );
}

#[test]
fn all_cooling_reports_exhausted() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1), key(2)], &clock);
    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    pool.report(KeyId(2), Report::Cooling { retry_after: None });
    assert_eq!(
        pool.acquire().expect_err("应当失败"),
        AcquireError::Exhausted
    );
}

#[test]
fn empty_pool_reports_no_usable_key() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, Vec::new(), &clock);
    assert_eq!(
        pool.acquire().expect_err("应当失败"),
        AcquireError::NoUsableKey
    );
    assert!(pool.is_empty());
}

#[test]
fn failover_respects_priority_order() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(
        Strategy::Failover,
        vec![
            key(1).with_priority(2),
            key(2).with_priority(0),
            key(3).with_priority(1),
        ],
        &clock,
    );
    for _ in 0..3 {
        assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(2));
    }
}

#[test]
fn round_robin_cycles_through_keys() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::RoundRobin, vec![key(1), key(2), key(3)], &clock);
    let picks: Vec<KeyId> = (0..6)
        .map(|_| pool.acquire().expect("应当取到 Key"))
        .collect();
    assert_eq!(
        picks,
        vec![KeyId(1), KeyId(2), KeyId(3), KeyId(1), KeyId(2), KeyId(3)]
    );
}

#[test]
fn round_robin_honors_weights() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(
        Strategy::RoundRobin,
        vec![key(1).with_weight(3), key(2).with_weight(1)],
        &clock,
    );
    let picks: Vec<KeyId> = (0..8)
        .map(|_| pool.acquire().expect("应当取到 Key"))
        .collect();
    let ones = picks.iter().filter(|k| **k == KeyId(1)).count();
    let twos = picks.iter().filter(|k| **k == KeyId(2)).count();
    assert_eq!((ones, twos), (6, 2), "权重 3:1 在 8 次里应为 6:2");
}

#[test]
fn random_covers_all_healthy_keys() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Random, vec![key(1), key(2), key(3)], &clock);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..200 {
        seen.insert(pool.acquire().expect("应当取到 Key"));
    }
    assert_eq!(seen.len(), 3, "随机策略应覆盖全部健康 Key");
}

#[test]
fn random_skips_cooling_key() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Random, vec![key(1), key(2)], &clock);
    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    for _ in 0..50 {
        assert_eq!(pool.acquire().expect("应当取到 Key"), KeyId(2));
    }
}

#[test]
fn strategy_wire_names_are_stable() {
    for (strategy, expected) in [
        (Strategy::Random, r#""random""#),
        (Strategy::RoundRobin, r#""round_robin""#),
        (Strategy::Failover, r#""failover""#),
    ] {
        assert_eq!(
            serde_json::to_string(&strategy).expect("序列化策略"),
            expected
        );
        assert_eq!(strategy.as_str(), expected.trim_matches('"'));
    }
}

#[test]
fn default_strategy_is_round_robin() {
    assert_eq!(Strategy::default(), Strategy::RoundRobin);
    assert_eq!(PoolConfig::default().backoff[0], Duration::from_secs(15));
    assert_eq!(PoolConfig::default().backoff[3], Duration::from_secs(300));
}

#[test]
fn late_success_does_not_clear_active_cooldown_or_invalid_until_reset() {
    let clock = Arc::new(ManualClock::new());
    let pool = pool_with(Strategy::Failover, vec![key(1), key(2)], &clock);

    pool.report(
        KeyId(1),
        Report::Cooling {
            retry_after: Some(Duration::from_secs(60)),
        },
    );
    pool.report(KeyId(1), Report::Success);
    assert_eq!(pool.snapshot()[0].health(), Health::Cooldown);
    assert_eq!(pool.acquire().expect("应切换到下一 Key"), KeyId(2));

    pool.report(KeyId(1), Report::InvalidCredential);
    pool.report(KeyId(1), Report::Success);
    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    assert_eq!(pool.snapshot()[0].health(), Health::Invalid);
    clock.advance(Duration::from_secs(3600));
    assert_eq!(
        pool.acquire().expect("失效 Key 不得在冷却到期后复活"),
        KeyId(2)
    );

    pool.reset_health(KeyId(1));
    assert_eq!(pool.snapshot()[0].health(), Health::Healthy);
    assert_eq!(pool.acquire().expect("重置后优先用回 1 号"), KeyId(1));
}
