use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::sync::Notify;
use zenpie_api::PluginState;
use zenpie_core::Health;
use zenpie_core::config::{GatewayConfig, NewPoolKey, UpdatePoolKey};
use zenpie_core::crypto::MasterKey;
use zenpie_host::bus::{BoxFuture, ErrorCode, PluginError};
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::{CallError, HttpPolicy, KeyOutcome, KeyPoolRegistry};
use zenpie_host::{HostPolicy, Manifest};
use zenpie_x::dirs::Dirs;

use super::inspect::{
    decode_jwt_times, inspect_oauth_secret, is_valid_refreshed_credential, matches_refresh_origin,
    parse_rfc3339_unix_secs,
};
use super::*;
use crate::gateway::state::PluginRecord;
use crate::gateway::{Shared, SharedInit};

fn make_jwt(exp: u64, iat: u64) -> String {
    let header =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(format!(r#"{{"sub":"u1","exp":{exp},"iat":{iat}}}"#).as_bytes());
    format!("{header}.{payload}.sig")
}

fn oauth_secret_json(
    access_token: &str,
    refresh_token: &str,
    expires_at: Option<u64>,
    last_refresh: Option<u64>,
) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("auth_type".into(), json!("oauth"));
    obj.insert("access_token".into(), json!(access_token));
    obj.insert("refresh_token".into(), json!(refresh_token));
    if let Some(exp) = expires_at {
        obj.insert("expires_at".into(), json!(exp));
    }
    if let Some(lr) = last_refresh {
        obj.insert("last_refresh".into(), json!(lr));
    }
    Value::Object(obj).to_string()
}

fn build_test_shared() -> (tempfile::TempDir, Arc<Shared>) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let key = MasterKey::from_bytes([7u8; 32]);
    let guard = Arc::new(CrashGuard::open(&dirs.state).expect("crash guard"));
    let shared = Shared::new(SharedInit {
        dirs,
        instance_id: "inst_oauth_test".into(),
        key,
        config: GatewayConfig::default(),
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::permissive_for_tests(),
        allow_stdio_mcp: false,
        guard,
        safe_mode: false,
    })
    .expect("shared");
    (tmp, shared)
}

fn register_active_provider_plugin(s: &Shared, plugin_id: &str) {
    let manifest_toml = format!(
        r#"
schema_version = 1
id = "{plugin_id}"
name = "Test Provider"
version = "0.0.1"
kind = "declarative"
activation = "lazy"
abi_version = "1.0"
decl_version = "1.0"
min_host_version = "0.0.1"
repository = "https://github.com/example/{plugin_id}"
description = "Test provider fixture"
license = "MIT"

[[modules]]
id = "default"
name = "Default"
slot = "provider"
cardinality = "multi"
"#
    );
    let manifest = Manifest::parse(&manifest_toml).expect("parse manifest");
    let candidate = zenpie_host::Candidate {
        manifest,
        sha256: "0".repeat(64),
        source: "test".into(),
    };
    let mut plugins = crate::gateway::lock(&s.plugins);
    plugins.insert(
        plugin_id.to_string(),
        PluginRecord {
            candidate: Some(candidate),
            rejected_manifest: None,
            rejected_source: None,
            dir: s.dirs.plugins().join(plugin_id),
            state: PluginState::Active { instantiated: true },
            icon_svg: None,
            pinned: false,
            can_rollback: false,
        },
    );
}

fn add_pool_key_and_rebuild(
    s: &Shared,
    plugin: &str,
    pool: &str,
    label: &str,
    secret: &str,
    weight: u32,
    priority: u32,
) -> u64 {
    let key = s.key.clone();
    let id = s
        .mutate_config("test.add_key", |cfg| {
            cfg.add_pool_key(
                &key,
                plugin,
                pool,
                NewPoolKey {
                    label,
                    secret,
                    weight,
                    priority,
                },
            )
            .map_err(|e| GatewayError::Config(e.to_string()))
        })
        .expect("add pool key");
    s.rebuild_keypools().expect("rebuild keypools");
    id
}

fn replace_pool_key_secret(s: &Shared, plugin: &str, pool: &str, key_id: u64, secret: &str) {
    let master = s.key.clone();
    s.mutate_config("test.replace_key", |cfg| {
        cfg.update_pool_key(
            &master,
            plugin,
            pool,
            key_id,
            UpdatePoolKey {
                label: None,
                secret: Some(secret),
                weight: None,
                priority: None,
            },
        )
        .map_err(|e| GatewayError::Config(e.to_string()))?;
        Ok(())
    })
    .expect("update key");
    s.rebuild_keypools_resetting(Some((plugin, pool, key_id)))
        .expect("rebuild");
}

#[derive(Debug)]
struct ScriptedCall {
    delay: Duration,
    gate_started: Option<Arc<Notify>>,
    gate_release: Option<Arc<Notify>>,
    result: Result<Value, RefreshExecError>,
}

#[derive(Debug)]
struct RecordedCall {
    plugin_id: String,
    provider_id: String,
    pool_id: String,
    key_id: u64,
    reason: RefreshReason,
}

#[derive(Debug)]
struct MockExecutor {
    calls: Arc<AtomicUsize>,
    recorded: Arc<Mutex<Vec<RecordedCall>>>,
    script: Arc<Mutex<VecDeque<ScriptedCall>>>,
}

impl MockExecutor {
    fn new(script: Vec<ScriptedCall>) -> Arc<Self> {
        Arc::new(Self {
            calls: Arc::new(AtomicUsize::new(0)),
            recorded: Arc::new(Mutex::new(Vec::new())),
            script: Arc::new(Mutex::new(script.into())),
        })
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn recorded_calls(&self) -> Vec<(String, String, String, u64, RefreshReason)> {
        self.recorded
            .lock()
            .expect("rec lock")
            .iter()
            .map(|r| {
                (
                    r.plugin_id.clone(),
                    r.provider_id.clone(),
                    r.pool_id.clone(),
                    r.key_id,
                    r.reason,
                )
            })
            .collect()
    }
}

impl ProviderRefreshExecutor for MockExecutor {
    fn invoke(
        &self,
        _s: Arc<Shared>,
        req: RefreshRequest,
    ) -> BoxFuture<'static, Result<Value, RefreshExecError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.recorded.lock().expect("rec lock").push(RecordedCall {
            plugin_id: req.plugin_id,
            provider_id: req.provider_id,
            pool_id: req.pool_id,
            key_id: req.key_id,
            reason: req.reason,
        });
        let next = self.script.lock().expect("script lock").pop_front();
        Box::pin(async move {
            let Some(step) = next else {
                return Err(RefreshExecError::Plugin(PluginError::internal(
                    "mock script exhausted",
                )));
            };
            if let Some(started) = step.gate_started {
                started.notify_one();
            }
            if let Some(release) = step.gate_release {
                release.notified().await;
            }
            if !step.delay.is_zero() {
                tokio::time::sleep(step.delay).await;
            }
            step.result
        })
    }
}

#[test]
fn inspect_parses_jwt_rfc3339_and_validates_credentials() {
    assert_eq!(
        parse_rfc3339_unix_secs("2026-04-12T12:34:56Z"),
        Some(1_775_997_296)
    );
    assert_eq!(
        parse_rfc3339_unix_secs("2026-04-12T20:34:56.123456+08:00"),
        Some(1_775_997_296)
    );
    assert_eq!(parse_rfc3339_unix_secs("not-a-date"), None);

    let jwt = make_jwt(1_800_003_600, 1_800_000_000);
    assert_eq!(
        decode_jwt_times(&jwt),
        (Some(1_800_003_600), Some(1_800_000_000))
    );

    let secret = oauth_secret_json(&jwt, "rt_abc123", None, None);
    let info = inspect_oauth_secret(&secret).expect("oauth info");
    assert_eq!(info.refresh_token, "rt_abc123");
    assert_eq!(info.expires_at, Some(1_800_003_600));
    assert_eq!(info.last_refresh, Some(1_800_000_000));

    let kiro_secret = json!({
        "accessToken": "at_kiro",
        "refreshToken": "rt_kiro",
        "expiresAt": "2026-04-12T12:34:56Z",
    })
    .to_string();
    let kiro_info = inspect_oauth_secret(&kiro_secret).expect("kiro info");
    assert_eq!(kiro_info.refresh_token, "rt_kiro");
    assert_eq!(kiro_info.expires_at, Some(1_775_997_296));

    assert!(inspect_oauth_secret("sk-plain-api-key").is_none());
    assert!(inspect_oauth_secret(r#"{"access_token":"only_access"}"#).is_none());

    assert!(is_valid_refreshed_credential(&json!({
        "access_token": "at_new",
        "refresh_token": "rt_new",
    })));
    assert!(is_valid_refreshed_credential(&json!({
        "accessToken": "at_kiro_new",
    })));
    assert!(!is_valid_refreshed_credential(&json!({
        "refreshed": true,
        "mode": "oauth_pat",
    })));

    assert!(matches_refresh_origin(&secret, &info));
    let other_secret = oauth_secret_json(&jwt, "rt_other_user", None, None);
    assert!(!matches_refresh_origin(&other_secret, &info));
}

#[tokio::test]
async fn single_flight_deduplicates_concurrent_refreshes_and_preserves_key_id() {
    let (_tmp, shared) = build_test_shared();
    let now = shared.now_ms() / 1000;
    let old_jwt = make_jwt(now + 60, now - 3600);
    let new_jwt = make_jwt(now + 7200, now);

    let key1 = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "primary-account",
        &oauth_secret_json(
            &old_jwt,
            "rt_initial_1111",
            Some(now + 60),
            Some(now - 3600),
        ),
        3,
        5,
    );
    let key2 = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "backup-account",
        "sk-other-key-unchanged",
        1,
        10,
    );

    let mock = MockExecutor::new(vec![ScriptedCall {
        delay: Duration::from_millis(60),
        gate_started: None,
        gate_release: None,
        result: Ok(json!({
            "auth_type": "oauth",
            "access_token": new_jwt,
            "refresh_token": "rt_rotated_2222",
            "expires_at": now + 7200,
            "last_refresh": now,
        })),
    }]);
    shared.provider_oauth.set_executor(Arc::clone(&mock) as _);

    let target = OAuthKeyTarget {
        plugin_id: "provider-codex".into(),
        pool_id: "codex".into(),
        key_id: key1,
    };

    let (r1, r2, r3, r4) = tokio::join!(
        shared.provider_oauth.refresh_key(
            &shared,
            target.clone(),
            "codex".into(),
            RefreshReason::ProactiveExpiry
        ),
        shared.provider_oauth.refresh_key(
            &shared,
            target.clone(),
            "codex".into(),
            RefreshReason::ProactiveExpiry
        ),
        shared.provider_oauth.refresh_key(
            &shared,
            target.clone(),
            "codex".into(),
            RefreshReason::ProactiveExpiry
        ),
        shared.provider_oauth.refresh_key(
            &shared,
            target.clone(),
            "codex".into(),
            RefreshReason::ProactiveExpiry
        ),
    );
    assert_eq!(r1, RefreshOutcome::Refreshed);
    assert_eq!(r2, RefreshOutcome::Refreshed);
    assert_eq!(r3, RefreshOutcome::Refreshed);
    assert_eq!(r4, RefreshOutcome::Refreshed);
    assert_eq!(
        mock.call_count(),
        1,
        "concurrent callers must share 1 flight"
    );

    // 校验磁盘配置中 key_id / label / weight / priority 及其他密钥均保持不变
    let disk_cfg = GatewayConfig::load(&shared.dirs.data.join("gateway.json"), &shared.key)
        .expect("reload gateway.json");
    let keys = disk_cfg
        .pool_keys(&shared.key, "provider-codex", "codex")
        .expect("pool_keys");
    assert_eq!(keys.len(), 2);
    let k1 = keys.iter().find(|k| k.id == key1).expect("same key_id");
    assert_eq!(k1.label, "primary-account");
    assert_eq!(k1.weight, 3);
    assert_eq!(k1.priority, 5);
    let parsed: Value = serde_json::from_str(&k1.secret).expect("json secret");
    assert_eq!(parsed["refresh_token"], "rt_rotated_2222");
    assert_eq!(parsed["access_token"], new_jwt);

    let k2 = keys
        .iter()
        .find(|k| k.id == key2)
        .expect("other key intact");
    assert_eq!(k2.secret, "sk-other-key-unchanged");

    // 校验内存中 HostKeyPools 与脱敏快照包含新旧令牌
    let mem_entries = shared.keypools.pool_entries("provider-codex", "codex");
    let mem_k1 = mem_entries
        .iter()
        .find(|(id, _, _)| *id == key1)
        .expect("mem k1");
    assert!(mem_k1.1.contains("rt_rotated_2222"));
    let scrubbed = shared.keypools.redact(&format!(
        "old=rt_initial_1111 new=rt_rotated_2222 old_at={old_jwt} new_at={new_jwt}"
    ));
    assert!(!scrubbed.contains("rt_initial_1111"));
    assert!(!scrubbed.contains("rt_rotated_2222"));
    assert!(!scrubbed.contains(&old_jwt));
    assert!(!scrubbed.contains(&new_jwt));
}

#[tokio::test]
async fn cancel_immune_refresh_persists_rotated_token_even_when_caller_drops() {
    let (_tmp, shared) = build_test_shared();
    let now = shared.now_ms() / 1000;
    let old_jwt = make_jwt(now + 30, now - 3600);
    let new_jwt = make_jwt(now + 7200, now);

    let key_id = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "cancel-test",
        &oauth_secret_json(
            &old_jwt,
            "rt_before_cancel",
            Some(now + 30),
            Some(now - 3600),
        ),
        1,
        0,
    );

    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mock = MockExecutor::new(vec![ScriptedCall {
        delay: Duration::ZERO,
        gate_started: Some(Arc::clone(&started)),
        gate_release: Some(Arc::clone(&release)),
        result: Ok(json!({
            "auth_type": "oauth",
            "access_token": new_jwt,
            "refresh_token": "rt_after_cancel_rotated",
            "expires_at": now + 7200,
            "last_refresh": now,
        })),
    }]);
    shared.provider_oauth.set_executor(Arc::clone(&mock) as _);

    let target = OAuthKeyTarget {
        plugin_id: "provider-codex".into(),
        pool_id: "codex".into(),
        key_id,
    };

    // 模拟调用方在刷新中途断开/超时，主动 drop future
    let timed_out = tokio::time::timeout(
        Duration::from_millis(40),
        shared.provider_oauth.refresh_key(
            &shared,
            target.clone(),
            "codex".into(),
            RefreshReason::ProactiveExpiry,
        ),
    )
    .await;
    assert!(
        timed_out.is_err(),
        "caller future must be dropped on timeout"
    );

    // 确认后台任务仍在执行并放行
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let entries = shared.keypools.pool_entries("provider-codex", "codex");
            if entries
                .iter()
                .any(|(id, sec, _)| *id == key_id && sec.contains("rt_after_cancel_rotated"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("detached refresh must complete and persist after caller dropped");

    let disk_cfg = GatewayConfig::load(&shared.dirs.data.join("gateway.json"), &shared.key)
        .expect("reload config");
    let keys = disk_cfg
        .pool_keys(&shared.key, "provider-codex", "codex")
        .expect("pool_keys");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].id, key_id);
    assert!(keys[0].secret.contains("rt_after_cancel_rotated"));
}

#[tokio::test]
async fn concurrent_relogin_is_not_overwritten_by_stale_refresh_or_marked_invalid() {
    let (_tmp, shared) = build_test_shared();
    let now = shared.now_ms() / 1000;
    let old_jwt = make_jwt(now + 60, now - 3600);
    let user_new_jwt = make_jwt(now + 9999, now);

    let key_id = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "reauth-race",
        &oauth_secret_json(&old_jwt, "rt_old_session", Some(now + 60), Some(now - 3600)),
        1,
        0,
    );

    // 场景 1：刷新中途用户重新登录，过时刷新成功返回不能覆盖新凭据
    let started1 = Arc::new(Notify::new());
    let release1 = Arc::new(Notify::new());
    let mock1 = MockExecutor::new(vec![ScriptedCall {
        delay: Duration::ZERO,
        gate_started: Some(Arc::clone(&started1)),
        gate_release: Some(Arc::clone(&release1)),
        result: Ok(json!({
            "auth_type": "oauth",
            "access_token": "at_stale_overwrite_attempt",
            "refresh_token": "rt_stale_overwrite_attempt",
            "expires_at": now + 3600,
        })),
    }]);
    shared.provider_oauth.set_executor(Arc::clone(&mock1) as _);

    let target = OAuthKeyTarget {
        plugin_id: "provider-codex".into(),
        pool_id: "codex".into(),
        key_id,
    };
    let s_clone = Arc::clone(&shared);
    let t_clone = target.clone();
    let refresh_task = tokio::spawn(async move {
        s_clone
            .provider_oauth
            .refresh_key(&s_clone, t_clone, "codex".into(), RefreshReason::Forced)
            .await
    });

    started1.notified().await;
    // 用户并发重新登录写入新凭据
    let user_new_secret = oauth_secret_json(
        &user_new_jwt,
        "rt_user_fresh_login",
        Some(now + 9999),
        Some(now),
    );
    replace_pool_key_secret(&shared, "provider-codex", "codex", key_id, &user_new_secret);

    release1.notify_one();
    let outcome1 = refresh_task.await.expect("join");
    assert_eq!(outcome1, RefreshOutcome::NotNeeded);

    let cur_keys = shared
        .config()
        .pool_keys(&shared.key, "provider-codex", "codex")
        .expect("keys");
    assert!(
        cur_keys[0].secret.contains("rt_user_fresh_login"),
        "fresh user login must not be overwritten by stale refresh"
    );

    // 场景 2：刷新中途用户再次重新登录，过时刷新返回 needs-reauth 不能把新凭据标为 Invalid
    let started2 = Arc::new(Notify::new());
    let release2 = Arc::new(Notify::new());
    let mock2 = MockExecutor::new(vec![ScriptedCall {
        delay: Duration::ZERO,
        gate_started: Some(Arc::clone(&started2)),
        gate_release: Some(Arc::clone(&release2)),
        result: Err(RefreshExecError::Plugin(PluginError::new(
            ErrorCode::NeedsReauth,
            "refresh_token_reused",
        ))),
    }]);
    shared.provider_oauth.set_executor(Arc::clone(&mock2) as _);

    let s_clone = Arc::clone(&shared);
    let t_clone = target.clone();
    let refresh_task2 = tokio::spawn(async move {
        s_clone
            .provider_oauth
            .refresh_key(&s_clone, t_clone, "codex".into(), RefreshReason::Forced)
            .await
    });

    started2.notified().await;
    let user_newer_secret = oauth_secret_json(
        &user_new_jwt,
        "rt_user_second_login",
        Some(now + 12000),
        Some(now + 10),
    );
    replace_pool_key_secret(
        &shared,
        "provider-codex",
        "codex",
        key_id,
        &user_newer_secret,
    );

    release2.notify_one();
    let _ = refresh_task2.await.expect("join 2");
    assert_eq!(
        shared
            .keypools
            .key_health("provider-codex", "codex", key_id),
        Some(Health::Healthy),
        "stale needs-reauth must NOT poison newly re-authenticated key"
    );
}

#[tokio::test]
async fn keepalive_pass_handles_expiring_idle_stagger_backoff_and_needs_reauth() {
    let (_tmp, shared) = build_test_shared();
    register_active_provider_plugin(&shared, "provider-codex");

    let base_now = 1_800_000_000u64;
    let exp_jwt = make_jwt(base_now + 120, base_now - 3600);
    let long_jwt = make_jwt(base_now + 30 * 86400, base_now - 10 * 86400);
    let fresh_jwt = make_jwt(base_now + 24 * 3600, base_now - 60);

    // 1. 临近过期（exp <= now + 5m）
    let k_expiring = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "expiring",
        &oauth_secret_json(
            &exp_jwt,
            "rt_exp_1",
            Some(base_now + 120),
            Some(base_now - 3600),
        ),
        1,
        0,
    );
    // 2. 闲置 10 天（>= 8d）
    let k_idle_a = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "idle-a",
        &oauth_secret_json(
            &long_jwt,
            "rt_idle_a",
            Some(base_now + 30 * 86400),
            Some(base_now - 10 * 86400),
        ),
        1,
        1,
    );
    // 3. 闲置 9 天（>= 8d，验证错峰：同轮只刷新 1 个闲置账号）
    let k_idle_b = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "idle-b",
        &oauth_secret_json(
            &long_jwt,
            "rt_idle_b",
            Some(base_now + 30 * 86400),
            Some(base_now - 9 * 86400),
        ),
        1,
        2,
    );
    // 4. 新鲜账号（不应触发刷新）
    let _k_fresh = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "fresh",
        &oauth_secret_json(
            &fresh_jwt,
            "rt_fresh",
            Some(base_now + 24 * 3600),
            Some(base_now - 60),
        ),
        1,
        3,
    );

    let new_jwt = make_jwt(base_now + 20 * 86400, base_now);
    let mock = MockExecutor::new(vec![
        // Pass 1: expiring 成功
        ScriptedCall {
            delay: Duration::ZERO,
            gate_started: None,
            gate_release: None,
            result: Ok(json!({
                "auth_type": "oauth",
                "access_token": new_jwt,
                "refresh_token": "rt_exp_rotated",
                "expires_at": base_now + 20 * 86400,
                "last_refresh": base_now,
            })),
        },
        // Pass 1: idle_a（最久未刷新）成功
        ScriptedCall {
            delay: Duration::ZERO,
            gate_started: None,
            gate_release: None,
            result: Ok(json!({
                "auth_type": "oauth",
                "access_token": new_jwt,
                "refresh_token": "rt_idle_a_rotated",
                "expires_at": base_now + 20 * 86400,
                "last_refresh": base_now,
            })),
        },
        // Pass 3 (+1h): idle_b 遭遇临时错误（超时）-> 不标 Invalid，进入退避
        ScriptedCall {
            delay: Duration::ZERO,
            gate_started: None,
            gate_release: None,
            result: Err(RefreshExecError::Call(CallError::Timeout)),
        },
        // Pass 5 (退避结束后): idle_b 返回 needs-reauth -> 标记 Invalid
        ScriptedCall {
            delay: Duration::ZERO,
            gate_started: None,
            gate_release: None,
            result: Err(RefreshExecError::Plugin(PluginError::new(
                ErrorCode::NeedsReauth,
                "refresh_token_expired",
            ))),
        },
    ]);
    shared.provider_oauth.set_executor(Arc::clone(&mock) as _);

    // Pass 1: 刷新 expiring + idle_a（跳过 idle_b 错峰，跳过 fresh）
    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, base_now)
        .await;
    assert_eq!(
        mock.recorded_calls(),
        vec![
            (
                "provider-codex".into(),
                "codex".into(),
                "codex".into(),
                k_expiring,
                RefreshReason::ProactiveExpiry
            ),
            (
                "provider-codex".into(),
                "codex".into(),
                "codex".into(),
                k_idle_a,
                RefreshReason::Scheduled
            ),
        ]
    );

    // 校验 oauth-keepalive.json 不含任何令牌明文
    let state_raw = std::fs::read_to_string(shared.dirs.state.join(KEEPALIVE_STATE_FILENAME))
        .expect("state file");
    assert!(!state_raw.contains("rt_exp_rotated"));
    assert!(!state_raw.contains("rt_idle_a_rotated"));
    assert!(!state_raw.contains(&new_jwt));

    // Pass 2 (+5m): 仍在 1h 错峰窗口内，不刷新 idle_b
    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, base_now + 300)
        .await;
    assert_eq!(mock.call_count(), 2);

    // Pass 3 (+1h): 错峰结束，尝试刷新 idle_b，遭遇临时超时错误 -> 保持 Healthy 且进入 60s 退避
    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, base_now + 3600)
        .await;
    assert_eq!(mock.call_count(), 3);
    assert_eq!(
        shared
            .keypools
            .key_health("provider-codex", "codex", k_idle_b),
        Some(Health::Healthy),
        "transient error must NOT mark key Invalid"
    );

    // Pass 4 (+1h + 30s): 仍在 60s 退避期内，跳过 idle_b
    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, base_now + 3630)
        .await;
    assert_eq!(mock.call_count(), 3);

    // Pass 5 (+1h + 61s): 退避结束，idle_b 返回 needs-reauth -> 标记 Invalid 并落盘 keypool-health.json
    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, base_now + 3661)
        .await;
    assert_eq!(mock.call_count(), 4);
    assert_eq!(
        shared
            .keypools
            .key_health("provider-codex", "codex", k_idle_b),
        Some(Health::Invalid)
    );
    let health_file =
        std::fs::read_to_string(shared.dirs.keypool_health_path()).expect("health file");
    assert!(health_file.contains("\"status\": \"invalid\""));

    // Pass 6 (+2h): Invalid 账号不再被保活轮询重试
    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, base_now + 7200)
        .await;
    assert_eq!(mock.call_count(), 4);
}

#[tokio::test]
async fn pre_call_refresh_before_models_rotates_token_and_recovers_cooling_health() {
    let (_tmp, shared) = build_test_shared();
    let now = shared.now_ms() / 1000;
    let exp_jwt = make_jwt(now + 45, now - 3600);
    let new_jwt = make_jwt(now + 7200, now);

    let key_id = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "precall-account",
        &oauth_secret_json(&exp_jwt, "rt_precall_old", Some(now + 45), Some(now - 3600)),
        1,
        0,
    );
    // 先标记为冷却态，验证刷新成功后原地恢复为 Healthy
    shared.keypools.report(
        "provider-codex",
        "codex",
        &key_id.to_string(),
        KeyOutcome::QuotaExhausted(Some(Duration::from_secs(600))),
    );
    assert_eq!(
        shared
            .keypools
            .key_health("provider-codex", "codex", key_id),
        Some(Health::Cooldown)
    );

    let mock = MockExecutor::new(vec![ScriptedCall {
        delay: Duration::from_millis(30),
        gate_started: None,
        gate_release: None,
        result: Ok(json!({
            "auth_type": "oauth",
            "access_token": new_jwt,
            "refresh_token": "rt_precall_new",
            "expires_at": now + 7200,
            "last_refresh": now,
        })),
    }]);
    shared.provider_oauth.set_executor(Arc::clone(&mock) as _);

    // 模拟 models 派发前调用 ensure_pool_fresh_before_call
    shared
        .provider_oauth
        .ensure_pool_fresh_before_call(&shared, "provider-codex", "codex", "codex")
        .await;
    assert_eq!(mock.call_count(), 1);
    assert_eq!(
        shared
            .keypools
            .key_health("provider-codex", "codex", key_id),
        Some(Health::Healthy)
    );

    // KeyPool 现在直接把新令牌租给 models / call，且二次预检不再触发刷新
    let lease = shared
        .keypools
        .acquire("provider-codex", "codex")
        .expect("acquire fresh key");
    assert_eq!(lease.key_id, key_id.to_string());
    assert!(lease.secret.contains("rt_precall_new"));
    assert!(lease.secret.contains(&new_jwt));

    shared
        .provider_oauth
        .ensure_pool_fresh_before_call(&shared, "provider-codex", "codex", "codex")
        .await;
    assert_eq!(
        mock.call_count(),
        1,
        "fresh token must skip redundant refresh"
    );
}

#[tokio::test]
async fn unsupported_refresh_skips_until_secret_changes_and_pre_call_survives_models_budget_drop() {
    let (_tmp, shared) = build_test_shared();
    register_active_provider_plugin(&shared, "provider-codex");

    let now = shared.now_ms() / 1000;
    let exp_jwt = make_jwt(now + 30, now - 3600);
    let new_jwt = make_jwt(now + 7200, now);

    // 1. 测试 unsupported：不标记 Invalid，相同指纹后续巡检跳过，更换凭据后恢复刷新
    let k_unsup = add_pool_key_and_rebuild(
        &shared,
        "provider-codex",
        "codex",
        "unsup",
        &oauth_secret_json(&exp_jwt, "rt_unsup_v1", Some(now + 30), Some(now - 3600)),
        1,
        0,
    );

    let mock_unsup = MockExecutor::new(vec![
        ScriptedCall {
            delay: Duration::ZERO,
            gate_started: None,
            gate_release: None,
            result: Err(RefreshExecError::Plugin(PluginError::new(
                ErrorCode::Unsupported,
                "not refreshable",
            ))),
        },
        ScriptedCall {
            delay: Duration::ZERO,
            gate_started: None,
            gate_release: None,
            result: Ok(json!({
                "auth_type": "oauth",
                "access_token": new_jwt,
                "refresh_token": "rt_unsup_v2_rotated",
                "expires_at": now + 7200,
                "last_refresh": now,
            })),
        },
    ]);
    shared
        .provider_oauth
        .set_executor(Arc::clone(&mock_unsup) as _);

    let _ = shared.provider_oauth.run_keepalive_pass(&shared, now).await;
    assert_eq!(mock_unsup.call_count(), 1);
    assert_eq!(
        shared
            .keypools
            .key_health("provider-codex", "codex", k_unsup),
        Some(Health::Healthy)
    );
    // 相同 secret 再次巡检被跳过
    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, now + 60)
        .await;
    assert_eq!(mock_unsup.call_count(), 1);

    // 更换 secret 后不再被旧 unsupported 屏蔽，顺利完成刷新
    let replaced_secret =
        oauth_secret_json(&exp_jwt, "rt_unsup_v2", Some(now + 30), Some(now - 3600));
    replace_pool_key_secret(
        &shared,
        "provider-codex",
        "codex",
        k_unsup,
        &replaced_secret,
    );

    let _ = shared
        .provider_oauth
        .run_keepalive_pass(&shared, now + 60)
        .await;
    assert_eq!(mock_unsup.call_count(), 2);
    let entries = shared.keypools.pool_entries("provider-codex", "codex");
    assert!(entries[0].1.contains("rt_unsup_v2_rotated"));

    // 2. 模拟 models 调用方在 pre-call 刷新期间被短超时取消，脱离任务仍完成写回
    let exp2_secret = oauth_secret_json(
        &exp_jwt,
        "rt_models_race_old",
        Some(now + 20),
        Some(now - 3600),
    );
    replace_pool_key_secret(&shared, "provider-codex", "codex", k_unsup, &exp2_secret);

    let release = Arc::new(Notify::new());
    let mock_slow = MockExecutor::new(vec![ScriptedCall {
        delay: Duration::ZERO,
        gate_started: None,
        gate_release: Some(Arc::clone(&release)),
        result: Ok(json!({
            "auth_type": "oauth",
            "access_token": new_jwt,
            "refresh_token": "rt_models_race_new",
            "expires_at": now + 7200,
            "last_refresh": now,
        })),
    }]);
    shared
        .provider_oauth
        .set_executor(Arc::clone(&mock_slow) as _);

    let pre_call_timed_out = tokio::time::timeout(
        Duration::from_millis(30),
        shared.provider_oauth.ensure_pool_fresh_before_call(
            &shared,
            "provider-codex",
            "codex",
            "codex",
        ),
    )
    .await;
    assert!(pre_call_timed_out.is_err());

    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let entries = shared.keypools.pool_entries("provider-codex", "codex");
            if entries
                .iter()
                .any(|(id, sec, _)| *id == k_unsup && sec.contains("rt_models_race_new"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("detached pre-call refresh must complete writeback after models caller cancelled");
}
