#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zenpie_core::crypto::{CryptoError, MasterKey, PREFIX, hash_secret, verify_secret_hash};
use zenpie_core::{
    AcquireError, Clock, Health, KeyId, KeyPool, KeySlot, PoolConfig, Report, Strategy,
};
use zenpie_host::wasm::{HostKeyPools, KeyOutcome, KeyPoolRegistry};
use zenpie_x::sync::crypto::{SecretsEnvelope, SyncKey};

#[derive(Debug)]
struct ManualClock(Mutex<Instant>);

impl ManualClock {
    fn new() -> Self {
        Self(Mutex::new(Instant::now()))
    }

    fn advance(&self, delta: Duration) {
        *self.0.lock().expect("clock lock") += delta;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.0.lock().expect("clock lock")
    }
}

#[test]
fn master_key_seal_open_binds_aad_and_rejects_tamper() {
    let key = MasterKey::from_bytes([0x11; 32]);
    let other_key = MasterKey::from_bytes([0x22; 32]);
    let ctx = "keypools/provider-openai/default/1";
    let secret = b"sk-test-super-secret-value-12345";

    let sealed = key.seal(ctx, secret).expect("seal secret");
    assert!(
        sealed.starts_with(PREFIX),
        "sealed value must start with {PREFIX}"
    );
    assert!(
        !sealed.contains("sk-test-super-secret"),
        "ciphertext must not leak plaintext"
    );

    let opened = key.open(ctx, &sealed).expect("open valid ciphertext");
    assert_eq!(opened, secret);

    assert!(
        matches!(
            key.open("keypools/provider-openai/default/2", &sealed),
            Err(CryptoError::Decrypt)
        ),
        "mismatched AAD context must fail decryption"
    );
    assert!(
        matches!(other_key.open(ctx, &sealed), Err(CryptoError::Decrypt)),
        "wrong MasterKey must fail decryption"
    );
    assert!(
        matches!(
            key.open(ctx, "plain-not-encrypted"),
            Err(CryptoError::NotEncrypted)
        ),
        "missing enc:v1 prefix must return NotEncrypted"
    );

    let mut tampered = sealed.into_bytes();
    let last = tampered.len() - 1;
    tampered[last] = if tampered[last] == b'a' { b'b' } else { b'a' };
    let tampered = String::from_utf8(tampered).expect("utf8 tampered");
    assert!(
        matches!(key.open(ctx, &tampered), Err(CryptoError::Decrypt)),
        "flipped ciphertext/tag byte must fail authentication"
    );
}

#[test]
fn secret_hash_verification_is_strict() {
    let secret = "zp-admin-test-secret-0123456789";
    let hash = hash_secret(secret);
    assert_eq!(hash.len(), 64);
    assert!(verify_secret_hash(&hash, &hash));
    assert!(!verify_secret_hash(&hash_secret(""), &hash));
    assert!(!verify_secret_hash(
        &hash_secret("zp-admin-test-secret-0123456788"),
        &hash
    ));
    assert!(!verify_secret_hash(&hash[..63], &hash));
}

#[test]
fn sync_key_and_envelope_enforce_idempotency_and_aad_integrity() {
    let key = SyncKey::generate().expect("generate sync key");
    let other = SyncKey::generate().expect("generate second sync key");

    let phrase = key.to_recovery_phrase();
    let parsed = SyncKey::from_recovery_phrase(&phrase).expect("parse recovery phrase");
    assert_eq!(key, parsed);
    assert!(SyncKey::from_recovery_phrase("invalid-prefix-abc").is_err());

    let mut plains = BTreeMap::new();
    plains.insert(
        "providers/openai/key1".to_string(),
        "sk-live-secret-A".to_string(),
    );
    plains.insert(
        "providers/anthropic/key1".to_string(),
        "sk-ant-secret-B".to_string(),
    );

    let env1 = SecretsEnvelope::seal_map(&key, &plains, None).expect("seal envelope");
    let opened = env1.open_map(&key).expect("open envelope");
    assert_eq!(opened, plains);

    let env2 = SecretsEnvelope::seal_map(&key, &plains, Some(&env1)).expect("idempotent re-seal");
    assert_eq!(
        env1.entries, env2.entries,
        "idempotent re-seal must preserve ciphertext for unchanged plaintexts"
    );

    assert!(
        env1.open_map(&other).is_err(),
        "wrong SyncKey must fail opening envelope"
    );

    let mut swapped = env1.clone();
    let a = swapped
        .entries
        .get("providers/openai/key1")
        .expect("entry a")
        .clone();
    let b = swapped
        .entries
        .get("providers/anthropic/key1")
        .expect("entry b")
        .clone();
    swapped
        .entries
        .insert("providers/openai/key1".to_string(), b);
    swapped
        .entries
        .insert("providers/anthropic/key1".to_string(), a);
    assert!(
        swapped.open_map(&key).is_err(),
        "swapping ciphertexts across item paths must fail AAD check"
    );

    let mut bad_ver = env1;
    bad_ver.schema_version = 999;
    assert!(
        bad_ver.open_map(&key).is_err(),
        "unsupported schema_version must fail"
    );
}

#[test]
fn keypool_failover_cooldown_half_open_and_invalid_invariants() {
    let clock = Arc::new(ManualClock::new());
    let cfg = PoolConfig {
        strategy: Strategy::Failover,
        backoff: [
            Duration::from_secs(10),
            Duration::from_secs(20),
            Duration::from_secs(40),
            Duration::from_secs(80),
        ],
    };
    let pool = KeyPool::new(
        cfg,
        vec![
            KeySlot::new(KeyId(1)).with_priority(0),
            KeySlot::new(KeyId(2)).with_priority(1),
        ],
        clock.clone(),
    );

    assert_eq!(pool.acquire(), Ok(KeyId(1)));
    pool.report(KeyId(1), Report::Cooling { retry_after: None });
    assert_eq!(
        pool.acquire(),
        Ok(KeyId(2)),
        "must fail over to healthy backup key"
    );

    pool.report(
        KeyId(2),
        Report::Cooling {
            retry_after: Some(Duration::from_secs(30)),
        },
    );
    assert_eq!(
        pool.acquire(),
        Err(AcquireError::Exhausted),
        "all keys cooling -> Exhausted"
    );

    clock.advance(Duration::from_secs(11));
    assert_eq!(
        pool.acquire(),
        Ok(KeyId(1)),
        "key 1 must recover to HalfOpen after 10s backoff"
    );
    pool.report(KeyId(1), Report::Success);
    let snap = pool.snapshot();
    assert_eq!(snap[0].health(), Health::Healthy);

    pool.report(KeyId(1), Report::InvalidCredential);
    clock.advance(Duration::from_secs(60));
    assert_eq!(
        pool.acquire(),
        Ok(KeyId(2)),
        "invalid key 1 must remain disabled while key 2 recovers"
    );
    pool.report(KeyId(2), Report::InvalidCredential);
    assert_eq!(pool.acquire(), Err(AcquireError::NoUsableKey));
}

#[test]
fn host_keypools_redact_covers_active_retired_and_oauth_json_tokens() {
    let clock = Arc::new(ManualClock::new());
    let pools = HostKeyPools::default();
    let old_secret = "sk-old-secret-token-999999";
    let new_secret = "sk-new-secret-token-888888";
    let oauth_json =
        r#"{"access_token":"ya29.secret-access-token","refresh_token":"1//secret-refresh-token"}"#;

    pools.insert(
        "provider-openai",
        "default",
        PoolConfig::default(),
        vec![(KeySlot::new(KeyId(1)), old_secret.to_string())],
        clock.clone(),
    );
    pools.insert(
        "provider-google",
        "oauth",
        PoolConfig::default(),
        vec![(KeySlot::new(KeyId(1)), oauth_json.to_string())],
        clock,
    );

    assert!(pools.update_key_secret_if(
        "provider-openai",
        "default",
        1,
        new_secret.to_string(),
        true,
        |_| true,
    ));

    let lease = pools
        .acquire("provider-openai", "default")
        .expect("acquire updated key");
    assert_eq!(lease.secret, new_secret);
    pools.report("provider-openai", "default", &lease.key_id, KeyOutcome::Ok);

    let noisy_log = format!(
        "upstream failed with active={new_secret}, retired={old_secret}, oauth=ya29.secret-access-token / 1//secret-refresh-token"
    );
    let redacted = pools.redact(&noisy_log);
    assert!(
        !redacted.contains(new_secret),
        "active secret leaked: {redacted}"
    );
    assert!(
        !redacted.contains(old_secret),
        "retired secret leaked: {redacted}"
    );
    assert!(
        !redacted.contains("ya29.secret-access-token"),
        "OAuth access_token leaked: {redacted}"
    );
    assert!(
        !redacted.contains("1//secret-refresh-token"),
        "OAuth refresh_token leaked: {redacted}"
    );

    // Prefix/overlap + UTF-8 boundary + clean passthrough invariants for RedactIndex
    let short_sec = "sk-abc";
    let long_sec = "sk-abcdef-longer-secret";
    let overlap_pools = HostKeyPools::default();
    let overlap_clock = Arc::new(ManualClock::new());
    overlap_pools.insert(
        "provider-overlap",
        "default",
        PoolConfig::default(),
        vec![
            (KeySlot::new(KeyId(1)), short_sec.to_string()),
            (KeySlot::new(KeyId(2)), long_sec.to_string()),
        ],
        overlap_clock,
    );
    let clean = "中文日志 status=200 latency=1.2ms no-secret-here";
    assert_eq!(overlap_pools.redact(clean), clean);
    let mixed = format!("错误：前缀={short_sec}，完整={long_sec}，结束");
    let mixed_out = overlap_pools.redact(&mixed);
    assert_eq!(
        mixed_out, "错误：前缀=••••，完整=••••，结束",
        "longest-first redaction must replace full long secret without leaving tail"
    );

    // Differential equivalence test for cascading bullet-containing secret & repeated occurrences
    let cascade_pools = HostKeyPools::default();
    let cascade_clock = Arc::new(ManualClock::new());
    let s1 = "abcdefgh";
    let s2 = "•xyz";
    cascade_pools.insert(
        "provider-cascade",
        "default",
        PoolConfig::default(),
        vec![
            (KeySlot::new(KeyId(1)), s1.to_string()),
            (KeySlot::new(KeyId(2)), s2.to_string()),
        ],
        cascade_clock,
    );
    let mut ref_secrets = [s1, s2];
    ref_secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    let cascade_input = format!(
        "prefix {} middle {} suffix",
        "abcdefghxyz",
        "abcdefgh ".repeat(10)
    );
    let expected = ref_secrets.iter().fold(cascade_input.clone(), |acc, s| {
        if acc.contains(s) {
            acc.replace(s, "••••")
        } else {
            acc
        }
    });
    assert_eq!(
        cascade_pools.redact(&cascade_input),
        expected,
        "RedactIndex must match reference fold even with cascading bullet secrets"
    );
}
