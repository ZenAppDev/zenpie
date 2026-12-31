use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use arc_swap::ArcSwap;
use zenpie_x::json::Value;

use crate::bus::{ErrorCode, PluginError};

const MAX_RETIRED_REDACT_SECRETS: usize = 64;
const SECRET_JSON_KEYS: [&str; 8] = [
    "access_token",
    "accessToken",
    "refresh_token",
    "refreshToken",
    "client_secret",
    "clientSecret",
    "id_token",
    "idToken",
];

fn lock_m<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLease {
    pub key_id: String,
    pub secret: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    Ok,
    QuotaExhausted(Option<Duration>),
    RateLimited(Option<Duration>),
    TransientError,
    Unauthorized,
}

fn outcome_report(outcome: KeyOutcome) -> Option<zenpie_core::Report> {
    match outcome {
        KeyOutcome::Ok => Some(zenpie_core::Report::Success),
        KeyOutcome::QuotaExhausted(retry_after) => {
            Some(zenpie_core::Report::Cooling { retry_after })
        }
        KeyOutcome::RateLimited(_) | KeyOutcome::TransientError => None,
        KeyOutcome::Unauthorized => Some(zenpie_core::Report::InvalidCredential),
    }
}

impl KeyOutcome {
    pub fn from_wire(value: &Value) -> Self {
        let retry = value
            .get("retry-after-ms")
            .and_then(Value::as_u64)
            .map(Duration::from_millis);
        match value.get("outcome").and_then(Value::as_str) {
            Some("ok") => Self::Ok,
            Some("quota-exhausted") => Self::QuotaExhausted(retry),
            Some("rate-limited") => Self::RateLimited(retry),
            Some("unauthorized") => Self::Unauthorized,
            _ => Self::TransientError,
        }
    }
}

pub trait KeyPoolRegistry: Send + Sync + 'static {
    fn acquire(&self, plugin_id: &str, pool_id: &str) -> Result<KeyLease, PluginError>;
    fn report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome);
    fn redact(&self, text: &str) -> String {
        text.to_string()
    }
    fn redact_cow<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        let out = self.redact(text);
        if out == text {
            std::borrow::Cow::Borrowed(text)
        } else {
            std::borrow::Cow::Owned(out)
        }
    }
}

struct PoolEntry {
    pool: zenpie_core::KeyPool,
    secrets: Mutex<HashMap<u64, String>>,
    last_leased: Mutex<Option<zenpie_core::KeyId>>,
}

impl PoolEntry {
    fn rows(&self) -> Vec<(u64, String, zenpie_core::Health)> {
        let health: HashMap<u64, zenpie_core::Health> = self
            .pool
            .snapshot()
            .into_iter()
            .map(|s| (s.id.0, s.health()))
            .collect();
        let mut rows: Vec<(u64, String, zenpie_core::Health)> = lock_m(&self.secrets)
            .iter()
            .map(|(&id, raw)| {
                (
                    id,
                    raw.clone(),
                    health
                        .get(&id)
                        .copied()
                        .unwrap_or(zenpie_core::Health::Healthy),
                )
            })
            .collect();
        zenpie_x::sort::sort_by_key(&mut rows, |(id, _, _)| *id);
        rows
    }
}

type PoolMap = HashMap<String, HashMap<String, Arc<PoolEntry>>>;

pub type KeyPoolReportHook = Arc<dyn Fn(&str, &str, &str, KeyOutcome) + Send + Sync + 'static>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedKeyHealth {
    pub plugin_id: String,
    pub pool_id: String,
    pub key_id: u64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_unix_ms: Option<u64>,
    #[serde(default)]
    pub consecutive_failures: u32,
}

#[derive(Default)]
pub struct HostKeyPools {
    pools: Mutex<PoolMap>,
    retired_redact_secrets: Mutex<VecDeque<String>>,
    redact_secrets: ArcSwap<Vec<String>>,
    on_report: Mutex<Option<KeyPoolReportHook>>,
    on_change: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl fmt::Debug for HostKeyPools {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pools = lock_m(&self.pools);
        let mut keys: Vec<(&str, &str)> = pools
            .iter()
            .flat_map(|(pid, m)| m.keys().map(move |pool| (pid.as_str(), pool.as_str())))
            .collect();
        keys.sort_unstable();
        f.debug_struct("HostKeyPools")
            .field("pools", &keys)
            .finish()
    }
}

fn find_entry<'a>(
    pools: &'a PoolMap,
    plugin_id: &str,
    pool_id: &str,
) -> Option<&'a Arc<PoolEntry>> {
    pools.get(plugin_id).and_then(|m| m.get(pool_id))
}

impl HostKeyPools {
    fn entry(&self, plugin_id: &str, pool_id: &str) -> Option<Arc<PoolEntry>> {
        find_entry(&lock_m(&self.pools), plugin_id, pool_id).cloned()
    }

    pub fn all_keys_match_prefix(&self, plugin_id: &str, pool_id: &str, prefix: &str) -> bool {
        self.entry(plugin_id, pool_id).is_some_and(|e| {
            let s = lock_m(&e.secrets);
            !s.is_empty() && s.values().all(|raw| raw.trim().starts_with(prefix))
        })
    }

    pub fn set_on_change(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *lock_m(&self.on_change) = Some(cb);
    }

    pub fn set_on_report(&self, hook: KeyPoolReportHook) {
        *lock_m(&self.on_report) = Some(hook);
    }

    fn notify_change(&self) {
        let cb = lock_m(&self.on_change).clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    fn fire_report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome) {
        let cb = lock_m(&self.on_report).clone();
        if let Some(cb) = cb {
            cb(plugin_id, pool_id, key_id, outcome);
        }
    }

    fn retire_redact_secret(&self, raw: &str) {
        let mut tokens = Vec::new();
        collect_redactable_tokens(raw, &mut tokens);
        if tokens.is_empty() {
            return;
        }
        let mut retired = lock_m(&self.retired_redact_secrets);
        for tok in tokens {
            if !retired.contains(&tok) {
                if retired.len() >= MAX_RETIRED_REDACT_SECRETS {
                    retired.pop_front();
                }
                retired.push_back(tok);
            }
        }
    }

    fn refresh_redact_snapshot(&self, pools: &PoolMap) {
        let mut secrets = Vec::new();
        for entry in pools.values().flat_map(|m| m.values()) {
            for raw in lock_m(&entry.secrets).values() {
                collect_redactable_tokens(raw, &mut secrets);
            }
        }
        secrets.extend(lock_m(&self.retired_redact_secrets).iter().cloned());
        zenpie_x::sort::sort_by(&mut secrets, |a, b| {
            b.len().cmp(&a.len()).then_with(|| a.cmp(b))
        });
        secrets.dedup();
        self.redact_secrets.store(Arc::new(secrets));
    }

    pub fn insert(
        &self,
        plugin_id: &str,
        pool_id: &str,
        config: zenpie_core::PoolConfig,
        keys: Vec<(zenpie_core::KeySlot, String)>,
        clock: Arc<dyn zenpie_core::Clock>,
    ) {
        let secrets: HashMap<u64, String> =
            keys.iter().map(|(s, raw)| (s.id.0, raw.clone())).collect();
        let slots = keys.into_iter().map(|(s, _)| s).collect();
        let entry = Arc::new(PoolEntry {
            pool: zenpie_core::KeyPool::new(config, slots, clock),
            secrets: Mutex::new(secrets),
            last_leased: Mutex::new(None),
        });
        let mut pools = lock_m(&self.pools);
        if let Some(old) = pools
            .entry(plugin_id.to_string())
            .or_default()
            .insert(pool_id.to_string(), entry)
        {
            for raw in lock_m(&old.secrets).values() {
                self.retire_redact_secret(raw);
            }
        }
        self.refresh_redact_snapshot(&pools);
    }

    pub fn update_key_secret_if<F>(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
        new_secret: String,
        reset_health: bool,
        expected: F,
    ) -> bool
    where
        F: FnOnce(&str) -> bool,
    {
        let updated = {
            let pools = lock_m(&self.pools);
            let Some(entry) = find_entry(&pools, plugin_id, pool_id) else {
                return false;
            };
            let prev = {
                let mut map = lock_m(&entry.secrets);
                let Some(slot) = map.get_mut(&key_id).filter(|s| expected(s.as_str())) else {
                    return false;
                };
                std::mem::replace(slot, new_secret)
            };
            self.retire_redact_secret(&prev);
            if reset_health {
                entry.pool.reset_health(zenpie_core::KeyId(key_id));
            }
            self.refresh_redact_snapshot(&pools);
            true
        };
        if updated && reset_health {
            self.notify_change();
        }
        updated
    }

    fn apply_report(
        &self,
        entry: &PoolEntry,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
        outcome: KeyOutcome,
    ) {
        if let Some(report) = outcome_report(outcome) {
            entry.pool.report(zenpie_core::KeyId(key_id), report);
            self.notify_change();
        }
        self.fire_report(plugin_id, pool_id, &key_id.to_string(), outcome);
    }

    pub fn report_if_secret_matches<F>(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
        outcome: KeyOutcome,
        expected: F,
    ) -> bool
    where
        F: FnOnce(&str) -> bool,
    {
        let entry = {
            let pools = lock_m(&self.pools);
            let Some(e) = find_entry(&pools, plugin_id, pool_id) else {
                return false;
            };
            if !lock_m(&e.secrets)
                .get(&key_id)
                .is_some_and(|s| expected(s.as_str()))
            {
                return false;
            }
            Arc::clone(e)
        };
        self.apply_report(&entry, plugin_id, pool_id, key_id, outcome);
        true
    }

    pub fn key_health(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
    ) -> Option<zenpie_core::Health> {
        self.entry(plugin_id, pool_id)?
            .pool
            .snapshot()
            .into_iter()
            .find(|s| s.id.0 == key_id)
            .map(|s| s.health())
    }

    pub fn pool_entries(
        &self,
        plugin_id: &str,
        pool_id: &str,
    ) -> Vec<(u64, String, zenpie_core::Health)> {
        self.entry(plugin_id, pool_id)
            .map_or_else(Vec::new, |e| e.rows())
    }

    pub fn all_pool_entries(&self) -> Vec<(String, String, u64, String, zenpie_core::Health)> {
        let snapshot: Vec<(String, String, Arc<PoolEntry>)> = lock_m(&self.pools)
            .iter()
            .flat_map(|(pid, m)| {
                m.iter()
                    .map(move |(pool_id, e)| (pid.clone(), pool_id.clone(), Arc::clone(e)))
            })
            .collect();
        let mut out: Vec<(String, String, u64, String, zenpie_core::Health)> = snapshot
            .into_iter()
            .flat_map(|(pid, pool_id, e)| {
                e.rows()
                    .into_iter()
                    .map(move |(id, raw, h)| (pid.clone(), pool_id.clone(), id, raw, h))
            })
            .collect();
        zenpie_x::sort::sort_by(&mut out, |a, b| {
            (a.0.as_str(), a.1.as_str(), a.2).cmp(&(b.0.as_str(), b.1.as_str(), b.2))
        });
        out
    }

    pub fn remove(&self, plugin_id: &str, pool_id: &str) -> bool {
        let mut pools = lock_m(&self.pools);
        let (removed, empty) = match pools.get_mut(plugin_id) {
            Some(m) => (m.remove(pool_id), m.is_empty()),
            None => (None, false),
        };
        if empty {
            pools.remove(plugin_id);
        }
        if let Some(entry) = removed {
            for raw in lock_m(&entry.secrets).values() {
                self.retire_redact_secret(raw);
            }
            self.refresh_redact_snapshot(&pools);
            true
        } else {
            false
        }
    }

    pub fn retain_pools(&self, mut keep: impl FnMut(&str, &str) -> bool) {
        let mut pools = lock_m(&self.pools);
        let mut removed_entries = Vec::new();
        pools.retain(|pid, m| {
            let mut drop_keys = Vec::new();
            for pool_id in m.keys() {
                if !keep(pid, pool_id) {
                    drop_keys.push(pool_id.clone());
                }
            }
            for pool_id in drop_keys {
                if let Some(entry) = m.remove(&pool_id) {
                    removed_entries.push(entry);
                }
            }
            !m.is_empty()
        });
        if !removed_entries.is_empty() {
            for entry in &removed_entries {
                for raw in lock_m(&entry.secrets).values() {
                    self.retire_redact_secret(raw);
                }
            }
            self.refresh_redact_snapshot(&pools);
        }
    }

    pub fn report_key_outcome(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: Option<&str>,
        outcome: KeyOutcome,
    ) -> bool {
        let Some(entry) = self.entry(plugin_id, pool_id) else {
            return false;
        };
        let resolved = match key_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(kid) => kid.to_string(),
            None => {
                let last = *lock_m(&entry.last_leased);
                match last {
                    Some(id) => id.0.to_string(),
                    None => return false,
                }
            }
        };
        self.report(plugin_id, pool_id, &resolved, outcome);
        true
    }

    pub fn has_available_key(&self, plugin_id: &str, pool_id: &str) -> bool {
        self.entry(plugin_id, pool_id)
            .is_some_and(|e| e.pool.has_available())
    }

    pub fn snapshot(&self, plugin_id: &str, pool_id: &str) -> Vec<zenpie_core::KeySlot> {
        self.entry(plugin_id, pool_id)
            .map_or_else(Vec::new, |e| e.pool.snapshot())
    }

    pub fn export_health(&self, now_unix_ms: u64) -> Vec<PersistedKeyHealth> {
        let pools = lock_m(&self.pools);
        let mut out = Vec::new();
        for (plugin_id, by_pool) in pools.iter() {
            for (pool_id, entry) in by_pool {
                for slot in entry.pool.snapshot() {
                    let (status, cooldown_until_unix_ms) = match slot.health() {
                        zenpie_core::Health::Invalid => ("invalid", None),
                        zenpie_core::Health::Cooldown => {
                            let Some(rem) = entry.pool.remaining_cooldown(slot.id) else {
                                continue;
                            };
                            let ms = u64::try_from(rem.as_millis()).unwrap_or(u64::MAX);
                            ("cooldown", Some(now_unix_ms.saturating_add(ms)))
                        }
                        _ => continue,
                    };
                    out.push(PersistedKeyHealth {
                        plugin_id: plugin_id.clone(),
                        pool_id: pool_id.clone(),
                        key_id: slot.id.0,
                        status: status.into(),
                        cooldown_until_unix_ms,
                        consecutive_failures: entry.pool.consecutive_failures(slot.id),
                    });
                }
            }
        }
        zenpie_x::sort::sort_by(&mut out, |a, b| {
            (a.plugin_id.as_str(), a.pool_id.as_str(), a.key_id).cmp(&(
                b.plugin_id.as_str(),
                b.pool_id.as_str(),
                b.key_id,
            ))
        });
        out
    }

    pub fn restore_health(&self, records: &[PersistedKeyHealth], now_unix_ms: u64) {
        let pools = lock_m(&self.pools);
        for rec in records {
            let Some(entry) = find_entry(&pools, &rec.plugin_id, &rec.pool_id) else {
                continue;
            };
            let key_id = zenpie_core::KeyId(rec.key_id);
            match rec.status.as_str() {
                "invalid" => entry.pool.restore_health(
                    key_id,
                    zenpie_core::Health::Invalid,
                    None,
                    rec.consecutive_failures,
                ),
                "cooldown" => {
                    if let Some(until) = rec.cooldown_until_unix_ms
                        && until > now_unix_ms
                    {
                        entry.pool.restore_health(
                            key_id,
                            zenpie_core::Health::Cooldown,
                            Some(Duration::from_millis(until - now_unix_ms)),
                            rec.consecutive_failures,
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

impl KeyPoolRegistry for HostKeyPools {
    fn acquire(&self, plugin_id: &str, pool_id: &str) -> Result<KeyLease, PluginError> {
        let entry = self.entry(plugin_id, pool_id).ok_or_else(|| {
            PluginError::invalid_input(format!(
                "插件 `{plugin_id}` 没有名为 `{pool_id}` 的 KeyPool"
            ))
        })?;
        let id = entry.pool.acquire().map_err(|e| match e {
            zenpie_core::AcquireError::Exhausted => {
                PluginError::new(ErrorCode::QuotaExhausted, e.to_string())
            }
            _ => PluginError::new(ErrorCode::NeedsReauth, e.to_string()),
        })?;
        let secret = lock_m(&entry.secrets)
            .get(&id.0)
            .cloned()
            .ok_or_else(|| PluginError::internal("KeyPool 缺少明文"))?;
        *lock_m(&entry.last_leased) = Some(id);
        Ok(KeyLease {
            key_id: id.0.to_string(),
            secret,
        })
    }

    fn report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome) {
        let (Some(entry), Ok(id)) = (self.entry(plugin_id, pool_id), key_id.parse::<u64>()) else {
            return;
        };
        self.apply_report(&entry, plugin_id, pool_id, id, outcome);
    }

    fn redact(&self, text: &str) -> String {
        self.redact_cow(text).into_owned()
    }

    fn redact_cow<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        let secrets = self.redact_secrets.load();
        if secrets.is_empty() || text.len() < 4 {
            return std::borrow::Cow::Borrowed(text);
        }
        let mut out: Option<String> = None;
        for s in secrets.iter() {
            let cur = out.as_deref().unwrap_or(text);
            if cur.contains(s.as_str()) {
                out = Some(cur.replace(s.as_str(), "••••"));
            }
        }
        match out {
            Some(s) => std::borrow::Cow::Owned(s),
            None => std::borrow::Cow::Borrowed(text),
        }
    }
}

fn collect_redactable_tokens(raw: &str, out: &mut Vec<String>) {
    if raw.len() >= 4 {
        out.push(raw.to_string());
    }
    let trimmed = raw.trim_start();
    if let Some(Value::Object(map)) = trimmed
        .starts_with('{')
        .then(|| zenpie_x::json::from_str::<Value>(trimmed).ok())
        .flatten()
    {
        push_secret_fields(&map, out);
        if let Some(Value::Object(tokens)) = map.get("tokens") {
            push_secret_fields(tokens, out);
        }
    }
}

fn push_secret_fields(map: &zenpie_x::json::Map<String, Value>, out: &mut Vec<String>) {
    for key in SECRET_JSON_KEYS {
        if let Some(s) = map.get(key).and_then(Value::as_str).map(str::trim)
            && s.len() >= 4
        {
            out.push(s.to_string());
        }
    }
}
