mod inspect;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use zenpie_core::Health;
use zenpie_core::config::UpdatePoolKey;
use zenpie_host::bus::{BoxFuture, CallContext, ErrorCode, PluginError};
use zenpie_host::wasm::{CallError, KeyOutcome, unwrap_result};

use self::inspect::{
    OAuthSecretInfo, inspect_oauth_secret, is_valid_refreshed_credential, matches_refresh_origin,
    secret_fingerprint,
};
use super::providers::{parse_provider_descriptors, redact_quota_message};
use crate::gateway::provider_models::active_provider_plugins;
use crate::gateway::{GatewayError, Shared, lock, shutdown_signal};

/// 距离访问令牌过期不足 5 分钟时触发主动刷新（对齐 codex-rs / magpie）。
pub(crate) const PROACTIVE_EXPIRY_LEAD_SECS: u64 = 5 * 60;
/// 闲置账号每 8 天保活一次（对齐 codex-rs `TOKEN_REFRESH_INTERVAL` 与 magpie `keepAliveEvery`）。
pub(crate) const KEEP_ALIVE_IDLE_SECS: u64 = 8 * 24 * 3600;
/// `provider#refresh` 脱离调用方取消的独立超时预算。
pub(crate) const PROVIDER_REFRESH_BUDGET: Duration = Duration::from_secs(30);
/// 后台保活循环首次巡检延迟。
const KEEPALIVE_INITIAL_DELAY: Duration = Duration::from_secs(30);
/// 后台保活循环最短休眠，防止退避态自旋。
const KEEPALIVE_MIN_POLL: Duration = Duration::from_secs(15);
/// 后台保活循环最长休眠，保证新登录凭据及时被发现。
const KEEPALIVE_MAX_POLL: Duration = Duration::from_secs(5 * 60);
/// `list-providers` 元数据查询预算。
const PROVIDER_LIST_BUDGET: Duration = Duration::from_secs(10);
/// 临近过期刷新失败的指数退避上限（30 分钟，对齐 magpie `keepAliveBackoff`）。
const PROACTIVE_BACKOFF_MAX_SECS: u64 = 30 * 60;
/// 8 天闲置保活失败的指数退避上限（6 小时，对齐 magpie `keepAliveRetry`）。
const SCHEDULED_BACKOFF_MAX_SECS: u64 = 6 * 3600;
/// 多账号闲置保活错峰间隔（每小时最多 1 个闲置账号，对齐 magpie `keepAliveAtOnce = 1`）。
const SCHEDULED_STAGGER_SECS: u64 = 3600;
/// 持久化状态文件名（仅保存不可逆指纹与时间戳，不含任何凭据明文）。
const KEEPALIVE_STATE_FILENAME: &str = "oauth-keepalive.json";
const KEEPALIVE_STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct OAuthKeyTarget {
    pub(crate) plugin_id: String,
    pub(crate) pool_id: String,
    pub(crate) key_id: u64,
}

impl OAuthKeyTarget {
    fn state_key(&self) -> String {
        format!("{}/{}/{}", self.plugin_id, self.pool_id, self.key_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefreshReason {
    ProactiveExpiry,
    Scheduled,
    #[cfg(test)]
    Forced,
}

impl RefreshReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            RefreshReason::ProactiveExpiry => "proactive_expiry",
            RefreshReason::Scheduled => "scheduled",
            #[cfg(test)]
            RefreshReason::Forced => "forced",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RefreshOutcome {
    Refreshed,
    NotNeeded,
    Unsupported,
    NeedsReauth(String),
    TransientError(String),
}

#[derive(Debug)]
pub(crate) enum RefreshExecError {
    Plugin(PluginError),
    Call(CallError),
}

pub(crate) struct RefreshRequest {
    pub(crate) plugin_id: String,
    pub(crate) provider_id: String,
    pub(crate) pool_id: String,
    pub(crate) key_id: u64,
    pub(crate) raw_secret: String,
    pub(crate) reason: RefreshReason,
}

pub(crate) trait ProviderRefreshExecutor: Send + Sync + fmt::Debug + 'static {
    fn invoke(
        &self,
        s: Arc<Shared>,
        req: RefreshRequest,
    ) -> BoxFuture<'static, Result<Value, RefreshExecError>>;
}

#[derive(Debug, Default)]
struct WasmRefreshExecutor;

impl ProviderRefreshExecutor for WasmRefreshExecutor {
    fn invoke(
        &self,
        s: Arc<Shared>,
        req: RefreshRequest,
    ) -> BoxFuture<'static, Result<Value, RefreshExecError>> {
        Box::pin(async move {
            let plugin = s
                .loader
                .plugin(&req.plugin_id)
                .await
                .map_err(|e| RefreshExecError::Call(CallError::Trap(e.to_string())))?;
            let reason = req.reason.as_str();
            let args = serde_json::to_vec(&json!({
                "provider-id": req.provider_id,
                "cred": {
                    "secret": req.raw_secret,
                    "pool": req.pool_id,
                    "key_id": req.key_id.to_string(),
                    "reason": reason,
                },
                "reason": reason,
            }))
            .unwrap_or_default();
            let ctx = s.call_ctx_for_scope(
                PROVIDER_REFRESH_BUDGET,
                zenpie_x::proxy::ProxyScope::Inference {
                    agent_id: None,
                    plugin_id: &req.plugin_id,
                    provider_id: Some(&req.provider_id),
                },
            );
            let out = plugin
                .call(&ctx, "provider", "refresh", args)
                .await
                .map_err(RefreshExecError::Call)?;
            unwrap_result(out.value.unwrap_or(Value::Null)).map_err(RefreshExecError::Plugin)
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedKeyKeepAlive {
    secret_sha256: String,
    #[serde(default)]
    last_refreshed_at: u64,
    #[serde(default)]
    unsupported: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct KeepAliveStateFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    entries: BTreeMap<String, PersistedKeyKeepAlive>,
}

#[derive(Debug, Clone, Copy)]
struct FailureBackoff {
    consecutive_failures: u32,
    retry_after_secs: u64,
}

#[derive(Debug, Default)]
struct KeepAliveRuntimeState {
    persisted: BTreeMap<String, PersistedKeyKeepAlive>,
    backoff: BTreeMap<(OAuthKeyTarget, String), FailureBackoff>,
    next_scheduled_at: u64,
}

struct FlightCleanupGuard {
    flights: Arc<Mutex<BTreeMap<OAuthKeyTarget, watch::Receiver<Option<RefreshOutcome>>>>>,
    target: OAuthKeyTarget,
    tx: watch::Sender<Option<RefreshOutcome>>,
}

impl Drop for FlightCleanupGuard {
    fn drop(&mut self) {
        if self.tx.borrow().is_none() {
            self.tx.send_replace(Some(RefreshOutcome::TransientError(
                "刷新后台任务异常中断".into(),
            )));
        }
        lock(&self.flights).remove(&self.target);
    }
}

/// 宿主机侧 Provider OAuth 单飞刷新与后台保活协调器。
pub(crate) struct ProviderOAuthCoordinator {
    state_path: PathBuf,
    persist_lock: Mutex<()>,
    state: Mutex<KeepAliveRuntimeState>,
    flights: Arc<Mutex<BTreeMap<OAuthKeyTarget, watch::Receiver<Option<RefreshOutcome>>>>>,
    executor: Mutex<Arc<dyn ProviderRefreshExecutor>>,
    wake: Notify,
}

impl fmt::Debug for ProviderOAuthCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderOAuthCoordinator")
            .field("state_path", &self.state_path)
            .finish_non_exhaustive()
    }
}

fn exponential_backoff_secs(consecutive_failures: u32, reason: RefreshReason) -> u64 {
    let max_secs = match reason {
        RefreshReason::Scheduled => SCHEDULED_BACKOFF_MAX_SECS,
        RefreshReason::ProactiveExpiry => PROACTIVE_BACKOFF_MAX_SECS,
        #[cfg(test)]
        RefreshReason::Forced => PROACTIVE_BACKOFF_MAX_SECS,
    };
    let shift = consecutive_failures.saturating_sub(1).min(16);
    60u64.saturating_mul(1u64 << shift).min(max_secs)
}

impl ProviderOAuthCoordinator {
    pub(crate) fn open(state_dir: &Path) -> Self {
        Self::open_with_executor(state_dir, Arc::new(WasmRefreshExecutor))
    }

    pub(crate) fn open_with_executor(
        state_dir: &Path,
        executor: Arc<dyn ProviderRefreshExecutor>,
    ) -> Self {
        let state_path = state_dir.join(KEEPALIVE_STATE_FILENAME);
        let mut persisted = BTreeMap::new();
        if let Ok(raw) = std::fs::read(&state_path)
            && let Ok(file) = serde_json::from_slice::<KeepAliveStateFile>(&raw)
            && file.schema_version == KEEPALIVE_STATE_SCHEMA_VERSION
        {
            persisted = file.entries;
        }
        Self {
            state_path,
            persist_lock: Mutex::new(()),
            state: Mutex::new(KeepAliveRuntimeState {
                persisted,
                backoff: BTreeMap::new(),
                next_scheduled_at: 0,
            }),
            flights: Arc::new(Mutex::new(BTreeMap::new())),
            executor: Mutex::new(executor),
            wake: Notify::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_executor(&self, executor: Arc<dyn ProviderRefreshExecutor>) {
        *lock(&self.executor) = executor;
    }

    fn current_executor(&self) -> Arc<dyn ProviderRefreshExecutor> {
        Arc::clone(&lock(&self.executor))
    }

    pub(crate) fn notify_wake(&self) {
        self.wake.notify_one();
    }

    fn persist_entries(&self, entries: &BTreeMap<String, PersistedKeyKeepAlive>) {
        let _guard = lock(&self.persist_lock);
        let file = KeepAliveStateFile {
            schema_version: KEEPALIVE_STATE_SCHEMA_VERSION,
            entries: entries.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&file) {
            let _ = zenpie_x::atomic_write(&self.state_path, &bytes);
        }
    }

    fn is_unsupported(&self, target: &OAuthKeyTarget, secret_sha256: &str) -> bool {
        let st = lock(&self.state);
        st.persisted
            .get(&target.state_key())
            .is_some_and(|e| e.unsupported && e.secret_sha256 == secret_sha256)
    }

    fn backoff_until(&self, target: &OAuthKeyTarget, secret_sha256: &str, now: u64) -> Option<u64> {
        let st = lock(&self.state);
        st.backoff
            .get(&(target.clone(), secret_sha256.to_string()))
            .filter(|b| b.retry_after_secs > now)
            .map(|b| b.retry_after_secs)
    }

    fn record_success(
        &self,
        target: &OAuthKeyTarget,
        old_sha256: &str,
        new_sha256: &str,
        now: u64,
    ) {
        let snapshot = {
            let mut st = lock(&self.state);
            st.backoff.remove(&(target.clone(), old_sha256.to_string()));
            st.backoff.remove(&(target.clone(), new_sha256.to_string()));
            st.persisted.insert(
                target.state_key(),
                PersistedKeyKeepAlive {
                    secret_sha256: new_sha256.to_string(),
                    last_refreshed_at: now,
                    unsupported: false,
                },
            );
            st.persisted.clone()
        };
        self.persist_entries(&snapshot);
    }

    fn record_unsupported(&self, target: &OAuthKeyTarget, secret_sha256: &str, now: u64) {
        let snapshot = {
            let mut st = lock(&self.state);
            st.backoff
                .remove(&(target.clone(), secret_sha256.to_string()));
            st.persisted.insert(
                target.state_key(),
                PersistedKeyKeepAlive {
                    secret_sha256: secret_sha256.to_string(),
                    last_refreshed_at: now,
                    unsupported: true,
                },
            );
            st.persisted.clone()
        };
        self.persist_entries(&snapshot);
    }

    fn record_transient_failure(
        &self,
        target: &OAuthKeyTarget,
        secret_sha256: &str,
        reason: RefreshReason,
        now: u64,
    ) -> u64 {
        let mut st = lock(&self.state);
        let key = (target.clone(), secret_sha256.to_string());
        let failures = st
            .backoff
            .get(&key)
            .map_or(1, |b| b.consecutive_failures.saturating_add(1));
        let wait_secs = exponential_backoff_secs(failures, reason);
        st.backoff.insert(
            key,
            FailureBackoff {
                consecutive_failures: failures,
                retry_after_secs: now.saturating_add(wait_secs),
            },
        );
        wait_secs
    }

    fn clear_backoff(&self, target: &OAuthKeyTarget, secret_sha256: &str) {
        lock(&self.state)
            .backoff
            .remove(&(target.clone(), secret_sha256.to_string()));
    }

    fn effective_last_refresh(
        &self,
        target: &OAuthKeyTarget,
        info: &OAuthSecretInfo,
        now: u64,
    ) -> u64 {
        let key = target.state_key();
        let (last_known, need_persist) = {
            let mut st = lock(&self.state);
            let stored = st
                .persisted
                .get(&key)
                .filter(|e| e.secret_sha256 == info.secret_sha256)
                .map(|e| e.last_refreshed_at)
                .filter(|&ts| ts > 0);
            match (info.last_refresh, stored) {
                (Some(a), Some(b)) => (a.max(b), None),
                (Some(a), None) => (a, None),
                (None, Some(b)) => (b, None),
                (None, None) => {
                    st.persisted.insert(
                        key,
                        PersistedKeyKeepAlive {
                            secret_sha256: info.secret_sha256.clone(),
                            last_refreshed_at: now,
                            unsupported: false,
                        },
                    );
                    (now, Some(st.persisted.clone()))
                }
            }
        };
        if let Some(snapshot) = need_persist {
            self.persist_entries(&snapshot);
        }
        last_known
    }

    fn prune_missing_keys(&self, live_keys: &BTreeSet<(OAuthKeyTarget, String)>) {
        let live_state_keys: BTreeSet<String> =
            live_keys.iter().map(|(t, _)| t.state_key()).collect();
        let snapshot = {
            let mut st = lock(&self.state);
            let before_persisted = st.persisted.len();
            st.persisted.retain(|k, _| live_state_keys.contains(k));
            st.backoff.retain(|k, _| live_keys.contains(k));
            (st.persisted.len() != before_persisted).then(|| st.persisted.clone())
        };
        if let Some(snapshot) = snapshot {
            self.persist_entries(&snapshot);
        }
    }

    /// 单飞且免疫调用方取消的 OAuth 刷新入口。
    /// 即使调用方 future 被 drop / 超时取消，后台脱离任务仍会完成刷新并原子写回新令牌。
    #[cfg(test)]
    pub(crate) async fn refresh_key(
        self: &Arc<Self>,
        s: &Arc<Shared>,
        target: OAuthKeyTarget,
        provider_id: String,
        reason: RefreshReason,
    ) -> RefreshOutcome {
        self.refresh_key_at(s, target, provider_id, reason, s.now_ms() / 1000)
            .await
    }

    pub(crate) async fn refresh_key_at(
        self: &Arc<Self>,
        s: &Arc<Shared>,
        target: OAuthKeyTarget,
        provider_id: String,
        reason: RefreshReason,
        now: u64,
    ) -> RefreshOutcome {
        let mut rx = {
            let mut flights = lock(&self.flights);
            if let Some(existing) = flights.get(&target) {
                existing.clone()
            } else {
                let (tx, rx) = watch::channel(None);
                flights.insert(target.clone(), rx.clone());
                let coord = Arc::clone(self);
                let shared = Arc::clone(s);
                let task_target = target.clone();
                let flights_arc = Arc::clone(&self.flights);
                tokio::spawn(async move {
                    let guard = FlightCleanupGuard {
                        flights: flights_arc,
                        target: task_target.clone(),
                        tx,
                    };
                    let outcome = coord
                        .execute_refresh(&shared, &task_target, &provider_id, reason, now)
                        .await;
                    guard.tx.send_replace(Some(outcome));
                });
                rx
            }
        };

        match rx.wait_for(Option::is_some).await {
            Ok(guard) => guard
                .clone()
                .unwrap_or_else(|| RefreshOutcome::TransientError("刷新任务无结果".into())),
            Err(_) => RefreshOutcome::TransientError("刷新通道已关闭".into()),
        }
    }

    async fn execute_refresh(
        &self,
        s: &Arc<Shared>,
        target: &OAuthKeyTarget,
        provider_id: &str,
        reason: RefreshReason,
        started_now: u64,
    ) -> RefreshOutcome {
        let Some(raw_secret) = read_config_key_secret(s, target) else {
            return RefreshOutcome::NotNeeded;
        };
        let Some(started) = inspect_oauth_secret(&raw_secret) else {
            return RefreshOutcome::NotNeeded;
        };

        if reason == RefreshReason::ProactiveExpiry
            && let Some(exp) = started.expires_at
            && started_now.saturating_add(PROACTIVE_EXPIRY_LEAD_SECS) < exp
        {
            return RefreshOutcome::NotNeeded;
        }

        let t0 = Instant::now();
        let executor = self.current_executor();
        let exec_res = executor
            .invoke(
                Arc::clone(s),
                RefreshRequest {
                    plugin_id: target.plugin_id.clone(),
                    provider_id: provider_id.to_string(),
                    pool_id: target.pool_id.clone(),
                    key_id: target.key_id,
                    raw_secret,
                    reason,
                },
            )
            .await;

        let finished_now = started_now.saturating_add(t0.elapsed().as_secs());
        match exec_res {
            Ok(val) => {
                if !is_valid_refreshed_credential(&val) {
                    self.record_success(
                        target,
                        &started.secret_sha256,
                        &started.secret_sha256,
                        finished_now,
                    );
                    return RefreshOutcome::Refreshed;
                }
                let Ok(new_secret) = serde_json::to_string(&val) else {
                    return RefreshOutcome::TransientError("刷新凭据序列化失败".into());
                };
                self.persist_refreshed_secret(s, target, &started, new_secret, finished_now)
            }
            Err(RefreshExecError::Plugin(pe)) if pe.code == ErrorCode::NeedsReauth => {
                let redacted = redact_quota_message(s, &pe.message);
                self.clear_backoff(target, &started.secret_sha256);
                let still_same_cfg = read_config_key_secret(s, target)
                    .is_some_and(|cur| matches_refresh_origin(&cur, &started));
                let marked_invalid = still_same_cfg
                    && s.keypools.report_if_secret_matches(
                        &target.plugin_id,
                        &target.pool_id,
                        target.key_id,
                        KeyOutcome::Unauthorized,
                        |cur| matches_refresh_origin(cur, &started),
                    );
                if marked_invalid {
                    tracing::warn!(
                        plugin = %target.plugin_id,
                        pool = %target.pool_id,
                        key_id = target.key_id,
                        reason = %reason.as_str(),
                        error = %redacted,
                        "OAuth 凭据刷新被永久拒绝，标记密钥失效等待重新登录"
                    );
                    s.flush_keypool_health();
                    s.emit(
                        "keypool.changed",
                        json!({
                            "plugin": target.plugin_id,
                            "pool": target.pool_id,
                        }),
                    );
                } else {
                    tracing::info!(
                        plugin = %target.plugin_id,
                        pool = %target.pool_id,
                        key_id = target.key_id,
                        "OAuth 刷新返回 needs-reauth 时底层凭据已变更，忽略过时失效判定"
                    );
                }
                RefreshOutcome::NeedsReauth(redacted)
            }
            Err(RefreshExecError::Plugin(pe)) if pe.code == ErrorCode::Unsupported => {
                self.record_unsupported(target, &started.secret_sha256, finished_now);
                RefreshOutcome::Unsupported
            }
            Err(RefreshExecError::Call(CallError::MissingExport(_))) => {
                self.record_unsupported(target, &started.secret_sha256, finished_now);
                RefreshOutcome::Unsupported
            }
            Err(err) => {
                let raw_msg = match err {
                    RefreshExecError::Plugin(pe) => pe.message,
                    RefreshExecError::Call(ce) => ce.to_string(),
                };
                let redacted = redact_quota_message(s, &raw_msg);
                let wait_secs = self.record_transient_failure(
                    target,
                    &started.secret_sha256,
                    reason,
                    finished_now,
                );
                tracing::warn!(
                    plugin = %target.plugin_id,
                    pool = %target.pool_id,
                    key_id = target.key_id,
                    reason = %reason.as_str(),
                    retry_in_secs = wait_secs,
                    error = %redacted,
                    "OAuth 凭据刷新遇到临时错误，保留密钥健康态并退避重试"
                );
                RefreshOutcome::TransientError(redacted)
            }
        }
    }

    fn persist_refreshed_secret(
        &self,
        s: &Arc<Shared>,
        target: &OAuthKeyTarget,
        started: &OAuthSecretInfo,
        new_secret: String,
        now: u64,
    ) -> RefreshOutcome {
        let prev_health = s
            .keypools
            .key_health(&target.plugin_id, &target.pool_id, target.key_id);
        let master_key = s.key.clone();
        let plugin_id = target.plugin_id.clone();
        let pool_id = target.pool_id.clone();
        let key_id = target.key_id;
        let new_secret_for_cfg = new_secret.clone();

        let write_res = s.try_mutate_config("keypool.oauth_refreshed", |cfg| {
            let plain_keys = cfg
                .pool_keys(&master_key, &plugin_id, &pool_id)
                .map_err(|e| GatewayError::Config(e.to_string()))?;
            let Some(current) = plain_keys.into_iter().find(|k| k.id == key_id) else {
                return Ok(None);
            };
            if !matches_refresh_origin(&current.secret, started) {
                return Ok(None);
            }
            let updated = cfg
                .update_pool_key(
                    &master_key,
                    &plugin_id,
                    &pool_id,
                    key_id,
                    UpdatePoolKey {
                        label: None,
                        secret: Some(&new_secret_for_cfg),
                        weight: None,
                        priority: None,
                    },
                )
                .map_err(|e| GatewayError::Config(e.to_string()))?;
            Ok(updated.filter(|&rotated| rotated).map(|_| ()))
        });

        match write_res {
            Ok(Some(())) => {
                let new_sha256 = secret_fingerprint(&new_secret);
                let applied_in_mem = s.keypools.update_key_secret_if(
                    &target.plugin_id,
                    &target.pool_id,
                    target.key_id,
                    new_secret,
                    true,
                    |cur| matches_refresh_origin(cur, started),
                );
                if !applied_in_mem {
                    self.clear_backoff(target, &started.secret_sha256);
                    tracing::info!(
                        plugin = %target.plugin_id,
                        pool = %target.pool_id,
                        key_id = target.key_id,
                        "内存 KeyPool 已切至新凭据，跳过过时刷新令牌覆盖"
                    );
                    return RefreshOutcome::NotNeeded;
                }
                self.record_success(target, &started.secret_sha256, &new_sha256, now);
                if matches!(prev_health, Some(Health::Invalid | Health::Cooldown)) {
                    s.flush_keypool_health();
                }
                if prev_health == Some(Health::Invalid) {
                    s.quota_cache.invalidate();
                    s.emit(
                        "keypool.changed",
                        json!({
                            "plugin": target.plugin_id,
                            "pool": target.pool_id,
                        }),
                    );
                } else {
                    s.emit(
                        "keypool.oauth_refreshed",
                        json!({
                            "plugin": target.plugin_id,
                            "pool": target.pool_id,
                            "key_id": target.key_id,
                        }),
                    );
                }
                RefreshOutcome::Refreshed
            }
            Ok(None) => {
                self.clear_backoff(target, &started.secret_sha256);
                tracing::info!(
                    plugin = %target.plugin_id,
                    pool = %target.pool_id,
                    key_id = target.key_id,
                    "刷新期间凭据已被重新登录或删除，放弃写回过时令牌"
                );
                RefreshOutcome::NotNeeded
            }
            Err(e) => {
                let redacted = redact_quota_message(s, &e.to_string());
                tracing::warn!(
                    plugin = %target.plugin_id,
                    pool = %target.pool_id,
                    key_id = target.key_id,
                    error = %redacted,
                    "OAuth 刷新令牌落盘失败"
                );
                RefreshOutcome::TransientError(redacted)
            }
        }
    }

    /// 在 `models` / `quota` / `call` 派发前对临近过期（`exp <= now + 5m`）的 OAuth 密钥执行
    /// 脱离调用超时预算的主动刷新。对 API Key 或未临期令牌是纯内存快速路径。
    pub(crate) async fn ensure_pool_fresh_before_call(
        self: &Arc<Self>,
        s: &Arc<Shared>,
        plugin_id: &str,
        provider_id: &str,
        pool_id: &str,
    ) {
        if s.safe_mode {
            return;
        }
        let now = s.now_ms() / 1000;
        let entries = s.keypools.pool_entries(plugin_id, pool_id);
        for (key_id, raw_secret, health) in entries {
            if health == Health::Invalid {
                continue;
            }
            let Some(info) = inspect_oauth_secret(&raw_secret) else {
                continue;
            };
            let Some(exp) = info.expires_at else {
                continue;
            };
            if now.saturating_add(PROACTIVE_EXPIRY_LEAD_SECS) < exp {
                continue;
            }
            let target = OAuthKeyTarget {
                plugin_id: plugin_id.to_string(),
                pool_id: pool_id.to_string(),
                key_id,
            };
            if self.is_unsupported(&target, &info.secret_sha256)
                || self
                    .backoff_until(&target, &info.secret_sha256, now)
                    .is_some()
            {
                continue;
            }
            let _ = self
                .refresh_key_at(
                    s,
                    target,
                    provider_id.to_string(),
                    RefreshReason::ProactiveExpiry,
                    now,
                )
                .await;
        }
    }

    /// 执行一轮后台保活巡检：刷新临近过期凭据，以及错峰刷新最多 1 个 8 天闲置凭据，
    /// 返回距离下次巡检的建议休眠时长。
    pub(crate) async fn run_keepalive_pass(
        self: &Arc<Self>,
        s: &Arc<Shared>,
        now: u64,
    ) -> Duration {
        if s.safe_mode {
            return KEEPALIVE_MAX_POLL;
        }
        let active_plugins = active_provider_plugins(s);
        let all_entries = s.keypools.all_pool_entries();

        let mut live_keys = BTreeSet::new();
        let mut oauth_entries = Vec::new();
        for (plugin_id, pool_id, key_id, raw_secret, health) in all_entries {
            let Some(info) = inspect_oauth_secret(&raw_secret) else {
                continue;
            };
            let target = OAuthKeyTarget {
                plugin_id,
                pool_id,
                key_id,
            };
            live_keys.insert((target.clone(), info.secret_sha256.clone()));
            if health == Health::Invalid || !active_plugins.contains(&target.plugin_id) {
                continue;
            }
            if self.is_unsupported(&target, &info.secret_sha256) {
                continue;
            }
            oauth_entries.push((target, info));
        }
        self.prune_missing_keys(&live_keys);

        if oauth_entries.is_empty() {
            return KEEPALIVE_MAX_POLL;
        }

        let mut next_secs = KEEPALIVE_MAX_POLL.as_secs();
        let mut proactive_due: Vec<OAuthKeyTarget> = Vec::new();
        let mut scheduled_due: Vec<(u64, OAuthKeyTarget)> = Vec::new();

        for (target, info) in &oauth_entries {
            if let Some(retry_at) = self.backoff_until(target, &info.secret_sha256, now) {
                next_secs = next_secs.min(retry_at.saturating_sub(now));
                continue;
            }
            let mut is_proactive_due = false;
            if let Some(exp) = info.expires_at {
                let due_at = exp.saturating_sub(PROACTIVE_EXPIRY_LEAD_SECS);
                if now >= due_at {
                    is_proactive_due = true;
                    proactive_due.push(target.clone());
                } else {
                    next_secs = next_secs.min(due_at.saturating_sub(now));
                }
            }
            if !is_proactive_due {
                let last_known = self.effective_last_refresh(target, info, now);
                let idle_due_at = last_known.saturating_add(KEEP_ALIVE_IDLE_SECS);
                if now >= idle_due_at {
                    scheduled_due.push((last_known, target.clone()));
                } else {
                    next_secs = next_secs.min(idle_due_at.saturating_sub(now));
                }
            }
        }

        if proactive_due.is_empty() && scheduled_due.is_empty() {
            return Duration::from_secs(
                next_secs.clamp(KEEPALIVE_MIN_POLL.as_secs(), KEEPALIVE_MAX_POLL.as_secs()),
            );
        }

        let need_plugins: BTreeSet<String> = proactive_due
            .iter()
            .map(|t| t.plugin_id.clone())
            .chain(scheduled_due.iter().map(|(_, t)| t.plugin_id.clone()))
            .collect();
        let provider_map = resolve_pool_provider_ids(s, &need_plugins).await;

        for target in proactive_due {
            if *s.shutdown.borrow() {
                break;
            }
            let provider_id = provider_map
                .get(&(target.plugin_id.clone(), target.pool_id.clone()))
                .cloned()
                .unwrap_or_else(|| target.pool_id.clone());
            let _ = self
                .refresh_key_at(s, target, provider_id, RefreshReason::ProactiveExpiry, now)
                .await;
        }

        if !scheduled_due.is_empty() && !*s.shutdown.borrow() {
            scheduled_due.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let next_allowed = lock(&self.state).next_scheduled_at;
            if now >= next_allowed {
                let remaining = scheduled_due.len().saturating_sub(1);
                if let Some((_, target)) = scheduled_due.into_iter().next() {
                    let provider_id = provider_map
                        .get(&(target.plugin_id.clone(), target.pool_id.clone()))
                        .cloned()
                        .unwrap_or_else(|| target.pool_id.clone());
                    let outcome = self
                        .refresh_key_at(s, target, provider_id, RefreshReason::Scheduled, now)
                        .await;
                    if remaining > 0 && outcome == RefreshOutcome::Refreshed {
                        lock(&self.state).next_scheduled_at =
                            now.saturating_add(SCHEDULED_STAGGER_SECS);
                    }
                }
            } else {
                next_secs = next_secs.min(next_allowed.saturating_sub(now));
            }
        }

        Duration::from_secs(
            next_secs.clamp(KEEPALIVE_MIN_POLL.as_secs(), KEEPALIVE_MAX_POLL.as_secs()),
        )
    }
}

fn read_config_key_secret(s: &Shared, target: &OAuthKeyTarget) -> Option<String> {
    let cfg = s.config();
    cfg.pool_keys(&s.key, &target.plugin_id, &target.pool_id)
        .ok()?
        .into_iter()
        .find(|k| k.id == target.key_id)
        .map(|k| k.secret)
}

async fn resolve_pool_provider_ids(
    s: &Arc<Shared>,
    plugin_ids: &BTreeSet<String>,
) -> BTreeMap<(String, String), String> {
    let mut map = BTreeMap::new();
    for plugin_id in plugin_ids {
        let Ok(raw) = s
            .loader
            .call_cached_metadata(
                plugin_id,
                &CallContext::host().with_budget(PROVIDER_LIST_BUDGET),
                "provider",
                "list-providers",
                b"{}",
            )
            .await
        else {
            continue;
        };
        for desc in parse_provider_descriptors(&raw) {
            map.insert((plugin_id.clone(), desc.pool.clone()), desc.id.clone());
            map.entry((plugin_id.clone(), desc.id.clone()))
                .or_insert_with(|| desc.id.clone());
            if let Some(qp) = desc.quota_pool {
                map.entry((plugin_id.clone(), qp))
                    .or_insert_with(|| desc.id.clone());
            }
        }
    }
    map
}

/// 网关后台 Provider OAuth 保活任务。
pub(crate) async fn background_keepalive_loop(s: Arc<Shared>) {
    let stop = shutdown_signal(Arc::clone(&s));
    tokio::pin!(stop);

    tokio::select! {
        () = &mut stop => return,
        () = tokio::time::sleep(KEEPALIVE_INITIAL_DELAY) => {}
    }

    loop {
        let notified = s.provider_oauth.wake.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let now = s.now_ms() / 1000;
        let delay = s.provider_oauth.run_keepalive_pass(&s, now).await;

        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(delay) => {}
            () = &mut notified => {}
        }
    }
}
