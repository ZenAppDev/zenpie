mod inspect;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};
use zenpie_core::Health;
use zenpie_core::config::UpdatePoolKey;
use zenpie_host::bus::{CallContext, ErrorCode};
use zenpie_host::wasm::{CallError, KeyOutcome, unwrap_result};
use zenpie_x::json::{Value, json};

use self::inspect::{
    OAuthSecretInfo, inspect_oauth_secret, is_valid_refreshed_credential, matches_refresh_origin,
    secret_fingerprint,
};
use super::providers::{parse_provider_descriptors, redact_quota_message};
use crate::gateway::provider_models::active_provider_plugins;
use crate::gateway::{GatewayError, Shared, lock, shutdown_signal};

const PROACTIVE_EXPIRY_LEAD_SECS: u64 = 5 * 60;
const KEEP_ALIVE_IDLE_SECS: u64 = 8 * 24 * 3600;
const PROVIDER_REFRESH_BUDGET: Duration = Duration::from_secs(30);
const KEEPALIVE_INITIAL_DELAY: Duration = Duration::from_secs(30);
const KEEPALIVE_MIN_POLL: u64 = 15;
const KEEPALIVE_MAX_POLL: u64 = 5 * 60;
const PROVIDER_LIST_BUDGET: Duration = Duration::from_secs(10);
const PROACTIVE_BACKOFF_MAX_SECS: u64 = 30 * 60;
const SCHEDULED_BACKOFF_MAX_SECS: u64 = 6 * 3600;
const SCHEDULED_STAGGER_SECS: u64 = 3600;
const KEEPALIVE_STATE_FILENAME: &str = "oauth-keepalive.json";
const KEEPALIVE_STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct OAuthKeyTarget {
    plugin_id: String,
    pool_id: String,
    key_id: u64,
}

impl OAuthKeyTarget {
    fn state_key(&self) -> String {
        format!("{}/{}/{}", self.plugin_id, self.pool_id, self.key_id)
    }

    fn backoff_key(&self, sha: &str) -> (Self, String) {
        (self.clone(), sha.to_string())
    }
}

fn reason_str(scheduled: bool) -> &'static str {
    if scheduled {
        "scheduled"
    } else {
        "proactive_expiry"
    }
}

enum RefreshErr {
    NeedsReauth(String),
    Unsupported,
    Transient(String),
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

#[derive(Debug, Default)]
struct KeepAliveRuntimeState {
    persisted: HashMap<String, PersistedKeyKeepAlive>,
    backoff: HashMap<(OAuthKeyTarget, String), (u32, u64)>,
    next_scheduled_at: u64,
}

type FlightMap = HashMap<OAuthKeyTarget, watch::Receiver<Option<bool>>>;

struct FlightCleanupGuard {
    flights: Arc<Mutex<FlightMap>>,
    target: OAuthKeyTarget,
    tx: watch::Sender<Option<bool>>,
}

impl Drop for FlightCleanupGuard {
    fn drop(&mut self) {
        if self.tx.borrow().is_none() {
            self.tx.send_replace(Some(false));
        }
        lock(&self.flights).remove(&self.target);
    }
}

pub(crate) struct ProviderOAuthCoordinator {
    state_path: PathBuf,
    persist_lock: Mutex<()>,
    state: Mutex<KeepAliveRuntimeState>,
    flights: Arc<Mutex<FlightMap>>,
    inspect_cache: Mutex<HashMap<OAuthKeyTarget, (String, Option<OAuthSecretInfo>)>>,
    wake: Notify,
}

impl fmt::Debug for ProviderOAuthCoordinator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderOAuthCoordinator")
            .field("state_path", &self.state_path)
            .finish_non_exhaustive()
    }
}

fn clamp_poll(secs: u64) -> Duration {
    Duration::from_secs(secs.clamp(KEEPALIVE_MIN_POLL, KEEPALIVE_MAX_POLL))
}

fn lookup_provider_id(map: &HashMap<(String, String), String>, t: &OAuthKeyTarget) -> String {
    map.get(&(t.plugin_id.clone(), t.pool_id.clone()))
        .cloned()
        .unwrap_or_else(|| t.pool_id.clone())
}

fn emit_pool_event(s: &Shared, event: &str, t: &OAuthKeyTarget, with_key: bool) {
    let payload = if with_key {
        json!({"plugin": t.plugin_id, "pool": t.pool_id, "key_id": t.key_id})
    } else {
        json!({"plugin": t.plugin_id, "pool": t.pool_id})
    };
    s.emit(event, payload);
}

async fn invoke_refresh(
    s: &Arc<Shared>,
    target: &OAuthKeyTarget,
    provider_id: &str,
    raw_secret: String,
    scheduled: bool,
) -> Result<Value, RefreshErr> {
    let plugin = s
        .loader
        .plugin(&target.plugin_id)
        .await
        .map_err(|e| RefreshErr::Transient(e.to_string()))?;
    let r = reason_str(scheduled);
    let args = zenpie_x::json::to_vec(&json!({
        "provider-id": provider_id,
        "cred": {
            "secret": raw_secret,
            "pool": target.pool_id,
            "key_id": target.key_id.to_string(),
            "reason": r,
        },
        "reason": r,
    }))
    .unwrap_or_default();
    let ctx = s.call_ctx_for_scope(
        PROVIDER_REFRESH_BUDGET,
        zenpie_x::proxy::ProxyScope::Inference {
            agent_id: None,
            plugin_id: &target.plugin_id,
            provider_id: Some(provider_id),
        },
    );
    let out = plugin
        .call(&ctx, "provider", "refresh", args)
        .await
        .map_err(|e| match e {
            CallError::MissingExport(_) => RefreshErr::Unsupported,
            other => RefreshErr::Transient(other.to_string()),
        })?;
    unwrap_result(out.value.unwrap_or(Value::Null)).map_err(|pe| match pe.code {
        ErrorCode::NeedsReauth => RefreshErr::NeedsReauth(pe.message),
        ErrorCode::Unsupported => RefreshErr::Unsupported,
        _ => RefreshErr::Transient(pe.message),
    })
}

impl ProviderOAuthCoordinator {
    pub(crate) fn open(state_dir: &Path) -> Self {
        let state_path = state_dir.join(KEEPALIVE_STATE_FILENAME);
        let persisted = std::fs::read(&state_path)
            .ok()
            .and_then(|raw| zenpie_x::json::from_slice::<KeepAliveStateFile>(&raw).ok())
            .filter(|f| f.schema_version == KEEPALIVE_STATE_SCHEMA_VERSION)
            .map(|f| f.entries.into_iter().collect())
            .unwrap_or_default();
        Self {
            state_path,
            persist_lock: Mutex::new(()),
            state: Mutex::new(KeepAliveRuntimeState {
                persisted,
                ..KeepAliveRuntimeState::default()
            }),
            flights: Arc::new(Mutex::new(HashMap::new())),
            inspect_cache: Mutex::new(HashMap::new()),
            wake: Notify::new(),
        }
    }

    pub(crate) fn notify_wake(&self) {
        self.wake.notify_one();
    }

    fn persist_entries_locked(&self, entries: &HashMap<String, PersistedKeyKeepAlive>) {
        let file = KeepAliveStateFile {
            schema_version: KEEPALIVE_STATE_SCHEMA_VERSION,
            entries: entries
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        if let Ok(bytes) = zenpie_x::json::to_vec_pretty(&file) {
            let _ = zenpie_x::atomic_write(&self.state_path, &bytes);
        }
    }

    fn is_unsupported(&self, target: &OAuthKeyTarget, sha: &str) -> bool {
        lock(&self.state)
            .persisted
            .get(&target.state_key())
            .is_some_and(|e| e.unsupported && e.secret_sha256 == sha)
    }

    fn backoff_until(&self, target: &OAuthKeyTarget, sha: &str, now: u64) -> Option<u64> {
        lock(&self.state)
            .backoff
            .get(&target.backoff_key(sha))
            .filter(|(_, retry_at)| *retry_at > now)
            .map(|(_, retry_at)| *retry_at)
    }

    fn inspect_cached(&self, target: &OAuthKeyTarget, raw: &str) -> Option<OAuthSecretInfo> {
        if let Some((cached, info)) = lock(&self.inspect_cache).get(target)
            && cached == raw
        {
            return info.clone();
        }
        let info = inspect_oauth_secret(raw);
        lock(&self.inspect_cache).insert(target.clone(), (raw.to_string(), info.clone()));
        info
    }

    fn record_persisted(
        &self,
        target: &OAuthKeyTarget,
        old_sha: &str,
        new_sha: &str,
        now: u64,
        unsupported: bool,
    ) {
        let _persist_guard = lock(&self.persist_lock);
        let snapshot = {
            let mut st = lock(&self.state);
            st.backoff.remove(&target.backoff_key(old_sha));
            if new_sha != old_sha {
                st.backoff.remove(&target.backoff_key(new_sha));
            }
            let entry = PersistedKeyKeepAlive {
                secret_sha256: new_sha.to_string(),
                last_refreshed_at: now,
                unsupported,
            };
            st.persisted.insert(target.state_key(), entry);
            st.persisted.clone()
        };
        self.persist_entries_locked(&snapshot);
    }

    fn record_failure(&self, target: &OAuthKeyTarget, sha: &str, sched: bool, now: u64) -> u64 {
        let mut st = lock(&self.state);
        let key = target.backoff_key(sha);
        let n = st.backoff.get(&key).map_or(1, |(c, _)| c.saturating_add(1));
        let cap = if sched {
            SCHEDULED_BACKOFF_MAX_SECS
        } else {
            PROACTIVE_BACKOFF_MAX_SECS
        };
        let wait = 60u64
            .saturating_mul(1u64 << n.saturating_sub(1).min(16))
            .min(cap);
        st.backoff.insert(key, (n, now.saturating_add(wait)));
        wait
    }

    fn clear_backoff(&self, target: &OAuthKeyTarget, sha: &str) {
        lock(&self.state).backoff.remove(&target.backoff_key(sha));
    }

    fn effective_last_refresh(&self, t: &OAuthKeyTarget, info: &OAuthSecretInfo, now: u64) -> u64 {
        let key = t.state_key();
        {
            let st = lock(&self.state);
            let stored = st
                .persisted
                .get(&key)
                .filter(|e| e.secret_sha256 == info.secret_sha256 && e.last_refreshed_at > 0)
                .map(|e| e.last_refreshed_at);
            match (info.last_refresh, stored) {
                (Some(a), Some(b)) => return a.max(b),
                (Some(a), None) | (None, Some(a)) => return a,
                (None, None) => {}
            }
        }
        let _persist_guard = lock(&self.persist_lock);
        let (ts, snapshot) = {
            let mut st = lock(&self.state);
            if let Some(b) = st
                .persisted
                .get(&key)
                .filter(|e| e.secret_sha256 == info.secret_sha256 && e.last_refreshed_at > 0)
                .map(|e| e.last_refreshed_at)
            {
                (b, None)
            } else {
                let entry = PersistedKeyKeepAlive {
                    secret_sha256: info.secret_sha256.clone(),
                    last_refreshed_at: now,
                    unsupported: false,
                };
                st.persisted.insert(key, entry);
                (now, Some(st.persisted.clone()))
            }
        };
        if let Some(snapshot) = snapshot {
            self.persist_entries_locked(&snapshot);
        }
        ts
    }

    fn prune_missing_keys(&self, live: &HashSet<(OAuthKeyTarget, String)>) {
        let state_keys: HashSet<String> = live.iter().map(|(t, _)| t.state_key()).collect();
        let targets: HashSet<&OAuthKeyTarget> = live.iter().map(|(t, _)| t).collect();
        lock(&self.inspect_cache).retain(|t, _| targets.contains(t));
        let _persist_guard = lock(&self.persist_lock);
        let snapshot = {
            let mut st = lock(&self.state);
            let before = st.persisted.len();
            st.persisted.retain(|k, _| state_keys.contains(k));
            st.backoff.retain(|k, _| live.contains(k));
            (st.persisted.len() != before).then(|| st.persisted.clone())
        };
        if let Some(snapshot) = snapshot {
            self.persist_entries_locked(&snapshot);
        }
    }

    async fn refresh_key_at(
        self: &Arc<Self>,
        s: &Arc<Shared>,
        target: OAuthKeyTarget,
        provider_id: String,
        scheduled: bool,
        now: u64,
    ) -> bool {
        let mut rx = {
            let mut flights = lock(&self.flights);
            if let Some(existing) = flights.get(&target) {
                existing.clone()
            } else {
                let (tx, rx) = watch::channel(None);
                flights.insert(target.clone(), rx.clone());
                let (coord, shared, task_target, flights_arc) = (
                    Arc::clone(self),
                    Arc::clone(s),
                    target.clone(),
                    Arc::clone(&self.flights),
                );
                tokio::spawn(async move {
                    let guard = FlightCleanupGuard {
                        flights: flights_arc,
                        target: task_target.clone(),
                        tx,
                    };
                    let ok = coord
                        .execute_refresh(&shared, &task_target, &provider_id, scheduled, now)
                        .await;
                    guard.tx.send_replace(Some(ok));
                });
                rx
            }
        };
        rx.wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|g| *g)
            .unwrap_or(false)
    }

    async fn execute_refresh(
        &self,
        s: &Arc<Shared>,
        target: &OAuthKeyTarget,
        provider_id: &str,
        scheduled: bool,
        started_now: u64,
    ) -> bool {
        let Some(raw_secret) = read_config_key_secret(s, target) else {
            return false;
        };
        let Some(started) = inspect_oauth_secret(&raw_secret) else {
            return false;
        };
        if !scheduled
            && started
                .expires_at
                .is_some_and(|exp| started_now.saturating_add(PROACTIVE_EXPIRY_LEAD_SECS) < exp)
        {
            return false;
        }
        let sha = &started.secret_sha256;
        let t0 = Instant::now();
        let exec_res = invoke_refresh(s, target, provider_id, raw_secret, scheduled).await;
        let now = started_now.saturating_add(t0.elapsed().as_secs());
        match exec_res {
            Ok(val) => {
                if !is_valid_refreshed_credential(&val) {
                    let wait = self.record_failure(target, sha, scheduled, now);
                    tracing::warn!(
                        key = %target.state_key(), reason = %reason_str(scheduled),
                        retry_in_secs = wait,
                        "OAuth refresh returned invalid credential payload; backing off"
                    );
                    return false;
                }
                let Ok(new_secret) = zenpie_x::json::to_string(&val) else {
                    return false;
                };
                self.persist_refreshed_secret(s, target, &started, new_secret, now)
            }
            Err(RefreshErr::NeedsReauth(msg)) => {
                let err = redact_quota_message(s, &msg);
                self.clear_backoff(target, sha);
                let still_same = read_config_key_secret(s, target)
                    .is_some_and(|cur| matches_refresh_origin(&cur, &started));
                let marked = still_same
                    && s.keypools.report_if_secret_matches(
                        &target.plugin_id,
                        &target.pool_id,
                        target.key_id,
                        KeyOutcome::Unauthorized,
                        |cur| matches_refresh_origin(cur, &started),
                    );
                if marked {
                    tracing::warn!(
                        key = %target.state_key(), reason = %reason_str(scheduled), error = %err,
                        "OAuth refresh rejected; marking key invalid"
                    );
                    s.flush_keypool_health();
                    emit_pool_event(s, "keypool.changed", target, false);
                } else {
                    tracing::info!(
                        key = %target.state_key(),
                        "OAuth needs-reauth ignored; credential already changed"
                    );
                }
                false
            }
            Err(RefreshErr::Unsupported) => {
                self.record_persisted(target, sha, sha, now, true);
                false
            }
            Err(RefreshErr::Transient(msg)) => {
                let err = redact_quota_message(s, &msg);
                let wait = self.record_failure(target, sha, scheduled, now);
                tracing::warn!(
                    key = %target.state_key(), reason = %reason_str(scheduled),
                    retry_in_secs = wait, error = %err,
                    "OAuth refresh transient error; backing off"
                );
                false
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
    ) -> bool {
        let prev_health = s
            .keypools
            .key_health(&target.plugin_id, &target.pool_id, target.key_id);
        let mut edit = s.begin_config_edit("keypool.oauth_refreshed");
        let mut write_res: Result<Option<()>, GatewayError> = Ok(None);
        let checked = edit
            .config
            .pool_keys(&s.key, &target.plugin_id, &target.pool_id)
            .map_err(|e| GatewayError::Config(e.to_string()))
            .map(|keys| {
                keys.into_iter()
                    .any(|k| k.id == target.key_id && matches_refresh_origin(&k.secret, started))
            });
        match checked {
            Err(e) => write_res = Err(e),
            Ok(false) => {}
            Ok(true) => {
                match edit.config.update_pool_key(
                    &s.key,
                    &target.plugin_id,
                    &target.pool_id,
                    target.key_id,
                    UpdatePoolKey {
                        label: None,
                        secret: Some(&new_secret),
                        weight: None,
                        priority: None,
                    },
                ) {
                    Ok(Some(true)) => write_res = edit.commit().map(|()| Some(())),
                    Ok(_) => {}
                    Err(e) => write_res = Err(GatewayError::Config(e.to_string())),
                }
            }
        }
        match write_res {
            Ok(Some(())) => {
                let new_sha = secret_fingerprint(&new_secret);
                if !s.keypools.update_key_secret_if(
                    &target.plugin_id,
                    &target.pool_id,
                    target.key_id,
                    new_secret,
                    true,
                    |cur| matches_refresh_origin(cur, started),
                ) {
                    self.clear_backoff(target, &started.secret_sha256);
                    tracing::info!(
                        key = %target.state_key(),
                        "in-memory KeyPool already rotated; skipping stale token"
                    );
                    return false;
                }
                self.record_persisted(target, &started.secret_sha256, &new_sha, now, false);
                if matches!(prev_health, Some(Health::Invalid | Health::Cooldown)) {
                    s.flush_keypool_health();
                }
                if prev_health == Some(Health::Invalid) {
                    s.quota_cache.invalidate();
                    emit_pool_event(s, "keypool.changed", target, false);
                } else {
                    emit_pool_event(s, "keypool.oauth_refreshed", target, true);
                }
                true
            }
            Ok(None) => {
                self.clear_backoff(target, &started.secret_sha256);
                tracing::info!(
                    key = %target.state_key(),
                    "credential changed during refresh; skipping writeback"
                );
                false
            }
            Err(e) => {
                let err = redact_quota_message(s, &e.to_string());
                tracing::warn!(
                    key = %target.state_key(), error = %err,
                    "failed to persist refreshed OAuth token"
                );
                false
            }
        }
    }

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
        for (key_id, raw_secret, health) in s.keypools.pool_entries(plugin_id, pool_id) {
            if health == Health::Invalid {
                continue;
            }
            let target = OAuthKeyTarget {
                plugin_id: plugin_id.to_string(),
                pool_id: pool_id.to_string(),
                key_id,
            };
            let Some(info) = self.inspect_cached(&target, &raw_secret) else {
                continue;
            };
            let sha = &info.secret_sha256;
            if info
                .expires_at
                .is_none_or(|exp| now.saturating_add(PROACTIVE_EXPIRY_LEAD_SECS) < exp)
                || self.is_unsupported(&target, sha)
                || self.backoff_until(&target, sha, now).is_some()
            {
                continue;
            }
            self.refresh_key_at(s, target, provider_id.to_string(), false, now)
                .await;
        }
    }

    async fn run_keepalive_pass(self: &Arc<Self>, s: &Arc<Shared>, now: u64) -> Duration {
        if s.safe_mode {
            return Duration::from_secs(KEEPALIVE_MAX_POLL);
        }
        let active_plugins = active_provider_plugins(s);
        let (mut live_keys, mut oauth_entries) = (HashSet::new(), Vec::new());
        for (plugin_id, pool_id, key_id, raw_secret, health) in s.keypools.all_pool_entries() {
            let target = OAuthKeyTarget {
                plugin_id,
                pool_id,
                key_id,
            };
            let Some(info) = self.inspect_cached(&target, &raw_secret) else {
                continue;
            };
            live_keys.insert(target.backoff_key(&info.secret_sha256));
            if health != Health::Invalid
                && active_plugins.contains(&target.plugin_id)
                && !self.is_unsupported(&target, &info.secret_sha256)
            {
                oauth_entries.push((target, info));
            }
        }
        self.prune_missing_keys(&live_keys);
        if oauth_entries.is_empty() {
            return Duration::from_secs(KEEPALIVE_MAX_POLL);
        }
        let mut next_secs = KEEPALIVE_MAX_POLL;
        let (mut proactive, mut scheduled) = (Vec::new(), Vec::new());
        for (target, info) in &oauth_entries {
            if let Some(retry_at) = self.backoff_until(target, &info.secret_sha256, now) {
                next_secs = next_secs.min(retry_at.saturating_sub(now));
                continue;
            }
            if let Some(exp) = info.expires_at {
                let due = exp.saturating_sub(PROACTIVE_EXPIRY_LEAD_SECS);
                if now >= due {
                    proactive.push(target.clone());
                    continue;
                }
                next_secs = next_secs.min(due.saturating_sub(now));
            }
            let last = self.effective_last_refresh(target, info, now);
            let idle_due = last.saturating_add(KEEP_ALIVE_IDLE_SECS);
            if now >= idle_due {
                scheduled.push((last, target.clone()));
            } else {
                next_secs = next_secs.min(idle_due.saturating_sub(now));
            }
        }
        if proactive.is_empty() && scheduled.is_empty() {
            return clamp_poll(next_secs);
        }
        let need_plugins: HashSet<String> = proactive
            .iter()
            .chain(scheduled.iter().map(|(_, t)| t))
            .map(|t| t.plugin_id.clone())
            .collect();
        let provider_map = resolve_pool_provider_ids(s, &need_plugins).await;
        for target in proactive {
            if *s.shutdown.borrow() {
                break;
            }
            let pid = lookup_provider_id(&provider_map, &target);
            self.refresh_key_at(s, target, pid, false, now).await;
        }
        if !scheduled.is_empty() && !*s.shutdown.borrow() {
            zenpie_x::sort::sort_by(&mut scheduled, |a, b| {
                a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1))
            });
            let next_allowed = lock(&self.state).next_scheduled_at;
            if now >= next_allowed {
                let more = scheduled.len() > 1;
                if let Some((_, target)) = scheduled.into_iter().next() {
                    let pid = lookup_provider_id(&provider_map, &target);
                    if self.refresh_key_at(s, target, pid, true, now).await && more {
                        lock(&self.state).next_scheduled_at =
                            now.saturating_add(SCHEDULED_STAGGER_SECS);
                    }
                }
            } else {
                next_secs = next_secs.min(next_allowed.saturating_sub(now));
            }
        }
        clamp_poll(next_secs)
    }
}

fn read_config_key_secret(s: &Shared, target: &OAuthKeyTarget) -> Option<String> {
    s.config()
        .pool_keys(&s.key, &target.plugin_id, &target.pool_id)
        .ok()?
        .into_iter()
        .find(|k| k.id == target.key_id)
        .map(|k| k.secret)
}

async fn resolve_pool_provider_ids(
    s: &Arc<Shared>,
    plugin_ids: &HashSet<String>,
) -> HashMap<(String, String), String> {
    let mut map = HashMap::new();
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
            map.insert((plugin_id.clone(), desc.pool), desc.id.clone());
            map.entry((plugin_id.clone(), desc.id.clone()))
                .or_insert_with(|| desc.id.clone());
            if let Some(qp) = desc.quota_pool {
                map.entry((plugin_id.clone(), qp)).or_insert(desc.id);
            }
        }
    }
    map
}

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
        let delay = s
            .provider_oauth
            .run_keepalive_pass(&s, s.now_ms() / 1000)
            .await;
        tokio::select! {
            () = &mut stop => return,
            () = tokio::time::sleep(delay) => {}
            () = &mut notified => {}
        }
    }
}
